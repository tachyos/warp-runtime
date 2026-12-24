"""No sockets, drivers, or engines. Run only a private foreground helper."""

import json
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent))
import node_agent as agent


class LocalAgent(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.home = Path(scratch.name)
        self.spec = self.home / "approval"
        self.marker = self.home / "agent.gpu-02.json"
        self.row = {
            "instance": "flash-b",
            "cards": [0, 1],
            "epoch": 9,
            "pid": None,
            "boot": None,
            "start_ticks": None,
        }
        self.plan = {
            "schema": "tachy.warp.local.v1",
            "cluster": "test",
            "domain": "pool",
            "node": "gpu-02",
            "generation": 2,
            "environment": 3,
            "until_ms": agent.now() + 45000,
            "processes": [self.row],
        }
        self.cli = [
            sys.executable,
            "-IB",
            agent.__file__,
            "--spec",
            str(self.spec),
            "--state-dir",
            str(self.home),
            "--interval",
            "1",
        ]
        self.program = ["--", sys.executable, "-IB", "-c"]

    def save(self):
        self.spec.write_text(json.dumps(self.plan))
        self.spec.chmod(0o600)

    def invoke(self, *args):
        self.save()
        return subprocess.run([*self.cli, *args], check=False, timeout=8, capture_output=True)

    def test_no_spawn_from_payload_and_read_only_clock(self):
        self.assertEqual(self.invoke("--once").returncode, 2)
        self.assertEqual(self.invoke("--", "relative").returncode, 2)
        self.assertFalse(self.marker.exists())
        self.row.update(instance=None, cards=[], pid=21345, start_ticks=5, boot="wrong")
        result = self.invoke("--once")
        self.assertEqual(result.returncode, 1)
        self.assertNotIn(b"wrong", result.stdout)
        self.assertEqual(json.loads(result.stdout)["heartbeat"]["processes"][0]["state"], "lost")
        self.assertEqual(self.invoke("--once").returncode, 2)
        self.assertEqual(self.invoke(*self.program, "pass").returncode, 2)

    def test_program_failure_requires_explicit_cleanup(self):
        result = self.invoke(*self.program, "raise SystemExit(9)")
        self.assertEqual(result.returncode, 1, result.stderr)
        data = self.marker.read_bytes()
        for k in (b"pid", b"boot", b"start_ticks", b"program", b"approval"):
            self.assertNotIn(k, data)
        self.assertEqual(json.loads(data)["heartbeat"]["processes"][0]["state"], "failed")
        self.plan["environment"] += 1
        self.assertEqual(self.invoke(*self.program, "pass").returncode, 2)
        self.assertEqual(
            self.invoke("--ack-released-environment", "3", *self.program, "pass").returncode, 0
        )
        self.assertEqual(agent.read(self.marker)["heartbeat"]["processes"][0]["state"], "stopped")

    def test_owner_is_exclusive_and_exit_is_observed(self):
        self.save()
        with subprocess.Popen(
            [*self.cli, *self.program, "import time; time.sleep(30)"],
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        ) as child:
            try:
                stop = time.monotonic() + 4
                while time.monotonic() < stop:
                    if self.marker.exists() and agent.read(self.marker)["heartbeat"]["sequence"] >= 2:
                        break
                    time.sleep(0.01)
                self.assertEqual(
                    agent.read(self.marker)["heartbeat"]["processes"][0]["state"], "running"
                )
                self.assertEqual(self.invoke(*self.program, "pass").returncode, 2)
            finally:
                child.terminate()
                _, err = child.communicate(timeout=8)
        self.assertEqual(child.returncode, 0, err)
        self.assertEqual(agent.read(self.marker)["heartbeat"]["processes"][0]["state"], "stopped")
        self.assertTrue(agent.read(self.home / "enrollment.json")["held"])

    def test_proc_identity_and_zombie(self):
        p = self.home / "100"
        p.mkdir()
        (p / "stat").write_text("100 (long ) name) S " + "0 " * 18 + "881 0 0")
        self.assertEqual(agent.process_clock(100, self.home), 881)
        (p / "stat").write_text("100 (long ) name) Z " + "0 " * 18 + "881 0 0")
        self.assertIsNone(agent.process_clock(100, self.home))
        self.row.update(pid=100, boot="match", start_ticks=881)
        with (
            patch.object(agent.Path, "read_text", return_value="match\n"),
            patch.object(agent, "process_clock", return_value=882),
        ):
            self.assertFalse(agent.adopted(self.row))

    def test_stalled_owner_cannot_renew_a_lost_enrollment(self):
        current = agent.now()
        # First pulse precedes spawn. Then a full heartbeat TTL elapses.
        clock = iter([current, current, current, current, current, current + 3000])
        with patch.object(agent, "now", side_effect=clock), self.assertRaises(ValueError):
            agent.run(
                self.plan,
                self.home,
                1,
                [sys.executable, "-IB", "-c", "import time;time.sleep(10)"],
                False,
                lambda: False,
            )
        last = agent.read(self.marker)["heartbeat"]
        self.assertEqual((last["sequence"], last["expires_ms"]), (1, current + 3000))
        self.assertTrue(agent.read(self.home / "enrollment.json")["held"])

    def test_malformed_input_never_changes_marker(self):
        self.plan.update(until_ms=1)
        self.assertEqual(self.invoke(*self.program, "pass").returncode, 2)
        self.plan.update(until_ms=agent.now() + 5000)
        self.plan["processes"].append(dict(self.row, instance="other", cards=[1]))
        self.assertEqual(self.invoke(*self.program, "pass").returncode, 2)
        self.assertFalse(self.marker.exists())


if __name__ == "__main__":
    unittest.main()
