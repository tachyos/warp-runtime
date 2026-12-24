#!/usr/bin/env python3
"""Synthetic host files only. No driver, GPU, backend or network required."""
import contextlib
import io
import json
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import observe_host as probe

GPU = "1, Cards Z, 81200, 0, [N/A], N/A\n0, Cards Z, 81200, 3200, 100, 42\n"
RAM = "MemFree: 20 kB\nMemTotal:        2048 kB\nMemAvailable:   1024 kB\n"
IDENTITY = dict(cluster="test", domain="private", node="g0", role="nodev", generation=1)
ARGS = "--cluster test --domain private --node g0 --role nodev --generation 1".split()
PART = """  shard0 puts=2 put_bytes=900 gets=5 get_bytes=700 hits=3 misses=2 crc_misses=0 gc_n=0 trim_bytes=0 admit_rejects=0 err_rnr=0 err_transport=0 err_crc=0 bail_n=0
    l34: xdom_reads=0 port=0
    pool: hits=2 misses=1 evicts=1 promotes=1 dropB=0 in_use=3
    poolv9: cap=10 cls=0/0/0/0 nblk=0,0,0,0,0,0,0,0
"""
V14 = ("STATS: ndev=0 trim_segs=0 idx_count=42\nOPS: shards=2 psw=141\n" + PART
       + "    iofail: sub=0 cpl=0\n" + PART.replace("shard0", "shard1")
       + "SUM: puts=4 gets=10 hits=6 misses=4 pool_hit=4 pool_admit_n=0 pool_drain_bytes=0 pool_push_n=0\n")


class ReadOnly(unittest.TestCase):
    def test_card_order_and_optional_gauges(self):
        a, b = probe.parse_gpus(GPU)
        self.assertEqual((a["index"], a["utilization_pct"], b["used_mib"]), (0, 100, 0))
        self.assertIsNone(b["temperature_c"])
        self.assertIsNone(b["utilization_pct"])

    def test_bad_card_files(self):
        for value in ("", GPU * 2, "N/A", GPU.replace("3200", "91200"),
                      GPU.replace("100,", "101,"), GPU.replace("42", "-1"),
                      GPU.replace("Cards", "any,thing"), GPU.replace("Cards", "<gpu>"),
                      GPU.replace("1,", "256,")):
            with self.subTest(value=value), self.assertRaises(ValueError):
                probe.parse_gpus(value)

    def test_dram_is_not_device_memory(self):
        self.assertEqual(probe.parse_ram(RAM), {"total_bytes": 2097152, "available_bytes": 1048576})
        for raw in (RAM * 2, RAM.replace("Available", "Used"), RAM.replace("2048", "128"), ""):
            with self.assertRaises(ValueError):
                probe.parse_ram(raw)

    def test_driver_arguments(self):
        with patch.object(Path, "read_text", return_value=RAM), \
             patch.object(subprocess, "run", return_value=subprocess.CompletedProcess([], 0, GPU.encode())) as call:
            result = probe.host(IDENTITY)
            self.assertEqual(len(result["gpus"]), 2)
            self.assertEqual(call.call_args.args[0], ["nvidia-smi", "--query-gpu=" + probe.QUERY,
                                                      "--format=csv,noheader,nounits"])
            self.assertNotIn("shell", call.call_args.kwargs)
            result = probe.host(dict(IDENTITY, role="kvbox"))
            self.assertIsNone(result["gpus"])
            self.assertIsNone(result["gpu_error"])
            call.assert_called_once()

    def test_no_stderr_or_unobserved_devices(self):
        with patch.object(subprocess, "run", side_effect=FileNotFoundError("secret")), \
             patch.object(Path, "read_text", side_effect=OSError("secret")):
            result = probe.host(IDENTITY)
            self.assertIsNone(result["gpus"])
            self.assertIsNone(result["ram"])
            self.assertEqual(result["gpu_error"], "unavailable")
            self.assertNotIn("secret", json.dumps(result))

    def test_both_stats_versions(self):
        r = probe.parse_stats("private-path\n" + V14)
        self.assertEqual((r["ndev"], r["pool_slots"], r["pool_used"], r["evictions"]), (0,20,6,2))
        self.assertFalse(r["io_failures"])
        self.assertEqual(r["pool_hit"], 4)
        self.assertTrue(probe.parse_stats(V14.replace("sub=0", "sub=18446744073709551615"))["io_failures"])
        old = V14.replace("141", "137").replace("    iofail: sub=0 cpl=0\n", "")
        self.assertIsNone(probe.parse_stats(old)["io_failures"])
        self.assertEqual(probe.parse_stats(old.replace("ndev=0", "ndev=2"))["ndev"], 2)

    def test_stats_reject_ambiguous_layouts(self):
        for before, after in (("shard1","shard0"), ("shards=2","shards=1"), ("psw=141","psw=140"),
                              ("ndev=0","ndev=65"), ("pool_hit=4","pool_hit=5"), ("cap=10","cap=2"),
                              ("in_use=3","in_use=abc"), ("sub=0","sub=18446744073709551616"),
                              ("iofail:", "unreported:"), ("hits=6", "hits=5"), ("gets=10","gets=0"),
                              ("SUM:", "no checksum"), ("    pool:", ""), ("poolv9", "poolv8")):
            with self.subTest(before=before), self.assertRaises(ValueError):
                probe.parse_stats(V14.replace(before, after))
        for bad in (V14 + V14, V14 * 1100, ""):
            with self.assertRaises(ValueError):
                probe.parse_stats(bad)

    def test_projection_file(self):
        with tempfile.TemporaryDirectory() as tmp:
            source = Path(tmp) / "local"
            dest = Path(tmp) / "pool.g0.json"
            source.write_text(V14+"private\n")
            probe.main(ARGS + ["--stats", str(source), "--observed-at-ms", "123", "--output",str(dest)])
            self.assertEqual(stat.S_IMODE(dest.stat().st_mode),0o600)
            self.assertNotIn("private\n", dest.read_text())
            record = json.loads(dest.read_text())
            self.assertEqual(record["observed_at_ms"],123)
            self.assertEqual(record["schema"],"tachy.warp.pool.v1")
            self.assertEqual(record["stats"],probe.parse_stats(V14))
            link = Path(tmp) / "link"
            link.symlink_to(source)
            for bad in (link, source.parent):
                with self.assertRaises((OSError,ValueError)):
                    probe.pool(IDENTITY,bad,123)
            with self.assertRaises(SystemExit):
                probe.main(ARGS+["--stats",str(source),"--observed-at-ms","123","--output",str(source)])
            self.assertEqual(source.read_text(),V14+"private\n")
            self.assertEqual(sorted(os.listdir(tmp)),["link","local","pool.g0.json"])

    def test_invalid_modes_and_duplicates(self):
        with contextlib.redirect_stderr(io.StringIO()), patch.object(subprocess,"run") as run:
            for opts in ("--host --stats file", "--stats file", "--stats f --observed-at-ms 0",
                         "--host --generation 2", "--host --node g1", "--host --watch 2",
                         "--host --observed-at-ms 1","--host --watch 0", "--host --output a --output b"):
                with self.subTest(opts=opts), self.assertRaises(SystemExit):
                    probe.main(ARGS + opts.split())
            with self.assertRaises(SystemExit):
                probe.main("--cluster 192.0.2.1 --domain d --node n --role nodev --generation 1 --host".split())
            run.assert_not_called()


if __name__ == "__main__":
    unittest.main()
