"""The pull-request macOS type-check (docs/ci/MACOS-CROSS-CHECK.md).

389616d9c put a Linux `cfg` on the wrong function and broke plurxd on macOS.
Every pull-request compiler ran on Linux, so nothing failed. These pin the
step that closes that gap to the build the release actually makes.
"""

from __future__ import annotations

import os
import runpy
import shlex
import subprocess
import tempfile
import tomllib
import unittest
from pathlib import Path

from test_contracts import workflow_job_blocks, workflow_step_blocks, workflow_step_scalar

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/check-macos-cross"
LANE = ".forgejo/workflows/main-fast-lane.yml"
IMAGE = ".forgejo/workflows/rust-gate-image.yml"
STEP = "Run the Rust gate"
TARGET = "aarch64-apple-darwin"

FAKE_CARGO = """#!/bin/sh
set -eu
printf '%s\\n' "$@" > "$RECORD/arguments"
printf '%s\\n' "$CC_aarch64_apple_darwin" "$CXX_aarch64_apple_darwin" \\
    "$AR_aarch64_apple_darwin" "${SDKROOT:-}" >> "$RECORD/tools"
printf '%s' "$CARGO_TARGET_DIR" > "$RECORD/target-dir"
"$CC_aarch64_apple_darwin" -O0 -c input.c -o "$RECORD/object.o"
"$CXX_aarch64_apple_darwin" -c input.cc -o "$RECORD/object2.o"
"$AR_aarch64_apple_darwin" cq "$RECORD/libnative.a" "$RECORD/object.o"
"$AR_aarch64_apple_darwin" s "$RECORD/libnative.a"
exit "${CARGO_STATUS:-0}"
"""


def selection(arguments: list[str]) -> tuple[set[str], set[str]]:
    """The packages and the remaining flags of a cargo command."""
    packages, flags, rest = set(), set(), iter(arguments)
    for argument in rest:
        if argument == "-p":
            packages.add(next(rest))
        elif argument not in {"--target", "--features"}:
            flags.add(argument)
        else:
            next(rest)
    return packages, flags


