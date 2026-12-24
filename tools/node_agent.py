"""Local Warp supervisor. Only a program explicitly named on the local command line can be started."""

from __future__ import annotations

import argparse
import fcntl
import json
import os
import signal
import stat
import subprocess
import sys
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from observe_host import SAFE_INT, Once, check, public_id, publish


def _unique(pairs):
    result = dict(pairs)
    check(len(result) == len(pairs))
    return result


def read(path):
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as stream:
        info = os.fstat(fd)
        check(stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and 0 < info.st_size <= 65536)
        check(info.st_uid == os.geteuid() and not info.st_mode & 0o077)
        raw = stream.read(65537)
        check(len(raw) == info.st_size)
    return json.loads(raw.decode("utf-8"), object_pairs_hook=_unique)


def positive(n):
    return type(n) is int and 0 < n <= SAFE_INT


def process_clock(pid, proc=Path("/proc")):
    """Never identify an existing process by PID alone. /proc/PID/stat field 22."""
    raw = (proc / str(pid) / "stat").read_bytes()
    fields = raw.rsplit(b") ", 1)[1].split()
    check(raw.startswith(f"{pid} (".encode()) and len(fields) >= 20)
    if fields[0] in (b"Z", b"X", b"x"):
        return None
    return int(fields[19])


def adopted(row):
    try:
        # The boot ID and PID start tick never leave the owner host.
        return (
            Path("/proc/sys/kernel/random/boot_id").read_text().strip() == row["boot"]
            and process_clock(row["pid"]) == row["start_ticks"]
        )
    except (OSError, ValueError, IndexError):
        return False


def validate(spec, program):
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
            "processes",
        }
    )
    check(spec["schema"] == "tachy.warp.local.v1")
    check(all(isinstance(spec[k], str) and public_id(spec[k]) for k in ("cluster", "domain", "node")))
    check(all(positive(spec[k]) for k in ("generation", "environment", "until_ms")))
    check(type(spec["processes"]) is list and len(spec["processes"]) <= 257)
    names, used, owned, adopted_pids = set(), set(), [], set()
    for i, row in enumerate(spec["processes"]):
        check(
            type(row) is dict
            and set(row) == {"instance", "cards", "epoch", "pid", "start_ticks", "boot"}
        )
        check(positive(row["epoch"]))
        name = row["instance"]
        check(name is None or (type(name) is str and public_id(name)))
        check((name or "").lower() not in names)
        names.add((name or "").lower())
        check(type(row["cards"]) is list and bool(row["cards"]) == (name is not None))
        for card in row["cards"]:
            check(type(card) is int and 0 <= card < 256 and card not in used)
            used.add(card)
        if row["pid"] is None:
            check(name is not None and row["start_ticks"] is None and row["boot"] is None)
            owned.append(i)
        else:
            check(positive(row["pid"]) and row["pid"] <= 2**31 - 1 and positive(row["start_ticks"]))
            check(row["pid"] not in adopted_pids)
            adopted_pids.add(row["pid"])
            check(type(row["boot"]) is str and 0 < len(row["boot"]) <= 64)
    check(len(owned) == int(bool(program)))
    if program:
        check(Path(program[0]).is_absolute())
    return owned[0] if owned else None


def now():
    return time.time_ns() // 1_000_000


def shutdown(child):
    if child is None or child.poll() is not None:
        return
    child.terminate()
    try:
        child.wait(timeout=5)
    except subprocess.TimeoutExpired:
        child.kill()
        child.wait(timeout=5)


