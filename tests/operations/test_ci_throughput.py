"""Fast-lane throughput contracts (docs/ci/CI-THROUGHPUT.md, RUST-GATE-IMAGE.md).

Each case pins one change that stopped costing lane runs: a push cancels the
obsolete run, paperwork publication stays outside PR code, the PR
description is read from the event file, and the Rust gate runs once, in its
pinned image, sized from its own container.
"""

from __future__ import annotations

import contextlib
import importlib.machinery
import importlib.util
import io
import json
import os
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path
from unittest import mock

from test_contracts import workflow_job_blocks, workflow_step_blocks, workflow_step_scalar

ROOT = Path(__file__).resolve().parents[2]
LANE = ROOT / ".forgejo" / "workflows" / "main-fast-lane.yml"
CI = ROOT / ".forgejo" / "workflows" / "ci.yml"
EFFORT = ROOT / ".forgejo" / "workflows" / "effort-ci.yml"
PAPERWORK_PR = ROOT / ".forgejo" / "workflows" / "paperwork.yml"
# Fixture documents, spelled so the repository-wide docs/ reference sweep
# (test_docs_index) does not read them as links to real documents.
FIXTURE_DOCS = "docs" + "/ci"


def load_script(name: str):
    path = ROOT / "scripts" / name
    loader = importlib.machinery.SourceFileLoader(name.replace("-", "_"), str(path))
    spec = importlib.util.spec_from_loader(loader.name, loader)
    module = importlib.util.module_from_spec(spec)
    # Registered before it runs: a dataclass in it looks its module up in
    # sys.modules (Python 3.12 fails on an unregistered one).
    sys.modules[spec.name] = module
    loader.exec_module(module)
    return module


def job(path: Path, name: str) -> str:
    return workflow_job_blocks(str(path.relative_to(ROOT)))[name]


def header(path: Path, name: str) -> str:
    return job(path, name).split("    steps:\n", 1)[0]


def steps(path: Path, name: str) -> dict[str, str]:
    return workflow_step_blocks(job(path, name))


def run_text(step: str) -> str:
    """A step's `run:`, scalar or literal block, as one string."""
    if "        run: |\n" in step:
        return "\n".join(line[10:] for line in step.split("        run: |\n", 1)[1].splitlines())
    return workflow_step_scalar(step, "run")


class SupersededRunTests(unittest.TestCase):
    def test_a_push_cancels_the_prs_in_flight_fast_lane_run(self):
        workflow = LANE.read_text(encoding="utf-8")
        self.assertEqual(
            re.findall(r"(?m)^concurrency:\n((?:  .*\n)+)", workflow),
            ["  group: main-fast-lane-${{ github.event.pull_request.number }}\n  cancel-in-progress: true\n"],
        )


class DevelopmentCheckAdoptionTests(unittest.TestCase):
    """CI-THROUGHPUT.md §1b: a development check's passes count at merge, on an exact key only."""

    def test_the_lane_adopts_compile_service_receipts_under_its_own_names(self):
        sys.path.insert(0, str(ROOT))
        try:
            from validation import rust_units
        finally:
            sys.path.remove(str(ROOT))
        compile_flow = (ROOT / rust_units.COMPILE_PATH).read_text(encoding="utf-8")
        self.assertIn("name: rust-units-plurxd-${{ steps.units.outputs.key_plurxd }}", compile_flow)
        self.assertEqual(rust_units.ARTIFACT_RECEIPT, "rust-units-{crate}-{key}")
        self.assertEqual(rust_units.COMPILE_WORKFLOW, "compile.yml")
        doc = (ROOT / "docs/ci/CI-THROUGHPUT.md").read_text(encoding="utf-8")
        section = doc.split("### 1b. ", 1)[1].split("\n### ", 1)[0]
        for claim in ("ci-fleet compile submit --units", "content key", "cancelled check publishes nothing",
                      "command request never counts", "RUST-UNIT-DEV-CHECKS.md"):
            self.assertIn(claim, section)
        # A cancelled check publishes nothing: the receipts follow only a finished run step.
        self.assertIn("steps.units-run.outcome == 'success'", compile_flow)

