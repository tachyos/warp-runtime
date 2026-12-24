"""Synthetic sysfs. No access to a real driver."""

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import observe_topology as probe


class Placement(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.spec = {
            "schema": "tachy.warp.placement.v1",
            "cluster": "demo-test",
            "node": "gpu-01",
            "domain": "shared",
            "generation": 7,
            "environment": 2,
            "until_ms": probe.now() + 45000,
            "cards": [0, 1],
            "ports": [{"nic": 0, "port": 1, "device": "mlx_local"}],
            "numa": [0, 1],
        }
        self.mock = patch.object(
            probe.subprocess,
            "run",
            return_value=subprocess.CompletedProcess([], 0, b"0, 00000000:aa:00.0\n1, 0000:BB:00.1\n"),
        )
        self.driver = self.mock.start()
        self.addCleanup(self.mock.stop)
        self.write("devices/system/cpu/online", "0-6,8,10-12")
        node = "devices/system/node/node0/"
        self.write(node + "meminfo", "Node 0 MemTotal:  100000 kB\nNode 0 MemFree: 80 kB")
        self.write(node + "hugepages/hugepages-2048kB/nr_hugepages", "4")
        self.write(node + "cpulist", "0-3,7-11")
        self.write("class/infiniband/mlx_local/device/numa_node", "1")
        self.write("class/infiniband/mlx_local/ports/1/state", "4: ACTIVE")
        self.write("bus/pci/devices/0000:aa:00.0/numa_node", "0")
        self.write("bus/pci/devices/0000:bb:00.1/numa_node", "-1")

    def write(self, name, content):
        path = self.root / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(content + "\n")

    def test_collect_and_redact(self):
        result = probe.collect(self.spec, self.root)
        raw = json.dumps(result)
        for forbidden in ("mlx_local", "aa:00", "/sys", "0000:bb"):
            self.assertNotIn(forbidden, raw)
        got = result["topology"]
        self.assertEqual(
            got["nodes"][0],
            {"numa": 0, "total": 102400000, "huge": 8388608, "online": [0, 1, 2, 3, 8, 10, 11]},
        )
        self.assertIsNone(got["nodes"][1]["total"])
        self.assertEqual(got["devices"], [{"card": 0, "numa": 0}, {"card": 1, "numa": None}])
        self.assertEqual(got["ports"], [{"nic": 0, "port": 1, "numa": 1, "active": True}])
        self.assertEqual(self.driver.call_count, 1)

    def test_no_implicit_numa_or_port_health(self):
        self.driver.side_effect = OSError("not installed")
        self.write("class/infiniband/mlx_local/ports/1/state", "1: DOWN")
        result = probe.collect(self.spec, self.root)["topology"]
        self.assertIs(result["ports"][0]["active"], False)
        self.assertIsNone(result["devices"][0]["numa"])
        self.write("class/infiniband/mlx_local/ports/1/state", "not available")
        self.assertIsNone(probe.collect(self.spec, self.root)["topology"]["ports"][0]["active"])

    def test_duplicate_ambiguous_and_expired_placements(self):
        for value in ("23-10", "0-4096", "2-8,4", "99,90000", "1;2"):
            with self.assertRaises(ValueError):
                probe.parse_cpus(value)
        port = self.spec["ports"][0]
        for partial in [
            {"until_ms": 1},
            {"numa": [0, 0]},
            {"cards": [True]},
            {"ports": [dict(port, device="../unknown")]},
            {"ports": [port, dict(port, nic=5)]},
            {"ports": [port, dict(port, device="other", port=2)]},
        ]:
            with self.assertRaises(ValueError):
                probe.collect({**self.spec, **partial}, self.root)
        self.driver.assert_not_called()


if __name__ == "__main__":
    unittest.main()