class MacosCrossCheckTests(unittest.TestCase):
    def run_script(self, *, target_installed: bool = True, status: int = 0, runs: int = 1):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name)
        libdir = root / "lib"
        libdir.mkdir()
        if target_installed:
            (libdir / "libstd-0.rlib").touch()
        (root / "rustc").write_text(f"#!/bin/sh\necho '{libdir}'\n")
        (root / "cargo").write_text(FAKE_CARGO)
        for name in ("rustc", "cargo"):
            (root / name).chmod(0o755)
        environment = {**os.environ, "PATH": f"{root}:{os.environ['PATH']}", "CARGO_TARGET_DIR": str(root / "target"),
                       "RECORD": str(root), "CARGO": str(root / "cargo"), "CARGO_STATUS": str(status)}
        for _ in range(runs):
            result = subprocess.run([str(SCRIPT)], env=environment, capture_output=True, text=True, timeout=60)
        return root, result

    def test_every_rust_pull_request_type_checks_the_macos_binaries(self):
        job = workflow_job_blocks(LANE)["rust_compile"]
        steps = workflow_step_blocks(job)
        self.assertEqual(workflow_step_scalar(steps[STEP], "run"), "make fast-rust-gate")
        recipe = (ROOT / "Makefile").read_text(encoding="utf-8").split("\nfast-rust-gate:", 1)[1].split("\n\n", 1)[0]
        self.assertIn("scripts/check-macos-cross", recipe)
        # Not optional: no condition of its own and no tolerated failure.
        self.assertNotIn("continue-on-error", steps[STEP])
        self.assertNotIn("        if:", steps[STEP])
        # A reusable pass is recorded only after this check has passed too.
        self.assertLess(job.index("run: make fast-rust-gate\n"), job.index("- name: Record the pass for reuse\n"))
        # The cheap gate runs it on Linux, on the diffs that select Rust.
        header = job.split("    steps:\n", 1)[0]
        self.assertIn("needs.scope.outputs.rust == 'true'", header)
        self.assertNotIn("lane_requested", header)
        self.assertNotIn("macOS", header)
        # A new image proves it can do this before a lane is pointed at it.
        probe = workflow_step_blocks(workflow_job_blocks(IMAGE)["probe"])
        self.assertEqual(workflow_step_scalar(probe[STEP], "run"), "make fast-rust-gate")

    def test_the_check_selects_what_the_macos_release_builds(self):
        root, result = self.run_script()
        self.assertEqual(result.returncode, 0, result.stderr)
        checked = (root / "arguments").read_text().split()

        release = workflow_job_blocks(".github/workflows/github-release.yml")["macos_build"]
        self.assertIn(f"target: {TARGET}\n", release)
        built = [shlex.split(line) for line in release.splitlines() if "cargo build" in line]
        self.assertEqual(len(built), 1)
        self.assertEqual(built[0][-1], "${features[@]}")
        packages, flags = selection(built[0][2:-1])
        self.assertEqual(checked[0], "check")
        self.assertEqual(selection(checked[1:]), (packages, flags - {"--release"}))
        self.assertEqual(checked[checked.index("--target") + 1], TARGET)
        # The release's resolve job turns this feature on whenever it exists.
        manifest = tomllib.loads((ROOT / "crates/plurxd/Cargo.toml").read_text(encoding="utf-8"))
        self.assertIn("cluster", manifest["features"])
        self.assertEqual(checked[checked.index("--features") + 1], "plurxd/cluster")

    def test_native_build_scripts_get_a_stub_compiler_and_archiver(self):
        root, result = self.run_script()
        self.assertEqual(result.returncode, 0, result.stderr)
        for name in ("object.o", "object2.o", "libnative.a"):
            self.assertTrue((root / name).is_file(), name)
        if os.uname().sysname != "Darwin":
            self.assertIn("macos-cross-stub/sdk", (root / "tools").read_text())

    def test_a_second_run_leaves_the_cargo_cache_warm(self):
        # cc emits rerun-if-env-changed for each of these, so a value that
        # differs between runs rebuilds every C-backed crate and its dependents.
        root, result = self.run_script(runs=2)
        self.assertEqual(result.returncode, 0, result.stderr)
        tools = (root / "tools").read_text().splitlines()
        self.assertEqual(len(tools), 8)
        self.assertEqual(tools[:4], tools[4:])

    def test_it_builds_in_its_own_directory_inside_the_callers(self):
        # In the caller's own, Cargo's lock would make it wait for the Clippy
        # pass beside it; outside, the CI cache would neither keep nor prune it.
        root, result = self.run_script()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual((root / "target-dir").read_text(), str(root / "target/macos-cross"))

    def test_the_cache_sees_its_builds_as_heads_before_it_do(self):
        # scripts/ci-source-times searches two levels. Unseen, a build here by a
        # job that never sealed would leave stale macOS crates looking fresh.
        root, result = self.run_script(runs=2)
        self.assertEqual(result.returncode, 0, result.stderr)
        target = root / "target"
        fingerprints = runpy.run_path(str(ROOT / "scripts/ci-source-times"))["fingerprints"]
        self.assertEqual(fingerprints(target)[0], 0)
        for layout in ("debug", f"{TARGET}/debug"):
            unit = target / "macos-cross" / layout / ".fingerprint/a-0123"
            unit.mkdir(parents=True)
            (unit / "lib-a").touch()
        self.assertEqual(fingerprints(target)[0], 2)

    def test_a_compile_error_or_a_missing_target_fails(self):
        _, result = self.run_script(status=101)
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn("type-check for", result.stdout)
        root, result = self.run_script(target_installed=False)
        self.assertEqual(result.returncode, 2)
        self.assertIn(f"rustup target add {TARGET}", result.stderr)
        self.assertFalse((root / "arguments").exists())


if __name__ == "__main__":
    unittest.main()
