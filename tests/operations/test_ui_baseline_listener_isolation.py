"""The UI fixture owns every listener it asks the real daemon to open."""
from pathlib import Path
import runpy
import socket
import tempfile
import tomllib
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]


class FixtureListenerIsolationTests(unittest.TestCase):
    def test_fixture_builds_a_daemon_with_cluster_activation(self):
        harness = runpy.run_path(str(ROOT / "scripts/ui-baseline"), run_name="listener_fixture_test")
        with tempfile.TemporaryDirectory() as output:
            args = harness["parse_args"](["--self-host", "--out", output])
            fixture = harness["SelfHost"](args)
            with patch.object(harness["subprocess"], "run") as build:
                self.assertEqual(fixture.server_bin(), harness["default_server_bin"]())
            build.assert_called_once_with(
                ["cargo", "build", "-p", "plurxd", "--features", "cluster"], cwd=ROOT, check=True,
            )

    def test_fixture_writes_four_distinct_private_listener_ports(self):
        harness = runpy.run_path(str(ROOT / "scripts/ui-baseline"), run_name="listener_fixture_test")
        with tempfile.TemporaryDirectory() as output, socket.socket() as occupied:
            occupied.bind(("127.0.0.1", 0))
            preferred = occupied.getsockname()[1]
            args = harness["parse_args"](["--self-host", "--out", output, "--port", str(preferred)])
            fixture = harness["SelfHost"](args)
            # Stop at the first boot: inspect exactly the config the daemon gets,
            # without invoking ffmpeg, compiling, or mutating any database.
            with patch.dict(fixture.start.__globals__, {"generate_media": lambda *_: None}), \
                    patch.object(fixture, "spend_activation_recovery_boot", side_effect=InterruptedError):
                with self.assertRaises(InterruptedError):
                    fixture.start()
            config = tomllib.loads(fixture.config.read_text())
            ports = [int(config["server"]["bind"].rsplit(":", 1)[1]),
                     int(config["cluster"]["raft_bind"].rsplit(":", 1)[1]),
                     int(config["cluster"]["api_bind"].rsplit(":", 1)[1]),
                     config["server"]["jellyfin_port"]]
            self.assertEqual(len(set(ports)), 4)
            self.assertNotIn(preferred, ports)
            self.assertTrue(all(port > 0 for port in ports))
            self.assertEqual(ports[-1], fixture.jellyfin_port)

    def test_the_kernel_cannot_lend_a_fixture_port_to_an_outgoing_connection(self):
        harness = runpy.run_path(str(ROOT / "scripts/ui-baseline"), run_name="listener_fixture_test")
        first_outgoing = 32768  # Linux; macOS starts at 49152
        default = harness["parse_args"](["--self-host"]).port
        self.assertNotIn(32514, harness["FIXTURE_PORTS"], "reader-browser's probe port")
        with socket.socket() as occupied:
            occupied.bind(("127.0.0.1", 0))
            for preferred in (0, default, occupied.getsockname()[1]):
                ports = harness["free_ports"](preferred, 4)
                self.assertEqual(len(set(ports)), 4)
                self.assertLess(max(ports), first_outgoing)

    def test_a_daemon_that_exits_at_boot_says_why_in_the_failure(self):
        harness = runpy.run_path(str(ROOT / "scripts/ui-baseline"), run_name="listener_fixture_test")
        with tempfile.TemporaryDirectory() as output:
            fixture = harness["SelfHost"](harness["parse_args"](
                ["--self-host", "--out", output, "--server-bin", "/bin/cat"]))
            fixture.root.mkdir(parents=True)
            with self.assertRaises(harness["Fail"]) as failure:
                fixture.spawn()
        self.assertRegex(str(failure.exception), r"plurxd exited \d+; the end of .*plurxd\.log:\n.*option")


if __name__ == "__main__":
    unittest.main()
