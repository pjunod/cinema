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
        self.unit = self.target / "debug/.fingerprint/a-0123"
        self.unit.mkdir(parents=True)
        (self.unit / "lib-a").write_text("built once\n")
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
            os.utime(path, ns=(OLD, OLD), follow_symlinks=False)

    def start_job(self, seal: bool = True) -> dict[str, int]:
        self.job += 1
        self.checkout()
        self.run_script("restore", self.job)
        times = self.times()
        if seal:
            self.run_script("seal", self.job)
        return times

    def times(self) -> dict[str, int]:
        return {
            path.name: path.stat().st_mtime_ns
            for path in (self.repo / "src").iterdir()
            if path.suffix == ".rs" and not path.is_symlink()
        }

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

    def test_the_report_names_the_crates_whose_files_got_a_new_time(self) -> None:
        for name in ("crates/core/src/lib.rs", "crates/core/src/x.rs", "crates/http/src/lib.rs", "vendor/dep/lib.rs"):
            path = self.repo / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_text("one\n")
        self.commit("crates")
        self.start_job()
        self.job += 1
        self.assertNotIn("by crate", self.run_script("restore", self.job))
        self.run_script("seal", self.job)
        for name in ("crates/core/src/lib.rs", "crates/core/src/x.rs", "vendor/dep/lib.rs", "src/a.rs"):
            (self.repo / name).write_text("two\n")
        before = subprocess.run(
            ["git", "rev-parse", "HEAD"], cwd=self.repo, check=True, text=True, stdout=subprocess.PIPE
        ).stdout[:10]
        self.commit("changed")
        after = subprocess.run(
            ["git", "rev-parse", "HEAD"], cwd=self.repo, check=True, text=True, stdout=subprocess.PIPE
        ).stdout[:10]
        self.job += 1
        report = self.run_script("restore", self.job)
        self.assertIn(f"the target last saw commit {before}; this is {after}\n", report)
        self.assertIn("2 of 6 source files keep the time", report)
        self.assertIn("files with a new time, by crate: core 2, outside crates 1, vendor/dep 1\n", report)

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

    def edit_manifest(self, **changes) -> None:
        data = self.manifest()
        data.update(changes)
        (self.target / ".plurx-source-times.json").write_text(json.dumps(data))

    def assert_starts_over(self, reason: str) -> None:
        self.job += 1
        self.checkout()
        self.assertIn(reason, self.run_script("restore", self.job))
        self.assertTrue(all(when > OLD for when in self.times().values()))
        self.run_script("seal", self.job)

    def test_a_manifest_that_may_not_describe_the_target_starts_over(self) -> None:
        self.start_job()
        self.edit_manifest(root="/elsewhere")
        self.assert_starts_over("another checkout path")
        self.edit_manifest(environment="another image")
        self.assert_starts_over("compiler, linker or system packages")
        (self.target / ".plurx-source-times.json").write_text("{not json")
        self.assert_starts_over("no usable manifest")

    def test_a_build_without_this_script_voids_the_manifest(self) -> None:
        first = self.start_job()
        # A branch that predates the script: content B is built on the target.
        (self.unit / "lib-a").write_text("built from other content\n")
        self.assert_starts_over("built on since")
        self.assertTrue(all(self.times()[name] > first[name] for name in first))

    def test_a_build_in_the_nested_macos_target_voids_it_too(self) -> None:
        # scripts/check-macos-cross: <target>/macos-cross/<triple>/<profile>.
        unit = self.target / "macos-cross/aarch64-apple-darwin/debug/.fingerprint/a-0123"
        unit.mkdir(parents=True)
        first = self.start_job()
        self.assertEqual(first, self.start_job())
        (unit / "lib-a").write_text("built without the script\n")
        after = self.start_job()
        self.assertTrue(all(after[name] > first[name] for name in first))

    def test_a_revert_that_keeps_the_modification_time_is_dropped(self) -> None:
        self.start_job()
        self.job += 1
        self.checkout()
        self.run_script("restore", self.job)
        source = self.repo / "src/a.rs"
        subprocess.run(["cp", "-p", str(source), str(source) + ".bak"], check=True)
        source.write_text("mutated\n")
        os.replace(str(source) + ".bak", source)
        self.assertEqual(source.read_text(), "a1\n")
        self.assertIn("1 dropped", self.run_script("seal", self.job))

    def test_a_second_restore_in_one_job_trusts_nothing(self) -> None:
        self.start_job()
        self.job += 1
        self.checkout()
        self.run_script("restore", self.job)
        self.checkout()
        self.assertIn("did not seal", self.run_script("restore", self.job))

    def test_a_new_clippy_config_or_a_moved_link_starts_over(self) -> None:
        self.start_job()
        (self.repo / "src/clippy.toml").write_text("msrv = \"1.97\"\n")
        self.commit("config")
        self.assert_starts_over("clippy.toml was added or removed")
        os.symlink("a.rs", self.repo / "src/link.rs")
        self.commit("link")
        self.assert_starts_over("symbolic link changed")

    def test_a_directory_keeps_its_time_until_an_entry_appears_or_goes(self) -> None:
        # A build script that watches a directory makes Cargo read the
        # directory's own time, and a checkout makes every directory new.
        probe = self.repo / "src/probe"
        probe.mkdir()
        (probe / "m1.rs").write_text("m1\n")
        (probe / "m2.rs").write_text("m2\n")
        self.commit("probe")

        def job() -> dict[str, int]:
            for path in (self.repo / "src", probe):
                os.utime(path, ns=(OLD, OLD))
            self.start_job()
            return {name: (self.repo / name).stat().st_mtime_ns for name in ("src", "src/probe")}

        first = job()
        self.assertNotEqual(first["src/probe"], OLD)
        self.assertEqual(job(), first)
        # Changed content moves the file, which Cargo also reads; not the directory.
        (probe / "m1.rs").write_text("m1 again\n")
        self.commit("edit")
        self.assertEqual(job(), first)
        # A deleted file leaves no file time behind: only its directory can say so.
        self.git("rm", "-q", "src/probe/m2.rs")
        self.commit("remove")
        third = job()
        self.assertGreater(third["src/probe"], first["src/probe"])
        self.assertEqual(third["src"], first["src"])
        self.assertEqual(job(), third)
        # An entry made during the job is not what the next job may trust.
        for path in (self.repo / "src", probe):
            os.utime(path, ns=(OLD, OLD))
        self.job += 1
        self.run_script("restore", self.job)
        (probe / "scratch").write_text("left by a test\n")
        (probe / "scratch").unlink()
        self.run_script("seal", self.job)
        self.assertNotIn("src/probe", self.manifest()["dirs"])
        self.assertIn("src", self.manifest()["dirs"])
        self.assertGreater(job()["src/probe"], third["src/probe"])

    def test_a_directory_is_judged_by_what_is_on_disk(self) -> None:
        probe = self.repo / "src/probe"
        (probe / "deep").mkdir(parents=True)
        (probe / "m1.rs").write_text("m1\n")
        (probe / "deep/d1.rs").write_text("d1\n")
        (self.repo / "tool.sh").write_text("#!/bin/sh\n")
        self.commit("probe")
        watched = ("src", "src/probe", "src/probe/deep")

        def job(before=None, during=None) -> dict[str, int]:
            for name in watched:
                if (self.repo / name).is_dir():
                    os.utime(self.repo / name, ns=(OLD, OLD))
            if before:
                before()
            self.job += 1
            self.run_script("restore", self.job)
            times = {name: (self.repo / name).stat().st_mtime_ns for name in watched if (self.repo / name).is_dir()}
            if during:
                during()
            self.run_script("seal", self.job)
            return times

        first = job()
        self.assertEqual(job(), first)
        # A tracked file removed before restore, with the index none the wiser.
        gone = job(before=lambda: (probe / "m1.rs").unlink())
        self.assertGreater(gone["src/probe"], first["src/probe"])
        self.git("checkout", "--", "src/probe/m1.rs")
        back = job()
        self.assertGreater(back["src/probe"], gone["src/probe"])
        # An untracked file that one job had and the next does not.
        extra = job(before=lambda: (probe / "generated").write_text("x\n"))
        self.assertGreater(extra["src/probe"], back["src/probe"])
        (probe / "generated").unlink()
        cleared = job()
        self.assertGreater(cleared["src/probe"], extra["src/probe"])
        self.assertEqual(job(), cleared)
        # Renamed away and back during a job: the modification time never moved.
        def away_and_back() -> None:
            (probe / "deep").rename(self.repo / "elsewhere")
            (self.repo / "elsewhere").rename(probe / "deep")
            os.utime(probe, ns=(cleared["src/probe"], cleared["src/probe"]))

        job(during=away_and_back)
        self.assertNotIn("src/probe/deep", self.manifest()["dirs"])
        after = job()
        self.assertGreater(after["src/probe/deep"], cleared["src/probe/deep"])
        # A whole directory removed shows in its parent alone.
        self.git("rm", "-q", "-r", "src/probe/deep")
        self.commit("drop deep")
        pruned = job()
        self.assertGreater(pruned["src/probe"], after["src/probe"])
        self.assertEqual(pruned["src"], first["src"])
        # A mode change alone is a change: a build script may read it.
        before_mode = (self.repo / "tool.sh").stat().st_mtime_ns
        (self.repo / "tool.sh").chmod(0o755)
        self.commit("mode")
        job()
        self.assertGreater((self.repo / "tool.sh").stat().st_mtime_ns, before_mode)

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
        # The daemon's clock floor is the source date, and its tests hold the
        # floor to a date after the Plex census existed (2026-10-01).
        self.assertIn("const UNSTAMPED_SOURCE_DATE: i64 = 1_796_083_200;", build_rs)
        self.assertIn('!= Ok("release")', build_rs)
        # No workflow that stamps a commit may also ask for an unstamped build.
        for workflow in sorted((ROOT / ".forgejo/workflows").glob("*.yml")):
            text = workflow.read_text(encoding="utf-8")
            if "PLURX_BUILD_UNSTAMPED" in text:
                self.assertNotIn("PLURX_BUILD_SHA", text, workflow.name)


if __name__ == "__main__":
    unittest.main()