def run(spec, home, seconds, program, once, interrupted, acknowledge=None):
    owned = validate(spec, program)
    check(type(seconds) is int and 1 <= seconds <= 15 and not (once and program))
    key = {k: spec[k] for k in ("cluster", "domain", "node")}
    path = home / "enrollment.json"
    try:
        previous = read(path)
    except FileNotFoundError:
        previous = None
    if previous is not None:
        check(all(previous[k] == v for k, v in key.items()))
        check(
            previous["environment"] < spec["environment"]
            and previous["generation"] <= spec["generation"]
        )
        # A lost supervisor is not proof its processes or GPU readers stopped.
        if previous["held"]:
            check(acknowledge == previous["environment"])
    check(now() < spec["until_ms"])
    state = dict(key, generation=spec["generation"], environment=spec["environment"], held=True)
    publish(state, path)
    rows = [
        {"instance": p["instance"], "cards": p["cards"], "epoch": p["epoch"], "state": "starting"}
        for p in spec["processes"]
    ]
    marker = home / ("agent." + key["node"] + ".json")
    sequence, last = 0, 0
    preceding_deadline = None
    child = None

    def emit():
        nonlocal sequence, last, preceding_deadline
        stamp = now()
        if stamp <= last:
            time.sleep(0.002)
            stamp = now()
        check(stamp > last)
        # A stalled writer or a suspended machine cannot silently revive
        # the old enrollment. The owner must reconcile and enroll again.
        elapsed = time.monotonic()
        if preceding_deadline is not None and stamp < spec["until_ms"]:
            check(stamp < last + seconds * 3000 and elapsed < preceding_deadline)
        preceding_deadline = elapsed + seconds * 3
        last = stamp
        sequence += 1
        # Terminal reports after expiry cannot extend a lease.
        expires = min(stamp + seconds * 3000, spec["until_ms"])
        if expires <= stamp:
            return
        pulse = {
            "environment": spec["environment"],
            "sequence": sequence,
            "expires_ms": expires,
            "processes": rows,
        }
        result = dict(
            key,
            schema="tachy.warp.agent.v1",
            generation=spec["generation"],
            source="node_agent",
            observed_at_ms=stamp,
            heartbeat=pulse,
        )
        publish(result, marker)
        if not program:
            print(json.dumps(result, separators=(",", ":")), flush=True)

    stop_at = time.monotonic() + max(0, spec["until_ms"] - now()) / 1000
    try:
        if program:
            emit()
            check(not interrupted() and now() < spec["until_ms"] and time.monotonic() < stop_at)
            try:
                child = subprocess.Popen(
                    program,
                    shell=False,
                    close_fds=True,
                    start_new_session=True,
                    stdin=subprocess.DEVNULL,
                    stdout=sys.stderr,
                )
            except OSError:
                rows[owned]["state"] = "failed"
                emit()
                raise
        while not interrupted() and now() < spec["until_ms"] and time.monotonic() < stop_at:
            for i, row in enumerate(rows):
                if i == owned:
                    code = child.poll()
                    row["state"] = (
                        "running" if code is None else ("stopped" if code == 0 else "failed")
                    )
                elif row["state"] != "lost":
                    row["state"] = "running" if adopted(spec["processes"][i]) else "lost"
            emit()
            if once or (child and child.returncode is not None):
                break
            wake = min(stop_at, time.monotonic() + seconds)
            while not interrupted() and time.monotonic() < wake:
                time.sleep(min(0.1, max(0, wake - time.monotonic())))
        if child is not None and child.poll() is None:
            rows[owned]["state"] = "draining"
            emit()
            shutdown(child)
            rows[owned]["state"] = "stopped"
            emit()
        # Never send a signal to an adopted PID.
        # A child exit says nothing about device cleanup. Require explicit
        # external reconciliation on the next managed enrollment.
        if not program:
            publish(dict(state, held=False), path)
        return int(any(r["state"] in ("lost", "failed") for r in rows))
    finally:
        shutdown(child)


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--spec", action=Once, required=True, type=Path)
    parser.add_argument("--state-dir", action=Once, required=True, type=Path)
    parser.add_argument("--interval", action=Once, type=int)
    parser.add_argument("--ack-released-environment", action=Once, type=int)
    parser.add_argument("--once", action="store_true")
    parser.add_argument("program", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    stopped = False

    def stop(*_):
        nonlocal stopped
        stopped = True

    signal.signal(signal.SIGINT, stop)
    signal.signal(signal.SIGTERM, stop)
    try:
        fd = os.open(args.state_dir, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
            info = os.fstat(fd)
            check(info.st_uid == os.geteuid() and not info.st_mode & 0o077)
            check(not args.program or args.program[0] == "--" and len(args.program) > 1)
            spec = read(args.spec)
            validate(spec, args.program[1:])
            check(
                args.spec.resolve()
                not in (
                    args.state_dir.resolve() / "enrollment.json",
                    args.state_dir.resolve() / ("agent." + spec["node"] + ".json"),
                )
            )
            return run(
                spec,
                args.state_dir,
                5 if args.interval is None else args.interval,
                args.program[1:],
                args.once,
                lambda: stopped,
                args.ack_released_environment,
            )
        finally:
            os.close(fd)
    except (
        ValueError,
        TypeError,
        KeyError,
        IndexError,
        RecursionError,
        OSError,
        subprocess.SubprocessError,
    ):
        print(
            "NodeAgent refused enrollment or lost its local supervisor. Verify epochs and cleanup.",
            file=sys.stderr,
        )
        return 2


if __name__ == "__main__":
    raise SystemExit(main())
