"""scripts/fleet-image: build the plurxd image once per commit, pull it elsewhere."""

from __future__ import annotations

import http.server
import importlib.machinery
import importlib.util
import json
import os
import subprocess
import tempfile
import threading
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts" / "fleet-image"
SHA = "a" * 40
IMAGE_ID = "sha256:" + "3" * 64
REF = f"forge.lan:3000/noirr/plurxd:build-{SHA}-amd64"

GIT_STUB = """#!/bin/sh
case "$*" in
  "rev-parse HEAD") echo "$STUB_HEAD" ;;
  status*) [ "$STUB_DIRTY" = 1 ] && echo "?? stray.txt"; exit 0 ;;
  "remote get-url origin") echo "$STUB_ORIGIN" ;;
  *) exit 99 ;;
esac
"""

DOCKER_STUB = """#!/bin/sh
printf '%s\\n' "$*" >> "$STUB_LOG"
case "$*" in
  pull*)
    # STUB_PULL_SEQUENCE lists exit codes for successive pulls (the last one repeats).
    if [ -n "$STUB_PULL_SEQUENCE" ]; then
      count=$(grep -c '^pull' "$STUB_LOG")
      code=$(echo "$STUB_PULL_SEQUENCE" | tr ',' '\\n' | sed -n "${count}p")
      [ -n "$code" ] || code=$(echo "$STUB_PULL_SEQUENCE" | tr ',' '\\n' | tail -1)
      [ "$code" = 0 ] || { echo "$STUB_PULL_ERROR" >&2; exit 1; }
    else
      [ "$STUB_PULL_EXIT" = 0 ] || { echo "$STUB_PULL_ERROR" >&2; exit 1; }
    fi ;;
  "info --format {{.DockerRootDir}}") echo "$STUB_DOCKER_ROOT" ;;
  *"compose config --images plurxd plurx-discovery"*)
    if [ "$STUB_PINNED" = 1 ]; then echo plurx-pi:local; echo plurx-pi:local;
    else echo "$PLURX_IMAGE"; echo "$PLURX_IMAGE"; fi ;;
  *"compose config --images plurxd"*) echo plurx/plurxd:latest ;;
  *"{{.Id}}"*) echo "$STUB_IMAGE_ID" ;;
  *org.opencontainers.image.revision*) echo "$STUB_REVISION" ;;
  *"{{.Os}}/{{.Architecture}}"*) echo "$STUB_PLATFORM" ;;
  tag*) ;;
  push*) [ "$STUB_PUSH_EXIT" = 0 ] || { echo "denied: requested access" >&2; exit 1; } ;;
  *) exit 98 ;;
esac
"""


