"""scripts/shared-image: build the plurxd image once per commit, pull it elsewhere."""

from __future__ import annotations

import importlib.machinery
import importlib.util
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts" / "shared-image"
SHA = "a" * 40
IMAGE_ID = "sha256:" + "3" * 64
REPOSITORY = "registry.example:5000/you/plurxd"
REF = f"{REPOSITORY}:build-{SHA}-amd64-standalone"

GIT_STUB = """#!/bin/sh
case "$*" in
  "rev-parse HEAD") echo "$STUB_HEAD" ;;
  status*) [ "$STUB_DIRTY" = 1 ] && echo "?? stray.txt"; exit 0 ;;
  *) exit 99 ;;
esac
"""

DOCKER_STUB = """#!/bin/sh
printf '%s\\n' "$*" >> "$STUB_LOG"
case "$*" in
  pull*) [ "$STUB_PULL_EXIT" = 0 ] || { echo "$STUB_PULL_ERROR" >&2; exit 1; } ;;
  *"compose config --images plurxd plurx-discovery"*)
    if [ "$STUB_PINNED" = 1 ]; then echo plurx-pi:local; echo plurx-pi:local;
    else echo "$PLURX_IMAGE"; echo "$PLURX_IMAGE"; fi ;;
  *"compose config --images plurxd"*) echo plurx/plurxd:latest ;;
  *"{{.Id}}"*) echo "$STUB_IMAGE_ID" ;;
  *org.opencontainers.image.revision*) echo "$STUB_REVISION" ;;
  *tv.plurx.plurxd-variant*) echo "${STUB_VARIANT-standalone}" ;;
  *"{{.Os}}/{{.Architecture}}"*) echo "$STUB_PLATFORM" ;;
  tag*) ;;
  push*) [ "$STUB_PUSH_EXIT" = 0 ] || { echo "denied: requested access" >&2; exit 1; } ;;
  *) exit 98 ;;
esac
"""


