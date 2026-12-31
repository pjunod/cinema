"""scripts/run-together: every command finishes and reports, in one piece each."""

from __future__ import annotations

import os
import signal
import subprocess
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

    def test_the_fast_gate_pairs_the_two_single_threaded_builds(self) -> None:
        recipe = (ROOT / "Makefile").read_text(encoding="utf-8").split("\nfast-rust-gate:", 1)[1].split("\n\n", 1)[0]
        pair, rest = recipe.split("scripts/run-together", 1)[1].split("scripts/check-macos-cross\"\n", 1)
        self.assertIn("clippy --locked -p plurxd --all-targets -- -D warnings", pair)
        # A failed pair ends the recipe, so nothing may excuse it.
        self.assertNotIn("-scripts/run-together", recipe)
        self.assertNotIn("|| true", recipe)
        # The workspace pass has the machine, and all its jobs, to itself.
        self.assertIn("clippy --workspace", rest)


if __name__ == "__main__":
    unittest.main()