class Forge:
    """A stand-in forge: commit lookup, workflow dispatch and the run listing."""

    def __init__(self, *, has_commit: bool = True, outcome: str | None = "success",
                 dispatch_status: int = 204, title_field: str = "display_title"):
        # outcome None: the dispatched run never shows up in the listing.
        # title_field: Forgejo names the run-name `title`; Gitea `display_title`.
        self.has_commit = has_commit
        self.outcome = outcome
        self.title_field = title_field
        self.dispatch_status = dispatch_status
        self.dispatches: list[dict] = []
        self.tokens: set[str] = set()
        forge = self

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, *args):  # keep test output quiet
                pass

            def reply(self, status: int, body=None):
                payload = b"" if body is None else json.dumps(body).encode()
                self.send_response(status)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(payload)))
                self.end_headers()
                self.wfile.write(payload)

            def do_GET(self):
                forge.tokens.add(self.headers.get("Authorization", ""))
                path = self.path.split("?", 1)[0]
                if path == f"/api/v1/repos/noirr/plurx/git/commits/{SHA}":
                    self.reply(200 if forge.has_commit else 404, {"sha": SHA})
                elif path == "/api/v1/repos/noirr/plurx/actions/runs":
                    runs = [{"id": 900, "status": "success", "workflow_id": "fleet-image.yml",
                             forge.title_field: f"fleet image {'b' * 40}"}]
                    if forge.dispatches and forge.outcome is not None:
                        runs.insert(0, {"id": 901, "status": forge.outcome,
                                        "workflow_id": "fleet-image.yml",
                                        forge.title_field: f"fleet image {SHA}",
                                        "html_url": "http://forge.test/noirr/plurx/actions/runs/77"})
                    self.reply(200, {"workflow_runs": runs})
                else:
                    self.reply(404, {"message": "not found"})

            def do_POST(self):
                length = int(self.headers.get("Content-Length", "0"))
                body = json.loads(self.rfile.read(length) or b"{}")
                if self.path == "/api/v1/repos/noirr/plurx/actions/workflows/fleet-image.yml/dispatches":
                    if self.dispatch_ok():
                        forge.dispatches.append(body)
                        self.reply(forge.dispatch_status)
                    else:
                        self.reply(forge.dispatch_status, {"message": "forbidden"})
                else:
                    self.reply(404, {"message": "not found"})

            def dispatch_ok(self) -> bool:
                return forge.dispatch_status < 300

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self.server.server_address[1]}/noirr/plurx.git"

    def __enter__(self) -> "Forge":
        self.thread.start()
        return self

    def __exit__(self, *exc) -> None:
        self.server.shutdown()
        self.server.server_close()


class FleetImageCase(unittest.TestCase):
    def run_script(self, action: str, *extra: str, **overrides: str) -> tuple[subprocess.CompletedProcess[str], list[str]]:
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            for name, body in (("git", GIT_STUB), ("docker", DOCKER_STUB)):
                stub = directory / name
                stub.write_text(body, encoding="utf-8")
                stub.chmod(0o755)
            log = directory / "docker.log"
            token = directory / "forge-token"
            token.write_text("test-token\n", encoding="utf-8")
            environment = dict(
                os.environ,
                PATH=f"{directory}:{os.environ['PATH']}",
                PLURX_REGISTRY="forge.lan:3000",
                PLURX_BUILD_POLICY="",
                PLURX_FORGE_TOKEN_FILE=str(token),
                PLURX_FORGE_REPO_URL="",
                PLURX_REMOTE_POLL_SECONDS="0.05",
                PLURX_REMOTE_BUILD_TIMEOUT="10",
                PLURX_BUILD_MIN_FREE_GIB="",
                DOCKER_DEFAULT_PLATFORM="linux/amd64",
                STUB_LOG=str(log),
                STUB_HEAD=SHA,
                STUB_DIRTY="0",
                STUB_ORIGIN="",
                STUB_PULL_EXIT="0",
                STUB_PULL_SEQUENCE="",
                STUB_PULL_ERROR="",
                STUB_IMAGE_ID=IMAGE_ID,
                STUB_REVISION=SHA,
                STUB_PLATFORM="linux/amd64",
                STUB_PUSH_EXIT="0",
                STUB_PINNED="0",
                STUB_DOCKER_ROOT=str(directory),
            )
            environment.update(overrides)
            result = subprocess.run(
                ["python3", str(SCRIPT), action, *extra],
                cwd=ROOT,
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

    def test_pull_declines_an_image_that_is_not_this_commit_or_architecture(self):
        for overrides in ({"STUB_REVISION": "b" * 40}, {"STUB_PLATFORM": "linux/arm64"}):
            with self.subTest(**overrides):
                result, _ = self.run_script("pull", **overrides)
                self.assertEqual(result.returncode, 0)
                self.assertEqual(result.stdout.strip(), f"share {SHA}")

    def test_pull_builds_locally_when_nothing_is_shared_or_the_registry_is_down(self):
        for error in ("manifest unknown", "dial tcp: connection refused"):
            with self.subTest(error=error):
                result, _ = self.run_script("pull", STUB_PULL_EXIT="1", STUB_PULL_ERROR=error)
                self.assertEqual(result.returncode, 0)
                self.assertEqual(result.stdout.strip(), f"share {SHA}")

    def test_unconfigured_or_dirty_checkouts_never_touch_the_registry(self):
        for overrides in ({"PLURX_REGISTRY": ""}, {"STUB_DIRTY": "1"}):
            with self.subTest(**overrides):
                for action in (("pull",), ("push", "--expect", SHA)):
                    result, calls = self.run_script(*action, **overrides)
                    self.assertEqual(result.returncode, 0)
                    self.assertEqual(result.stdout, "")
                    self.assertEqual(calls, [])

    def test_push_shares_the_built_image_under_its_commit(self):
        result, calls = self.run_script("push", "--expect", SHA)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"tag {IMAGE_ID} {REF}", calls)
        self.assertIn(f"push {REF}", calls)

    def test_push_never_fails_the_deploy(self):
        result, calls = self.run_script("push", "--expect", SHA, STUB_PUSH_EXIT="1")
        self.assertEqual(result.returncode, 0)
        self.assertIn("other nodes will build it themselves", result.stderr)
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

    def test_strict_push_fails_the_builder_when_sharing_fails(self):
        # The off-host builder exists only to share; a failed share is a failed job.
        result, _ = self.run_script("push", "--strict", "--expect", SHA, STUB_PUSH_EXIT="1")
        self.assertEqual(result.returncode, 1)
        self.assertIn("not shared", result.stderr)
        result, _ = self.run_script("push", "--strict", "--expect", SHA)
        self.assertEqual(result.returncode, 0, result.stderr)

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

    def test_registry_is_read_from_the_host_env_file(self):
        loader = importlib.machinery.SourceFileLoader("fleet_image", str(SCRIPT))
        spec = importlib.util.spec_from_loader("fleet_image", loader)
        module = importlib.util.module_from_spec(spec)
        loader.exec_module(module)
        with tempfile.TemporaryDirectory() as temporary:
            env_file = Path(temporary) / ".env"
            env_file.write_text(
                "# fleet\nPLURX_IMAGE=x\nexport PLURX_REGISTRY='forge.lan:3000'\n",
                encoding="utf-8",
            )
            self.assertEqual(module.env_file_value("PLURX_REGISTRY", env_file), "forge.lan:3000")
            self.assertEqual(module.env_file_value("MISSING", env_file), "")


