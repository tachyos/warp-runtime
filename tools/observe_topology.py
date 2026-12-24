"""Read approved Linux NUMA, GPU and RNIC placement. No active traffic.

The private map stays on the host. Emit only logical ordinals, byte totals,
online logical CPU indices and an active flag. A missing sysfs value is never
an implicit NUMA 0. Do not use these figures as available resources.
"""

from __future__ import annotations

import argparse
import json
import re
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from node_agent import now, positive, read
from observe_host import SAFE_INT, Once, check, public_id


def validate(spec):
    check(
        type(spec) is dict
        and set(spec)
        == {
            "schema",
            "cluster",
            "domain",
            "node",
            "generation",
            "environment",
            "until_ms",
            "numa",
            "cards",
            "ports",
        }
    )
    check(spec["schema"] == "tachy.warp.placement.v1")
    check(all(isinstance(spec[k], str) and public_id(spec[k]) for k in ("cluster", "domain", "node")))
    check(all(positive(spec[k]) for k in ("generation", "environment", "until_ms")))
    for key, limit in (("numa", 64), ("cards", 256)):
        items = spec[key]
        check(type(items) is list and len(items) <= limit)
        check(all(type(i) is int and 0 <= i < 65536 for i in items) and len(set(items)) == len(items))
    check(spec["numa"] and type(spec["ports"]) is list and len(spec["ports"]) <= 256)
    logical, local, used = {}, {}, set()
    for row in spec["ports"]:
        check(type(row) is dict and set(row) == {"device", "nic", "port"})
        device, nic, port = (row[k] for k in ("device", "nic", "port"))
        check(type(device) is str and re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.-]{0,63}", device))
        check(type(nic) is int and 0 <= nic < 65536 and type(port) is int and 0 < port < 65536)
        check(logical.setdefault(nic, device) == device and local.setdefault(device, nic) == nic)
        check((nic, port) not in used)
        used.add((nic, port))


def parse_cpus(text):
    result = set()
    if not text:
        return result
    for piece in text.split(","):
        m = re.fullmatch(r"([0-9]{1,5})(?:-([0-9]{1,5}))?", piece)
        check(m is not None)
        start = int(m[1])
        end = int(m[2] or start)
        check(start <= end < 65536 and len(result) + end - start + 1 <= 4096)
        group = set(range(start, end + 1))
        check(not result.intersection(group))
        result.update(group)
    return result


def field(path):
    with path.open("rb") as src:
        data = src.read(65537)
        check(len(data) <= 65536)
        return data.decode("ascii").strip()


def optional(fn, *args):
    try:
        return fn(*args)
    except (OSError, ValueError, subprocess.SubprocessError):
        return None


def binding(path):
    text = field(path / "numa_node")
    check(re.fullmatch(r"[0-9]{1,5}", text) and int(text) < 65536)
    return int(text)


def memory(folder, numa):
    rows = re.findall(
        rf"^Node\s+{numa}\s+MemTotal:\s+([0-9]+)\s+kB\s*$", field(folder / "meminfo"), re.MULTILINE
    )
    check(len(rows) == 1 and 0 < int(rows[0]) * 1024 <= SAFE_INT)
    return int(rows[0]) * 1024


def huge(folder):
    size = 0
    for path in (folder / "hugepages").iterdir():
        m = re.fullmatch("hugepages-([1-9][0-9]*)kB", path.name)
        check(m is not None)
        # Configured persistent HugeTLB pages, not THP or free pages.
        count = field(path / "nr_hugepages")
        check(count.isdigit())
        size += int(m[1]) * int(count) * 1024
        check(size <= SAFE_INT)
    return size


def gpu_buses():
    p = subprocess.run(
        ["nvidia-smi", "--query-gpu=index,pci.bus_id", "--format=csv,noheader,nounits"],
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL,
        timeout=4,
        check=True,
    )
    check(len(p.stdout) <= 65536)
    result = {}
    for line in p.stdout.decode("ascii").splitlines():
        m = re.fullmatch(
            r"([0-9]{1,5}),\s*(?:0000)?([0-9a-fA-F]{4}:[0-9a-fA-F]{2}:[0-9a-fA-F]{2}\.[0-7])",
            line.strip(),
        )
        check(m is not None and int(m[1]) not in result and m[2].lower() not in result.values())
        result[int(m[1])] = m[2].lower()
    return result


def active(path):
    state = field(path)
    if state == "4: ACTIVE":
        return True
    if state in ("1: DOWN", "2: INIT", "3: ARMED", "5: ACTIVE_DEFER"):
        return False
    return None


def collect(spec, sysfs=Path("/sys")):
    validate(spec)
    started = now()
    check(started < spec["until_ms"])
    system = sysfs / "devices/system"
    online = optional(lambda: parse_cpus(field(system / "cpu/online")))
    nodes = []
    for n in spec["numa"]:
        folder = system / "node" / ("node" + str(n))
        allowed = optional(lambda target: parse_cpus(field(target / "cpulist")), folder)
        cores = sorted(allowed & online) if allowed is not None and online is not None else None
        nodes.append(
            {
                "numa": n,
                "total": optional(memory, folder, n),
                "huge": optional(huge, folder),
                "online": cores,
            }
        )
    devices = []
    buses = optional(gpu_buses) if spec["cards"] else None
    for card in spec["cards"]:
        where = None
        if buses and card in buses:
            where = optional(binding, sysfs / "bus/pci/devices" / buses[card])
        devices.append({"card": card, "numa": where})
    ports = []
    for row in spec["ports"]:
        base = sysfs / "class/infiniband" / row["device"]
        ports.append(
            {
                "nic": row["nic"],
                "port": row["port"],
                "numa": optional(binding, base / "device"),
                "active": optional(active, base / "ports" / str(row["port"]) / "state"),
            }
        )
    check(started <= now() < min(started + 60000, spec["until_ms"]))
    return {
        "schema": "tachy.warp.topology.v1",
        "source": "linux_topology",
        "observed_at_ms": started,
        **{k: spec[k] for k in ("cluster", "domain", "node", "generation")},
        "topology": {
            "environment": spec["environment"],
            "until_ms": spec["until_ms"],
            "nodes": nodes,
            "devices": devices,
            "ports": ports,
        },
    }


def main():
    parser = argparse.ArgumentParser(allow_abbrev=False, description=__doc__)
    parser.add_argument("--mapping", type=Path, action=Once, required=True)
    parser.add_argument("--interval", type=int, action=Once, help="repeat every 1 to 45 seconds")
    args = parser.parse_args()
    try:
        check(args.interval is None or 1 <= args.interval <= 45)
        approved = read(args.mapping)
        validate(approved)
        while True:
            result = collect(approved)
            check(approved == read(args.mapping))
            raw = json.dumps(result, separators=(",", ":"))
            check(len(raw) < 131072)
            print(raw, flush=True)
            if args.interval is None:
                return 0
            time.sleep(args.interval)
    except (OSError, ValueError, RecursionError, OverflowError):
        print("Cannot verify the approved mapping or sample window.", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
