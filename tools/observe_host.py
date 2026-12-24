#!/usr/bin/env -S python3 -IB
"""Warp read-only host observation and offline TachyKV sidecar STATS projection.

Requires Python 3.9+ on the individual Linux host. No network, SDK or model calls.
The operator binds public node identifiers. The output does not attest identity.
"""
from __future__ import annotations

import argparse
import csv
import io
import ipaddress
import json
import os
from pathlib import Path
import re
import stat
import subprocess
import tempfile
import time

SAFE_INT = (1 << 53) - 1
ID = re.compile(r"[A-Za-z0-9][A-Za-z0-9_.-]{0,63}")
NAME = re.compile(r"[A-Za-z0-9][A-Za-z0-9 ._()+/-]{0,95}")
QUERY = "index,name,memory.total,memory.used,utilization.gpu,temperature.gpu"
SHARD = "puts put_bytes gets get_bytes hits misses crc_misses gc_n trim_bytes admit_rejects err_rnr err_transport err_crc bail_n"
POOL = "hits misses evicts promotes dropB in_use"
TOTAL = "puts gets hits misses pool_hit pool_admit_n pool_drain_bytes pool_push_n"


def check(ok):
    if not ok:
        raise ValueError("invalid observation")


def public_id(value):
    if not ID.fullmatch(value):
        return False
    try:
        ipaddress.ip_address(value)
        return False
    except ValueError:
        return True


def number(raw, maximum=SAFE_INT):
    check(re.fullmatch(r"[0-9]{1,16}", raw) and int(raw) <= maximum)
    return int(raw)


def parse_gpus(text):
    cards = {}
    check(0 < len(text) <= 65536)
    for row in csv.reader(io.StringIO(text), skipinitialspace=True, strict=True):
        check(len(row) == 6)
        index, name, total, used, util, temp = (s.strip() for s in row)
        key = number(index, 255)
        check(key not in cards and NAME.fullmatch(name))
        size = number(total, 2**30)
        check(size > 0)
        cards[key] = dict(index=key, name=name, total_mib=size, used_mib=number(used, size),
                          utilization_pct=None if util in ("N/A", "[N/A]") else number(util, 100),
                          temperature_c=None if temp in ("N/A", "[N/A]") else number(temp, 200))
    check(cards)
    return [cards[i] for i in sorted(cards)]