class RemotePolicyCase(FleetImageCase.__base__):
    """PLURX_BUILD_POLICY=remote: the node pulls or stops; it never compiles."""

    run_script = FleetImageCase.run_script

    def remote(self, forge: Forge | None = None, **overrides: str):
        settings = {"PLURX_BUILD_POLICY": "remote"}
        if forge is not None:
            settings["PLURX_FORGE_REPO_URL"] = forge.url
        settings.update(overrides)
        return self.run_script("pull", **settings)

    def test_an_already_shared_commit_is_used_without_asking_the_builders(self):
        with Forge() as forge:
            result, calls = self.remote(forge)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), f"use {IMAGE_ID}")
        self.assertEqual(forge.dispatches, [])

    def test_a_missing_image_is_built_off_host_then_pulled(self):
        with Forge() as forge:
            result, calls = self.remote(forge, STUB_PULL_SEQUENCE="1,0", STUB_PULL_ERROR="manifest unknown")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), f"use {IMAGE_ID}")
        self.assertEqual(forge.dispatches, [{"ref": "main", "inputs": {"sha": SHA}}])
        self.assertEqual(forge.tokens, {"token test-token"})
        self.assertEqual(sum(call.startswith("pull") for call in calls), 2)
        self.assertIn("actions/runs/77", result.stderr)
        # Nothing on this host was built or pushed.
        self.assertFalse(any(call.startswith(("build", "push", "compose up", "info")) for call in calls))

    def test_the_forge_repository_defaults_to_the_checkout_origin(self):
        with Forge() as forge:
            result, _ = self.remote(None, STUB_ORIGIN=forge.url, STUB_PULL_SEQUENCE="1,0",
                                    STUB_PULL_ERROR="manifest unknown")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(len(forge.dispatches), 1)

    def test_a_failed_off_host_build_stops_the_deploy(self):
        with Forge(outcome="failure") as forge:
            result, _ = self.remote(forge, STUB_PULL_EXIT="1", STUB_PULL_ERROR="manifest unknown")
        self.assertEqual(result.returncode, 1)
        self.assertEqual(result.stdout, "")
        self.assertIn("ended failure", result.stderr)

    def test_forgejo_run_titles_are_matched(self):
        with Forge(title_field="title") as forge:
            result, _ = self.remote(forge, STUB_PULL_SEQUENCE="1,0", STUB_PULL_ERROR="manifest unknown")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("actions/runs/77", result.stderr)

    def test_a_cancelled_run_is_forgiven_when_another_shared_the_image(self):
        with Forge(outcome="cancelled") as forge:
            result, _ = self.remote(forge, STUB_PULL_SEQUENCE="1,0", STUB_PULL_ERROR="manifest unknown")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), f"use {IMAGE_ID}")
        self.assertIn("another shared", result.stderr)
        with Forge(outcome="cancelled") as forge:
            result, _ = self.remote(forge, STUB_PULL_EXIT="1", STUB_PULL_ERROR="manifest unknown")
        self.assertEqual(result.returncode, 1)
        self.assertIn("ended cancelled", result.stderr)

    def test_a_run_that_never_finishes_times_out(self):
        with Forge(outcome="running") as forge:
            result, _ = self.remote(forge, PLURX_REMOTE_BUILD_TIMEOUT="0.5",
                                    STUB_PULL_EXIT="1", STUB_PULL_ERROR="manifest unknown")
        self.assertEqual(result.returncode, 1)
        self.assertIn("no finished off-host build", result.stderr)
        self.assertIn("actions/runs/77", result.stderr)
        with Forge(outcome=None) as forge:
            result, _ = self.remote(forge, PLURX_REMOTE_BUILD_TIMEOUT="0.5",
                                    STUB_PULL_EXIT="1", STUB_PULL_ERROR="manifest unknown")
        self.assertEqual(result.returncode, 1)
        self.assertIn("no finished off-host build", result.stderr)

    def test_a_bad_timeout_is_refused_before_anything_is_dispatched(self):
        with Forge() as forge:
            for value in ("0", "soon"):
                with self.subTest(value=value):
                    result, _ = self.remote(forge, PLURX_REMOTE_BUILD_TIMEOUT=value,
                                            STUB_PULL_EXIT="1", STUB_PULL_ERROR="manifest unknown")
                    self.assertEqual(result.returncode, 1)
                    self.assertIn("PLURX_REMOTE_BUILD_TIMEOUT", result.stderr)
        self.assertEqual(forge.dispatches, [])

    def test_credentials_in_the_origin_url_are_never_printed(self):
        result, _ = self.remote(None, STUB_ORIGIN="ftp://deploy:hunter2@forge.lan/noirr/plurx.git",
                                STUB_PULL_EXIT="1", STUB_PULL_ERROR="manifest unknown")
        self.assertEqual(result.returncode, 1)
        self.assertIn("PLURX_FORGE_REPO_URL", result.stderr)
        self.assertNotIn("hunter2", result.stderr)

    def test_an_unpushed_commit_is_refused_before_anything_is_dispatched(self):
        with Forge(has_commit=False) as forge:
            result, _ = self.remote(forge, STUB_PULL_EXIT="1", STUB_PULL_ERROR="manifest unknown")
        self.assertEqual(result.returncode, 1)
        self.assertIn("push it", result.stderr)
        self.assertEqual(forge.dispatches, [])

    def test_a_refused_dispatch_names_the_token(self):
        with Forge(dispatch_status=403) as forge:
            result, _ = self.remote(forge, STUB_PULL_EXIT="1", STUB_PULL_ERROR="manifest unknown")
        self.assertEqual(result.returncode, 1)
        self.assertIn("PLURX_FORGE_TOKEN_FILE", result.stderr)

    def test_anything_that_would_mean_a_local_build_stops_the_deploy_instead(self):
        with Forge() as forge:
            for overrides in (
                {"STUB_DIRTY": "1"},
                {"PLURX_REGISTRY": ""},
                {"STUB_PINNED": "1"},
                {"DOCKER_DEFAULT_PLATFORM": "linux/arm64"},
                # A registry outage: the image may exist, so neither build nor guess.
                {"STUB_PULL_EXIT": "1", "STUB_PULL_ERROR": "dial tcp: connection refused"},
                {"PLURX_FORGE_TOKEN_FILE": "", "STUB_PULL_EXIT": "1", "STUB_PULL_ERROR": "manifest unknown"},
            ):
                with self.subTest(**overrides):
                    result, calls = self.remote(forge, **overrides)
                    self.assertEqual(result.returncode, 1, result.stderr)
                    self.assertEqual(result.stdout, "")
                    self.assertFalse(any(call.startswith(("build", "push")) for call in calls))
            self.assertEqual(forge.dispatches, [])

    def test_an_unknown_policy_is_refused(self):
        result, calls = self.run_script("pull", PLURX_BUILD_POLICY="sometimes")
        self.assertEqual(result.returncode, 1)
        self.assertIn("PLURX_BUILD_POLICY", result.stderr)
        self.assertEqual(calls, [])


