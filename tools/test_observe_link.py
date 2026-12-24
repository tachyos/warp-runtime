"""Synthetic sysfs fixture. The tests never query a real device."""
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import observe_link as link

IDENTITY = dict(cluster="c", domain="d", generation=1, node="a", role="nodev")


class LinkTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.nic = self.root / "private-device"
        (self.nic / "statistics").mkdir(parents=True)
        for field, value in (("ifindex", "8"), ("operstate", "up"), ("speed", "25000")):
            (self.nic / field).write_text(value + "\n")
        for field in link.COUNTERS:
            (self.nic / "statistics" / field).write_text(str(2**54) + "\n")
        self.first = link.read(self.nic.name, self.root)

    def test_counters_are_deltas_and_private_labels_stay_local(self):
        (self.nic / "statistics/rx_bytes").write_text(str(2**54 + 250_000_000))
        result = link.window(IDENTITY, self.first, link.read(self.nic.name, self.root), 1000, 3000)
        self.assertEqual(result["rx_bytes"] * 8 / (result["end_ms"] - result["start_ms"]), 1_000_000)
        self.assertEqual((result["tx_bytes"], result["speed_mbps"], result["up"]), (0, 25000, True))
        self.assertNotIn("private", json.dumps(result))
        self.assertNotIn("ifindex", result)

    def test_missing_speed_is_unknown(self):
        (self.nic / "speed").unlink()
        r = link.read(self.nic.name, self.root)
        self.assertIsNone(link.window(IDENTITY, r, r, 1000, 3000)["speed_mbps"])

    def test_identity_clock_status_and_counter_consistency(self):
        for before, after in ((2, 100), (1, 90001), (2000, 1000)):
            with self.assertRaises(ValueError):
                link.window(IDENTITY, self.first, self.first, before, after)
        for key, value in (("ifindex", 9), ("up", False), ("rx_dropped", 1),
                           ("speed_mbps", 10), ("tx_errors", 0)):
            with self.assertRaises(ValueError):
                link.window(IDENTITY, self.first, dict(self.first, **{key: value}), 1000, 3000)
        for name in ("../eth0", "..", "", "x/y", "x;pwd", " "):
            with self.assertRaises(ValueError):
                link.read(name, self.root)

    def test_watch_drops_invalid_pair_then_recovers(self):
        times = [1, 3, 5, 7, 9]
        sample = [self.first, self.first, OSError("private"), self.first, self.first]
        with patch.object(link, "read", side_effect=sample), patch("time.sleep"), \
                patch("time.monotonic_ns", side_effect=[n*10**9 for n in times]), \
                patch("time.time_ns", side_effect=[n*10**9 for n in times]):
            rows = link.collect(IDENTITY, "private", 2)
            a, b, c = next(rows), next(rows), next(rows)
            self.assertEqual(a["end_ms"], 3000)
            self.assertEqual(b["observed_at_ms"], 5000)
            self.assertEqual(b["error"], "unavailable")
            self.assertNotIn("private", str(b))
            self.assertEqual((c["start_ms"], c["end_ms"]), (7000, 9000))


if __name__ == "__main__":
    unittest.main()
