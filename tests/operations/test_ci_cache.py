from __future__ import annotations

import os
from pathlib import Path
import re
import runpy
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]

# The fleet registry reaches every workflow through one repository variable,
# and every use carries the same fallback so an unset variable can never
# resolve to Docker Hub (an empty registry means docker.io to `docker login`
# and to `docker/login-action`).
FLEET_REGISTRY_EXPR = "${{ vars.FLEET_REGISTRY || 'fleet-registry.unset.invalid' }}"


def duplicate_mapping_keys(path: Path) -> list[tuple[int, str]]:
    """Find repeated plain keys in the GitHub YAML subset used by this repo."""
    contexts: list[tuple[int, set[str]]] = []
    duplicate_keys: list[tuple[int, str]] = []
    block_scalar_indent: int | None = None

    for line_number, raw_line in enumerate(
        path.read_text(encoding="utf-8").splitlines(), start=1
    ):
        if not raw_line.strip() or raw_line.lstrip().startswith("#"):
            continue
        indent = len(raw_line) - len(raw_line.lstrip(" "))
        if block_scalar_indent is not None:
            if indent > block_scalar_indent:
                continue
            block_scalar_indent = None
        if raw_line.strip() == "---":
            contexts.clear()
            continue

        content = raw_line[indent:]
        sequence_item = content.startswith("- ")
        if sequence_item:
            content = content[2:]
            contexts[:] = [context for context in contexts if context[0] <= indent]
            mapping_indent = indent + 2
            contexts.append((mapping_indent, set()))
        else:
            mapping_indent = indent
            contexts[:] = [
                context for context in contexts if context[0] <= mapping_indent
            ]
            if not contexts or contexts[-1][0] != mapping_indent:
                contexts.append((mapping_indent, set()))

        match = re.match(r"([A-Za-z0-9_-]+):(?:\s|$)", content)
        if match is None:
            continue
        key = match.group(1)
        seen = contexts[-1][1]
        if key in seen:
            duplicate_keys.append((line_number, key))
        seen.add(key)
        value = content[match.end() :].strip()
        if value.startswith(("|", ">")):
            block_scalar_indent = indent

    return duplicate_keys


