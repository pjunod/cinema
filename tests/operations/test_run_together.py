"""scripts/run-together: every command finishes and reports, in one piece each."""

from __future__ import annotations

import os
import re
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/run-together"


class RunTogether(unittest.TestCase):
    def setUp(self) -> None:
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.dir = Path(temporary.name)

    def environment(self, jobs: str | None) -> dict[str, str]:
        environment = {key: value for key, value in os.environ.items() if key != "CARGO_BUILD_JOBS"}
        if jobs is not None:
            environment["CARGO_BUILD_JOBS"] = jobs
        return environment

    def run_script(self, *arguments: str, jobs: str | None = "2") -> subprocess.CompletedProcess:
        return subprocess.run([str(SCRIPT), *arguments], cwd=self.dir, env=self.environment(jobs),
                              capture_output=True, text=True, timeout=60)

    def meet(self, mine: str, other: str) -> str:
        """Succeeds only while the other command is running too."""
        return (f"touch {mine}; i=0; while [ ! -e {other} ]; do i=$((i+1)); "
                "[ $i -lt 100 ] || exit 9; sleep 0.1; done")

    def test_they_run_at_the_same_time_and_share_the_job_budget(self) -> None:
        for jobs, share in (("2", "1"), ("5", "2"), (None, "unset")):
            with self.subTest(jobs=jobs):
                for name in ("a", "b"):
                    (self.dir / name).unlink(missing_ok=True)
                show = "; echo jobs=${CARGO_BUILD_JOBS:-unset}"
                result = self.run_script("one", self.meet("a", "b") + show, "two", self.meet("b", "a") + show, jobs=jobs)
                self.assertEqual(result.returncode, 0, result.stdout)
                self.assertEqual(result.stdout.count(f"jobs={share}\n"), 2)

    def test_a_budget_of_one_job_runs_them_in_turn(self) -> None:
        # One compiler is all the machine has memory for.
        result = self.run_script("one", "echo $CARGO_BUILD_JOBS; test ! -e b; touch a; sleep 0.3; touch done; exit 4",
                                 "two", "test -e done && touch b && echo second $CARGO_BUILD_JOBS", jobs="1")
        self.assertEqual(result.returncode, 1)
        self.assertIn("one after the other", result.stdout)
        # The second still ran, after the first had failed.
        self.assertIn("second 1\n", result.stdout)
        self.assertIn("==> two: passed", result.stdout)

    def test_either_failure_fails_and_neither_cuts_the_other_short(self) -> None:
        fails = "echo broken >&2; exit 101"
        slow = "sleep 0.6; echo finished"
        for arguments in (("bad", fails, "good", slow), ("good", slow, "bad", fails)):
            with self.subTest(first=arguments[0]):
                result = self.run_script(*arguments)
                self.assertEqual(result.returncode, 1)
                self.assertIn("broken\n", result.stdout)
                self.assertIn("finished\n", result.stdout)
                summary = result.stdout.splitlines()[-2:]
                self.assertTrue(any(line.startswith("==> bad: FAILED with status 101") for line in summary), summary)
                self.assertTrue(any(line.startswith("==> good: passed") for line in summary), summary)

    def test_their_output_is_not_mixed(self) -> None:
        lines = "for i in 1 2 3 4 5; do echo {0}$i; echo {0}$i >&2; sleep 0.05; done"
        result = self.run_script("one", lines.format("x"), "two", lines.format("y"))
        self.assertEqual(result.returncode, 0)
        written = "".join(line[0] for line in result.stdout.splitlines() if line[:1] in "xy" and line[1:].isdigit())
        self.assertIn(written, ("x" * 10 + "y" * 10, "y" * 10 + "x" * 10))

    def test_a_signal_stops_every_descendant_and_shows_what_was_written(self) -> None:
        for number in (signal.SIGINT, signal.SIGTERM):
            with self.subTest(number=number):
                for old in self.dir.iterdir():
                    old.unlink()
                # The grandchild ignores SIGTERM, as a stuck compiler might.
                line = "echo partial; (trap '' TERM INT; echo $$ > {0}.up; while :; do echo t >> {0}; sleep 0.05; done) & wait"
                process = subprocess.Popen([str(SCRIPT), "one", line.format("a"), "two", line.format("b")],
                                           cwd=self.dir, env=self.environment("2"), stdout=subprocess.PIPE, text=True)
                deadline = time.monotonic() + 20
                while not ((self.dir / "a").exists() and (self.dir / "b").exists()):
                    self.assertLess(time.monotonic(), deadline)
                    time.sleep(0.05)
                process.send_signal(number)
                output, _ = process.communicate(timeout=30)
                self.assertEqual(process.returncode, 128 + number)
                self.assertEqual(output.count("partial\n"), 2)
                self.assertIn(f"stopped by {number.name}", output)
                sizes = [(self.dir / name).stat().st_size for name in "ab"]
                time.sleep(0.3)
                self.assertEqual(sizes, [(self.dir / name).stat().st_size for name in "ab"])

    def test_it_refuses_a_name_without_a_command(self) -> None:
        self.assertEqual(self.run_script("one", "true", "two").returncode, 2)

    def patched(self, patch: str, *arguments: str, **options) -> subprocess.Popen:
        """The script in a process of its own, with `patch` run on its module `m` first."""
        code = ("import sys, types\nm = types.ModuleType('run_together')\n"
                f"exec(compile(open({str(SCRIPT)!r}).read(), 'run-together', 'exec'), m.__dict__)\n"
                f"{patch}\nsys.exit(m.main(sys.argv[1:]))")
        return subprocess.Popen([sys.executable, "-c", code, *arguments], cwd=self.dir,
                                env=self.environment("2"), text=True, **options)

    def assert_nothing_writes(self, name: str) -> None:
        size = (self.dir / name).stat().st_size
        time.sleep(0.4)
        self.assertEqual((self.dir / name).stat().st_size, size)

    TICK = "(trap '' TERM; while :; do echo t >> ticks; sleep 0.05; done) & wait"

    def test_a_command_that_cannot_start_leaves_no_orphan(self) -> None:
        patch = ("import time\nstart = m.Command.start\n"
                 "def broken(self, environment):\n"
                 "    if self.name == 'two':\n"
                 "        time.sleep(0.5)\n"
                 "        raise OSError('no more processes')\n"
                 "    start(self, environment)\n"
                 "m.Command.start = broken\nm.STOP_SECONDS = 1")
        process = self.patched(patch, "one", self.TICK, "two", "true", stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        _, errors = process.communicate(timeout=30)
        self.assertNotEqual(process.returncode, 0)
        self.assertIn("no more processes", errors)
        self.assert_nothing_writes("ticks")

    def test_a_closed_output_pipe_leaves_no_orphan(self) -> None:
        # The first report finds nobody reading, while the other still runs.
        process = self.patched("m.STOP_SECONDS = 1", "one", "sleep 0.5", "two", self.TICK,
                               stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        process.stdout.readline()
        process.stdout.close()
        self.assertNotEqual(process.wait(timeout=30), 0)
        self.assert_nothing_writes("ticks")

    def test_it_says_what_still_runs_while_it_waits(self) -> None:
        process = self.patched("m.WAITING_SECONDS = 0.3", "quick", "true", "slow", "sleep 1.2", stdout=subprocess.PIPE)
        output, _ = process.communicate(timeout=30)
        self.assertEqual(process.returncode, 0)
        self.assertRegex(output, r"(?m)^==> still running: slow \(\d+ s\)$")
        self.assertIn("WAITING_SECONDS = 60\n", SCRIPT.read_text(encoding="utf-8"))

    def test_a_budget_that_is_no_positive_number_runs_them_in_turn_with_one_job(self) -> None:
        for jobs in ("0", "-1", "", "two", "1.5", "+4", "4 "):
            with self.subTest(jobs=jobs):
                result = self.run_script("one", "echo jobs=$CARGO_BUILD_JOBS", "two", "echo jobs=$CARGO_BUILD_JOBS",
                                         jobs=jobs)
                self.assertEqual(result.returncode, 0)
                self.assertIn("one after the other", result.stdout)
                self.assertEqual(result.stdout.count("jobs=1\n"), 2)

    def test_the_fast_gate_is_exactly_these_commands(self) -> None:
        # Exact, so neither an excuse (`|| :`, `; true`, a leading `-`) nor a
        # command only named in an echo can pass for the check.
        makefile = (ROOT / "Makefile").read_text(encoding="utf-8")
        rules = re.findall(r"(?m)^fast-rust-gate:.*\n(?:\t.*\n)*", makefile)
        self.assertEqual(len(rules), 1)
        header, *recipe = rules[0].replace("\\\n", "").splitlines()
        self.assertEqual(header.split("#")[0].split(),
                         ["fast-rust-gate:", "fmt-check", "spike-lock-check", "standalone-graph-check"])
        self.assertEqual([" ".join(line.split()) for line in recipe], [
            'scripts/run-together "standalone Clippy" "$(CARGO) clippy --locked -p plurxd --all-targets -- -D warnings" '
            '"macOS type-check" "CARGO=\'$(CARGO)\' scripts/check-macos-cross"',
            "$(CARGO) clippy --workspace --locked --all-targets --features plurxd/cluster-integration-tests -- -D warnings",
            "$(MAKE) hiqlite-vendor-clippy",
        ])
        # Nor may make be told to ignore errors.
        self.assertNotRegex(makefile, r"(?m)^\.IGNORE\b|^\s*MAKEFLAGS\b")


if __name__ == "__main__":
    unittest.main()
