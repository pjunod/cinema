"""A CI browser does not see interfaces that other jobs add to its host.

Chromium aborts every open request with net::ERR_NETWORK_CHANGED when the host
gains or loses an interface address, and heavy jobs share the runner's network
namespace with every container Docker starts there.
"""
from pathlib import Path
import runpy
import subprocess
import sys
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[2]
WRAPPER = ROOT / "scripts/playwright-node"

PROBE = """
import errno, runpy, socket, subprocess, sys
assert runpy.run_path(sys.argv[1])["deny_netlink"]()
CHILD = '''
import errno, socket
try:
    socket.socket(socket.AF_NETLINK, socket.SOCK_RAW, 0)
except OSError as error:
    assert error.errno == errno.EAFNOSUPPORT, error
else:
    raise SystemExit("netlink is still open")
with socket.create_server(("127.0.0.1", 0)) as server:
    socket.create_connection(server.getsockname()).close()
closed = socket.socket()
closed.bind(("127.0.0.1", 0))
try:
    socket.create_connection(closed.getsockname())
except ConnectionRefusedError:
    pass
else:
    raise SystemExit("a refused connection must still be reported")
'''
exec(CHILD)
subprocess.run([sys.executable, "-c", CHILD], check=True)
"""


class BrowserNetworkIsolationTests(unittest.TestCase):
    @unittest.skipUnless(sys.platform == "linux", "Chromium watches netlink only on Linux")
    def test_only_netlink_is_denied_and_children_inherit_it(self):
        result = subprocess.run([sys.executable, "-c", PROBE, str(WRAPPER)],
                                capture_output=True, text=True, timeout=30)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_other_systems_run_the_browser_unchanged(self):
        wrapper = runpy.run_path(str(WRAPPER), run_name="wrapper_test")
        with patch.object(sys, "platform", "darwin"):
            self.assertFalse(wrapper["deny_netlink"]())

    def test_python_checks_deny_netlink_after_the_server_and_before_chromium(self):
        # plurxd lists the host's interfaces itself, so it must start first.
        baseline = (ROOT / "scripts/ui-baseline").read_text()
        main = baseline[baseline.index("def main(argv):"):]
        self.assertLess(main.index("host.start()"), main.index("run_capture("))
        self.assertEqual(baseline.count('PLAYWRIGHT_NODE["deny_netlink"]()'), 1)
        capture = baseline[baseline.index("def run_capture("):]
        self.assertLess(capture.index('PLAYWRIGHT_NODE["deny_netlink"]()'),
                        capture.index("with sync_playwright()"))

        live = (ROOT / "scripts/live-tv-browser").read_text()
        order = [live.index(step) for step in (
            "host.start()", 'HARNESS["PLAYWRIGHT_NODE"]["deny_netlink"]()', "with sync_playwright()")]
        self.assertEqual(order, sorted(order))

    def test_provisioned_node_browser_tests_run_through_the_wrapper(self):
        action = (ROOT / ".github/actions/playwright/action.yml").read_text()
        self.assertIn('echo "PLAYWRIGHT_NODE=$GITHUB_WORKSPACE/scripts/playwright-node" >> "$GITHUB_ENV"', action)
        self.assertTrue(WRAPPER.stat().st_mode & 0o111)
        # Every make target that runs Playwright's Node lets the job choose it.
        makefile = (ROOT / "Makefile").read_text()
        defaults = [line for line in makefile.splitlines() if '"driver/node")' in line]
        self.assertTrue(defaults)
        for line in defaults:
            self.assertRegex(line, r"PLAYWRIGHT_NODE:-|^\t\t\tpw_node=")


if __name__ == "__main__":
    unittest.main()
