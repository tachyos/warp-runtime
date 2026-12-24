#!/usr/bin/env -S python3 -IB
"""Two local Linux network counter reads. No enumeration, traffic or address collection."""
from __future__ import annotations

import argparse
from pathlib import Path
import re
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parent))
from observe_host import SAFE_INT, Once, check, public_id, publish

SCHEMA = "tachy.warp.link.v1"
COUNTERS = ("rx_bytes", "tx_bytes", "rx_errors", "tx_errors", "rx_dropped", "tx_dropped")
INTERFACE = re.compile(r"[A-Za-z0-9][A-Za-z0-9_.-]{0,14}", re.ASCII)
MS = 1_000_000


def read(name, base=Path("/sys/class/net")):
    check(INTERFACE.fullmatch(name))
    root = base / name

    def field(key):
        return (root / key).read_text(encoding="ascii").strip()

    def counter(key, limit=2**64 - 1):
        value = field(key)
        check(re.fullmatch(r"[0-9]{1,20}", value) and int(value) <= limit)
        return int(value)

    index = counter("ifindex", 2**31 - 1)
    check(index > 0)
    state = field("operstate")
    check(state in ("up", "down", "lowerlayerdown", "notpresent", "dormant", "testing", "unknown"))
    speed = None
    try:
        raw = field("speed")
        if raw not in ("-1", "0", "4294967295"):
            check(re.fullmatch(r"[1-9][0-9]{0,8}", raw))
            speed = int(raw)
    except OSError:
        pass  # Virtual devices and some physical drivers omit the rate.
    result = {key: counter("statistics/" + key) for key in COUNTERS}
    check(index == counter("ifindex") and state == field("operstate"))
    result.update(ifindex=index, up=None if state == "unknown" else state == "up", speed_mbps=speed)
    return result


def window(identity, first, last, start, end):
    check(0 < start < end <= SAFE_INT and 1000 <= end - start <= 60000)
    check(all(first[k] == last[k] for k in ("ifindex", "up", "speed_mbps")))
    deltas = {k: last[k] - first[k] for k in COUNTERS}
    check(all(0 <= n <= SAFE_INT for n in deltas.values()))
    return dict(schema=SCHEMA, **identity, start_ms=start, end_ms=end, observed_at_ms=end,
                speed_mbps=last["speed_mbps"], up=last["up"], **deltas)


def collect(identity, name, seconds):
    previous = None
    while True:
        sample = None
        try:
            sample = read(name)
        except (OSError, ValueError):
            pass
        tick = time.monotonic_ns()
        wall = time.time_ns() // MS
        if sample is None:
            previous = None
            yield dict(schema=SCHEMA, **identity, observed_at_ms=wall, error="unavailable")
        else:
            if previous is not None:
                before, at, first = previous
                try:
                    elapsed = (tick - before) // MS
                    check(abs(elapsed - (wall - at)) <= 50)
                    yield window(identity, first, sample, wall - elapsed, wall)
                except ValueError:
                    yield dict(schema=SCHEMA, **identity, observed_at_ms=wall, error="window")
            previous = tick, wall, sample
        time.sleep(seconds)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    for key in ("cluster", "domain", "node", "interface"):
        parser.add_argument("--" + key, action=Once, required=True)
    parser.add_argument("--generation", action=Once, type=int, required=True)
    parser.add_argument("--role", action=Once, choices=("nodev", "kvbox"), required=True)
    parser.add_argument("--interval", action=Once, type=int, help="Seconds per interval, 1 to 59 (default 5)")
    parser.add_argument("--watch", action="store_true")
    parser.add_argument("--output", action=Once, type=Path)
    args = parser.parse_args(argv)
    identity = {k: getattr(args, k) for k in ("cluster", "domain", "node", "generation", "role")}
    try:
        check(all(public_id(identity[k]) for k in ("cluster", "domain", "node")))
        check(0 < args.generation <= SAFE_INT and INTERFACE.fullmatch(args.interface))
        seconds = 5 if args.interval is None else args.interval
        check(1 <= seconds < 60)
        for item in collect(identity, args.interface, seconds):
            publish(item, args.output)
            if not args.watch:
                return 2 if item.get("error") else 0
    except (ValueError, OSError):
        raise SystemExit("Invalid link observation, identity or output.") from None
    except KeyboardInterrupt:
        return 130


if __name__ == "__main__":
    raise SystemExit(main())