class RoomCase(FleetImageCase.__base__):
    """`room`: no local build of the standard image below the free-space floor."""

    run_script = FleetImageCase.run_script

    def test_a_build_is_refused_below_the_floor(self):
        result, _ = self.run_script("room", PLURX_BUILD_MIN_FREE_GIB="1000000000")
        self.assertEqual(result.returncode, 1)
        self.assertIn("Not building here", result.stderr)
        self.assertIn("PLURX_BUILD_POLICY=remote", result.stderr)

    def test_a_build_with_room_goes_ahead(self):
        result, _ = self.run_script("room", PLURX_BUILD_MIN_FREE_GIB="0.001")
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_the_floor_can_be_turned_off_and_rejects_nonsense(self):
        result, calls = self.run_script("room", PLURX_BUILD_MIN_FREE_GIB="0")
        self.assertEqual(result.returncode, 0)
        self.assertEqual(calls, [])
        for value in ("-1", "plenty"):
            with self.subTest(value=value):
                result, _ = self.run_script("room", PLURX_BUILD_MIN_FREE_GIB=value)
                self.assertEqual(result.returncode, 1)

    def test_hosts_without_a_local_docker_root_or_with_a_pinned_image_are_not_measured(self):
        result, _ = self.run_script("room", PLURX_BUILD_MIN_FREE_GIB="1000000000",
                                    STUB_DOCKER_ROOT="/nonexistent/docker-desktop-vm")
        self.assertEqual(result.returncode, 0, result.stderr)
        with tempfile.TemporaryDirectory() as temporary:
            locked = Path(temporary) / "locked"
            (locked / "docker").mkdir(parents=True)
            locked.chmod(0)
            try:
                result, _ = self.run_script("room", PLURX_BUILD_MIN_FREE_GIB="1000000000",
                                            STUB_DOCKER_ROOT=str(locked / "docker"))
            finally:
                locked.chmod(0o700)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("not checking free space", result.stderr)
        result, calls = self.run_script("room", PLURX_BUILD_MIN_FREE_GIB="1000000000", STUB_PINNED="1")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse(any(call.startswith("info") for call in calls))


if __name__ == "__main__":
    unittest.main()
