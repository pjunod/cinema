"""A CI browser does not see interfaces that other jobs add to its host.

Chromium aborts every open request with net::ERR_NETWORK_CHANGED when the host
gains or loses an interface address, and heavy jobs share the runner's network
namespace with every container Docker starts there.
"""
import errno
import json
import os
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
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

# Stands in for a program the playback lab starts: records whether it can open
# a netlink socket, then stays up like a browser or a server until the lab exits.
RECORDER = """#!{python}
import json, os, socket, sys, time
parent = os.getppid()
try:
    socket.socket(socket.AF_NETLINK, socket.SOCK_RAW, 0)
    netlink = "open"
except AttributeError:
    netlink = "absent"
except OSError as error:
    netlink = error.errno
report = sys.argv[0] + ".json"
with open(report + ".part", "w") as out:
    json.dump(dict(pid=os.getpid(), arguments=sys.argv[1:], netlink=netlink), out)
os.rename(report + ".part", report)
while os.getppid() == parent:
    time.sleep(0.05)
"""

# Starts the lab's own server and Chromium drivers on two recorders. Neither
# recorder answers, so both starts are abandoned once the reports exist.
LAB = """
const fs = require("node:fs");
const [labPath, server, browser, runtime] = process.argv.slice(1);
const lab = require(labPath);
const report = (program) => JSON.parse(fs.readFileSync(program + ".json", "utf8"));
const written = async (program) => {
  while (!fs.existsSync(program + ".json")) await new Promise((done) => setTimeout(done, 20));
  return report(program);
};
(async () => {
  const driver = new lab.CdpDriver({ chrome: browser }, "http://127.0.0.1:9/", runtime, "chrome");
  const chromium = await Promise.race([driver.start(), written(browser)]);
  const plurxd = await Promise.race([lab.startServer({ server }, runtime), written(server)]);
  const spawned = driver.child.pid;
  process.stdout.write(JSON.stringify({ chromium, plurxd, spawned }), () => process.exit(0));
})();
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

    def test_playback_lab_denies_netlink_to_chromium_and_not_to_the_server(self):
        with tempfile.TemporaryDirectory() as raw:
            programs = [Path(raw) / name for name in ("plurxd", "chromium")]
            for program in programs:
                program.write_text(RECORDER.replace("{python}", sys.executable))
                program.chmod(0o755)
            result = subprocess.run(
                ["node", "-e", LAB, str(ROOT / "scripts/playback-lab"), *map(str, programs), raw],
                capture_output=True, text=True, timeout=30, env={**os.environ, "TMPDIR": raw})
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        seen = json.loads(result.stdout)
        linux = sys.platform == "linux"
        self.assertEqual(seen["chromium"]["netlink"], errno.EAFNOSUPPORT if linux else "absent")
        self.assertEqual(seen["plurxd"]["netlink"], "open" if linux else "absent")
        # Chromium is still the lab's own child, so its signals and exit reach it.
        self.assertEqual(seen["chromium"]["pid"], seen["spawned"])
        self.assertIn("--no-sandbox", seen["chromium"]["arguments"])
        self.assertEqual(seen["chromium"]["arguments"][-1], "http://127.0.0.1:9/")

    def test_a_browser_that_cannot_start_is_named(self):
        result = subprocess.run([sys.executable, str(WRAPPER), "--exec", "/nonexistent/chromium"],
                                capture_output=True, text=True, timeout=30)
        self.assertEqual(result.returncode, 1)
        self.assertIn("cannot run /nonexistent/chromium: No such file", result.stderr)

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