class RustGateTests(unittest.TestCase):
    def test_every_rust_gate_lane_pins_one_published_image(self):
        image = load_script("rust-gate-image")
        self.assertEqual(image.check(), [])
        for path in (LANE, EFFORT, CI):
            with self.subTest(workflow=path.name):
                head = header(path, "rust_compile")
                image_line = re.findall(r"(?m)^      image: (.+)$", head)
                self.assertEqual(len(image_line), 1)
                self.assertRegex(image_line[0], r"/noirr/plurx-rust-gate@sha256:[0-9a-f]{64}$")
                self.assertNotRegex(image_line[0], r"@sha256:0{64}$")
                self.assertIn("        password: ${{ secrets.CI_REGISTRY_PULL_TOKEN }}\n", head)
                names = list(steps(path, "rust_compile"))
                self.assertNotIn("Install Rust gate prerequisites", names)
                check = run_text(steps(path, "rust_compile")["Require the gate image built from this tree"])
                self.assertIn("sha256sum docker/Dockerfile.rust-gate", check)
                self.assertIn("/etc/plurx/rust-gate-input", check)

    def test_k08_measures_the_fast_gate_without_reusing_its_build(self):
        workflow = ".forgejo/workflows/k08-build-measure.yml"
        measure = ROOT / workflow
        self.assertIn(workflow, load_script("rust-gate-image").PINNED)
        gate = header(LANE, "rust_compile").split("    container:\n", 1)[1]
        self.assertIn(gate.split("      credentials:", 1)[0], header(measure, "measure"))
        gate_steps = steps(LANE, "rust_compile")
        measure_steps = steps(measure, "measure")
        for name in ("Require the gate image built from this tree", "Size Cargo parallelism from the container's limits"):
            self.assertEqual(run_text(measure_steps[name]), run_text(gate_steps[name]))
        self.assertNotIn("cargo-cache", job(measure, "measure"))
        self.assertIn("mode: [parallel, serial]", header(measure, "measure"))
        self.assertIn("runner.temp", measure_steps["Measure"])
        self.assertIn('[ "${{ matrix.mode }}" = parallel ] && [ "$CARGO_BUILD_JOBS" -lt 2 ]',
                      run_text(measure_steps["Measure"]))
        self.assertIn('budget="$(python3 scripts/ci-cargo-jobs)"', run_text(measure_steps["Measure"]))
        self.assertIn('scripts/k08-build-measure "${{ matrix.mode }}"', run_text(measure_steps["Measure"]))

    def test_k08_workspace_checks_include_the_gate_cluster_fixtures(self):
        measure = (ROOT / "scripts/k08-build-measure").read_text()
        self.assertIn("cluster_feature=plurxd/cluster", measure)
        self.assertIn('workspace_check=(cargo check --workspace --locked --all-targets --features "$cluster_feature")',
                      measure)
        for label in ("workspace-check", "workspace-check-serial", "workspace-shipped-check"):
            for temperature in ("cold", "warm"):
                with self.subTest(label=label, temperature=temperature):
                    self.assertIn(f'{label}-{temperature} "${{workspace_check[@]}}"', measure)

    def test_pin_rewrites_every_lane_and_check_refuses_a_split(self):
        image = load_script("rust-gate-image")
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            for path in image.PINNED:
                (root / path).parent.mkdir(parents=True, exist_ok=True)
                (root / path).write_text("image: r/noirr/plurx-rust-gate@sha256:" + "a" * 64 + "\n")
            with mock.patch.object(image, "ROOT", root):
                self.assertEqual(image.check(), [])
                (root / image.PINNED[0]).write_text("image: r/noirr/plurx-rust-gate@sha256:" + "b" * 64 + "\n")
                self.assertTrue(image.check())
                self.assertEqual(image.pin("sha256:" + "c" * 64), list(image.PINNED))
                self.assertEqual(image.check(), [])
                with self.assertRaises(SystemExit):
                    image.pin("latest")

    def test_the_daemon_build_pins_a_toolchain_image_published_for_this_tree(self):
        image = load_script("rust-toolchain-image")
        # The recipe recorded beside the pin is this tree's: a change to the
        # stage or to rust-toolchain.toml without a publication fails here,
        # in the cheap gate, not in a qualification run.
        self.assertEqual(image.check(), [])
        recipe, digest = image.pinned()
        self.assertEqual(recipe, image.image_input())
        self.assertEqual(image.reference("forge.lan:3000"), "forge.lan:3000/noirr/plurx-rust-toolchain@" + digest)
        with self.assertRaises(SystemExit):
            image.reference("forge.lan:3000/extra")
        workflow = (ROOT / ".forgejo/workflows/rust-toolchain-image.yml").read_text()
        self.assertEqual(re.findall(r"(?m)^on:\n  (\w+):$", workflow), ["workflow_dispatch"])
        self.assertIn("--target " + image.STAGE + " \\\n", workflow)
        self.assertIn('--label "' + image.LABEL + '=$input"', workflow)
        self.assertIn("name: " + image.PUBLISH_JOB + "\n", workflow)
        self.assertRegex('rust-toolchain-image digest: r/noirr/plurx-rust-toolchain@sha256:' + "a" * 64
                         + " input " + "b" * 64, image.PUBLISHED)
        self.assertIn('echo "rust-toolchain-image digest: $repository@$digest input $input"', workflow)
        # A re-run pushes other bytes. Every attempt's manifests and index
        # keep a tag of their own, and the index is joined by digest.
        self.assertIn('kept="$run-attempt$GITHUB_RUN_ATTEMPT-$ARCH"', workflow)
        self.assertIn('--tag "$kept" --tag "$run-$ARCH" --push', workflow)
        self.assertIn('tag="$run-attempt$GITHUB_RUN_ATTEMPT"\n', workflow)
        self.assertIn('docker buildx imagetools create --tag "$tag" "${sources[@]}"', workflow)
        # The probe makes the consumer's own checks with the registry's copy:
        # the recipe record, then the export head with networking off.
        probe = workflow.split("\n  probe:\n", 1)[1]
        self.assertIn("| scripts/rust-toolchain-image require-published", probe)
        self.assertIn("--network none", probe)
        self.assertIn('--build-context "' + image.STAGE + '=docker-image://$IMAGE"', probe)

    def test_a_toolchain_pin_follows_the_recipe_and_not_its_comments(self):
        image = load_script("rust-toolchain-image")
        dockerfile = (
            "# build-toolchain-recipe-sha256: " + "0" * 64 + "\n"
            "# build-toolchain-image: noirr/plurx-rust-toolchain@sha256:" + "0" * 64 + "\n"
            "FROM rust:1@sha256:" + "1" * 64 + " AS build-toolchain\n"
            "# why\nCOPY rust-toolchain.toml ./\nRUN rustup toolchain install\n\n"
            "FROM build-toolchain AS build\nCOPY . .\n"
        )
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "Dockerfile").write_text(dockerfile)
            (root / "rust-toolchain.toml").write_text('[toolchain]\nchannel = "1.97.1"\n')
            with mock.patch.object(image, "ROOT", root):
                self.assertEqual(len(image.check()), 2)
                with self.assertRaises(SystemExit):
                    image.reference("forge.lan:3000")
                first = image.image_input()
                for refused in ("latest", "sha256:" + "0" * 64):
                    with self.assertRaises(SystemExit):
                        image.pin(refused, first)
                # A digest published for another recipe (an older toolchain,
                # say) is refused, and the refusal writes nothing.
                with self.assertRaises(SystemExit):
                    image.pin("sha256:" + "c" * 64, "d" * 64)
                self.assertEqual((root / "Dockerfile").read_text(), dockerfile)
                self.assertTrue(image.pin("sha256:" + "c" * 64, first))
                self.assertEqual(image.check(), [])
                self.assertEqual(image.pinned(), (first, "sha256:" + "c" * 64))
                self.assertFalse(image.pin("sha256:" + "c" * 64, first))
                # A comment, and the later stages, are not the recipe.
                text = (root / "Dockerfile").read_text()
                (root / "Dockerfile").write_text(text.replace("# why\n", "# because\n").replace("COPY . .", "COPY src ."))
                self.assertEqual(image.image_input(), first)
                self.assertEqual(image.check(), [])
                # The base, an instruction, and the toolchain file each are.
                for old, new in (("1" * 64, "2" * 64), ("toolchain install", "toolchain install --profile minimal")):
                    (root / "Dockerfile").write_text(text.replace(old, new))
                    self.assertNotEqual(image.image_input(), first)
                    self.assertEqual(len(image.check()), 1)
                (root / "Dockerfile").write_text(text)
                (root / "rust-toolchain.toml").write_text('[toolchain]\nchannel = "1.98.0"\n')
                self.assertEqual(len(image.check()), 1)
                # The old digest cannot be pinned for the new toolchain.
                with self.assertRaises(SystemExit):
                    image.pin("sha256:" + "c" * 64, first)
                # A base named through a variable is declared outside the stage.
                (root / "Dockerfile").write_text(text.replace("FROM rust:1@", "FROM ${BASE}@"))
                with self.assertRaises(SystemExit):
                    image.image_input()

    def test_a_pulled_toolchain_image_must_record_this_trees_recipe(self):
        image = load_script("rust-toolchain-image")
        want = image.image_input()
        def config(value):
            labels = {} if value is None else {image.LABEL: value}
            return {"architecture": "arm64", "config": {"Env": ["PATH=/usr/local/cargo/bin"], "Labels": labels}}
        index = {"linux/amd64": config(want), "linux/arm64": config(want)}
        self.assertEqual(image.require_published(json.dumps(config(want))), [])
        self.assertEqual(image.require_published(json.dumps(index)), [])
        for stale in (config("f" * 64), config(None), {**index, "linux/arm64": config("f" * 64)},
                      {**index, "linux/arm64": config(None)},
                      # A platform with an empty or absent configuration is not skipped.
                      {**index, "linux/arm64": {"config": {}}},
                      {**index, "linux/arm64": {"architecture": "arm64"}}):
            with self.subTest(stale=stale):
                problems = image.require_published(json.dumps(stale))
                self.assertEqual(len(problems), 1)
                self.assertIn("scripts/rust-toolchain-image publish", problems[0])
        for unreadable in ("", "null", "{}", "not json"):
            with self.subTest(unreadable=unreadable):
                self.assertEqual(len(image.require_published(unreadable)), 1)

    def test_cargo_jobs_follow_the_container_limits(self):
        jobs = load_script("ci-cargo-jobs")
        gib = 1024**3
        cases = [
            ("400000 100000", str(20 * gib), 1),   # serialize Clippy in the gate container
            ("400000 100000", str(8 * gib), 1),    # memory binds first
            ("1600000 100000", str(40 * gib), 3),
            ("150000 100000", str(40 * gib), 1),   # a fractional CPU rounds down
        ]
        for cpu, memory, expected in cases:
            with self.subTest(cpu=cpu, memory=memory), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                (root / "cpu.max").write_text(cpu + "\n")
                (root / "memory.max").write_text(memory + "\n")
                self.assertEqual(jobs.jobs(root)[0], expected)
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "cpu.max").write_text("max 100000\n")
            (root / "memory.max").write_text("max\n")
            self.assertEqual(jobs.jobs(root)[0], len(os.sched_getaffinity(0)))
        # The archive profile knows its measured points and does not interpolate: every CPU up to
        # 16 in 56 GiB or more, up to 2 in 20 GiB or more (the split workspace), else one job. Four
        # jobs there ran plurx-core's test build beside both plurxd-media-core targets and stood still.
        archive_cases = [
            ("1600000 100000", str(56 * gib), 16, 4),  # the archive VM's container
            ("1600000 100000", str(56 * gib - 1), 2, 4),
            ("1600000 100000", str(40 * gib), 2, 3),
            ("1600000 100000", str(20 * gib - 1), 1, 1),
            ("3200000 100000", str(120 * gib), 16, 10),  # no more jobs than were measured
            ("800000 100000", str(56 * gib), 8, 4),
            ("400000 100000", str(20 * gib), 2, 1),    # the compile pool route (split measurement)
            ("400000 100000", str(24 * gib), 2, 2),
            ("100000 100000", str(20 * gib), 1, 1),
            ("1600000 100000", "max", 16, 16),
        ]
        for cpu, memory, expected, default in archive_cases:
            with self.subTest(profile="archive", cpu=cpu, memory=memory), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                (root / "cpu.max").write_text(cpu + "\n")
                (root / "memory.max").write_text(memory + "\n")
                self.assertEqual(jobs.archive_jobs(root)[0], expected)
                # The profile is the command line's, and every other caller's rule is untouched.
                for argv, said in ((["--profile", "archive"], expected), ([], default)):
                    out, err = io.StringIO(), io.StringIO()
                    with contextlib.redirect_stdout(out), contextlib.redirect_stderr(err):
                        self.assertEqual(jobs.main(["--cgroup", str(root), *argv]), 0)
                    self.assertEqual(out.getvalue(), f"CARGO_BUILD_JOBS={said}\n")
        # The gates build no test binaries: four jobs, but only in a machine of their own.
        check_cases = [
            (str(20 * gib), f"MemTotal: {22 * 1024**2 - 500000} kB\n", 4),  # the leased VM
            (str(20 * gib), f"MemTotal: {24 * 1024**2 - 500000} kB\n", 1),  # a slice shared with the runner
            (str(20 * gib), f"MemTotal: {31 * 1024**2} kB\n", 1),           # a shared carrier
            (str(20 * gib), "unreadable\n", 1),
            # The fast gate's VM of 18 GiB. A 22 GiB guest reports 21.52, so this one about 17.6.
            (str(16 * gib), f"MemTotal: {18 * 1024**2 - 420000} kB\n", 2),
            (str(16 * gib), f"MemTotal: {24 * 1024**2 - 500000} kB\n", 1),  # the static runners' shared slice
            (str(16 * gib), f"MemTotal: {31 * 1024**2} kB\n", 1),
            (str(16 * gib - 1), f"MemTotal: {17 * 1024**2} kB\n", 1),       # below the pair's bound
            (str(20 * gib - 1), f"MemTotal: {21 * 1024**2} kB\n", 2),       # below the four-job point
        ]
        for memory, meminfo, expected in check_cases:
            with self.subTest(profile="check", meminfo=meminfo), tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                (root / "cpu.max").write_text("400000 100000\n")
                (root / "memory.max").write_text(memory + "\n")
                (root / "meminfo").write_text(meminfo)
                self.assertEqual(jobs.check_jobs(root, root / "meminfo")[0], expected)
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            (root / "cpu.max").write_text("1600000 100000\n")
            (root / "memory.max").write_text(str(56 * gib) + "\n")
            with mock.patch.dict(os.environ, {"CARGO_BUILD_JOBS": "16"}):
                self.assertEqual(jobs.report(root, 640),
                                 "ci-cargo-jobs: build took 640 s with CARGO_BUILD_JOBS=16; "
                                 "container memory peak unknown of 56.0 GiB, OOM kills unknown, "
                                 "stalled on memory unknown, reclaimed at the limit unknown times, "
                                 "some task waited unknown")
                (root / "memory.peak").write_text(str(38 * gib + gib // 2) + "\n")
                (root / "memory.events").write_text("low 0\nhigh 0\nmax 7\noom 1\noom_kill 2\noom_group_kill 0\n")
                (root / "memory.pressure").write_text(
                    "some avg10=0.00 avg60=0.00 avg300=0.00 total=9000000\n"
                    "full avg10=0.00 avg60=0.00 avg300=0.00 total=3000000\n")
                self.assertEqual(jobs.report(root, 640),
                                 "ci-cargo-jobs: build took 640 s with CARGO_BUILD_JOBS=16; "
                                 "container memory peak 38.5 GiB of 56.0 GiB, OOM kills 2, stalled on memory 3 s, "
                                 "reclaimed at the limit 7 times, some task waited 9 s")
                out = io.StringIO()
                with contextlib.redirect_stdout(out):
                    self.assertEqual(jobs.main(["--cgroup", str(root), "--report", "640"]), 0)
                self.assertEqual(out.getvalue(), jobs.report(root, 640) + "\n")
                out = io.StringIO()
                with contextlib.redirect_stdout(out):
                    self.assertEqual(jobs.main(["--cgroup", str(root), "--report"]), 0)
                self.assertEqual(out.getvalue(),
                                 "ci-cargo-jobs: build ran with CARGO_BUILD_JOBS=16; "
                                 "container memory peak 38.5 GiB of 56.0 GiB, OOM kills 2, stalled on memory 3 s, "
                                 "reclaimed at the limit 7 times, some task waited 9 s\n")
                # It is the last command of a finished build: what it cannot read is "unknown",
                # never a failure.
                (root / "memory.max").unlink()
                for name in ("memory.peak", "memory.events", "memory.pressure"):
                    (root / name).write_text("not a number\n")
                for missing in (root, root / "absent", None):
                    self.assertEqual(jobs.report(missing, 640),
                                     "ci-cargo-jobs: build took 640 s with CARGO_BUILD_JOBS=16; "
                                     "container memory peak unknown of unknown, OOM kills unknown, "
                                     "stalled on memory unknown, reclaimed at the limit unknown times, "
                                     "some task waited unknown")
                out = io.StringIO()
                with contextlib.redirect_stdout(out):
                    self.assertEqual(jobs.main(["--cgroup", str(root / "absent"), "--report", "640"]), 0)
                self.assertIn("peak unknown of unknown", out.getvalue())
        archive = steps(ROOT / ".forgejo/workflows/rust-units.yml", "rust_units_archive")
        self.assertEqual(run_text(archive["Size Cargo parallelism from the container's limits"]),
                         'python3 scripts/ci-cargo-jobs --profile archive >> "$GITHUB_ENV"')
        self.assertIn('python3 scripts/ci-cargo-jobs --report "$(( $(date +%s) - started ))"',
                      archive["Build the due crates' tests into one nextest archive"])
        for path in (LANE, EFFORT):
            with self.subTest(workflow=path.name):
                self.assertNotIn("CARGO_BUILD_JOBS", header(path, "rust_compile").split("    runs-on:", 1)[1])
                sized = steps(path, "rust_compile")["Size Cargo parallelism from the container's limits"]
                self.assertEqual(run_text(sized), 'python3 scripts/ci-cargo-jobs --profile check >> "$GITHUB_ENV"')
                # Also after a failed build: an OOM kill is what it must show.
                reported = steps(path, "rust_compile")["Report the build's memory use"]
                self.assertEqual(run_text(reported), "python3 scripts/ci-cargo-jobs --report")
                self.assertIn("if: always()", reported)
        # A development compile is the same build in the same leased VM, so it
        # gets the same jobs: with the default rule it built on one of four CPUs.
        compile_steps = steps(ROOT / ".forgejo/workflows/compile.yml", "compile")
        # The script is the snapshot's own: one older than the check profile
        # must still size the build instead of failing the compile.
        sized = compile_steps["Size Cargo parallelism from the container's limits"]
        self.assertIn('python3 scripts/ci-cargo-jobs --profile check >> "$GITHUB_ENV" ||\n', sized)
        self.assertIn('  python3 scripts/ci-cargo-jobs >> "$GITHUB_ENV"\n', sized)
        # A units build that includes plurx-core's own tests takes the archive's job count.
        build = compile_steps["Build the named crates' tests into one nextest archive"]
        resized = ('          case " $UNITS_SCOPE $UNITS " in\n'
                   '            *" workspace "*|*" plurx-core "*)\n'
                   '              sized="$(python3 scripts/ci-cargo-jobs --profile archive)" && export "$sized" ;;\n'
                   '          esac\n')
        self.assertIn(resized, build)
        self.assertLess(build.index(resized), build.index("cargo nextest archive"))
        reported = compile_steps["Report the build's memory use"]
        self.assertEqual(run_text(reported), "python3 scripts/ci-cargo-jobs --report")
        self.assertIn("if: always()", reported)

    def test_the_fast_gate_type_checks_the_workspace_once(self):
        makefile = (ROOT / "Makefile").read_text(encoding="utf-8")
        target = makefile.split("\nfast-rust-gate:", 1)[1].split("\n\n", 1)[0]
        self.assertEqual(target.count("clippy --workspace"), 1)
        self.assertIn("clippy --locked -p plurxd --all-targets -- -D warnings", target)
        # Nothing else on a PR compiles the tests behind this feature, so
        # without it they stop building unnoticed. It includes cluster.
        self.assertIn(
            "clippy --workspace --locked --all-targets --features plurxd/cluster-integration-tests -- -D warnings",
            target,
        )
        features = (ROOT / "crates/plurxd/Cargo.toml").read_text(encoding="utf-8")
        enabled = features.split("\ncluster-integration-tests = [", 1)[1].split("]", 1)[0]
        self.assertIn('"cluster"', enabled)
        self.assertIn('"plurxd-media-core/cluster-integration-tests"', enabled)
        self.assertIn("standalone-graph-check", target)
        self.assertNotIn("cargo check", target)
        self.assertNotIn("effort-rust-check", target)
        gate = steps(LANE, "rust_compile")
        self.assertEqual(run_text(gate["Run the Rust gate"]), "make fast-rust-gate")
        everything = job(LANE, "rust_compile")
        self.assertNotIn("effort-rust-check", everything)
        self.assertNotIn("make lint", everything)


class PullRequestEventTests(unittest.TestCase):
    def test_the_description_comes_from_the_event_file(self):
        sys.path.insert(0, str(ROOT))
        from validation import pr_event

        body = "Regression-Test: tests/x.py::y\n" + "x" * (200 * 1024)
        with tempfile.TemporaryDirectory() as temporary:
            event = Path(temporary) / "event.json"
            event.write_text(json.dumps({"pull_request": {"body": body, "title": "fix(x): y"}}))
            environment = {k: v for k, v in os.environ.items() if k not in ("PR_BODY", "PR_TITLE")}
            environment["GITHUB_EVENT_PATH"] = str(event)
            with mock.patch.dict(os.environ, environment, clear=True):
                self.assertEqual(pr_event.body(), body)
                self.assertEqual(pr_event.title(), "fix(x): y")
            with mock.patch.dict(os.environ, {**environment, "PR_BODY": "explicit"}, clear=True):
                self.assertEqual(pr_event.body(), "explicit")

    def test_no_workflow_passes_the_description_through_the_environment(self):
        for path in sorted((ROOT / ".forgejo" / "workflows").glob("*.yml")):
            with self.subTest(workflow=path.name):
                self.assertNotIn("github.event.pull_request.body", path.read_text(encoding="utf-8"))


class PaperworkFixTests(unittest.TestCase):
    def setUp(self):
        self.fix = load_script("paperwork-fix")
        self.temporary = tempfile.TemporaryDirectory()
        self.root = Path(self.temporary.name)
        self.patch = mock.patch.object(self.fix, "ROOT", self.root)
        self.patch.start()

    def tearDown(self):
        self.patch.stop()
        self.temporary.cleanup()

    def git(self, *args):
        return subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@t", *args], cwd=self.root,
                               check=True, capture_output=True, text=True).stdout

    def write(self, path, text):
        (self.root / path).parent.mkdir(parents=True, exist_ok=True)
        (self.root / path).write_text(text, encoding="utf-8")

    def repository(self):
        self.git("init", "-q", "-b", "main")
        self.write("clients/android/app/build.gradle.kts", 'android {\n        versionCode = 199\n        versionName = "0.8.0"\n}\n')
        self.write("clients/android/README.md", "# Android\n\n> Status: **v0.8.0**, build `199` — a change.\n")
        self.write(f"{FIXTURE_DOCS}/README.md", "# ci\n\n| File | Answers | |\n|---|---|---|\n| [A.md](A.md) | a | live |\n")
        self.write(f"{FIXTURE_DOCS}/A.md", "# A\n")
        self.write("src/code.rs", "fn main() {}\n")
        self.git("add", "-A")
        self.git("commit", "-q", "-m", "base")

    def test_only_markdown_may_change(self):
        self.repository()
        self.write("src/code.rs", "fn main() { println!(\"x\"); }\n")
        self.write("clients/android/app/build.gradle.kts", 'android {\n        versionCode = 300\n        versionName = "0.9.0"\n}\n')
        self.write(f"{FIXTURE_DOCS}/A.md", "# A, edited\n")
        refused = self.fix.non_bookkeeping(
            ["src/code.rs", "clients/android/app/build.gradle.kts", f"{FIXTURE_DOCS}/A.md"])
        self.assertEqual(refused, ["src/code.rs", "clients/android/app/build.gradle.kts"])
        self.write("new.txt", "x")
        self.assertTrue(any("added" in item for item in self.fix.non_bookkeeping([])))

    def test_no_release_counter_fixer_remains(self):
        """Build numbers are derived by scripts/build-number; nothing bumps one."""
        for name in ("fix_counters", "fix_apple", "fix_android", "counter_errors", "numbers_only"):
            self.assertFalse(hasattr(self.fix, name), name)

    def test_a_missing_index_row_is_derived_from_the_document(self):
        self.repository()
        self.write(f"{FIXTURE_DOCS}/NEW.md", "# A new thing\n\n**Status:** built · today\n")
        row = self.fix.index_row(f"{FIXTURE_DOCS}/NEW.md", 3)
        self.assertEqual(row, "| [NEW.md](NEW.md) | A new thing | built |")
        self.assertEqual(self.fix.index_row(f"{FIXTURE_DOCS}/A.md", 2), "| [A.md](A.md) | A |")

    def test_a_fix_commit_is_never_fixed_again(self):
        self.repository()
        self.assertFalse(self.fix.head_is_fix())
        self.git("commit", "-q", "--allow-empty", "-m", "chore(paperwork): x\n\nPaperwork-Fix: run 1")
        self.assertTrue(self.fix.head_is_fix())
        head = self.git("rev-parse", "HEAD").strip()
        args = mock.Mock(head_sha=head, run_url="u")
        self.assertEqual(self.fix.ci(args), 1)

    def test_pr_workflows_never_receive_a_persistent_publisher_token(self):
        for path in (LANE, PAPERWORK_PR):
            self.assertNotIn("secrets.PAPERWORK_PUSH_TOKEN", path.read_text())

    def test_pr_paperwork_jobs_report_failure_without_publishing_pr_code(self):
        for path in (LANE, PAPERWORK_PR):
            with self.subTest(workflow=path.name):
                run = run_text(steps(path, "paperwork")["Check index rows, release counters, names and Regression-Test fields"])
                self.assertIn("scripts/paperwork --base", run)
                self.assertNotIn("scripts/paperwork-fix", run)
                self.assertNotRegex(run, r"\bgit\b[^\n]*\b(?:push|commit)\b")
                self.assertIn("trusted publisher status", run)
                self.assertTrue(run.rstrip().endswith("exit 1"))
                if path == LANE:
                    self.assertIn("needs: paperwork", path.read_text())
        effort_check = run_text(steps(PAPERWORK_PR, "paperwork")[
            "Check index rows, release counters, names and Regression-Test fields"])
        # Build numbers are derived, so no lane judges a counter against main.
        self.assertNotIn("--counter-target", effort_check)



class PaperworkFixCommitAndPushTests(unittest.TestCase):
    """ci() and push() end to end, against a local bare remote."""

    # The fixture, not the tests, of PaperworkFixTests.
    tearDown = PaperworkFixTests.tearDown
    git = PaperworkFixTests.git
    write = PaperworkFixTests.write
    repository = PaperworkFixTests.repository

    def setUp(self):
        PaperworkFixTests.setUp(self)
        self.repository()
        self.remote = Path(self.temporary.name + "-remote.git")
        subprocess.run(["git", "init", "-q", "--bare", str(self.remote)], check=True)
        self.addCleanup(subprocess.run, ["rm", "-rf", str(self.remote)])
        self.git("remote", "add", "origin", str(self.remote))
        self.git("checkout", "-q", "-b", "work")
        self.write("src/work.rs", "fn work() {}\n")
        self.git("add", "-A")
        self.git("commit", "-q", "-m", "feat: work")
        self.git("push", "-q", "origin", "main", "work")
        self.head = self.git("rev-parse", "HEAD").strip()

    def args(self, **extra):
        values = dict(head_sha=self.head, run_url="u", head_ref="work", base_ref="main")
        values.update(extra)
        return mock.Mock(**values)

    def fixed(self, changes):
        def apply():
            for path, text in changes.items():
                self.write(path, text)
            return sorted(changes)
        return mock.patch.object(self.fix, "apply", side_effect=apply)

    def remote_head(self, ref="work"):
        return subprocess.run(["git", "--git-dir", str(self.remote), "rev-parse", ref],
                              capture_output=True, text=True).stdout.strip()

    def commit_fix(self):
        with self.fixed({f"{FIXTURE_DOCS}/README.md": "# ci, fixed\n"}), mock.patch("sys.stdout"):
            self.assertEqual(self.fix.ci(self.args()), 0)

    def test_a_bookkeeping_fix_is_committed_with_its_trailer(self):
        self.commit_fix()
        self.assertTrue(self.fix.head_is_fix())
        self.assertEqual(self.git("rev-parse", "HEAD^").strip(), self.head)
        self.assertEqual(self.git("show", "--name-only", "--format=", "HEAD").split(), [f"{FIXTURE_DOCS}/README.md"])

    def test_a_code_change_is_never_committed(self):
        with self.fixed({"src/code.rs": "fn main() { evil(); }\n"}), mock.patch("sys.stdout"):
            self.assertEqual(self.fix.ci(self.args()), 1)
        self.assertEqual(self.git("rev-parse", "HEAD").strip(), self.head)

    def test_a_checkout_that_is_not_the_head_is_never_fixed(self):
        with self.fixed({f"{FIXTURE_DOCS}/README.md": "# x\n"}) as apply, mock.patch("sys.stdout"):
            self.assertEqual(self.fix.ci(self.args(head_sha="0" * 40)), 1)
        apply.assert_not_called()
        self.assertEqual(self.git("rev-parse", "HEAD").strip(), self.head)

    def push(self, **extra):
        with mock.patch.dict(os.environ, {"GITHUB_TOKEN": "job-token"}), mock.patch("sys.stdout"):
            return self.fix.push(self.args(**extra))

    def test_the_fix_is_pushed_to_the_head_branch(self):
        self.commit_fix()
        self.assertEqual(self.push(), 0)
        self.assertEqual(self.remote_head(), self.git("rev-parse", "HEAD").strip())

    def test_a_force_push_that_dropped_the_head_is_not_undone(self):
        self.commit_fix()
        # The author dropped the head commit while the run was fixing it.
        subprocess.run(["git", "--git-dir", str(self.remote), "update-ref", "refs/heads/work", self.head + "^"],
                       check=True)
        self.assertEqual(self.push(), 1)
        self.assertEqual(self.remote_head(), self.git("rev-parse", self.head + "^").strip())

    def test_only_a_fix_on_the_head_goes_only_to_a_work_branch(self):
        self.assertEqual(self.push(), 1, "HEAD is not a fix commit")
        self.commit_fix()
        for ref in ("main", "refs/pull/7/head", "", "bad..name"):
            with self.subTest(ref=ref):
                # Refused by name, not only by the lease finding no such branch.
                self.assertIsNotNone(self.fix.push_refusal(ref, self.head, "main"))
                self.assertEqual(self.push(head_ref=ref), 1)
        self.assertIsNone(self.fix.push_refusal("work", self.head, "main"))
        self.assertEqual(self.push(base_ref="work"), 1, "the base branch is never pushed")
        self.assertEqual(self.push(head_sha="0" * 40), 1, "the fix must sit on the checked head")
        self.assertEqual(self.remote_head(), self.head)
        self.assertEqual(self.remote_head("main"), self.git("rev-parse", "main").strip())

    def test_the_token_never_reaches_the_command_line(self):
        command, environment = self.fix.push_command("work", self.head, "s3cret")
        self.assertIn(f"--force-with-lease=refs/heads/work:{self.head}", command)
        self.assertNotIn("--force", [part for part in command if not part.startswith("--force-with-lease=")])
        encoded = self.fix.basic_auth("s3cret")
        self.assertFalse(any("s3cret" in part or encoded in part for part in command))
        values = [environment[f"GIT_CONFIG_VALUE_{i}"] for i in range(int(environment["GIT_CONFIG_COUNT"]))]
        self.assertIn(f"AUTHORIZATION: basic {encoded}", values)
        self.assertIn(os.devnull, values, "repository hooks must not run with the token")



class PaperworkHistoryTests(unittest.TestCase):
    """Paperwork runs the corrective-history audit on every push, on the merge with main.

    It was the lane preflight's `make history-check`: seven minutes on a
    high-cpu runner, only on a requested lane, and attributing errors by the
    files a change touched, so a pull request that edited
    tests/client-fixes.toml failed for main's missing anchor rows (six lane
    runs, 2026-12-03..05). Paperwork now asks it in about fifteen seconds,
    beside its other checks, of the commit landing would make.
    """

    def setUp(self):
        self.paperwork = load_script("paperwork")
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        patch = mock.patch.object(self.paperwork, "ROOT", self.root)
        patch.start()
        self.addCleanup(patch.stop)

    def git(self, *args):
        return subprocess.run(["git", "-c", "user.name=t", "-c", "user.email=t@t", *args], cwd=self.root,
                              check=True, capture_output=True, text=True).stdout.strip()

    def commit(self, path, text, subject):
        (self.root / path).write_text(text, encoding="utf-8")
        self.git("add", "-A")
        self.git("commit", "-q", "-m", subject)
        return self.git("rev-parse", "HEAD")

    def started(self, merge_target="main"):
        launched = []
        real = subprocess.Popen

        def popen(argv, *args, **kwargs):
            if "validation.history" in argv:
                launched.append(argv)
                return mock.Mock()
            return real(argv, *args, **kwargs)

        with mock.patch.object(self.paperwork.subprocess, "Popen", side_effect=popen):
            _process, how = self.paperwork.start_history(merge_target)
        [argv] = launched
        return argv[argv.index("--merge-target") + 1], argv[argv.index("--candidate") + 1], how

    def test_the_audit_is_of_the_merge_with_the_targets_tip_against_that_tip(self):
        self.git("init", "-q", "-b", "main")
        self.commit("a.txt", "a\n", "base")
        self.git("checkout", "-q", "-b", "topic")
        head = self.commit("b.txt", "b\n", "feat: b")
        self.git("checkout", "-q", "main")
        tip = self.commit("c.txt", "c\n", "feat: c")
        self.git("checkout", "-q", "topic")
        against, candidate, how = self.started()
        self.assertEqual(against, tip)
        self.assertEqual(self.git("rev-parse", f"{candidate}^1", f"{candidate}^2").split(), [tip, head])
        self.assertEqual(sorted(self.git("ls-tree", "--name-only", candidate).split()), ["a.txt", "b.txt", "c.txt"])
        self.assertIn("merged with main", how)

    def test_a_branch_that_conflicts_with_main_is_judged_against_its_fork_point(self):
        self.git("init", "-q", "-b", "main")
        fork = self.commit("a.txt", "a\n", "base")
        self.git("checkout", "-q", "-b", "topic")
        head = self.commit("a.txt", "topic\n", "feat: topic")
        self.git("checkout", "-q", "main")
        self.commit("a.txt", "main\n", "feat: main")
        self.git("checkout", "-q", "topic")
        self.assertEqual(self.started()[:2], (fork, head))

    def result(self, returncode, output):
        process = mock.Mock(returncode=returncode)
        process.communicate.return_value = (output, None)
        return self.paperwork.check_history((process, "merged with origin/main"), 0.0)

    def test_only_the_changes_own_errors_fail_and_mains_are_a_note(self):
        standing = ("history errors already on abc -- reported, NOT failing this change; the landing "
                    "check on abc owns them:\n  - [on abc] corrective client commit 1234abcd needs a "
                    "tests/client-fixes.toml anchor row: fix(client): x\n")
        own = "historical regression coverage is incomplete:\n  - client fix commit 99 is anchored more than once\n"
        self.assertTrue(self.result(0, "history ok: 1 corrective commits\n").ok)
        noted = self.result(0, standing + "history ok: 1 corrective commits\n")
        self.assertTrue(noted.ok)
        self.assertTrue(noted.warn)
        self.assertIn("1234abcd", noted.detail)
        failed = self.result(1, standing + own)
        self.assertFalse(failed.ok)
        self.assertIn("anchored more than once", failed.detail)
        self.assertNotIn("1234abcd", failed.detail)

    def test_paperwork_starts_the_audit_before_its_other_checks_and_reports_it(self):
        source = (ROOT / "scripts/paperwork").read_text(encoding="utf-8")
        main = source.split("def main(", 1)[1]
        self.assertLess(main.index("history = start_history(args.merge_target)"), main.index("check_catalog()"))
        self.assertIn("results.append(check_history(history, started))", main)
        preflight = job(LANE, "preflight")
        self.assertNotIn("history-check", preflight)


if __name__ == "__main__":
    unittest.main()