class CiCacheContractCase(unittest.TestCase):
    def test_github_yaml_has_no_duplicate_mapping_keys(self):
        paths = sorted((ROOT / ".forgejo/workflows").glob("*.y*ml"))
        paths.extend(sorted((ROOT / ".github/actions").glob("*/action.y*ml")))
        failures = {
            str(path.relative_to(ROOT)): duplicates
            for path in paths
            if (duplicates := duplicate_mapping_keys(path))
        }
        self.assertEqual(failures, {})

    def test_cargo_cache_is_local_on_every_self_hosted_runner(self):
        action = (ROOT / ".github/actions/cargo-cache/action.yml").read_text(
            encoding="utf-8"
        )
        prepare = (ROOT / "scripts/ci-cargo-cache-prepare").read_text(
            encoding="utf-8"
        )
        workflow = (ROOT / ".forgejo/workflows/ci.yml").read_text(encoding="utf-8")

        # The bound cannot be conditional on a rollout flag. It was, and the
        # flag was never set, so every job took the unbounded hosted path into
        # a runner cache server that evicts nothing.
        self.assertIn('"${RUNNER_ENVIRONMENT:-}" = github-hosted', action)
        self.assertIn('[ -z "${RUNNER_TOOL_CACHE:-}" ]', action)
        self.assertIn('[ ! -d "$RUNNER_TOOL_CACHE" ]', action)
        self.assertIn(
            'RUNNER_TOOL_CACHE="$GITHUB_WORKSPACE/.runner-tool-cache"', action
        )
        self.assertIn(
            'echo "RUNNER_TOOL_CACHE=$RUNNER_TOOL_CACHE" >> "$GITHUB_ENV"', action
        )
        self.assertNotIn('"$EXECUTION_MODE"', action)
        self.assertNotIn('"$PERSISTENT_ELIGIBLE"', action)
        self.assertNotIn("inputs.execution-mode", action)
        self.assertNotIn("inputs.persistent-eligible", action)
        self.assertIn("scripts/ci-runner-cache-audit", action)
        self.assertIn("scripts/ci-cargo-cache-prepare", action)
        # Container (root) and host (runner user) executors on one runner
        # never share a cache root, so neither can own the other's lanes.
        self.assertIn('runner_name="${runner_name}-uid$(id -u)"', action)
        self.assertIn("ensure_child_directory", prepare)
        self.assertIn("plurx-ci", prepare)
        self.assertIn("toolchain=$(rustc -Vv", action)
        self.assertIn("CARGO_INCREMENTAL=0", action)
        self.assertIn("uses: https://github.com/Swatinem/rust-cache@49a0bdc70d2e1b713ca9e2869b211fcce03d3c1c", action)
        self.assertNotIn("uses: https://github.com/Swatinem/rust-cache@49a0bdc70d2e1b713ca9e2869b211fcce03d3c1c", workflow)
        self.assertIn("needs.scope.outputs.execution_mode", workflow)
        self.assertNotIn('$CARGO_TARGET_DIR/${{ matrix.target }}', workflow)
        self.assertEqual(
            workflow.count("uses: ./.github/actions/cargo-cache\n"),
            workflow.count("uses: ./.github/actions/cargo-cache-finalize\n"),
        )
        self.assertNotIn("persistent-eligible", workflow)
        for caller in (
            ".forgejo/workflows/ci.yml",
            ".forgejo/workflows/effort-ci.yml",
            ".forgejo/workflows/store-shards.yml",
            ".forgejo/workflows/cluster-store-backstop.yml",
        ):
            text = (ROOT / caller).read_text(encoding="utf-8")
            self.assertNotIn("persistent-eligible", text)
            self.assertNotIn("          execution-mode:", text)
        effort = (ROOT / ".forgejo/workflows/effort-ci.yml").read_text(
            encoding="utf-8"
        )
        self.assertEqual(
            effort.count("uses: ./.github/actions/cargo-cache\n"),
            effort.count("uses: ./.github/actions/cargo-cache-finalize\n"),
        )
        for lane in (
            "rust-gate",
            "cluster-store-legacy",
            "cluster-topology",
            "cluster-wal",
            "cluster-daemon",
        ):
            self.assertIn(f"lane: {lane}", workflow)

    def test_host_workspace_coverage_sets_up_rust_before_cargo_cache(self):
        workflow = (ROOT / ".forgejo/workflows/ci.yml").read_text(encoding="utf-8")
        job = workflow.split("\n  rust_coverage:\n", 1)[1].split(
            "\n  rust_coverage_report:\n", 1
        )[0]
        self.assertRegex(
            job,
            r"(?s)uses: https://github\.com/dtolnay/rust-toolchain@[0-9a-f]{40}"
            r"[^\n]*\n.*?uses: \./\.github/actions/cargo-cache\n"
            r"        with:\n          lane: coverage\n",
        )

    def test_cache_pruner_is_bounded_to_the_runner_tool_cache(self):
        script = ROOT / "scripts/ci-cache-prune"
        subprocess.run(["bash", "-n", str(script)], check=True)
        with tempfile.TemporaryDirectory() as raw_directory:
            tool_cache = Path(raw_directory) / "tool"
            tool_cache.mkdir()
            fake_bin = tool_cache / "bin"
            fake_bin.mkdir()
            fake_df = fake_bin / "df"
            fake_df.write_text(
                "#!/bin/sh\n"
                "printf '%s\\n' "
                "'Filesystem 1024-blocks Used Available Capacity Mounted' "
                "'fixture 524288000 104857600 419430400 20% /fixture'\n",
                encoding="utf-8",
            )
            fake_df.chmod(0o755)
            cache_root = (
                tool_cache / "plurx-ci/cargo/runner-01/rust-1.97.1"
            )
            target = cache_root / "rust-gate/target"
            target.mkdir(parents=True)
            (target / "proof").write_bytes(b"cache")
            summary = tool_cache / "summary.md"
            environment = os.environ.copy()
            environment.update(
                {
                    "GITHUB_STEP_SUMMARY": str(summary),
                    "PATH": f"{fake_bin}{os.pathsep}{environment['PATH']}",
                    "RUNNER_TOOL_CACHE": str(tool_cache),
                }
            )

            subprocess.run(
                [str(script), str(cache_root), "1"],
                check=True,
                env=environment,
            )
            rejected = subprocess.run(
                [str(script), str(tool_cache / "unrelated"), "1"],
                env=environment,
                capture_output=True,
                text=True,
            )

            self.assertTrue(target.is_dir())
            self.assertIn("prune decision: `within-budget`", summary.read_text())
            self.assertNotEqual(rejected.returncode, 0)
            self.assertIn("cache root does not exist", rejected.stderr)

            victim = tool_cache / "victim"
            victim.mkdir()
            (victim / "proof").write_text("outside cache", encoding="utf-8")
            escaped = str(cache_root / "../../../../victim")
            prefix_confusion = Path(f"{tool_cache}-other")
            confused_root = prefix_confusion / "plurx-ci/cargo/runner/rust-1.2.3"
            confused_root.mkdir(parents=True)
            symlink_root = cache_root.parent / "rust-9.9.9"
            symlink_root.symlink_to(victim, target_is_directory=True)
            for unsafe in (escaped, str(confused_root), str(symlink_root)):
                with self.subTest(unsafe=unsafe):
                    result = subprocess.run(
                        [str(script), unsafe, "1"],
                        env=environment,
                        capture_output=True,
                        text=True,
                    )
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn("refusing unsafe cache root", result.stderr)
                    self.assertTrue((victim / "proof").is_file())

    def test_cargo_cache_prepare_rejects_every_child_symlink(self):
        script = ROOT / "scripts/ci-cargo-cache-prepare"
        subprocess.run(["bash", "-n", str(script)], check=True)

        components = {
            "runner": "plurx-ci/cargo/runner-01",
            "toolchain": "plurx-ci/cargo/runner-01/rust-1.97.1",
            "cargo-home": (
                "plurx-ci/cargo/runner-01/rust-1.97.1/cargo-home"
            ),
            "lane": "plurx-ci/cargo/runner-01/rust-1.97.1/rust-gate",
            "target": (
                "plurx-ci/cargo/runner-01/rust-1.97.1/rust-gate/target"
            ),
            "marker": (
                "plurx-ci/cargo/runner-01/rust-1.97.1/"
                "rust-gate/.last-used"
            ),
        }
        for name, relative in components.items():
            with (
                self.subTest(component=name),
                tempfile.TemporaryDirectory() as raw,
            ):
                fixture = Path(raw)
                tool_cache = fixture / "tool"
                tool_cache.mkdir()
                victim_directory = fixture / "victim"
                victim_directory.mkdir()
                victim_file = fixture / "victim-marker"
                victim_file.write_text("outside cache", encoding="utf-8")
                candidate = tool_cache / relative
                candidate.parent.mkdir(parents=True)
                if name == "marker":
                    candidate.symlink_to(victim_file)
                else:
                    candidate.symlink_to(
                        victim_directory, target_is_directory=True
                    )

                result = subprocess.run(
                    [
                        str(script),
                        str(tool_cache),
                        "runner-01",
                        "1.97.1",
                        "rust-gate",
                    ],
                    capture_output=True,
                    text=True,
                )

                self.assertNotEqual(result.returncode, 0)
                self.assertIn("refusing symbolic-link cache", result.stderr)
                self.assertEqual(
                    victim_file.read_text(encoding="utf-8"), "outside cache"
                )
                self.assertEqual(list(victim_directory.iterdir()), [])

    def test_cargo_cache_prepare_returns_canonical_bounded_paths(self):
        script = ROOT / "scripts/ci-cargo-cache-prepare"
        with tempfile.TemporaryDirectory() as raw:
            tool_cache = Path(raw) / "tool"
            tool_cache.mkdir()
            result = subprocess.run(
                [
                    str(script),
                    str(tool_cache),
                    "runner-01",
                    "1.97.1",
                    "rust-gate",
                ],
                check=True,
                capture_output=True,
                text=True,
            )

            cache_root, target_dir, cargo_home, marker = map(
                Path, result.stdout.splitlines()
            )
            expected_root = (
                tool_cache / "plurx-ci/cargo/runner-01/rust-1.97.1"
            ).resolve()
            self.assertEqual(cache_root, expected_root)
            self.assertEqual(target_dir, expected_root / "rust-gate/target")
            self.assertEqual(cargo_home, expected_root / "cargo-home")
            self.assertEqual(marker, expected_root / "rust-gate/.last-used")
            self.assertTrue(target_dir.is_dir())
            self.assertTrue(cargo_home.is_dir())
            self.assertTrue(marker.is_file())
            subprocess.run(
                [
                    str(ROOT / "scripts/ci-cargo-cache-refresh"),
                    str(cache_root),
                    str(marker),
                ],
                check=True,
            )

    def test_cargo_cache_refresh_rejects_post_job_symlink_swaps(self):
        prepare = ROOT / "scripts/ci-cargo-cache-prepare"
        refresh = ROOT / "scripts/ci-cargo-cache-refresh"
        subprocess.run(["bash", "-n", str(refresh)], check=True)

        for component in ("cargo-home", "lane", "target", "marker"):
            with (
                self.subTest(component=component),
                tempfile.TemporaryDirectory() as raw,
            ):
                fixture = Path(raw)
                tool_cache = fixture / "tool"
                tool_cache.mkdir()
                prepared = subprocess.run(
                    [
                        str(prepare),
                        str(tool_cache),
                        "runner-01",
                        "1.97.1",
                        "rust-gate",
                    ],
                    check=True,
                    capture_output=True,
                    text=True,
                )
                cache_root, target, cargo_home, marker = map(
                    Path, prepared.stdout.splitlines()
                )
                lane = target.parent
                victim_directory = fixture / "victim"
                victim_directory.mkdir()
                victim_marker = fixture / "victim-marker"
                victim_marker.write_text("outside cache", encoding="utf-8")

                if component == "cargo-home":
                    cargo_home.rmdir()
                    cargo_home.symlink_to(
                        victim_directory, target_is_directory=True
                    )
                elif component == "lane":
                    marker.unlink()
                    target.rmdir()
                    lane.rmdir()
                    lane.symlink_to(victim_directory, target_is_directory=True)
                elif component == "target":
                    target.rmdir()
                    target.symlink_to(
                        victim_directory, target_is_directory=True
                    )
                else:
                    marker.unlink()
                    marker.symlink_to(victim_marker)

                result = subprocess.run(
                    [str(refresh), str(cache_root), str(marker)],
                    capture_output=True,
                    text=True,
                )

                self.assertNotEqual(result.returncode, 0)
                self.assertIn("missing or symbolic", result.stderr)
                self.assertEqual(
                    victim_marker.read_text(encoding="utf-8"), "outside cache"
                )
                self.assertEqual(list(victim_directory.iterdir()), [])

    def test_cache_pruner_reports_a_reserve_it_cannot_restore(self):
        """Every Cargo byte this root may delete goes, and the shortfall that
        remains is reported, not made a red job: what holds the rest of the
        disk is outside this cache, and the build is guarded by
        `ci-require-disk` before it starts."""
        script = ROOT / "scripts/ci-cache-prune"
        with tempfile.TemporaryDirectory() as raw_directory:
            tool_cache = Path(raw_directory) / "tool"
            tool_cache.mkdir()
            fake_bin = tool_cache / "bin"
            fake_bin.mkdir()
            fake_df = fake_bin / "df"
            fake_df.write_text(
                "#!/bin/sh\n"
                "printf '%s\\n' "
                "'Filesystem 1024-blocks Used Available Capacity Mounted' "
                "'fixture 524288000 523239424 1048576 99% /fixture'\n",
                encoding="utf-8",
            )
            fake_df.chmod(0o755)
            runner_root = tool_cache / "plurx-ci/cargo/runner-01"
            cache_root = runner_root / "rust-1.97.1"
            target = cache_root / "rust-gate/target"
            target.mkdir(parents=True)
            (target / "proof").write_bytes(b"cache")
            stale = runner_root / "rust-1.96.0/stale/target"
            stale.mkdir(parents=True)
            environment = os.environ.copy()
            environment.update(
                {
                    "PATH": f"{fake_bin}{os.pathsep}{environment['PATH']}",
                    "RUNNER_TOOL_CACHE": str(tool_cache),
                }
            )

            result = subprocess.run(
                [str(script), str(cache_root), "1"],
                env=environment,
                capture_output=True,
                text=True,
            )

            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("::warning::", result.stdout)
            self.assertIn("reserve after the Cargo cache gave up everything it may", result.stdout)
            self.assertFalse((runner_root / "rust-1.96.0").exists())
            self.assertFalse(target.exists())

    def test_cache_pruner_uses_explicit_lru_markers(self):
        script = ROOT / "scripts/ci-cache-prune"
        with tempfile.TemporaryDirectory() as raw_directory:
            tool_cache = Path(raw_directory) / "tool"
            fake_bin = tool_cache / "bin"
            fake_bin.mkdir(parents=True)
            fake_df = fake_bin / "df"
            fake_df.write_text(
                "#!/bin/sh\n"
                "printf '%s\\n' "
                "'Filesystem 1024-blocks Used Available Capacity Mounted' "
                "'fixture 524288000 104857600 419430400 20% /fixture'\n",
                encoding="utf-8",
            )
            fake_df.chmod(0o755)
            fake_du = fake_bin / "du"
            fake_du.write_text(
                "#!/bin/sh\n"
                "if [ -d \"$STALE_TARGET\" ] && [ -d \"$HOT_TARGET\" ]; then\n"
                "  printf '2097152 %s\\n' \"$2\"\n"
                "else\n"
                "  printf '1 %s\\n' \"$2\"\n"
                "fi\n",
                encoding="utf-8",
            )
            fake_du.chmod(0o755)
            cache_root = tool_cache / "plurx-ci/cargo/runner-01/rust-1.97.1"
            stale_target = cache_root / "stale/target"
            hot_target = cache_root / "hot/target"
            stale_target.mkdir(parents=True)
            hot_target.mkdir(parents=True)
            stale_marker = stale_target.parent / ".last-used"
            hot_marker = hot_target.parent / ".last-used"
            stale_marker.touch()
            hot_marker.touch()
            os.utime(stale_marker, (1_000_000_000, 1_000_000_000))
            os.utime(hot_marker, (2_000_000_000, 2_000_000_000))
            environment = os.environ.copy()
            environment.update(
                {
                    "HOT_TARGET": str(hot_target),
                    "PATH": f"{fake_bin}{os.pathsep}{environment['PATH']}",
                    "RUNNER_TOOL_CACHE": str(tool_cache),
                    "STALE_TARGET": str(stale_target),
                }
            )

            subprocess.run(
                [str(script), str(cache_root), "1"],
                check=True,
                env=environment,
            )

            self.assertFalse(stale_target.exists())
            self.assertTrue(hot_target.is_dir())

    def test_cache_pruner_drops_the_compiler_cache_after_lane_targets(self):
        script = ROOT / "scripts/ci-cache-prune"
        with tempfile.TemporaryDirectory() as raw_directory:
            tool_cache = Path(raw_directory) / "tool"
            fake_bin = tool_cache / "bin"
            fake_bin.mkdir(parents=True)
            (fake_bin / "df").write_text(
                "#!/bin/sh\n"
                "printf '%s\\n' "
                "'Filesystem 1024-blocks Used Available Capacity Mounted' "
                "'fixture 524288000 104857600 419430400 20% /fixture'\n",
                encoding="utf-8",
            )
            # Over budget while either the lane target or sccache remains.
            (fake_bin / "du").write_text(
                "#!/bin/sh\n"
                "if [ -d \"$LANE_TARGET\" ] || [ -d \"$SCCACHE\" ]; then\n"
                "  printf '2097152 %s\\n' \"$2\"\n"
                "else\n"
                "  printf '1 %s\\n' \"$2\"\n"
                "fi\n",
                encoding="utf-8",
            )
            for tool in ("df", "du"):
                (fake_bin / tool).chmod(0o755)
            cache_root = tool_cache / "plurx-ci/cargo/runner-01/rust-1.97.1"
            lane_target = cache_root / "compile/target"
            sccache = cache_root / "sccache"
            registry = cache_root / "cargo-home/registry/cache"
            for path in (lane_target, sccache, registry):
                path.mkdir(parents=True)
            environment = os.environ.copy()
            environment.update(
                {
                    "LANE_TARGET": str(lane_target),
                    "SCCACHE": str(sccache),
                    "PATH": f"{fake_bin}{os.pathsep}{environment['PATH']}",
                    "RUNNER_TOOL_CACHE": str(tool_cache),
                }
            )

            subprocess.run([str(script), str(cache_root), "1"], check=True, env=environment)

            self.assertFalse(lane_target.exists())
            self.assertFalse(sccache.exists())
            self.assertTrue(registry.is_dir())

            # Lane targets go first: when dropping the target is enough, the
            # compiler cache stays.
            lane_target.mkdir(parents=True)
            sccache.mkdir()
            environment["SCCACHE"] = str(cache_root / "absent")
            subprocess.run([str(script), str(cache_root), "1"], check=True, env=environment)

            self.assertFalse(lane_target.exists())
            self.assertTrue(sccache.is_dir())

    def _shared_budget_fixture(self, directory, sizes_kb):
        """A runner whose job container (uid0) and host executor (uid1000) keep
        sibling roots; `du` reports each root's size from `sizes_kb` while its
        stale lane exists, and 1 KiB once that lane is gone."""
        tool_cache = Path(directory) / "tool"
        fake_bin = tool_cache / "bin"
        fake_bin.mkdir(parents=True)
        (fake_bin / "df").write_text(
            "#!/bin/sh\n"
            "printf '%s\\n' "
            "'Filesystem 1024-blocks Used Available Capacity Mounted' "
            "'fixture 524288000 104857600 419430400 20% /fixture'\n",
            encoding="utf-8",
        )
        cargo = tool_cache / "plurx-ci/cargo"
        lines = ["#!/bin/sh", 'case "$2" in']
        for name, size in sizes_kb.items():
            (cargo / name / "rust-1.97.1/stale/target").mkdir(parents=True)
            # The pruner measures canonical paths (macOS: /var -> /private/var).
            root = (cargo / name).resolve()
            lines.append(
                f'  "{root}") if [ -d "{root}/rust-1.97.1/stale/target" ]; '
                f"then echo \"{size} $2\"; else echo \"1 $2\"; fi ;;"
            )
        lines += ['  *) echo "1 $2" ;;', "esac", ""]
        (fake_bin / "du").write_text("\n".join(lines), encoding="utf-8")
        for tool in ("df", "du"):
            (fake_bin / tool).chmod(0o755)
        environment = os.environ.copy()
        environment.update(
            {
                "PATH": f"{fake_bin}{os.pathsep}{environment['PATH']}",
                "RUNNER_TOOL_CACHE": str(tool_cache),
            }
        )
        return cargo, environment

    def test_cache_pruner_shares_one_budget_across_executor_uids(self):
        script = ROOT / "scripts/ci-cache-prune"
        gib = 1024 * 1024
        with tempfile.TemporaryDirectory() as raw_directory:
            # Each root alone is inside the 30 GiB budget; together they are not.
            cargo, environment = self._shared_budget_fixture(
                raw_directory,
                {"runner-01-uid0": 27 * gib, "runner-01-uid1000": 27 * gib},
            )
            own = cargo / "runner-01-uid1000"

            result = subprocess.run(
                [str(script), str(own / "rust-1.97.1"), "30"],
                env=environment,
                capture_output=True,
                text=True,
            )

            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertFalse((own / "rust-1.97.1/stale/target").exists())
            # The other executor's root is counted, never deleted from here.
            self.assertTrue(
                (cargo / "runner-01-uid0/rust-1.97.1/stale/target").is_dir()
            )
            self.assertNotIn("::warning::", result.stdout)

    def test_cache_pruner_reports_a_sibling_it_cannot_bring_under_budget(self):
        script = ROOT / "scripts/ci-cache-prune"
        gib = 1024 * 1024
        with tempfile.TemporaryDirectory() as raw_directory:
            cargo, environment = self._shared_budget_fixture(
                raw_directory,
                {"runner-01-uid0": 40 * gib, "runner-01-uid1000": 2 * gib},
            )
            own = cargo / "runner-01-uid1000"

            result = subprocess.run(
                [str(script), str(own / "rust-1.97.1"), "30"],
                env=environment,
                capture_output=True,
                text=True,
            )

            # This root gave up what it may delete; the reserve holds, so the
            # job runs and the sibling's own next prune restores the total.
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertFalse((own / "rust-1.97.1/stale/target").exists())
            self.assertTrue(
                (cargo / "runner-01-uid0/rust-1.97.1/stale/target").is_dir()
            )
            self.assertIn("::warning::", result.stdout)
            self.assertIn("other executors", result.stdout)

    def test_cache_pruner_counts_only_its_own_runner_as_a_sibling(self):
        script = ROOT / "scripts/ci-cache-prune"
        gib = 1024 * 1024
        with tempfile.TemporaryDirectory() as raw_directory:
            cargo, environment = self._shared_budget_fixture(
                raw_directory,
                {
                    "runner-01-uid1000": 2 * gib,
                    "runner-010-uid0": 40 * gib,
                    "runner-02-uid0": 40 * gib,
                    "runner-01-uid0x": 40 * gib,
                    "runner-01": 40 * gib,
                },
            )
            own = cargo / "runner-01-uid1000"

            result = subprocess.run(
                [str(script), str(own / "rust-1.97.1"), "30"],
                env=environment,
                capture_output=True,
                text=True,
            )

            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue((own / "rust-1.97.1/stale/target").is_dir())
            self.assertNotIn("::warning::", result.stdout)

    def test_buildkit_state_is_named_bounded_and_registry_aware(self):
        action = (ROOT / ".github/actions/buildx-cache/action.yml").read_text(
            encoding="utf-8"
        )
        workflow = (ROOT / ".forgejo/workflows/ci.yml").read_text(encoding="utf-8")

        self.assertIn("keep-state: true", action)
        self.assertIn('"${RUNNER_ENVIRONMENT:-}" = github-hosted', action)
        self.assertNotIn('"$EXECUTION_MODE"', action)
        self.assertNotIn('"$PERSISTENT_ELIGIBLE"', action)
        self.assertNotIn("inputs.execution-mode", action)
        self.assertNotIn("inputs.persistent-eligible", action)
        self.assertIn("builder_name=plurx-$runner_name", action)
        self.assertNotIn("plurx-$runner_name-$CACHE_LANE", action)
        self.assertIn("buildkitd-config-inline:", action)
        self.assertNotIn("buildkitd.toml", action)
        self.assertIn('[registry."%s"]' % FLEET_REGISTRY_EXPR, action)
        self.assertIn("http = true", action)
        self.assertIn(
            'run: scripts/ci-buildkit-prune "$BUILDER_NAME" 50', workflow
        )
        self.assertIn("scope=package-compile-{0}", workflow)
        self.assertIn("mode=max,scope=package-compile-{0}", workflow)
        self.assertIn("scope=package-runtime-{0}", workflow)
        self.assertIn("mode=min,scope=package-runtime-{0}", workflow)
        self.assertNotIn("persistent-eligible", workflow)

    def test_buildkit_pruner_enforces_hostwide_budget_and_reserve(self):
        script = ROOT / "scripts/ci-buildkit-prune"
        subprocess.run(["bash", "-n", str(script)], check=True)
        with tempfile.TemporaryDirectory() as raw_directory:
            fixture = Path(raw_directory)
            docker_root = fixture / "docker-root"
            fake_bin = fixture / "bin"
            docker_root.mkdir()
            fake_bin.mkdir()
            marker = fixture / "pruned"
            log = fixture / "docker.log"

            fake_docker = fake_bin / "docker"
            fake_docker.write_text(
                "#!/bin/sh\n"
                "if [ \"$1\" = info ]; then\n"
                "  printf '%s\\n' \"$DOCKER_ROOT_FIXTURE\"\n"
                "elif [ \"$1 $2\" = 'buildx du' ]; then\n"
                "  if [ -f \"$DOCKER_PRUNED\" ]; then size=$DU_AFTER_BYTES; "
                "else size=$DU_BEFORE_BYTES; fi\n"
                "  printf '{\"Size\":\"%s\"}\\n' \"$size\"\n"
                "elif [ \"$1 $2\" = 'buildx prune' ]; then\n"
                "  printf '%s\\n' \"$@\" > \"$DOCKER_LOG\"\n"
                "  touch \"$DOCKER_PRUNED\"\n"
                "else\n"
                "  exit 97\n"
                "fi\n",
                encoding="utf-8",
            )
            fake_docker.chmod(0o755)

            fake_df = fake_bin / "df"
            fake_df.write_text(
                "#!/bin/sh\n"
                "if [ -f \"$DOCKER_PRUNED\" ]; then "
                "available=$AFTER_AVAILABLE_KB; else available=52428800; fi\n"
                "printf '%s\\n' "
                "'Filesystem 1024-blocks Used Available Capacity Mounted'\n"
                "printf 'fixture 1073741824 1 %s 1%% /fixture\\n' \"$available\"\n",
                encoding="utf-8",
            )
            fake_df.chmod(0o755)

            summary = fixture / "summary.md"
            environment = os.environ.copy()
            environment.update(
                {
                    "AFTER_AVAILABLE_KB": "314572800",
                    "DOCKER_LOG": str(log),
                    "DOCKER_PRUNED": str(marker),
                    "DOCKER_ROOT_FIXTURE": str(docker_root),
                    "DU_AFTER_BYTES": str(40 * 1024**3),
                    "DU_BEFORE_BYTES": str(60 * 1024**3),
                    "GITHUB_STEP_SUMMARY": str(summary),
                    "PATH": f"{fake_bin}{os.pathsep}{environment['PATH']}",
                }
            )

            subprocess.run(
                [str(script), "plurx-runner-01", "50"],
                check=True,
                env=environment,
            )

            arguments = log.read_text(encoding="utf-8").splitlines()
            self.assertIn("--max-used-space", arguments)
            self.assertEqual(
                arguments[arguments.index("--max-used-space") + 1],
                str(50 * 1024**3),
            )
            self.assertIn("--min-free-space", arguments)
            # 20 % of this 1 TiB disk would be 205 GiB, more than a builder
            # cache can free; capped at 40 GiB as `ci-cache-prune` caps it.
            self.assertEqual(
                arguments[arguments.index("--min-free-space") + 1],
                str(40 * 1024**3),
            )
            self.assertIn(
                "filesystem floor: 41943040 KiB", summary.read_text()
            )

            # A small host can lower the lane limit, and a larger setting
            # still respects the workflow's reviewed ceiling.
            for ceiling, expected in [(10, 10), (75, 50)]:
                subprocess.run(
                    [str(script), "plurx-runner-01", "50"],
                    check=True,
                    env={**environment, "PLURX_CI_BUILDKIT_MAX_GB": str(ceiling),
                         "DU_AFTER_BYTES": str(5 * 1024**3)},
                )
                arguments = log.read_text(encoding="utf-8").splitlines()
                self.assertEqual(arguments[arguments.index("--max-used-space") + 1],
                                 str(expected * 1024**3))

            marker.unlink()
            environment.update(
                {
                    "AFTER_AVAILABLE_KB": "1048576",
                    "DU_AFTER_BYTES": str(60 * 1024**3),
                }
            )
            failed = subprocess.run(
                [str(script), "plurx-runner-01", "50"],
                env=environment,
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(failed.returncode, 0)
            self.assertIn("remains over", failed.stderr)

            unsafe = subprocess.run(
                [str(script), "../../foreign-builder", "50"],
                env=environment,
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(unsafe.returncode, 0)
            self.assertIn("unsafe builder name", unsafe.stderr)

    def test_buildkit_usage_reads_the_units_buildx_actually_prints(self):
        """buildx 0.30.1 prints `"Size":"8.192kB"`, not a byte count.

        The parser wanted digits, so every record was rejected with `BuildKit
        returned an invalid disk-usage size` and the arm64 package lane failed
        after its build had succeeded. Both spellings are read now, and the
        totals still have to decide the budget correctly.
        """
        script = ROOT / "scripts/ci-buildkit-prune"
        with tempfile.TemporaryDirectory() as raw_directory:
            fixture = Path(raw_directory)
            docker_root = fixture / "docker-root"
            docker_root.mkdir()
            fake_bin = fixture / "bin"
            fake_bin.mkdir()
            marker = fixture / "pruned"
            log = fixture / "docker.log"

            fake_docker = fake_bin / "docker"
            fake_docker.write_text(
                "#!/bin/sh\n"
                "if [ \"$1\" = info ]; then\n"
                "  printf '%s\\n' \"$DOCKER_ROOT_FIXTURE\"\n"
                "elif [ \"$1 $2\" = 'buildx du' ]; then\n"
                "  if [ -f \"$DOCKER_PRUNED\" ]; then printf '%s\\n' "
                "\"$DU_AFTER\"; else printf '%s\\n' \"$DU_BEFORE\"; fi\n"
                "elif [ \"$1 $2\" = 'buildx prune' ]; then\n"
                "  printf '%s\\n' \"$@\" > \"$DOCKER_LOG\"\n"
                "  touch \"$DOCKER_PRUNED\"\n"
                "else\n"
                "  exit 97\n"
                "fi\n",
                encoding="utf-8",
            )
            fake_docker.chmod(0o755)
            fake_df = fake_bin / "df"
            fake_df.write_text(
                "#!/bin/sh\n"
                "printf '%s\\n' "
                "'Filesystem 1024-blocks Used Available Capacity Mounted'\n"
                "printf 'fixture 1073741824 1 838860800 1%% /fixture\\n'\n",
                encoding="utf-8",
            )
            fake_df.chmod(0o755)

            summary = fixture / "summary.md"
            record = '{{"Description":"[build 2/4]","Size":"{0}","Type":"regular"}}'
            environment = os.environ.copy()
            environment.update(
                {
                    "DOCKER_LOG": str(log),
                    "DOCKER_PRUNED": str(marker),
                    "DOCKER_ROOT_FIXTURE": str(docker_root),
                    # 30 GB + 31 GB decimal = 61e9 bytes, over a 50 GiB budget.
                    "DU_BEFORE": "\n".join(
                        (record.format("30GB"), record.format("31GB"))
                    ),
                    # 8.192kB is verbatim what buildx 0.30.1 printed on media1.
                    "DU_AFTER": "\n".join(
                        (record.format("20GB"), record.format("8.192kB"))
                    ),
                    "GITHUB_STEP_SUMMARY": str(summary),
                    "PATH": f"{fake_bin}{os.pathsep}{environment['PATH']}",
                }
            )

            result = subprocess.run(
                [str(script), "plurx-runner-01", "50"],
                env=environment,
                capture_output=True,
                text=True,
            )

            self.assertEqual(result.returncode, 0, result.stderr)
            report = summary.read_text()
            # 61e9 bytes is 58174 MiB; 20000008192 is 19073 MiB.
            self.assertIn("before: 58174 MiB cache", report)
            self.assertIn("after: 19073 MiB cache", report)

            # And a builder still over budget in those units still fails.
            marker.unlink()
            environment["DU_AFTER"] = record.format("60GB")
            failed = subprocess.run(
                [str(script), "plurx-runner-01", "50"],
                env=environment,
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(failed.returncode, 0)
            self.assertIn("remains over", failed.stderr)

    def test_buildkit_reserve_is_measured_in_the_builder_and_never_below_a_job(self):
        """`gha-lab1-plurx-heavy-01`, 2026-12-19: the runner could not enter
        the Docker root, so the builder was held to its 50 GiB budget with no
        reserve at all, and on a 117 GiB guest it left 22G free. Every Rust
        job after it was refused for want of 25. The reserve is read where
        BuildKit writes -- inside its own container -- and is at least the 25
        GiB a job needs; a shortfall left after pruning is a warning about the
        host, never a red packaging job."""
        script = ROOT / "scripts/ci-buildkit-prune"
        with tempfile.TemporaryDirectory() as raw_directory:
            fixture = Path(raw_directory)
            fake_bin = fixture / "bin"
            fake_bin.mkdir()
            marker = fixture / "pruned"
            log = fixture / "docker.log"
            fake_docker = fake_bin / "docker"
            fake_docker.write_text(
                "#!/bin/sh\n"
                "if [ \"$1\" = info ]; then\n"
                "  printf '%s\\n' \"$DOCKER_ROOT_FIXTURE\"\n"
                "elif [ \"$1 $2\" = 'exec buildx_buildkit_plurx-runner-010' ]; then\n"
                "  [ \"$3 $4 $5\" = 'df -Pk /var/lib/buildkit' ] || exit 96\n"
                "  if [ -f \"$DOCKER_PRUNED\" ]; then available=$AFTER_AVAILABLE_KB; "
                "else available=23068672; fi\n"
                "  printf '%s\\n' 'Filesystem 1024-blocks Used Available Capacity Mounted on'\n"
                "  printf '/dev/sda2 122683392 1 %s 80%% /etc/resolv.conf\\n' \"$available\"\n"
                "elif [ \"$1 $2\" = 'buildx du' ]; then\n"
                "  if [ -f \"$DOCKER_PRUNED\" ]; then size=$DU_AFTER_BYTES; "
                "else size=$DU_BEFORE_BYTES; fi\n"
                "  printf '{\"Size\":\"%s\"}\\n' \"$size\"\n"
                "elif [ \"$1 $2\" = 'buildx prune' ]; then\n"
                "  printf '%s\\n' \"$@\" > \"$DOCKER_LOG\"\n"
                "  touch \"$DOCKER_PRUNED\"\n"
                "else\n"
                "  exit 97\n"
                "fi\n",
                encoding="utf-8",
            )
            fake_docker.chmod(0o755)
            summary = fixture / "summary.md"
            environment = os.environ.copy()
            environment.update(
                {
                    "AFTER_AVAILABLE_KB": str(30 * 1024 * 1024),
                    "DOCKER_LOG": str(log),
                    "DOCKER_PRUNED": str(marker),
                    # Not enterable, as on every runner whose jobs run as `runner`.
                    "DOCKER_ROOT_FIXTURE": str(fixture / "unreadable/docker"),
                    "DU_AFTER_BYTES": str(20 * 1024**3),
                    "DU_BEFORE_BYTES": str(34 * 1024**3),
                    "GITHUB_STEP_SUMMARY": str(summary),
                    "PATH": f"{fake_bin}{os.pathsep}{environment['PATH']}",
                }
            )

            result = subprocess.run(
                [str(script), "plurx-runner-01", "50"],
                env=environment, capture_output=True, text=True,
            )

            self.assertEqual(result.returncode, 0, result.stderr)
            arguments = log.read_text(encoding="utf-8").splitlines()
            # 20 % of 117 GiB is 23.4; the reserve is the job's 25 instead.
            self.assertEqual(
                arguments[arguments.index("--min-free-space") + 1],
                str(25 * 1024**3),
            )
            self.assertIn("space measured from: builder", summary.read_text())
            self.assertNotIn("::warning::", result.stdout)

            # Pruned to the reserve and still short: the rest of the disk is
            # held elsewhere. Reported; the packaging job stays green.
            marker.unlink()
            environment["AFTER_AVAILABLE_KB"] = str(22 * 1024 * 1024)
            short = subprocess.run(
                [str(script), "plurx-runner-01", "50"],
                env=environment, capture_output=True, text=True,
            )
            self.assertEqual(short.returncode, 0, short.stderr)
            self.assertIn("::warning::", short.stdout)
            self.assertIn("22 GiB free against a 25 GiB reserve", short.stdout)

    def test_buildkit_budget_holds_when_the_docker_root_is_unreadable(self):
        """The runner can talk to the daemon and still not enter its directory.

        `/var/lib/docker` is root:root 0710 on a stock engine, so a runner in
        the `docker` group cannot `cd` into it. `gha-macb-linux-arm-01` failed
        the arm64 package lane on exactly that, after its build had already
        succeeded. The budget does not need the filesystem — only the reserve
        does — so the budget is still enforced and the reserve is reported as
        unmeasured rather than guessed at or made fatal.
        """
        script = ROOT / "scripts/ci-buildkit-prune"
        with tempfile.TemporaryDirectory() as raw_directory:
            fixture = Path(raw_directory)
            fake_bin = fixture / "bin"
            fake_bin.mkdir()
            marker = fixture / "pruned"
            log = fixture / "docker.log"

            fake_docker = fake_bin / "docker"
            fake_docker.write_text(
                "#!/bin/sh\n"
                "if [ \"$1\" = info ]; then\n"
                "  printf '%s\\n' \"$DOCKER_ROOT_FIXTURE\"\n"
                "elif [ \"$1 $2\" = 'buildx du' ]; then\n"
                "  if [ -f \"$DOCKER_PRUNED\" ]; then size=$DU_AFTER_BYTES; "
                "else size=$DU_BEFORE_BYTES; fi\n"
                "  printf '{\"Size\":\"%s\"}\\n' \"$size\"\n"
                "elif [ \"$1 $2\" = 'buildx prune' ]; then\n"
                "  printf '%s\\n' \"$@\" > \"$DOCKER_LOG\"\n"
                "  touch \"$DOCKER_PRUNED\"\n"
                "else\n"
                "  exit 97\n"
                "fi\n",
                encoding="utf-8",
            )
            fake_docker.chmod(0o755)

            summary = fixture / "summary.md"
            environment = os.environ.copy()
            environment.update(
                {
                    "DOCKER_LOG": str(log),
                    "DOCKER_PRUNED": str(marker),
                    # A path this process cannot enter, exactly as the runner
                    # cannot enter the real one.
                    "DOCKER_ROOT_FIXTURE": str(fixture / "unreadable/docker"),
                    "DU_AFTER_BYTES": str(40 * 1024**3),
                    "DU_BEFORE_BYTES": str(60 * 1024**3),
                    "GITHUB_STEP_SUMMARY": str(summary),
                    "PATH": f"{fake_bin}{os.pathsep}{environment['PATH']}",
                }
            )

            result = subprocess.run(
                [str(script), "plurx-runner-01", "50"],
                env=environment,
                capture_output=True,
                text=True,
            )

            self.assertEqual(result.returncode, 0, result.stderr)
            arguments = log.read_text(encoding="utf-8").splitlines()
            self.assertIn("--max-used-space", arguments)
            self.assertEqual(
                arguments[arguments.index("--max-used-space") + 1],
                str(50 * 1024**3),
            )
            # No reserve, because no reserve could be measured. Passing a
            # guessed one would be worse than passing none.
            self.assertNotIn("--min-free-space", arguments)
            report = summary.read_text()
            self.assertIn("not enforced", report)
            self.assertIn("neither the builder nor the Docker root could be measured", report)

            # The budget still discriminates: a builder that stays over it
            # fails, unreadable filesystem or not.
            marker.unlink()
            environment["DU_AFTER_BYTES"] = str(60 * 1024**3)
            failed = subprocess.run(
                [str(script), "plurx-runner-01", "50"],
                env=environment,
                capture_output=True,
                text=True,
            )
            self.assertNotEqual(failed.returncode, 0)
            self.assertIn("remains over", failed.stderr)

    def test_external_cargo_targets_reach_browser_harnesses(self):
        ui = (ROOT / "scripts/ui-baseline").read_text(encoding="utf-8")
        playback = (ROOT / "scripts/playback-lab").read_text(encoding="utf-8")
        action = (ROOT / ".github/actions/cargo-cache/action.yml").read_text(
            encoding="utf-8"
        )

        self.assertIn('os.environ.get("CARGO_TARGET_DIR"', ui)
        self.assertIn("process.env.CARGO_TARGET_DIR", playback)
        self.assertIn('echo "CARGO_TARGET_DIR=$target_dir"', action)

        with tempfile.TemporaryDirectory() as raw_directory:
            target = Path(raw_directory) / "external-target"
            server = target / "debug" / "plurxd"
            server.parent.mkdir(parents=True)
            server.touch()
            environment = os.environ.copy()
            environment["CARGO_TARGET_DIR"] = str(target)
            node = subprocess.run(
                [
                    "node",
                    "-e",
                    "process.stdout.write(require('./scripts/playback-lab')"
                    ".defaultServerBin())",
                ],
                cwd=ROOT,
                env=environment,
                check=True,
                capture_output=True,
                text=True,
            )
            self.assertEqual(Path(node.stdout), server)

            previous = os.environ.get("CARGO_TARGET_DIR")
            os.environ["CARGO_TARGET_DIR"] = str(target)
            try:
                contract = runpy.run_path(
                    str(ROOT / "scripts/ui-baseline"),
                    run_name="ui_baseline_cache_contract",
                )
                self.assertEqual(contract["default_server_bin"](), server)
            finally:
                if previous is None:
                    os.environ.pop("CARGO_TARGET_DIR", None)
                else:
                    os.environ["CARGO_TARGET_DIR"] = previous

    def test_scope_outputs_are_only_read_by_direct_dependents(self):
        workflow = (ROOT / ".forgejo/workflows/ci.yml").read_text(encoding="utf-8")
        matches = list(re.finditer(r"(?m)^  ([A-Za-z0-9_]+):\n", workflow))
        for index, match in enumerate(matches):
            end = matches[index + 1].start() if index + 1 < len(matches) else len(workflow)
            block = workflow[match.start() : end]
            if "needs.scope.outputs." not in block:
                continue
            with self.subTest(job=match.group(1)):
                direct_scope = re.search(
                    r"(?m)^    needs: (?:scope|\[[^\n\]]*\bscope\b[^\n\]]*\])$",
                    block,
                ) or re.search(
                    r"(?m)^    needs:\n(?:      - [^\n]+\n)*      - scope$",
                    block,
                )
                self.assertIsNotNone(direct_scope)

    def test_lru_and_post_job_enforcement_are_explicit(self):
        action = (ROOT / ".github/actions/cargo-cache/action.yml").read_text(
            encoding="utf-8"
        )
        finalizer = (
            ROOT / ".github/actions/cargo-cache-finalize/action.yml"
        ).read_text(encoding="utf-8")
        pruner = (ROOT / "scripts/ci-cache-prune").read_text(encoding="utf-8")
        refresh = (ROOT / "scripts/ci-cargo-cache-refresh").read_text(
            encoding="utf-8"
        )

        self.assertIn("scripts/ci-cargo-cache-prepare", action)
        self.assertIn("scripts/ci-cargo-cache-refresh", finalizer)
        self.assertIn('touch -- "$last_used"', refresh)
        self.assertIn("always() && steps.cargo-cache.outputs.local == 'true'", (
            ROOT / ".forgejo/workflows/ci.yml"
        ).read_text(encoding="utf-8"))
        self.assertIn('marker="$(dirname -- "$target_dir")/.last-used"', pruner)
        self.assertIn("cache remains over budget", pruner)

    def test_execution_mode_is_explicit_and_fails_safe_to_legacy(self):
        script = ROOT / "scripts/ci-execution-mode"
        self.assertTrue(script.stat().st_mode & 0o111)
        help_result = subprocess.run(
            [str(script), "--help"],
            check=True,
            capture_output=True,
            text=True,
        )
        self.assertIn("legacy|shadow|accelerated", help_result.stdout)
        for mode in ("legacy", "shadow", "accelerated"):
            resolved = subprocess.run(
                [str(script), "resolve", mode],
                check=True,
                capture_output=True,
                text=True,
            )
            self.assertEqual(resolved.stdout.strip(), mode)
        invalid = subprocess.run(
            [str(script), "resolve", "surprise"],
            check=True,
            capture_output=True,
            text=True,
        )
        self.assertEqual(invalid.stdout.strip(), "legacy")
        self.assertIn("::warning::Unknown CI_EXECUTION_MODE", invalid.stderr)

        workflow = (ROOT / ".forgejo/workflows/ci.yml").read_text(encoding="utf-8")
        effort = (ROOT / ".forgejo/workflows/effort-ci.yml").read_text(
            encoding="utf-8"
        )
        for text in (workflow, effort):
            self.assertIn("vars.CI_EXECUTION_MODE || 'legacy'", text)
            self.assertIn("scripts/ci-execution-mode resolve", text)

    def test_cache_floor_is_satisfiable_on_the_smallest_runner_disk(self):
        """A reserve larger than the disk is a reserve that can never be met.

        The floor was a flat 100 GiB. Every Incus runner guest in this fleet is
        a 78-97 GB volume, so on those the pruner deleted every cache it was
        allowed to delete and then failed the job anyway. The floor is a share
        of the filesystem now, and this fixture is one of those guests.
        """
        script = ROOT / "scripts/ci-cache-prune"
        with tempfile.TemporaryDirectory() as raw_directory:
            tool_cache = Path(raw_directory) / "tool"
            tool_cache.mkdir()
            fake_bin = tool_cache / "bin"
            fake_bin.mkdir()
            fake_df = fake_bin / "df"
            # 78 GiB total, 40 GiB available: gha-lab6-general-01's root volume.
            fake_df.write_text(
                "#!/bin/sh\n"
                "printf '%s\\n' "
                "'Filesystem 1024-blocks Used Available Capacity Mounted' "
                "'fixture 81788928 39845888 41943040 49% /fixture'\n",
                encoding="utf-8",
            )
            fake_df.chmod(0o755)
            cache_root = tool_cache / "plurx-ci/cargo/runner-01/rust-1.97.1"
            target = cache_root / "rust-gate/target"
            target.mkdir(parents=True)
            (target / "proof").write_bytes(b"cache")
            summary = tool_cache / "summary.md"
            environment = os.environ.copy()
            environment.update(
                {
                    "GITHUB_STEP_SUMMARY": str(summary),
                    "PATH": f"{fake_bin}{os.pathsep}{environment['PATH']}",
                    "RUNNER_TOOL_CACHE": str(tool_cache),
                }
            )

            result = subprocess.run(
                [str(script), str(cache_root), "30"],
                env=environment,
                capture_output=True,
                text=True,
            )

            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue(target.is_dir())
            report = summary.read_text()
            self.assertIn("prune decision: `within-budget`", report)
            # 20 % of 78 GiB is 15.6, under the 25 GiB a job is refused for
            # not having, so the reserve is the 25 -- still demonstrably less
            # than the whole filesystem, and under half of it.
            self.assertIn("filesystem floor: 25 GiB", report)

            # On a disk too small to free a job's 25 GiB the demand is dropped,
            # not chased: 20 % of 40 GiB is 8, floored at the 10 GiB minimum.
            fake_df.write_text(
                "#!/bin/sh\n"
                "printf '%s\\n' "
                "'Filesystem 1024-blocks Used Available Capacity Mounted' "
                "'fixture 41943040 20971520 20971520 50% /fixture'\n",
                encoding="utf-8",
            )
            result = subprocess.run(
                [str(script), str(cache_root), "30"],
                env=environment,
                capture_output=True,
                text=True,
            )
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertTrue(target.is_dir())
            self.assertIn("filesystem floor: 10 GiB", summary.read_text().split("### Cargo cache")[-1])

    def test_cache_floor_is_satisfiable_on_the_largest_runner_disk(self):
        """The mirror image: a share of a large filesystem is also unmeetable.

        `gha-media1-general-01` is a 517 GiB root at 80 % with a 12 MiB plurx
        cache. Twenty per cent of that filesystem is 103 GiB, the host holds
        101 GiB free, and nothing the pruner is allowed to delete closes a
        2 GiB gap — so it deleted every cache it could and failed the Rust gate
        anyway, on 2026-09-19, on two different hosts. The reserve is capped at
        40 GiB: enough for the 25 GiB `ci-require-disk` demands, and no longer
        a report on what the rest of the machine is doing.
        """
        script = ROOT / "scripts/ci-cache-prune"
        with tempfile.TemporaryDirectory() as raw_directory:
            tool_cache = Path(raw_directory) / "tool"
            tool_cache.mkdir()
            fake_bin = tool_cache / "bin"
            fake_bin.mkdir()
            fake_df = fake_bin / "df"
            # 517 GiB total, 101 GiB available: media1's root volume at 80 %.
            fake_df.write_text(
                "#!/bin/sh\n"
                "printf '%s\\n' "
                "'Filesystem 1024-blocks Used Available Capacity Mounted' "
                "'fixture 542113792 436207616 105906176 80% /fixture'\n",
                encoding="utf-8",
            )
            fake_df.chmod(0o755)
            cache_root = tool_cache / "plurx-ci/cargo/runner-01/rust-1.97.1"
            target = cache_root / "rust-gate/target"
            target.mkdir(parents=True)
            (target / "proof").write_bytes(b"cache")
            summary = tool_cache / "summary.md"
            environment = os.environ.copy()
            environment.update(
                {
                    "GITHUB_STEP_SUMMARY": str(summary),
                    "PATH": f"{fake_bin}{os.pathsep}{environment['PATH']}",
                    "RUNNER_TOOL_CACHE": str(tool_cache),
                }
            )

            result = subprocess.run(
                [str(script), str(cache_root), "30"],
                env=environment,
                capture_output=True,
                text=True,
            )

            self.assertEqual(result.returncode, 0, result.stderr)
            # The cache it was told to protect is still there: the pruner had
            # no reason to delete anything, and before the cap it deleted this.
            self.assertTrue(target.is_dir())
            report = summary.read_text()
            self.assertIn("prune decision: `within-budget`", report)
            # Capped, not 20 % of 517 GiB.
            self.assertIn("filesystem floor: 40 GiB", report)

    def test_runner_cache_server_is_reported_and_never_deleted(self):
        """The one cache a job can see and must not touch.

        `forgejo-runner` 13.1.0 serves `actions/cache` from a bolt.db index
        beside a tree of blobs and evicts neither, so the directory only grows.
        A job cannot safely delete from it — index rows and blobs have to go
        together, and that needs the runner stopped — so the contract is that
        the audit reports the number, warns on it, and leaves every byte alone.
        """
        script = ROOT / "scripts/ci-runner-cache-audit"
        subprocess.run(["bash", "-n", str(script)], check=True)
        with tempfile.TemporaryDirectory() as raw_directory:
            runner_root = Path(raw_directory) / "forgejo-runner"
            blobs = runner_root / "cache/cache/0a"
            blobs.mkdir(parents=True)
            (runner_root / "cache/bolt.db").write_bytes(b"index")
            for name in ("11", "12", "13"):
                (blobs / name).write_bytes(b"x" * 4096)
            (runner_root / "tool-cache").mkdir()
            summary = Path(raw_directory) / "summary.md"
            # A fixture cannot hold 41G, and the size is the whole point, so
            # `du` is the thing this substitutes — the same way the pruner
            # tests substitute `df`.
            fake_bin = Path(raw_directory) / "bin"
            fake_bin.mkdir()
            fake_du = fake_bin / "du"
            fake_du.write_text(
                "#!/bin/sh\n"
                "shift $(($# - 1))\n"
                "printf '%s\\t%s\\n' \"$FIXTURE_USED_KB\" \"$1\"\n",
                encoding="utf-8",
            )
            fake_du.chmod(0o755)
            environment = os.environ.copy()
            environment.update(
                {
                    "GITHUB_STEP_SUMMARY": str(summary),
                    "RUNNER_NAME": "gha-lab6-general-01",
                    "PATH": f"{fake_bin}{os.pathsep}{environment['PATH']}",
                    "FIXTURE_USED_KB": str(41 * 1024 * 1024),
                }
            )

            loud = subprocess.run(
                [str(script), str(runner_root), "20"],
                env=environment,
                capture_output=True,
                text=True,
            )
            environment["FIXTURE_USED_KB"] = str(3 * 1024 * 1024)
            quiet = subprocess.run(
                [str(script), str(runner_root), "20"],
                env=environment,
                capture_output=True,
                text=True,
            )

            self.assertEqual(quiet.returncode, 0, quiet.stderr)
            self.assertEqual(loud.returncode, 0, loud.stderr)
            report = summary.read_text()
            self.assertIn("### Runner cache server", report)
            self.assertIn("gha-lab6-general-01", report)
            self.assertIn("in 3 entries", report)
            self.assertIn("eviction: none", report)
            self.assertIn("retained: 41 GiB", report)
            self.assertIn("retained: 3 GiB", report)
            # Discriminating in both directions: over the threshold it names
            # the runner, under it says nothing at all.
            self.assertIn("::warning::gha-lab6-general-01's cache server holds 41G", loud.stdout)
            self.assertNotIn("::warning::", quiet.stdout)
            for name in ("11", "12", "13"):
                self.assertTrue((blobs / name).is_file())
            self.assertTrue((runner_root / "cache/bolt.db").is_file())

            # A runner whose layout this does not recognize is not an error.
            for absent in (runner_root / "tool-cache", Path(raw_directory) / "nope"):
                with self.subTest(absent=str(absent)):
                    skipped = subprocess.run(
                        [str(script), str(absent), "1"],
                        env=environment,
                        capture_output=True,
                        text=True,
                    )
                    self.assertEqual(skipped.returncode, 0, skipped.stderr)

    @staticmethod
    def _composite_run_block(action_path, marker):
        """The shell of one composite step, dedented so it can be executed.

        These blocks are the only place the runner-local cache path exists, and
        until 2026-09-07 no job had ever run one — the gate above them was
        false on every job — so `RUNNER_NAME: unbound variable` sat in both of
        them undetected. Reading the file is not enough; the block has to run.
        """
        lines = (ROOT / action_path).read_text(encoding="utf-8").splitlines()
        start = next(
            index
            for index, line in enumerate(lines)
            if line.strip() == "run: |" and marker in "\n".join(lines[: index + 1])
        )
        indent = len(lines[start]) - len(lines[start].lstrip()) + 2
        body = []
        for line in lines[start + 1 :]:
            if line.strip() and len(line) - len(line.lstrip()) < indent:
                break
            body.append(line[indent:] if len(line) >= indent else line)
        return "\n".join(body)

    def _runner_fixture(self, directory):
        """A Forgejo runner instance: a runner root with a tool cache in it."""
        fixture = Path(directory)
        runner_root = fixture / "opt/forgejo-runner-03"
        tool_cache = runner_root / "tool-cache"
        tool_cache.mkdir(parents=True)
        fake_bin = fixture / "bin"
        fake_bin.mkdir()
        rustc = fake_bin / "rustc"
        rustc.write_text(
            "#!/bin/sh\nprintf 'rustc 1.97.1\\nrelease: 1.97.1\\n'\n",
            encoding="utf-8",
        )
        rustc.chmod(0o755)
        df = fake_bin / "df"
        df.write_text(
            "#!/bin/sh\n"
            "printf '%s\\n' "
            "'Filesystem 1024-blocks Used Available Capacity Mounted' "
            "'fixture 81788928 20971520 60817408 26%% /fixture'\n",
            encoding="utf-8",
        )
        df.chmod(0o755)
        environment = os.environ.copy()
        environment.pop("RUNNER_NAME", None)
        environment.update(
            {
                "PATH": f"{fake_bin}{os.pathsep}{environment['PATH']}",
                "GITHUB_WORKSPACE": str(ROOT),
                "GITHUB_ENV": str(fixture / "env"),
                "GITHUB_OUTPUT": str(fixture / "output"),
                "GITHUB_STEP_SUMMARY": str(fixture / "summary"),
                "RUNNER_ENVIRONMENT": "self-hosted",
                "RUNNER_TOOL_CACHE": str(tool_cache),
                "RUNNER_WORKSPACE": str(fixture),
                "CACHE_LANE": "rust-gate",
                "CACHE_BUDGET_GB": "30",
                "DISK_GB": "25",
            }
        )
        return fixture, tool_cache, environment

    def test_the_cargo_cache_path_runs_without_a_RUNNER_NAME(self):
        block = self._composite_run_block(
            ".github/actions/cargo-cache/action.yml", "Select and bound"
        )
        with tempfile.TemporaryDirectory() as directory:
            fixture, tool_cache, environment = self._runner_fixture(directory)

            result = subprocess.run(
                ["bash", "-c", block],
                env=environment,
                capture_output=True,
                text=True,
            )

            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertNotIn("unbound variable", result.stderr)
            outputs = dict(
                line.split("=", 1)
                for line in (fixture / "output").read_text().splitlines()
                if "=" in line
            )
            self.assertEqual(outputs["local"], "true")
            self.assertNotIn("compiler_cache_dir", outputs)
            # Unique per runner INSTANCE, not per host: media1 runs four runners
            # and lab5 five, and two sharing a Cargo root would prune each
            # other's target directories mid-build.
            self.assertIn("forgejo-runner-03", outputs["cache_root"])
            self.assertTrue(outputs["cache_root"].startswith(str(tool_cache.resolve())))
            self.assertTrue(outputs["target_dir"].startswith(outputs["cache_root"]))
            self.assertTrue(Path(outputs["target_dir"]).is_dir())
            written = (fixture / "env").read_text()
            self.assertIn(f"CARGO_HOME={outputs['cache_root']}/cargo-home", written)
            self.assertIn("CARGO_INCREMENTAL=0", written)

    def _configure(self, fixture, environment):
        block = self._composite_run_block(
            ".github/actions/cargo-cache/action.yml", "Select and bound"
        )
        result = subprocess.run(
            ["bash", "-c", block], env=environment, capture_output=True, text=True
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        outputs = dict(
            line.split("=", 1)
            for line in (fixture / "output").read_text().splitlines()
            if "=" in line
        )
        (fixture / "output").unlink()
        return result, outputs

    def test_a_firecracker_cache_disk_keeps_all_but_a_cold_lane_s_room(self):
        with tempfile.TemporaryDirectory() as directory:
            fixture, _, environment = self._runner_fixture(directory)
            du = fixture / "bin" / "du"
            du.write_text("#!/bin/sh\necho \"${FAKE_DU_KIB:-0} $2\"\n", encoding="utf-8")
            du.chmod(0o755)
            # A shared runner keeps the configured budget.
            result, outputs = self._configure(fixture, environment)
            self.assertEqual(outputs["budget_gb"], "30")
            self.assertNotIn("CI Fleet cache disk", result.stdout)
            # The fixture disk is 78 GiB with 20 GiB used. When all 20 GiB is
            # Cargo, the VM's own cache disk keeps everything but the 25 GiB a
            # cold lane needs and a 1 GiB margin.
            environment["RUNNER_NAME"] = "ci-fleet-firecracker"
            environment["FAKE_DU_KIB"] = str(20 * 1024 * 1024)
            result, outputs = self._configure(fixture, environment)
            self.assertEqual(outputs["budget_gb"], "52")
            self.assertIn("Cargo cache budget: 52 GiB of the 78 GiB CI Fleet cache disk (0 GiB other content)",
                          result.stdout)
            # Content outside the Cargo roots is charged, so pruning still frees the room.
            environment["FAKE_DU_KIB"] = str(12 * 1024 * 1024)
            _, outputs = self._configure(fixture, environment)
            self.assertEqual(outputs["budget_gb"], "44")
            # A disk too small to beat the configured budget leaves it alone.
            environment["DISK_GB"] = "55"
            _, outputs = self._configure(fixture, environment)
            self.assertEqual(outputs["budget_gb"], "30")

    def test_the_compiler_cache_is_opt_in_and_shared_by_every_lane(self):
        with tempfile.TemporaryDirectory() as directory:
            fixture, _, environment = self._runner_fixture(directory)
            # Model an empty cache consistently. An empty directory can use
            # blocks on Linux, dropping the rounded GiB budget by one.
            du = fixture / "bin" / "du"
            du.write_text("#!/bin/sh\necho 0\n", encoding="utf-8")
            du.chmod(0o755)
            environment["COMPILER_CACHE"] = "false"
            _, outputs = self._configure(fixture, environment)
            self.assertNotIn("compiler_cache_dir", outputs)

            environment["COMPILER_CACHE"] = "true"
            seen = set()
            for lane in ("compile", "rust-gate"):
                environment["CACHE_LANE"] = lane
                _, outputs = self._configure(fixture, environment)
                self.assertEqual(
                    Path(outputs["compiler_cache_dir"]),
                    Path(outputs["cache_root"]) / "sccache",
                )
                self.assertTrue(Path(outputs["compiler_cache_dir"]).is_dir())
                # 58 GiB free less the pruner's 25 GiB reserve and this job's
                # own 25: tighter than the 30 GiB budget less a full 21 GiB
                # debug tree for the empty lane target.
                self.assertEqual(outputs["compiler_cache_gb"], "8")
                seen.add(outputs["compiler_cache_dir"])
            self.assertEqual(len(seen), 1)

    def test_the_compiler_cache_fits_inside_the_pruners_budget_and_floor(self):
        gib = 1024 * 1024
        # (free GiB, lane target KiB, runner root KiB, expected bound)
        cases = (
            (60, 0, 0, "9"),               # budget: 30 - 21 reserved for the target
            (60, 21 * gib, 25 * gib, "5"),  # budget: 30 - 25 already used
            (55, 0, 0, "5"),               # disk: 55 - 25 floor - 25 for the job
            (50, 0, 0, None),              # disk: nothing left after floor and job
        )
        for free_gib, target_kib, root_kib, expected in cases:
            with self.subTest(free_gib=free_gib, target_kib=target_kib, root_kib=root_kib):
                with tempfile.TemporaryDirectory() as directory:
                    fixture, _, environment = self._runner_fixture(directory)
                    environment["COMPILER_CACHE"] = "true"
                    environment["FAKE_TARGET_KIB"] = str(target_kib)
                    environment["FAKE_ROOT_KIB"] = str(root_kib)
                    (fixture / "bin" / "df").write_text(
                        "#!/bin/sh\n"
                        "printf '%s\\n' 'Filesystem 1024-blocks Used Available Capacity Mounted'\n"
                        f"printf 'fixture 81788928 0 {free_gib * gib} 0%% /fixture\\n'\n",
                        encoding="utf-8",
                    )
                    du = fixture / "bin" / "du"
                    du.write_text(
                        "#!/bin/sh\n"
                        'case "$2" in\n'
                        '  */target) size=$FAKE_TARGET_KIB ;;\n'
                        '  */sccache) size=0 ;;\n'
                        '  */plurx-ci/cargo/*-uid[0-9]*) size=$FAKE_ROOT_KIB ;;\n'
                        "  *) size=0 ;;\n"
                        "esac\n"
                        'printf "%s\\t%s\\n" "$size" "$2"\n',
                        encoding="utf-8",
                    )
                    du.chmod(0o755)
                    result, outputs = self._configure(fixture, environment)
                    self.assertIn("Cargo target cache: runner-local", result.stdout)
                    if expected is None:
                        self.assertNotIn("compiler_cache_dir", outputs)
                        self.assertIn("Cargo compiler cache: none", result.stdout)
                    else:
                        self.assertEqual(outputs["compiler_cache_gb"], expected)

    def test_the_compiler_cache_server_outlives_a_long_test_run(self) -> None:
        # sccache exits after ten idle minutes by default. A development
        # check often tests for longer than that after its build, and the
        # closing step then has no server to report the job's hit counts.
        workflow = (ROOT / ".forgejo/workflows/compile.yml").read_text()
        start = workflow.index('socket="$RUNNER_TEMP/plurx-sccache.sock"')
        launched = workflow.index('"$dir/sccache" --start-server', start)
        self.assertIn("SCCACHE_IDLE_TIMEOUT=0", workflow[start:launched])
        # A client that has to start the server again must start it the same way.
        exported = workflow[launched : workflow.index('>> "$GITHUB_ENV"', launched)]
        self.assertIn('echo "SCCACHE_IDLE_TIMEOUT=0"', exported)

    def test_a_large_firecracker_disk_sets_room_aside_for_the_compiler_cache(self):
        gib = 1024 * 1024
        # Sizes in GiB. `old` lanes are listed oldest first; `compile` is the
        # job's own lane. The fake du and df count only directories that still
        # exist, so what the pruner deletes is really freed.
        cases = {
            # Three lanes fill the budget (68): the oldest goes, sccache gets
            # its bound. The rule before this one deleted nothing and granted
            # nothing.
            "full disk": dict(
                disk=95, other=1, compile=21, old={"rust-gate": 18, "rust-units": 21},
                home=3, sccache=4, pruned_to=62, gone={"rust-gate"}, grant="10",
            ),
            # Everything fits beside a full sccache: no lane is evicted for
            # room the small compile target never uses.
            "fits": dict(
                disk=95, other=3, compile=8, old={"rust-gate": 18, "rust-units": 18},
                home=3, sccache=10, pruned_to=66, gone=set(), grant="10",
            ),
            # A budget of 52 holds two lanes and sccache but not the Cargo
            # home as well: nothing is set aside, so the lanes do not evict
            # each other every job.
            "threshold": dict(
                disk=78, other=0, compile=21, old={"rust-units": 21},
                home=3, sccache=0, pruned_to=52, gone=set(), grant=None,
            ),
            # Another executor's root is not in this budget: the old rule.
            "sibling": dict(
                disk=120, other=1, compile=0, old={"rust-units": 10},
                home=5, sccache=0, sibling=17, pruned_to=76, gone=set(), grant="10",
            ),
            "small disk": dict(
                disk=58, other=1, compile=21, old={},
                home=3, sccache=0, pruned_to=31, gone=set(), grant=None,
            ),
            "not asked for": dict(
                disk=95, other=1, compile=21, old={"rust-gate": 18, "rust-units": 21},
                home=3, sccache=4, pruned_to=68, gone=set(), grant=None, ask="false",
            ),
        }
        for name, case in cases.items():
            with self.subTest(name), tempfile.TemporaryDirectory() as raw:
                fixture, tool_cache, environment = self._runner_fixture(Path(raw).resolve())
                environment["RUNNER_NAME"] = "ci-fleet-firecracker"
                environment["COMPILER_CACHE"] = case.get("ask", "true")
                environment["CACHE_LANE"] = "compile"
                runner = tool_cache / "plurx-ci/cargo" / f"ci-fleet-firecracker-uid{os.getuid()}"
                root = runner / "rust-1.97.1"
                sizes = {
                    root / "compile/target": case["compile"],
                    root / "sccache": case["sccache"],
                    root / "cargo-home/registry/cache": case["home"],
                }
                for age, (lane, size) in enumerate(case["old"].items()):
                    sizes[root / lane / "target"] = size
                    (root / lane / "target").mkdir(parents=True)
                    marker = root / lane / ".last-used"
                    marker.touch()
                    os.utime(marker, (1_000_000 + age, 1_000_000 + age))
                if "sibling" in case:
                    sizes[runner.with_name("ci-fleet-firecracker-uid987654")] = case["sibling"]
                for path, size in sizes.items():
                    if size:
                        path.mkdir(parents=True, exist_ok=True)
                spec = fixture / "sizes"
                spec.write_text(
                    "".join(f"{size * gib} {path}\n" for path, size in sizes.items() if size),
                    encoding="utf-8",
                )
                environment["FAKE_SPEC"] = str(spec)
                count = (
                    'count() {\n'
                    '  total=0\n'
                    '  while read -r kib entry; do\n'
                    '    case "$entry" in "$1"|"$1"/*) [ ! -d "$entry" ] || total=$((total + kib)) ;; esac\n'
                    '  done < "$FAKE_SPEC"\n'
                    '}\n'
                )
                (fixture / "bin" / "du").write_text(
                    "#!/bin/sh\n" + count +
                    'for path; do :; done\n'
                    'real=$(cd "$path" 2>/dev/null && pwd -P) || real=$path\n'
                    'count "$real"\n'
                    'printf "%s\\t%s\\n" "$total" "$path"\n',
                    encoding="utf-8",
                )
                (fixture / "bin" / "du").chmod(0o755)
                (fixture / "bin" / "df").write_text(
                    "#!/bin/sh\n" + count +
                    f'count "{fixture}"\n'
                    f'used=$((total + {case["other"] * gib}))\n'
                    "printf '%s\\n' 'Filesystem 1024-blocks Used Available Capacity Mounted'\n"
                    f"printf 'fixture %s %s %s 0%% /fixture\\n' {case['disk'] * gib} \"$used\" $(({case['disk'] * gib} - used))\n",
                    encoding="utf-8",
                )
                result, outputs = self._configure(fixture, environment)
                summary = (fixture / "summary").read_text(encoding="utf-8")
                self.assertIn(f"- budget: {case['pruned_to']} GiB", summary)
                for lane in case["old"]:
                    self.assertEqual(
                        (root / lane / "target").is_dir(), lane not in case["gone"], lane
                    )
                # The job's own lane, the Cargo home and sccache always survive.
                self.assertTrue((root / "compile/target").is_dir())
                self.assertTrue((root / "cargo-home/registry/cache").is_dir())
                if case["sccache"]:
                    self.assertTrue((root / "sccache").is_dir())
                if case.get("ask") != "false":
                    # The log names what each lane held before the prune.
                    for lane, size in case["old"].items():
                        self.assertIn(f" {lane} {size * 1024} MiB,", result.stdout)
                    self.assertIn(f" Cargo home {case['home']} GiB", result.stdout)
                set_aside = "Cargo compiler cache: room set aside" in result.stdout
                self.assertEqual(set_aside, name in ("full disk", "fits"))
                if case.get("ask") == "false":
                    self.assertNotIn("Cargo compiler cache", result.stdout)
                elif case["grant"] is None:
                    self.assertNotIn("compiler_cache_dir", outputs)
                    self.assertIn(
                        "Cargo compiler cache: none (the runner cache budget or disk has no room)"
                        f" on a {case['disk']} GiB disk",
                        result.stdout,
                    )
                else:
                    self.assertEqual(outputs["compiler_cache_gb"], case["grant"])
                    self.assertIn(
                        f"Cargo compiler cache: up to {case['grant']} GiB, {case['sccache'] * 1024} MiB"
                        f" kept from earlier jobs, on a {case['disk']} GiB disk",
                        result.stdout,
                    )

    def test_compiler_cache_shares_the_runner_budget_across_uids(self):
        with tempfile.TemporaryDirectory() as directory:
            fixture, _, environment = self._runner_fixture(directory)
            environment["COMPILER_CACHE"] = "false"
            _, outputs = self._configure(fixture, environment)
            root = Path(outputs["cache_root"]).parent
            sibling = root.with_name(root.name.rsplit("-uid", 1)[0] + "-uid987654")
            sibling.mkdir()
            environment["COMPILER_CACHE"] = "true"
            du = fixture / "bin" / "du"
            du.write_text(
                '#!/bin/sh\ncase "$2" in\n'
                '  *-uid987654) echo 8388608 ;;\n'
                '  *) echo 0 ;;\nesac\n',
                encoding="utf-8",
            )
            du.chmod(0o755)
            _, outputs = self._configure(fixture, environment)
            self.assertEqual(outputs["compiler_cache_gb"], "1")  # 30 - 21 - 8
            du.write_text('#!/bin/sh\ncase "$2" in *-uid987654) exit 1 ;; *) echo 0 ;; esac\n')
            _, outputs = self._configure(fixture, environment)
            self.assertNotIn("compiler_cache_dir", outputs)

    def test_reserved_names_are_not_lanes(self):
        for lane in ("sccache", "cargo-home"):
            with self.subTest(lane=lane):
                with tempfile.TemporaryDirectory() as directory:
                    fixture, tool_cache, environment = self._runner_fixture(directory)
                    result = subprocess.run(
                        [str(ROOT / "scripts/ci-cargo-cache-prepare"), str(tool_cache),
                         "runner-01", "1.97.1", lane],
                        env=environment, capture_output=True, text=True,
                    )
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn("reserved", result.stderr)

    def test_cargo_cache_checks_workspace_target_when_persistent_target_is_too_small(self):
        block = self._composite_run_block(
            ".github/actions/cargo-cache/action.yml", "Select and bound"
        )
        for workspace_target_gib in (29, 24):
            with self.subTest(workspace_target_gib=workspace_target_gib):
                with tempfile.TemporaryDirectory() as directory:
                    fixture, tool_cache, environment = self._runner_fixture(directory)
                    workspace = fixture / "workspace"
                    workspace.mkdir()
                    (workspace / "scripts").symlink_to(
                        ROOT / "scripts", target_is_directory=True
                    )
                    environment["GITHUB_WORKSPACE"] = str(workspace)
                    environment["COMPILER_CACHE"] = "true"
                    (fixture / "bin" / "df").write_text(
                        "#!/bin/sh\n"
                        'case "$2" in\n'
                        "  */tool-cache/*) total=25165824; available=15728640 ;;\n"
                        f"  */workspace/target) total=37748736; "
                        f"available={workspace_target_gib * 1024 * 1024} ;;\n"
                        "  *) total=37748736; available=30408704 ;;\n"
                        "esac\n"
                        "printf '%s\\n' 'Filesystem 1024-blocks Used "
                        "Available Capacity Mounted'\n"
                        'printf "fixture %s 0 %s 0%% /fixture\\n" '
                        '"$total" "$available"\n',
                        encoding="utf-8",
                    )
                    result = subprocess.run(
                        ["bash", "-c", block],
                        env=environment,
                        capture_output=True,
                        text=True,
                    )
                    target = workspace / "target"
                    if workspace_target_gib < 25:
                        self.assertNotEqual(result.returncode, 0)
                        self.assertIn(f"24G available at {target}, need 25G", result.stderr)
                        self.assertFalse((fixture / "env").exists())
                    else:
                        self.assertEqual(result.returncode, 0, result.stderr)
                        self.assertIn(f"29G available at {target} (need 25G)", result.stdout)
                        written = (fixture / "env").read_text(encoding="utf-8")
                        outputs = (fixture / "output").read_text(encoding="utf-8")
                        self.assertIn(f"CARGO_TARGET_DIR={target}\n", written)
                        self.assertIn(f"CARGO_HOME={tool_cache.resolve()}/", written)
                        self.assertIn(f"target_dir={target}\n", outputs)
                        self.assertIn("local=true\n", outputs)
                        values = dict(line.split("=", 1) for line in outputs.splitlines())
                        # The compiler cache stays on the runner cache when
                        # the target spills; there it may use what is free.
                        self.assertEqual(
                            Path(values["compiler_cache_dir"]),
                            Path(values["cache_root"]) / "sccache",
                        )
                        # Free 15 GiB less the 24 GiB disk's 6 GiB floor.
                        self.assertEqual(values["compiler_cache_gb"], "9")

    def test_the_buildkit_path_runs_without_a_RUNNER_NAME(self):
        block = self._composite_run_block(
            ".github/actions/buildx-cache/action.yml", "Select the BuildKit"
        )
        with tempfile.TemporaryDirectory() as directory:
            fixture, _, environment = self._runner_fixture(directory)
            environment["CACHE_LANE"] = "package-smoke-amd64"

            result = subprocess.run(
                ["bash", "-c", block],
                env=environment,
                capture_output=True,
                text=True,
            )

            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertNotIn("unbound variable", result.stderr)
            outputs = dict(
                line.split("=", 1)
                for line in (fixture / "output").read_text().splitlines()
                if "=" in line
            )
            self.assertEqual(outputs["local"], "true")
            # Several runners on one host share one Docker daemon, so a builder
            # name that is only the hostname would have them pruning each other.
            self.assertTrue(outputs["builder_name"].startswith("plurx-"))
            self.assertIn("forgejo-runner-03", outputs["builder_name"])


if __name__ == "__main__":
    unittest.main()
