"""scripts/ci-source-times: content decides a source file's time, never the checkout."""

from __future__ import annotations

import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/ci-source-times"
OLD = 1_600_000_000_000_000_000


class SourceTimes(unittest.TestCase):
    def setUp(self) -> None:
        self._dir = tempfile.TemporaryDirectory()
        self.addCleanup(self._dir.cleanup)
        base = Path(self._dir.name).resolve()
        self.repo = base / "repo"
        self.target = base / "target"
        (self.repo / "src").mkdir(parents=True)
        self.target.mkdir()
        (self.repo / "src/a.rs").write_text("a1\n")
        (self.repo / "src/b.rs").write_text("b1\n")
        self.git("init", "-q", ".")
        self.commit("one")
        self.job = 0

    def git(self, *args: str) -> None:
        subprocess.run(
            ["git", "-c", "user.name=t", "-c", "user.email=t@example.invalid", *args],
            cwd=self.repo,
            check=True,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )

    def commit(self, message: str) -> None:
        self.git("add", "-A")
        self.git("commit", "-q", "-m", message)

    def run_script(self, action: str, job: int | None = None) -> str:
        env = {key: value for key, value in os.environ.items() if not key.startswith("GITHUB_")}
        if job is not None:
            env.update(GITHUB_RUN_ID=str(job), GITHUB_RUN_ATTEMPT="1", GITHUB_JOB="build")
        result = subprocess.run(
            [str(SCRIPT), action, "--root", str(self.repo), "--target", str(self.target)],
            env=env,
            check=True,
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
        )
        return result.stdout

    def checkout(self) -> None:
        """A fresh checkout: the same content with times nothing has seen."""
        for path in (self.repo / "src").iterdir():
            os.utime(path, ns=(OLD, OLD))

    def start_job(self, seal: bool = True) -> dict[str, int]:
        self.job += 1
        self.checkout()
        self.run_script("restore", self.job)
        times = self.times()
        if seal:
            self.run_script("seal", self.job)
        return times

    def times(self) -> dict[str, int]:
        return {path.name: path.stat().st_mtime_ns for path in (self.repo / "src").iterdir()}

    def manifest(self) -> dict:
        return json.loads((self.target / ".plurx-source-times.json").read_text())

    def test_unchanged_content_keeps_its_time_and_changed_content_gets_a_later_one(self) -> None:
        first = self.start_job()
        self.assertEqual(first, self.start_job())
        (self.repo / "src/b.rs").write_text("b2\n")
        self.commit("two")
        third = self.start_job()
        self.assertEqual(third["a.rs"], first["a.rs"])
        self.assertGreater(third["b.rs"], first["b.rs"])
        # Going back is a change too: the target was last built from b2.
        (self.repo / "src/b.rs").write_text("b1\n")
        self.commit("three")
        self.assertGreater(self.start_job()["b.rs"], third["b.rs"])

    def test_an_unsealed_manifest_is_discarded(self) -> None:
        first = self.start_job()
        crashed = self.start_job(seal=False)
        self.assertEqual(crashed, first)
        after = self.start_job()
        self.assertTrue(all(after[name] > first[name] for name in first))
        self.assertTrue(self.manifest()["sealed"])

    def test_a_file_rewritten_during_the_job_is_not_trusted_by_the_next(self) -> None:
        first = self.start_job()
        self.job += 1
        self.checkout()
        self.run_script("restore", self.job)
        # The merge-base check: other content is built, then the head returns.
        (self.repo / "src/a.rs").write_text("base\n")
        (self.repo / "src/a.rs").write_text("a1\n")
        self.assertIn("1 dropped", self.run_script("seal", self.job))
        self.assertNotIn("src/a.rs", self.manifest()["files"])
        after = self.start_job()
        self.assertGreater(after["a.rs"], first["a.rs"])
        self.assertEqual(after["b.rs"], first["b.rs"])

    def test_a_file_that_differs_from_the_index_is_left_alone(self) -> None:
        self.start_job()
        self.checkout()
        (self.repo / "src/a.rs").write_text("local edit\n")
        edited = (self.repo / "src/a.rs").stat().st_mtime_ns
        self.job += 1
        self.run_script("restore", self.job)
        self.assertEqual((self.repo / "src/a.rs").stat().st_mtime_ns, edited)
        self.assertNotIn("src/a.rs", self.manifest()["files"])

    def test_a_new_time_is_later_than_a_clock_that_ran_ahead(self) -> None:
        self.start_job()
        data = self.manifest()
        ahead = data["clock_floor_ns"] + 10**15
        data["clock_floor_ns"] = ahead
        (self.target / ".plurx-source-times.json").write_text(json.dumps(data))
        (self.repo / "src/a.rs").write_text("a2\n")
        self.commit("two")
        self.assertGreater(self.start_job()["a.rs"], ahead)

    def test_another_checkout_path_or_a_damaged_manifest_starts_over(self) -> None:
        first = self.start_job()
        data = self.manifest()
        data["root"] = "/elsewhere"
        (self.target / ".plurx-source-times.json").write_text(json.dumps(data))
        second = self.start_job()
        self.assertTrue(all(second[name] > first[name] for name in first))
        (self.target / ".plurx-source-times.json").write_text("{not json")
        self.checkout()
        self.assertIn("no usable manifest", self.run_script("restore", 99))
        self.assertTrue(all(time > OLD for time in self.times().values()))

    def test_it_never_fails_the_job(self) -> None:
        missing = Path(self._dir.name) / "absent"
        for action in ("restore", "seal"):
            done = subprocess.run(
                [str(SCRIPT), action, "--root", str(missing), "--target", str(self.target)],
                text=True,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
            )
            self.assertEqual(done.returncode, 0, done.stdout)
        self.assertFalse((self.target / ".plurx-source-times.json").exists())
        # Outside a CI job there is no job to own an open manifest.
        self.run_script("restore")
        self.assertIn("nothing to seal", self.run_script("seal"))

    def test_the_cache_actions_restore_then_seal(self) -> None:
        setup = (ROOT / ".github/actions/cargo-cache/action.yml").read_text(encoding="utf-8")
        final = (ROOT / ".github/actions/cargo-cache-finalize/action.yml").read_text(encoding="utf-8")
        self.assertIn('scripts/ci-source-times" restore', setup)
        self.assertIn('scripts/ci-source-times" seal', final)
        self.assertLess(final.index("ci-source-times"), final.index("ci-cache-prune"))
        inputs = (ROOT / "validation/rust-unit-inputs.toml").read_text(encoding="utf-8")
        self.assertIn('"scripts/ci-source-times"', inputs)

    def test_only_lint_and_unit_lanes_build_unstamped(self) -> None:
        setup = (ROOT / ".github/actions/cargo-cache/action.yml").read_text(encoding="utf-8")
        self.assertIn("main-fast-rust|rust-gate|rust-compile|rust-units|effort-rust)", setup)
        build_rs = (ROOT / "crates/plurxd-version/build.rs").read_text(encoding="utf-8")
        self.assertIn("cargo:rerun-if-env-changed=PLURX_BUILD_UNSTAMPED", build_rs)
        self.assertLess(build_rs.index("if unstamped()"), build_rs.index("    watch_git_head();"))
        self.assertIn('!= Ok("release")', build_rs)
        # No workflow that stamps a commit may also ask for an unstamped build.
        for workflow in sorted((ROOT / ".forgejo/workflows").glob("*.yml")):
            text = workflow.read_text(encoding="utf-8")
            if "PLURX_BUILD_UNSTAMPED" in text:
                self.assertNotIn("PLURX_BUILD_SHA", text, workflow.name)


if __name__ == "__main__":
    unittest.main()