def parse_ram(text):
    fields = {}
    for key, raw in re.findall(r"^(MemTotal|MemAvailable):\s*([0-9]+) kB$", text, re.M):
        check(key not in fields)
        fields[key] = number(raw, SAFE_INT // 1024) * 1024
    check(len(fields) == 2 and 0 < fields["MemTotal"] and fields["MemAvailable"] <= fields["MemTotal"])
    return dict(total_bytes=fields["MemTotal"], available_bytes=fields["MemAvailable"])


def host(identity):
    result = dict(schema="tachy.warp.host.v1", **identity, observed_at_ms=time.time_ns() // 1_000_000,
                  ram=None, gpus=None, gpu_error=None)
    try:
        result["ram"] = parse_ram(Path("/proc/meminfo").read_text(encoding="ascii"))
    except (OSError, ValueError):
        pass
    if identity["role"] == "nodev":
        try:
            output = subprocess.run(["nvidia-smi", "--query-gpu=" + QUERY, "--format=csv,noheader,nounits"],
                                    stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
                                    stdin=subprocess.DEVNULL, timeout=4, check=True)
            result["gpus"] = parse_gpus(output.stdout.decode("ascii"))
        except (OSError, subprocess.SubprocessError):
            result["gpu_error"] = "unavailable"
        except (csv.Error, ValueError):
            result["gpu_error"] = "format"
    return result


def _fields(text, keys, limit=2**32 - 1):
    data = {}
    names = keys.split()
    values = text.split()
    check(len(values) == len(names))
    for key, word in zip(names, values):
        name, _, value = word.partition("=")
        check(name == key)
        data[key] = number(value, limit)
    return data


def parse_stats(text):
    """Accept the v13 and v14 OP_STATS layout, all shards and its independent SUM."""
    check(0 < len(text) <= 1024 * 1024)
    info = ops = total = failures = None
    shards, pools, capacity = [], [], []
    for raw in text.splitlines():
        line = raw.strip()
        if line.startswith("STATS:"):
            check(info is None)
            info = _fields(line[6:], "ndev trim_segs idx_count")
            check(info["ndev"] <= 64)
        elif line.startswith("OPS:"):
            check(info is not None and ops is None)
            ops = _fields(line[4:], "shards psw")
            check(1 <= ops["shards"] <= 64 and ops["psw"] in (137, 141))
        elif re.match(r"shard[0-9]", line):
            check(ops is not None and total is None and len(shards) == len(capacity) < ops["shards"])
            key, _, body = line.partition(" ")
            check(key == f"shard{len(shards)}")
            shards.append(_fields(body, SHARD))
        elif line.startswith("pool:"):
            check(total is None and len(shards) == len(pools) + 1)
            pools.append(_fields(line[5:], POOL))
        elif line.startswith("poolv9:"):
            check(total is None and len(pools) == len(capacity) + 1)
            match = re.fullmatch(r"poolv9: cap=([0-9]+) cls=([0-9]+(?:/[0-9]+){3}) nblk=([0-9]+(?:,[0-9]+){7})", line)
            check(match)
            cap = number(match[1], 2**32 - 1)
            check(pools[-1]["in_use"] <= cap)
            capacity.append(cap)
        elif line.startswith("iofail:"):
            check(ops is not None and ops["psw"] == 141 and len(shards) == 1 and total is None and failures is None)
            match = re.fullmatch(r"iofail: sub=([0-9]{1,20}) cpl=([0-9]{1,20})", line)
            check(match and all(int(n) < 2**64 for n in match.groups()))
            failures = any(int(n) > 0 for n in match.groups())
        elif line.startswith("SUM:"):
            check(ops is not None and total is None and len(capacity) == ops["shards"])
            total = _fields(line[4:], TOTAL, 64 * (2**32 - 1))
    check(total is not None and (ops["psw"] == 141) == (failures is not None))
    for key in ("puts", "gets", "hits", "misses"):
        check(sum(entry[key] for entry in shards) == total[key])
    check(sum(entry["hits"] for entry in pools) == total["pool_hit"])
    return dict(ndev=info["ndev"], psw=ops["psw"], io_failures=failures,
                shards=len(shards), pool_slots=sum(capacity),
                pool_used=sum(p["in_use"] for p in pools), evictions=sum(p["evicts"] for p in pools),
                **{key: total[key] for key in ("gets", "puts", "hits", "misses", "pool_hit")})


def pool(identity, path, at_ms):
    check(0 < at_ms <= min(time.time_ns() // 1_000_000, SAFE_INT))
    fd = os.open(path, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
    with os.fdopen(fd, "rb") as data:
        info = os.fstat(fd)
        check(stat.S_ISREG(info.st_mode) and 0 < info.st_size <= 1024 * 1024)
        raw = data.read(1024 * 1024 + 1)
        check(len(raw) == info.st_size and info.st_mtime_ns == os.fstat(fd).st_mtime_ns)
    stats = parse_stats(raw.decode("utf-8"))
    return dict(schema="tachy.warp.pool.v1", **identity, observed_at_ms=at_ms, stats=stats)


def publish(result, dest):
    data = json.dumps(result, allow_nan=False, separators=(",", ":")) + "\n"
    if dest is None:
        print(data, end="", flush=True)
        return
    fd, name = tempfile.mkstemp(dir=dest.parent, prefix=".warp-")
    try:
        with os.fdopen(fd, "w") as stream:
            stream.write(data)
            stream.flush()
            os.fsync(stream.fileno())
        os.replace(name, dest)
    finally:
        Path(name).unlink(missing_ok=True)


class Once(argparse.Action):
    def __call__(self, parser, namespace, value, option_string=None):
        if getattr(namespace, self.dest, None) is not None:
            parser.error(f"duplicate {option_string}")
        setattr(namespace, self.dest, value)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    for key in ("cluster", "domain", "node"):
        parser.add_argument("--" + key, action=Once, required=True)
    parser.add_argument("--generation", action=Once, type=int, required=True)
    parser.add_argument("--role", action=Once, choices=("nodev", "kvbox"), required=True)
    choose = parser.add_mutually_exclusive_group(required=True)
    choose.add_argument("--host", action="store_true", help="read /proc/meminfo and local GPUs on nodev")
    choose.add_argument("--stats", action=Once, type=Path, help="import completed mk2_sidecar stats stdout, psw=137/141")
    parser.add_argument("--observed-at-ms", action=Once, type=int, help="original STATS capture time, Unix ms")
    parser.add_argument("--watch", action=Once, type=int, help="repeat --host every N seconds (5..60)")
    parser.add_argument("--output", action=Once, type=Path, help="dedicated local file, replaced atomically")
    args = parser.parse_args(argv)
    identity = {k: getattr(args, k) for k in ("cluster", "domain", "node", "generation", "role")}
    try:
        check(all(public_id(identity[k]) for k in ("cluster", "domain", "node")))
        check(0 < args.generation <= SAFE_INT)
        check(args.watch is None or (args.host and 5 <= args.watch <= 60))
        check((args.observed_at_ms is None) == args.host)
        if args.stats:
            if args.output and args.output.exists():
                check(not args.stats.samefile(args.output))
            publish(pool(identity, args.stats, args.observed_at_ms), args.output)
            return
        while True:
            result = host(identity)
            publish(result, args.output)
            if args.watch is None:
                if result["ram"] is None or result["gpu_error"]:
                    raise SystemExit(2)
                return
            time.sleep(args.watch)
    except (OSError, ValueError):
        raise SystemExit("Invalid observation, identity, time or output path.") from None
    except KeyboardInterrupt:
        return


if __name__ == "__main__":
    main()