class SharedImageCase(unittest.TestCase):
    def run_script(
        self, action: str, *extra: str, env_file: str | None = None,
        unset: tuple[str, ...] = (), **overrides: str,
    ) -> tuple[subprocess.CompletedProcess[str], list[str]]:
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            # A private tree, so the host's own deploy/.env is never read.
            tree = directory / "tree"
            (tree / "scripts").mkdir(parents=True)
            (tree / "deploy").mkdir()
            script = tree / "scripts" / "shared-image"
            shutil.copy2(SCRIPT, script)
            if env_file is not None:
                (tree / "deploy" / ".env").write_text(env_file, encoding="utf-8")
            for name, body in (("git", GIT_STUB), ("docker", DOCKER_STUB)):
                stub = directory / name
                stub.write_text(body, encoding="utf-8")
                stub.chmod(0o755)
            log = directory / "docker.log"
            environment = dict(
                os.environ,
                PATH=f"{directory}:{os.environ['PATH']}",
                PLURX_IMAGE_REPOSITORY=REPOSITORY,
                DOCKER_DEFAULT_PLATFORM="linux/amd64",
                STUB_LOG=str(log),
                STUB_HEAD=SHA,
                STUB_DIRTY="0",
                STUB_PULL_EXIT="0",
                STUB_PULL_ERROR="",
                STUB_IMAGE_ID=IMAGE_ID,
                STUB_REVISION=SHA,
                STUB_PLATFORM="linux/amd64",
                STUB_PUSH_EXIT="0",
                STUB_PINNED="0",
            )
            environment.update(overrides)
            for name in unset:
                environment.pop(name, None)
            result = subprocess.run(
                ["python3", str(script), action, *extra],
                cwd=tree,
                env=environment,
                text=True,
                capture_output=True,
                check=False,
            )
            calls = log.read_text(encoding="utf-8").splitlines() if log.exists() else []
        return result, calls

    def test_pull_returns_the_verified_shared_image(self):
        result, calls = self.run_script("pull")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), f"use {IMAGE_ID}")
        self.assertIn(f"pull --platform linux/amd64 {REF}", calls)
        # The tag Compose resolves moves too, so later commands run this image.
        self.assertIn(f"tag {IMAGE_ID} plurx/plurxd:latest", calls)

    def test_each_daemon_variant_is_shared_under_its_own_name(self):
        result, calls = self.run_script("pull", PLURXD_VARIANT="cluster", STUB_VARIANT="cluster")
        self.assertEqual(result.stdout.strip(), f"use {IMAGE_ID}")
        self.assertIn(f"pull --platform linux/amd64 {REPOSITORY}:build-{SHA}-amd64-cluster", calls)
        # A host that would build standalone never runs a cluster image, or the reverse.
        result, _ = self.run_script("pull", PLURXD_VARIANT="standalone", STUB_VARIANT="cluster")
        self.assertEqual(result.stdout.strip(), f"share {SHA}")
        self.assertIn("variant cluster, not standalone", result.stderr)

    def test_pull_declines_an_image_that_is_not_this_commit_or_architecture(self):
        for overrides in ({"STUB_REVISION": "b" * 40}, {"STUB_PLATFORM": "linux/arm64"}):
            with self.subTest(**overrides):
                result, _ = self.run_script("pull", **overrides)
                self.assertEqual(result.returncode, 0)
                self.assertEqual(result.stdout.strip(), f"share {SHA}")

    def test_pull_shares_a_missing_commit_and_skips_an_unreachable_registry(self):
        result, _ = self.run_script("pull", STUB_PULL_EXIT="1", STUB_PULL_ERROR="manifest unknown")
        self.assertEqual(result.returncode, 0)
        self.assertEqual(result.stdout.strip(), f"share {SHA}")
        self.assertEqual(len(result.stderr.splitlines()), 1)
        # Down or not logged in: one line, build locally, and no doomed push.
        for error in ("dial tcp: connection refused", "unauthorized: authentication required"):
            with self.subTest(error=error):
                result, _ = self.run_script("pull", STUB_PULL_EXIT="1", STUB_PULL_ERROR=error)
                self.assertEqual(result.returncode, 0)
                self.assertEqual(result.stdout, "")
                self.assertEqual(len(result.stderr.splitlines()), 1)

    def test_the_setting_comes_from_deploy_env_unless_the_shell_sets_it(self):
        line = f"PLURX_IMAGE_REPOSITORY={REPOSITORY}  # shared builds\n"
        result, _ = self.run_script("pull", env_file=line, unset=("PLURX_IMAGE_REPOSITORY",))
        self.assertEqual(result.stdout.strip(), f"use {IMAGE_ID}", result.stderr)
        # Set but empty in the shell opts out, as it would for Compose.
        result, calls = self.run_script("pull", env_file=line, PLURX_IMAGE_REPOSITORY="")
        self.assertEqual((result.stdout, result.stderr, calls), ("", "", []))

    def test_a_variant_platform_still_names_the_architecture(self):
        result, calls = self.run_script(
            "pull", DOCKER_DEFAULT_PLATFORM="linux/arm64/v8", STUB_PLATFORM="linux/arm64")
        self.assertEqual(result.stdout.strip(), f"use {IMAGE_ID}", result.stderr)
        self.assertIn(f"pull --platform linux/arm64 {REPOSITORY}:build-{SHA}-arm64-standalone", calls)

    def test_unconfigured_or_dirty_checkouts_never_touch_the_registry(self):
        for overrides in ({"PLURX_IMAGE_REPOSITORY": ""}, {"STUB_DIRTY": "1"}):
            with self.subTest(**overrides):
                for action in (("pull",), ("push", "--expect", SHA)):
                    result, calls = self.run_script(*action, **overrides)
                    self.assertEqual(result.returncode, 0)
                    self.assertEqual(result.stdout, "")
                    self.assertEqual(calls, [])
                    if "PLURX_IMAGE_REPOSITORY" in overrides:
                        # Operators who never set it see nothing at all.
                        self.assertEqual(result.stderr, "")

    def test_push_shares_the_built_image_under_its_commit(self):
        result, calls = self.run_script("push", "--expect", SHA)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"tag {IMAGE_ID} {REF}", calls)
        self.assertIn(f"push {REF}", calls)

    def test_push_never_fails_the_deploy(self):
        result, calls = self.run_script("push", "--expect", SHA, STUB_PUSH_EXIT="1")
        self.assertEqual(result.returncode, 0)
        self.assertIn("other hosts will build it themselves", result.stderr)
        for extra, overrides in (
            (("--expect", SHA), {"STUB_REVISION": ""}),
            # The checkout moved during the build: not the commit pull vouched for.
            (("--expect", "c" * 40), {}),
            (("--expect", "nonsense"), {}),
        ):
            with self.subTest(extra=extra, **overrides):
                result, calls = self.run_script("push", *extra, **overrides)
                self.assertEqual(result.returncode, 0)
                self.assertFalse(any(call.startswith("push") for call in calls))

    def test_a_host_that_pins_its_own_image_neither_pulls_nor_publishes(self):
        # The Pi runtime overlay replaces both services' image with a Pi-only
        # build; it must not be replaced by, or published as, the shared image.
        result, calls = self.run_script("pull", STUB_PINNED="1")
        self.assertEqual(result.returncode, 0)
        self.assertEqual(result.stdout, "")
        self.assertFalse(any(call.startswith("pull") for call in calls))
        result, calls = self.run_script("push", "--expect", SHA, STUB_PINNED="1")
        self.assertEqual(result.returncode, 0)
        self.assertFalse(any(call.startswith(("tag", "push")) for call in calls))

    def test_a_malformed_repository_builds_locally_with_one_line(self):
        for name in ("registry.example:5000/you/plurxd:latest", "registry.example:5000"):
            with self.subTest(name=name):
                result, calls = self.run_script("pull", PLURX_IMAGE_REPOSITORY=name)
                self.assertEqual(result.returncode, 0)
                self.assertEqual(result.stdout, "")
                self.assertEqual(calls, [])
                self.assertEqual(len(result.stderr.splitlines()), 1)

    def test_registry_is_read_from_the_host_env_file(self):
        loader = importlib.machinery.SourceFileLoader("shared_image", str(SCRIPT))
        spec = importlib.util.spec_from_loader("shared_image", loader)
        module = importlib.util.module_from_spec(spec)
        loader.exec_module(module)
        with tempfile.TemporaryDirectory() as temporary:
            env_file = Path(temporary) / ".env"
            env_file.write_text(
                "# hosts\nPLURX_IMAGE=x\nexport PLURX_IMAGE_REPOSITORY='registry.example:5000/you/plurxd'\n",
                encoding="utf-8",
            )
            self.assertEqual(module.env_file_value("PLURX_IMAGE_REPOSITORY", env_file), REPOSITORY)
            self.assertEqual(module.env_file_value("MISSING", env_file), "")


if __name__ == "__main__":
    unittest.main()
