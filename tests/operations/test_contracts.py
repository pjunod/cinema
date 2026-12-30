from __future__ import annotations

import json
import os
from pathlib import Path
import re
import runpy
import subprocess
import sys
import tempfile
import textwrap
import tomllib
import unittest

from validation import mirror_guard
from unittest import mock

from validation import runner_fleet as runner_fleet_module
from validation import selected_python_dependencies as numpy_pin


ROOT = Path(__file__).resolve().parents[2]

# The fleet registry reaches every workflow through one repository variable,
# and every use carries the same fallback so an unset variable can never
# resolve to Docker Hub (an empty registry means docker.io to `docker login`
# and to `docker/login-action`).
FLEET_REGISTRY_EXPR = "${{ vars.FLEET_REGISTRY || 'fleet-registry.unset.invalid' }}"
# Workflows that run only on the public GitHub mirror, on GitHub-hosted
# runners. Every other workflow is Forgejo CI on the self-hosted fleet and is
# held to that boundary below; these are held to their own contract instead
# (test_github_only_workflows_never_reach_the_fleet), which is what makes the
# exemption safe rather than a hole.
def all_workflow_paths(pattern="*.y*ml"):
    return sorted(path for prefix in mirror_guard.PREFIXES for path in (ROOT / prefix).glob(pattern))


GITHUB_ONLY_WORKFLOWS = frozenset({
    ".github/workflows/github-release.yml",
    ".github/workflows/desktop-qualification.yml",
})
GITHUB_HOSTED_RUNNERS = frozenset(
    # No Intel macOS runner: macOS releases are Apple Silicon only.
    {"ubuntu-24.04", "ubuntu-24.04-arm", "macos-latest", "windows-2022"}
)


def read_raw(path: str) -> str:
    return (ROOT / path).read_text(encoding="utf-8")


def read(path: str) -> str:
    # A CI workflow is read without its public-mirror gate: every contract here
    # is about the recipe, and the gate is held by its own test below.
    text = read_raw(path)
    return mirror_guard.strip(text) if mirror_guard.is_ci_workflow(path) else text


def make_dry_run_commands(target: str, *variables: str) -> list[str]:
    result = subprocess.run(
        ["make", "--no-print-directory", "-n", target, *variables],
        cwd=ROOT,
        check=True,
        text=True,
        stdout=subprocess.PIPE,
    )
    commands: list[str] = []
    continued: list[str] = []
    for raw_line in result.stdout.splitlines():
        line = raw_line.strip()
        if not line or line.startswith("#"):
            continue
        if line.endswith("\\"):
            continued.append(line[:-1].rstrip())
            continue
        continued.append(line)
        commands.append(" ".join(continued))
        continued = []
    if continued:
        raise AssertionError(f"unterminated recipe continuation for make {target}")
    return commands


def raw_job_blocks(path: str) -> dict[str, str]:
    return workflow_job_blocks(path, raw=True)


def workflow_job_blocks(path: str, raw: bool = False) -> dict[str, str]:
    jobs = (read_raw(path) if raw else read(path)).split("\njobs:\n", 1)[1]
    starts = list(re.finditer(r"(?m)^  ([a-zA-Z0-9_-]+):\n", jobs))
    return {
        match.group(1): jobs[match.start() : starts[index + 1].start()]
        if index + 1 < len(starts)
        else jobs[match.start() :]
        for index, match in enumerate(starts)
    }


def workflow_step_blocks(job: str) -> dict[str, str]:
    starts = list(re.finditer(r"(?m)^      - name: (.+)\n", job))
    return {
        match.group(1): job[match.start() : starts[index + 1].start()]
        if index + 1 < len(starts)
        else job[match.start() :]
        for index, match in enumerate(starts)
    }


def workflow_job_needs(job: str) -> tuple[str, ...]:
    inline = re.search(r"(?m)^    needs: (.+)$", job)
    if inline is not None:
        value = inline.group(1).strip()
        if value.startswith("[") and value.endswith("]"):
            return tuple(
                item.strip() for item in value[1:-1].split(",") if item.strip()
            )
        return (value,)
    block = re.search(r"(?m)^    needs:\n((?:      - [^\n]+\n)+)", job)
    if block is None:
        return ()
    return tuple(
        line.removeprefix("      - ")
        for line in block.group(1).splitlines()
    )


def workflow_step_scalar(step: str, key: str) -> str:
    values = re.findall(rf"(?m)^        {re.escape(key)}: ([^\n]+)$", step)
    if len(values) != 1:
        raise AssertionError(f"expected one scalar {key!r}, found {len(values)}")
    return values[0].split(" #", 1)[0].rstrip()


def runner_fleet() -> dict:
    with (ROOT / "validation/runner-fleet.toml").open("rb") as handle:
        return tomllib.load(handle)


def rostered_runners() -> tuple[tuple[str, frozenset[str]], ...]:
    """Each rostered runner and every label the forge would match it against.

    `self-hosted` and the operating-system and architecture labels are added by
    the forge, never by the ansible inventory; `validation.runner_fleet`
    derives them (ci-fleet carries a copy of the same module).
    """
    return runner_fleet_module.rostered_runners(runner_fleet())


def store_shard_count() -> int:
    """The single declared Store shard count, from the shard job's `env`."""
    return int(
        re.search(
            r'(?m)^      SHARD_COUNT: "(\d+)"$',
            read(".forgejo/workflows/store-shards.yml"),
        ).group(1)
    )


def self_hosted_label_sets(block: str) -> list[tuple[str, ...]]:
    """Every self-hosted label set a job's `runs-on` can resolve to."""
    return runner_fleet_module.self_hosted_label_sets(block)


def workflow_step_literal(step: str, key: str) -> list[str]:
    marker = f"        {key}: |"
    lines = step.splitlines()
    try:
        start = lines.index(marker) + 1
    except ValueError as exc:
        raise AssertionError(f"expected one literal {key!r}") from exc

    value: list[str] = []
    for line in lines[start:]:
        if line and len(line) - len(line.lstrip(" ")) <= 8:
            break
        if not line:
            value.append("")
            continue
        if not line.startswith("          "):
            raise AssertionError(f"malformed literal {key!r}: {line!r}")
        value.append(line[10:])
    return value


class OperationsContractCase(unittest.TestCase):
    def assert_wal_run_uses_workspace_scratch(self, step: str) -> None:
        self.assertIn("        shell: bash\n", step)
        self.assertEqual(
            [line for line in workflow_step_literal(step, "run") if not line.lstrip().startswith("#")],
            [
                "set -euo pipefail",
                'workspace="$(cd -P -- "$GITHUB_WORKSPACE" && pwd -P)"',
                'wal_scratch="$(mktemp -d -- "$workspace/.plurx-cluster-wal.XXXXXXXX")"',
                'export TMPDIR="$wal_scratch"',
                """trap 'rm -rf --one-file-system -- "$wal_scratch"' EXIT""",
                "make cluster-wal-check",
            ],
        )

    def test_public_oracle_provisions_from_committed_archives_without_network(self):
        # A 5 s connect timeout to static.crates.io once cost a pull request a
        # whole lane. Everything needed is committed, so any attempt to start a
        # downloader or open a socket is a regression, not something to retry.
        provision = runpy.run_path(str(ROOT / "scripts/provision-hiqlite-upstream"))
        offline = AssertionError("the public oracle must not leave the checkout")
        with tempfile.TemporaryDirectory() as temporary:
            destination = Path(temporary) / "fixture"
            with mock.patch.object(sys, "argv", ["provision", str(destination)]), \
                    mock.patch("subprocess.Popen", side_effect=offline) as popen, \
                    mock.patch("socket.socket", side_effect=offline) as connection, \
                    mock.patch("socket.getaddrinfo", side_effect=offline) as lookup, \
                    mock.patch("builtins.print"):
                provision["main"]()
            # An attempt whose failure was swallowed still counts.
            for attempt in (popen, connection, lookup):
                attempt.assert_not_called()
            for crate in ("hiqlite", "hiqlite-wal"):
                self.assertTrue((destination / f"{crate}-0.14.0/src/lib.rs").is_file())

    def test_public_oracle_refuses_wrong_oversized_or_missing_archives(self):
        provision = runpy.run_path(str(ROOT / "scripts/provision-hiqlite-upstream"))
        name = "hiqlite-0.14.0.crate"
        genuine = (provision["ARCHIVES"] / name).read_bytes()
        cases = (
            (genuine[:-1] + bytes([genuine[-1] ^ 1]), ValueError, "registry checksum mismatch"),
            (b"x" * (provision["ARCHIVE_LIMIT"] + 1), ValueError, "exceeds its bound"),
            (None, FileNotFoundError, name),
        )
        for payload, error, message in cases:
            with self.subTest(message=message), tempfile.TemporaryDirectory() as temporary:
                # The committed, genuine copy exists throughout: a refused
                # archive must not be replaced by it or by a second read.
                archives = Path(temporary) / "archives"
                archives.mkdir()
                if payload is not None:
                    (archives / name).write_bytes(payload)
                destination = Path(temporary) / "fixture"
                argv = ["provision", str(destination), "--archive-dir", str(archives)]
                with mock.patch.object(sys, "argv", argv), self.assertRaisesRegex(error, message):
                    provision["main"]()
                self.assertEqual(list(Path(temporary).iterdir()), [archives])

    def test_decoder_artifact_hash_opens_once_and_enforces_the_stream_ceiling(self):
        source = read("crates/plurxd-media/src/decoder_health.rs")
        digest = source.split("async fn file_digest", 1)[1].split(
            "async fn run", 1
        )[0]

        self.assertLess(digest.index("File::open(path)"), digest.index("file.metadata()"))
        self.assertIn("total.checked_add(read as u64)?", digest)
        self.assertIn("total > MAX_ARTIFACT_BYTES", digest)

    def test_external_actions_are_immutable_and_checkout_drops_credentials(self):
        action_paths = sorted((ROOT / ".github/actions").glob("*/action.yml"))
        workflow_paths = all_workflow_paths("*.yml")
        checkout_count = 0
        credential_drop_count = 0
        for path in (*action_paths, *workflow_paths):
            source = path.read_text(encoding="utf-8")
            for match in re.finditer(
                r"(?m)^\s*(?:-\s+)?uses:\s+(https://\S+)", source
            ):
                action = match.group(1)
                self.assertRegex(
                    action,
                    r"@[0-9a-f]{40}$",
                    f"{path.relative_to(ROOT)} has a mutable action input: {action}",
                )
            checkout_count += source.count(
                "https://data.forgejo.org/actions/checkout@"
            )
            credential_drop_count += source.count("persist-credentials: false")
        self.assertEqual(checkout_count, credential_drop_count)

    def test_live_tv_ffmpeg_clears_inherited_environment(self):
        live_tv = read("crates/plurxd-media-core/src/live_tv.rs")
        command = live_tv.split("fn live_ffmpeg_command(", 1)[1].split(
            "fn live_probe_args", 1
        )[0]
        self.assertIn(".env_clear()", command)
        self.assertIn('.env("LC_ALL", "C")', command)

    def test_live_tv_browser_fixture_traverses_master_and_recovers_exact_request(self):
        import ast
        from types import SimpleNamespace
        from urllib.parse import urlsplit

        tree = ast.parse(read("scripts/live-tv-browser"))
        intercept = next(node for node in ast.walk(tree)
                         if isinstance(node, ast.FunctionDef) and node.name == "intercept")
        with tempfile.TemporaryDirectory() as temporary:
            media = Path(temporary)
            (media / "0.ts").write_bytes(b"synthetic transport stream")
            sessions = {"fixture-1": {"opened": 0, "closed": False}}
            violations = []
            namespace = {"re": re, "urlsplit": urlsplit, "media": media,
                         "time": SimpleNamespace(monotonic=lambda: 0),
                         "sessions": sessions, "violations": violations,
                         "host": SimpleNamespace(token="fixture-token"),
                         "channels": [{"id": "one"}], "events": [],
                         "mode": {"next": "normal"}, "starts_by_id": {},
                         "start_requests": [], "resumes": [], "retirements": []}
            namespace["active"] = lambda: [key for key, value in sessions.items() if not value["closed"]]
            exec(compile(ast.Module(body=[intercept], type_ignores=[]),
                         "scripts/live-tv-browser", "exec"), namespace)

            def request(path, method="GET", headers=None, body=None):
                response = {}
                incoming = SimpleNamespace(
                    url="http://fixture.invalid/api/v1/live-tv/" + path,
                    method=method, headers=headers or {}, post_data_json=body)
                namespace["intercept"](SimpleNamespace(
                    request=incoming, fulfill=lambda **value: response.update(value)))
                return response

            def get(suffix, headers=None):
                return request("sessions/fixture-1/" + suffix, headers=headers)

            master = get("master.m3u8")
            self.assertEqual(master["content_type"], "application/vnd.apple.mpegurl")
            variants = [line for line in master["body"].splitlines()
                        if line and not line.startswith("#")]
            self.assertEqual(variants, ["index.m3u8"])
            self.assertIn("#EXT-X-STREAM-INF:", master["body"])
            playlist = get(variants[0])
            segments = [line for line in playlist["body"].splitlines()
                        if line and not line.startswith("#")]
            self.assertEqual(segments[0], "0.ts")
            self.assertEqual(get(segments[0])["body"], b"synthetic transport stream")
            self.assertEqual(violations, [])
            with self.assertRaises(AssertionError):
                get("unexpected.m3u8")
            get("master.m3u8", {"authorization": "Bearer fixture-only"})
            self.assertEqual(len(violations), 1, "capability reads still flag account credentials")
            sessions["fixture-1"]["closed"] = True
            self.assertEqual(get("master.m3u8")["status"], 410)

            auth = {"authorization": "Bearer fixture-token"}
            request_id = "a" * 32
            path = "starts/" + request_id
            activation = request("channels/one/sessions", "POST", auth,
                                 {"request_id": request_id})["json"]
            self.assertEqual(namespace["starts_by_id"][request_id], activation["session_id"])
            self.assertEqual(request("channels/one/sessions", "POST", auth,
                                     {"request_id": request_id})["json"], activation)
            self.assertEqual(len(sessions), 2, "replay must not allocate another capability")
            self.assertEqual(request(path + "/resume", "POST")["status"], 401)
            self.assertEqual(request(path, "DELETE")["status"], 401)
            self.assertFalse(sessions[activation["session_id"]]["closed"])
            self.assertEqual(request("starts/" + "b" * 32 + "/resume", "POST", auth)["status"], 404)
            resumed = request(path + "/resume", "POST", auth)["json"]
            self.assertEqual(resumed, {"outcome": "live", "session": activation})
            self.assertEqual(namespace["resumes"], [request_id])
            self.assertEqual(len(sessions), 2, "resume must not tune")
            self.assertEqual(request(path, "DELETE", auth)["json"], {"outcome": "retired"})
            self.assertEqual(request(path + "/resume", "POST", auth)["json"], {"outcome": "ended"})
            self.assertEqual(request(path, "DELETE", auth)["json"], {"outcome": "retired"})
            self.assertEqual(namespace["events"], ["start:fixture-2", "release:fixture-2"])
            self.assertEqual(request("channels/one/sessions", "POST", auth,
                                     {"request_id": ""})["status"], 400)
            self.assertEqual(len(sessions), 2)

    def test_private_origin_fetches_use_only_step_scoped_credentials(self):
        checked = 0
        for path in all_workflow_paths("*.yml"):
            workflow = path.read_text(encoding="utf-8")
            fetches = list(re.finditer(r"fetch --no-tags --force origin", workflow))
            checked += len(fetches)
            for fetch in fetches:
                step_start = workflow.rfind("\n      - name:", 0, fetch.start())
                step_end = workflow.find("\n      - ", fetch.end())
                step = workflow[step_start : None if step_end < 0 else step_end]
                self.assertIn(
                    "GITHUB_TOKEN: ${{ github.token }}",
                    step,
                    path.relative_to(ROOT),
                )
                self.assertIn(
                    'http.extraheader="AUTHORIZATION: basic $auth"',
                    step,
                    path.relative_to(ROOT),
                )
                self.assertNotIn("git config", step, path.relative_to(ROOT))
        self.assertGreaterEqual(checked, 4)

    def test_browser_validation_never_claims_host_audio_or_media_controls(self):
        for path in ("scripts/playback-lab", "scripts/ui-baseline"):
            with self.subTest(path=path):
                script = read(path)
                self.assertIn('"--mute-audio"', script)
                self.assertIn("HardwareMediaKeyHandling", script)

    def test_ui_baseline_waits_for_current_boot_caption_probe_and_registered_children(self):
        from types import SimpleNamespace
        from unittest.mock import patch

        harness = runpy.run_path(str(ROOT / "scripts/ui-baseline"), run_name="caption_fixture_contract")
        wait = harness["SelfHost"].wait_for_caption_probe
        source = read("scripts/ui-baseline")
        self.assertIn("probe_log_offset = self.log.stat().st_size\n        self.spawn()\n        self.wait_for_caption_probe(probe_log_offset)", source)
        self.assertIn("self.require_jellyfin_listener()", source)
        with tempfile.TemporaryDirectory() as temporary:
            log = Path(temporary) / "daemon.log"
            old = b"caption graph probe complete\n"
            log.write_bytes(old + b"new boot\n")
            fixture = SimpleNamespace(log=log, proc=SimpleNamespace(poll=lambda: None),
                                      base_url="http://fixture.invalid", token="fixture-only")
            def observe(read_processes, read_boot_log, alive, **clock):
                self.assertEqual(read_boot_log(), "new boot\n")
                self.assertTrue(alive())
                self.assertEqual(read_processes(3), [{"pid": 123}])
                self.assertIn("now", clock)
                self.assertIn("sleep", clock)
            with patch.dict(wait.__globals__, {"wait_for_fixture_idle": observe,
                    "api": lambda *args, **kwargs: {"processes": [{"pid": 123}]}}):
                wait(fixture, len(old))
            with patch.dict(wait.__globals__, {"wait_for_fixture_idle": observe,
                    "api": lambda *args, **kwargs: {}}):
                with self.assertRaises(harness["Fail"]):
                    wait(fixture, len(old))

    def test_ui_baseline_hostname_wrap_fixture_overflows_its_cell_on_any_face(self):
        # The nodes-table stress fixture asserts that an unbreakable hostname
        # wraps inside its cell. That is only a test of the CSS when the token
        # is wider than the cell on whatever face the runner resolves for
        # `system-ui`; a token about as wide as the meridian 1280 stacked cell
        # wrapped on wide faces and fitted on narrow ones (CI run 9084). Pin
        # the premise: at 4px per character, below any real face at the
        # hostname's 14px, the token still exceeds the card's maximum width.
        script = read("scripts/ui-baseline")
        body = script.split("def stress_cluster_strip_containment(", 1)[1]
        body = body.split("\ndef ", 1)[0]
        unit = re.search(r'const unit = "([^"]+)";', body).group(1)
        repeat = int(re.search(r"const host = unit\.repeat\((\d+)\);", body).group(1))
        card_max = int(re.search(r'card\.style\.maxWidth = "(\d+)px";', body).group(1))
        self.assertRegex(unit, r"^[A-Za-z0-9]+$", "the token must offer no break opportunity")
        self.assertGreater(len(unit) * repeat * 4, card_max)
        self.assertIn("overflow-wrap:anywhere", read("crates/plurxd/src/web/app.css").split(".clhost{", 1)[1].split("}", 1)[0])

    def test_ui_baseline_starts_poll_observation_after_route_settles(self):
        script = read("scripts/ui-baseline")

        # The contract is that every route publishing a settled phase is waited
        # on before the polling observation window opens — not that the set is
        # spelled on one line. Pinning the literal made adding a route a
        # two-file edit whose second file had nothing to do with the change.
        settled_gate = re.search(
            r"if name in \{([^}]*)\}:\s*\n\s*page\.wait_for_selector\(", script
        )
        self.assertIsNotNone(settled_gate, "ui-baseline no longer gates on the settled phase")
        waited = set(re.findall(r'"([^"]+)"', settled_gate.group(1)))
        for route in ("home", "activity", "analysis", "settings", "settings-developer",
                      "live-tv", "live-tv-grid"):
            self.assertIn(route, waited, f"{route} publishes a settled phase but is not waited on")
        self.assertIn('[data-phase="settled"]', script)
        self.assertIn('wait_until="domcontentloaded"', script)
        self.assertIn("activity_poll_paused = pause_activity_polling", script)
        self.assertIn('page.wait_for_load_state("networkidle"', script)
        self.assertIn("resume_activity_polling(page)", script)
        # The settings tick budget is enforced inside the page, not by counting
        # requests from Python. A count read over a round trip cannot bound a
        # 2s timer: on a starved runner it is handed the total only after the
        # interval has fired again, and the golden then fails on
        # `GET /api/v1/scan/status 3 -> 4` with nothing about the page changed.
        # So what this pins is the clamp and the boundary the capture waits on.
        self.assertIn("window.__plurxSettingsScanTicks >= 2", script)
        self.assertIn("window.__plurxSettingsScanCaptureTick = true", script)
        self.assertIn(
            '"() => window.__plurxSettingsScanCaptureTick === true"', script
        )
        self.assertNotIn(
            'api_calls.count("GET /api/v1/scan/status") <', script,
            "the settings poll budget must not go back to a Python-side count",
        )
        # Settings waits for the activity fetch to finish like every other
        # route. It used to be excluded, so the recorders could run while the
        # response was in flight and re-render the page under the tab walk.
        self.assertIn("if activity_poll_paused:", script)
        self.assertIn(
            "window.__plurxGlobalActivityCaptureTick === true && !ACT_POLLING",
            script,
        )
        self.assertNotIn('if activity_poll_paused and name != "settings":', script)
        # The legacy Analysis URL runs the canonical Activity Work view.
        # It must wait for that route's retained page poll and its responses.
        self.assertIn('activity_view = name in {"activity", "analysis"}', script)
        self.assertIn('location.hash === "#/activity"', script)
        self.assertIn('ACTIVITY_UI.work.group === "analysis"', script)
        self.assertIn("window.__plurxActivityCaptureTick === true", script)
        self.assertIn("!ACTIVITY_DATA.workBusy && !ACTIVITY_ANALYSIS.busy", script)
        self.assertIn("if (ACT_TIMER) clearInterval(ACT_TIMER);", script)
        player_open = script.index(
            'if route.get("player"):', script.index("def capture_route")
        )
        self.assertLess(
            script.index("pause_activity_polling(page, name, args.timeout)", player_open),
            script.index("open_player(page, args.timeout)", player_open),
        )
        self.assertLess(
            script.index('[data-phase="settled"]'),
            script.index("resume_activity_polling(page)", script.index("def capture_route")),
        )
        self.assertLess(
            script.index("resume_activity_polling(page)", script.index("def capture_route")),
            script.index("page.wait_for_timeout(settle_ms)"),
        )

    def test_ui_baseline_device_poll_is_stable_without_masking_extra_sign_ins(self):
        contract = runpy.run_path(
            str(ROOT / "scripts/ui-baseline"), run_name="ui_baseline_device_contract"
        )
        path = contract["api_path"]
        counted = contract["counted_api_calls"]
        create = "POST /api/v1/auth/device-sign-ins"
        nearby = "GET /api/v1/auth/device-sign-ins/nearby"
        poll = "POST /api/v1/auth/device-sign-ins/<id>/poll"
        first = "/api/v1/auth/device-sign-ins/42a557a3-6672-455d-aa1f-86587b34b399/poll"
        second = "/api/v1/auth/device-sign-ins/d25579a2-d17c-4267-836e-8272e67acb6a/poll"
        self.assertEqual("POST " + path(first), poll)
        self.assertEqual(path(first), path(second))
        self.assertEqual(path(first.replace("/poll", "/claim")), first.replace("/poll", "/claim"))
        self.assertEqual(counted("auth", {}, [create, poll]), {create: 1, poll: 1})
        self.assertEqual(counted("auth", {}, [create, create, poll, poll]), {create: 2, poll: 1})
        self.assertEqual(counted("auth", {}, [create]), {create: 1})
        self.assertEqual(counted("home", {}, [nearby, nearby]), {nearby: 2})

    def test_ui_baseline_preserves_exact_periodic_route_request_counts(self):
        contract = runpy.run_path(
            str(ROOT / "scripts/ui-baseline"), run_name="ui_baseline_request_contract"
        )
        counted = contract["counted_api_calls"]

        self.assertEqual(
            counted(
                "activity",
                {},
                ["GET /api/v1/activity/detail"] * 3
                + ["GET /api/v1/cluster/nodes"],
            ),
            {
                "GET /api/v1/activity/detail": 3,
                "GET /api/v1/cluster/nodes": 1,
            },
        )
        self.assertEqual(
            counted(
                "analysis",
                {},
                ["GET /api/v1/activity/detail"] * 3
                + ["GET /api/v1/cluster/jobs/overview"] * 2
                + ["GET /api/v1/cluster/jobs"],
            ),
            {
                "GET /api/v1/activity/detail": 3,
                "GET /api/v1/cluster/jobs/overview": 2,
                "GET /api/v1/cluster/jobs": 1,
            },
        )

    def test_ui_baseline_records_a_device_sign_in_the_same_way_on_every_visit(self):
        contract = runpy.run_path(
            str(ROOT / "scripts/ui-baseline"), run_name="ui_baseline_request_contract"
        )
        path, counted = contract["api_path"], contract["counted_api_calls"]
        begin = "POST " + path("/api/v1/auth/device-sign-ins")
        near = "GET " + path("/api/v1/auth/device-sign-ins/nearby")
        # A new request ID each time, and as many polls as the host had time for.
        seen = [
            counted("auth", {}, [begin] + ["POST " + path(f"/api/v1/auth/device-sign-ins/{job}/poll")] * polls
                    + [near])
            for job, polls in (("c6bccfd0-4bf9-41c5-a0e3-ca9b9b05178c", 1),
                               ("c89b4174-7820-4237-8c93-378f77fed29c", 3))
        ]
        self.assertEqual(seen[0], seen[1])
        self.assertEqual(seen[0], {begin: 1, near: 1, "POST /api/v1/auth/device-sign-ins/<id>/poll": 1})
        # The nearby read stops after one answer here, so a second one is a defect.
        self.assertEqual(counted("home", {}, [near] * 2), {near: 2})
        # Only a whole UUID segment is an ID; a word in the same place is a route.
        self.assertEqual(path("/api/v1/auth/device-sign-ins/claim"), "/api/v1/auth/device-sign-ins/claim")

    def test_ui_baseline_pins_vod_index_status_before_seeding_libraries(self):
        script = read("scripts/ui-baseline")
        seed = script.index("    def seed(self):")
        pinned = script.index('"/cluster/jobs/pause"', seed)
        libraries = script.index("for name, kind, share in LIBRARIES:", seed)

        self.assertLess(pinned, libraries)

    def test_activity_capture_observes_one_real_tick_without_hiding_extra_requests(self):
        script = read("scripts/ui-baseline")
        capture = runpy.run_path(str(ROOT / "scripts/ui-baseline"))["ACTIVITY_CAPTURE_JS"]
        # setPageTimer and render are both the router's; the shell is markup
        # and tags now (docs/clients/WEB-SHELL-LAYOUT.md).
        web = read("crates/plurxd/src/web/router.js")
        page_timer = web.split("function setPageTimer(", 1)[1].split("\nasync function render()", 1)[0]
        production = "function setPageTimer(" + page_timer
        contract = r"""
const assert = require('node:assert/strict');
const vm = require('node:vm');
const [capture, production] = process.argv.slice(1);
for (const startupDelay of [0, 1600, 7000]) {
  for (const extraRequest of [false, true]) {
    let now = 0, next = 0;
    const timers = new Map(), calls = [];
    const context = vm.createContext({
      location: {hash: '#/activity'}, PAGE_TIMER: null, PAGE_RENDER_GENERATION: 1,
      setInterval(callback, delay, ...args) {
        const id = ++next;
        timers.set(id, {callback, delay, args, due: now + delay});
        return id;
      },
      clearInterval(id) { timers.delete(id); },
      record: value => calls.push(value),
    });
    context.window = context;
    vm.runInContext(capture + '\n' + production, context);
    vm.runInContext(`
      record('activity/detail'); // initial production render
      setPageTimer(() => record('activity/detail'), 3000);
      setInterval(() => record('unrelated'), 4000);
    `, context);
    if (extraRequest) {
      vm.runInContext("setInterval(() => record('activity/detail'), 4000)", context);
    }
    const target = startupDelay + 4500;
    while (true) {
      const ready = [...timers].filter(([, t]) => t.due <= target)
        .sort((a, b) => a[1].due - b[1].due)[0];
      if (!ready) break;
      const [id, timer] = ready;
      now = timer.due;
      timer.due += timer.delay;
      timer.callback(...timer.args);
    }
    assert.equal(context.__plurxActivityCaptureTick, true);
    assert.equal(context.PAGE_TIMER, null);
    assert.ok(calls.includes('unrelated'), 'other timers must remain real');
    const count = calls.filter(call => call === 'activity/detail').length;
    assert.equal(count === 2, !extraRequest,
      `raw request golden: delay=${startupDelay}, extra=${extraRequest}, count=${count}`);
  }
}
"""
        subprocess.run(["node", "-e", contract, capture, production], check=True)
        self.assertIn("page.add_init_script(ACTIVITY_CAPTURE_JS)", script)
        self.assertIn("ACTIVITY_DETAIL_BUSY === 0", script)

    def test_global_activity_capture_stops_before_runner_delay_adds_a_second_tick(self):
        script = read("scripts/ui-baseline")
        capture = runpy.run_path(str(ROOT / "scripts/ui-baseline"))["ACTIVITY_CAPTURE_JS"]
        contract = r"""
const assert = require('node:assert/strict');
const vm = require('node:vm');
const capture = process.argv[1];
let now = 0, next = 0;
const timers = new Map(), calls = [];
const context = vm.createContext({
  location: {hash: '#/item/7'}, ACT_TIMER: null,
  setInterval(callback, delay, ...args) {
    const id = ++next;
    timers.set(id, {callback, delay, args, due: now + delay});
    return id;
  },
  clearInterval(id) { timers.delete(id); },
  record: value => calls.push(value),
});
context.window = context;
vm.runInContext(capture, context);
vm.runInContext(`
  ACT_TIMER = setInterval(() => record('activity'), 4000);
  setInterval(() => record('unrelated'), 4000);
`, context);
const target = 8500; // Model a badly delayed 4.5s Playwright sleep callback.
while (true) {
  const ready = [...timers].filter(([, timer]) => timer.due <= target)
    .sort((a, b) => a[1].due - b[1].due)[0];
  if (!ready) break;
  const [id, timer] = ready;
  now = timer.due;
  timer.due += timer.delay;
  timer.callback(...timer.args);
  if (timers.has(id)) timers.set(id, timer);
}
assert.deepEqual(calls.filter(call => call === 'activity'), ['activity']);
assert.deepEqual(calls.filter(call => call === 'unrelated'), ['unrelated', 'unrelated']);
assert.equal(context.__plurxGlobalActivityCaptureTick, true);
assert.equal(context.ACT_TIMER, null);
"""
        subprocess.run(["node", "-e", contract, capture], check=True)
        self.assertIn("window.__plurxGlobalActivityCaptureTick = false;", script)
        self.assertIn("window.__plurxGlobalActivityCaptureTick === true && !ACT_POLLING", script)

    def test_store_verdict_handles_unused_forgejo_workflow_without_weakening_required_lane(self):
        verdict = workflow_job_blocks(".forgejo/workflows/ci.yml")["cluster_store"]
        step = workflow_step_blocks(verdict)["Require the complete Store graph"]
        script = textwrap.dedent(step.split("        run: |\n", 1)[1])
        # An unused reusable workflow reports success and leaves its outputs empty.
        for shard in ("success", "skipped", "failure", "cancelled", "", "unknown"):
            for verified in ("true", "", "false"):
                with self.subTest(shard=shard, verified=verified):
                    result = subprocess.run(
                        ["bash", "-e", "-o", "pipefail", "-c", script],
                        env={**os.environ, "SHARD_RESULT": shard, "VERIFIED": verified,
                             "TESTED_SHA": "a" * 40, "GITHUB_SHA": "a" * 40},
                        capture_output=True,
                        text=True,
                    )
                    self.assertEqual(result.returncode == 0, shard == "success" and verified == "true",
                                     result.stdout + result.stderr)

    def test_ui_baseline_reserves_distinct_http_raft_and_api_ports(self):
        script = read("scripts/ui-baseline")
        contract = runpy.run_path(
            str(ROOT / "scripts/ui-baseline"), run_name="ui_baseline_port_contract"
        )
        ports = contract["free_ports"](0, 4)

        self.assertEqual(len(ports), 4)
        self.assertEqual(len(set(ports)), 4)
        self.assertTrue(all(port > 0 for port in ports))
        self.assertIn("self.port, self.raft_port, self.api_port, self.jellyfin_port = free_ports", script)
        self.assertIn('jellyfin_port = {self.jellyfin_port}', script)
        self.assertIn('raft_bind = "127.0.0.1:{self.raft_port}"', script)
        self.assertIn('api_bind = "127.0.0.1:{self.api_port}"', script)

    def test_ui_baseline_releases_players_and_narrowly_retries_root_attachment(self):
        script = read("scripts/ui-baseline")
        contract = runpy.run_path(
            str(ROOT / "scripts/ui-baseline"), run_name="ui_baseline_contract"
        )
        should_retry = contract["should_retry_capture"]
        classify_root = contract["root_attach_failure"]
        fail = contract["Fail"]
        root_attach = contract["RetryableRootAttach"]

        self.assertIn(
            'call == "GET /api/v1/files/<id>/direct"',
            script,
        )
        capture = script[script.index("def capture_route") : script.index("def context_prefs")]
        interceptor = capture.index('"**/api/v1/items/*/progress"')
        report = capture.index('page.evaluate("() => reportProgress(PLAYER.fileId)")')
        cleanup = capture.index("return closePlayer({routeLeave:true});")
        self.assertLess(interceptor, report)
        self.assertLess(report, cleanup)
        self.assertLess(cleanup, capture.index("page.close()", cleanup))
        self.assertIn("class RetryableRootAttach(Fail):", script)
        self.assertIn("except PlaywrightTimeoutError as error:", script)
        self.assertIn("attempts = 2", script)
        self.assertIn(
            "if should_retry_capture(route, e, attempt, attempts):",
            script,
        )
        self.assertIn('print(f"RETRY   {key}: {e}"', script)
        self.assertIn('print(f"FAIL    {key}: {e}"', script)
        semantic_root = classify_root("library", "#main", ["pageerror: boot failed"])
        transient_root = classify_root("library", "#main", [])
        self.assertIs(type(semantic_root), fail)
        self.assertIs(type(transient_root), root_attach)
        self.assertFalse(should_retry({}, semantic_root, 0, 2))
        self.assertTrue(should_retry({}, root_attach("root"), 0, 2))
        self.assertFalse(should_retry({}, root_attach("root"), 1, 2))
        self.assertFalse(should_retry({}, fail("semantic"), 0, 2))
        self.assertTrue(should_retry({"player": True}, fail("legacy player"), 0, 2))
        self.assertFalse(should_retry({"player": True}, fail("legacy player"), 1, 2))
        self.assertLess(
            cleanup,
            script.index("page.close()", script.index("def capture_route")),
        )

    def test_rust_test_artifacts_omit_replicated_debug_information(self):
        cargo = read("Cargo.toml")
        profile = cargo.split("[profile.test]", 1)[1].split("[", 1)[0]

        self.assertRegex(profile, r"(?m)^debug = 0$")

    def test_dev_and_test_builds_share_dependency_artifacts(self):
        # Dependencies match the test profile's debug = 0 in development
        # builds too, so the two profiles reuse one compiled copy of each.
        import tomllib

        profiles = tomllib.loads(read("Cargo.toml"))["profile"]
        self.assertEqual(profiles["dev"]["package"]["*"], {"debug": 0})
        self.assertEqual(profiles["test"], {"debug": 0})
        self.assertNotIn("debug", profiles.get("dev", {}))
        # The recovery harness keeps dependency line tables for diagnosis.
        self.assertEqual(profiles["transport-recovery"]["package"]["*"], {"debug": 1})

    def test_hiqlite_spike_omits_debug_information(self):
        spike = read("tests/workspaces/hiqlite-m0/Cargo.toml")
        for name in ("dev", "test"):
            with self.subTest(workspace="hiqlite-m0", profile=name):
                profile = spike.split(f"[profile.{name}]", 1)[1].split("[", 1)[0]
                self.assertRegex(profile, r"(?m)^debug = 0$")

    def test_compose_keeps_identity_data_and_host_ports_explicit(self):
        compose = read("deploy/docker-compose.yml")
        self.assertRegex(compose, r"(?m)^name: plurx$")
        self.assertIn(
            "      - type: bind\n"
            "        source: ${PLURX_DATA:-/srv/plurx}\n"
            "        target: /var/lib/plurx\n"
            "        bind:\n"
            "          create_host_path: false\n",
            compose,
        )
        self.assertNotIn(':/var/lib/plurx\n', compose)
        self.assertIn('${PLURX_HTTP_PORT:-32400}:32400', compose)
        self.assertIn('${PLURX_GDM_PORT:-32414}:32414/udp', compose)
        self.assertIn('user: "${PUID:-1000}:${PGID:-1000}"', compose)
        self.assertIn('PLURX_BUILD_REF: ${PLURX_BUILD_REF:-}', compose)
        self.assertIn(
            "stop_grace_period: ${PLURX_STOP_GRACE_PERIOD:-65m}", compose
        )
        self.assertIn(
            'start_period: "${PLURX_HEALTH_START_PERIOD:-25m}"', compose
        )
        self.assertIn(
            'PLURX_CLUSTER_SNAPSHOT_CHUNK_TIMEOUT_SECS: '
            '"${PLURX_CLUSTER_SNAPSHOT_CHUNK_TIMEOUT_SECS:-}"',
            compose,
        )
        self.assertIn(
            'PLURX_CLUSTER_SNAPSHOT_TRANSFER_TIMEOUT_SECS: '
            '"${PLURX_CLUSTER_SNAPSHOT_TRANSFER_TIMEOUT_SECS:-}"',
            compose,
        )
        self.assertIn(
            'PLURX_CLUSTER_INSTALL_SNAPSHOT_TIMEOUT_SECS: '
            '"${PLURX_CLUSTER_INSTALL_SNAPSHOT_TIMEOUT_SECS:-}"',
            compose,
        )
        self.assertIn(
            'PLURX_NODE_HOSTNAME: "${PLURX_NODE_HOSTNAME:-${HOSTNAME:-}}"',
            compose,
        )

    def test_discovery_uses_host_network_without_stealing_it_from_the_server(self):
        compose = read("deploy/docker-compose.yml")
        server, discovery = compose.split("  plurx-discovery:", 1)
        self.assertEqual(
            compose.count("image: ${PLURX_IMAGE:-plurx/plurxd:latest}"),
            2,
        )
        self.assertNotRegex(server, r"(?m)^    network_mode: host$")
        self.assertIn("network_mode: host", discovery)
        configured_origin = '"http://127.0.0.1:${PLURX_HTTP_PORT:-32400}"'
        configured_bind = '"127.0.0.1:${PLURX_HTTP_PORT:-32400}"'
        self.assertIn(f"PLURX_DISCOVERY_SERVER_URL: {configured_origin}", discovery)
        self.assertIn(f"PLURX_BIND: {configured_bind}", discovery)

    def _run_rollout_recipe(
        self,
        target: str,
        up_command: str,
        proof_exit: int,
        *,
        hardware_exit: int = 0,
        image_revision: str = "a" * 40,
        checkout_revision: str = "a" * 40,
        tracked_dirty: bool = False,
        discovery_image: str | None = None,
        shared_image: str = "",
        replace_exit: int = 0,
        push_exit: int = 0,
    ) -> tuple[int, Path, Path, Path, Path, Path]:
        """Run a real rollout recipe with the checker and Docker stubbed."""

        rollout = [
            line
            for line in make_dry_run_commands(target)
            if up_command in line
        ][0]
        directory = Path(tempfile.mkdtemp())
        pull_marker = directory / "compose-pull-ran"
        derive_marker = directory / "budget-derive-ran"
        proof_marker = directory / "budget-proof-ran"
        up_marker = directory / "compose-up-ran"
        image_marker = directory / "compose-up-image"
        stubs = directory / "bin"
        stubs.mkdir()
        (stubs / "python3").write_text(
            "#!/bin/sh\n"
            'case "$*" in\n'
            '  *"shared-image turn"*|*"shared-image settle"*) ;;\n'
            '  *"shared-image pull"*) printf "%s" "${STUB_SHARED_IMAGE:-}" ;;\n'
            f'  *"shared-image push"*) printf "%s" "$PLURX_IMAGE" > "{directory / "shared-image-push-ran"}"; exit {push_exit} ;;\n'
            f'  *docker-hardware*) printf "%s" "$3" > "{directory / 'hardware-output-path'}"; '
            f'echo docker-compose.yml; exit {hardware_exit} ;;\n'
            f'  *--emit-start-period*) printf derived > "{derive_marker}"; echo 2535s ;;\n'
            f'  *replace-server*) printf "%s" "$PLURX_HEALTH_START_PERIOD" > "{up_marker}"; '
            f'printf "%s" "$PLURX_IMAGE" > "{image_marker}"; '
            f'printf "%s" "$*" > "{directory / "replace-arguments"}"; exit {replace_exit} ;;\n'
            f'  *) printf "%s" "$PLURX_HEALTH_START_PERIOD" > "{proof_marker}"; exit {proof_exit} ;;\n'
            "esac\n",
            encoding="utf-8",
        )
        (stubs / "docker").write_text(
            "#!/bin/sh\n"
            'case "$*" in\n'
            '  *"compose config --images plurxd plurx-discovery"*) '
            'printf "%s\\n%s\\n" "$PLURX_IMAGE" '
            '"${STUB_DISCOVERY_IMAGE:-$PLURX_IMAGE}" ;;\n'
            '  *"compose config --images plurxd"*) echo registry.example/plurxd:test ;;\n'
            f'  *"compose pull plurxd"*) printf pulled > "{pull_marker}" ;;\n'
            '  *"org.opencontainers.image.revision"*) '
            'last=; for argument do last="$argument"; done; '
            'test "$last" = sha256:1111111111111111111111111111111111111111111111111111111111111111 '
            '|| exit 86; '
            'printf "%s\\n" "$STUB_IMAGE_REVISION" ;;\n'
            '  *"image inspect"*) '
            'echo sha256:1111111111111111111111111111111111111111111111111111111111111111 ;;\n'
            f'  *"compose build"*) test ! -e "{up_marker}" && printf built > "{directory / "compose-build-ran"}" ;;\n'
            # Only scripts/replace-server may replace the container.
            '  *"compose up"*) exit 87 ;;\n'
            "esac\n",
            encoding="utf-8",
        )
        (stubs / "git").write_text(
            "#!/bin/sh\n"
            'case "$*" in\n'
            '  "status --porcelain --untracked-files=no") '
            '[ "$STUB_TRACKED_DIRTY" = 1 ] && echo " M Makefile"; exit 0 ;;\n'
            '  "rev-parse HEAD") printf "%s\\n" "$STUB_CHECKOUT_REVISION" ;;\n'
            "  *) exit 99 ;;\n"
            "esac\n",
            encoding="utf-8",
        )
        for stub in stubs.iterdir():
            stub.chmod(0o755)
        environment = dict(os.environ, PATH=f"{stubs}:{os.environ['PATH']}")
        environment["STUB_IMAGE_REVISION"] = image_revision
        environment["STUB_CHECKOUT_REVISION"] = checkout_revision
        environment["STUB_TRACKED_DIRTY"] = "1" if tracked_dirty else "0"
        environment["STUB_SHARED_IMAGE"] = shared_image
        environment.pop("PLURX_IMAGE", None)
        if discovery_image is not None:
            environment["STUB_DISCOVERY_IMAGE"] = discovery_image
        result = subprocess.run(
            ["sh", "-c", rollout],
            cwd=ROOT,
            check=False,
            text=True,
            env=environment,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        return (
            result.returncode,
            pull_marker,
            derive_marker,
            proof_marker,
            up_marker,
            image_marker,
        )

    def test_hardware_failure_stops_both_rollouts_and_removes_temporary_overlay(self):
        from unittest.mock import patch

        for target, command in (
            ("docker-up", "replace-server --no-build"),
            ("docker-image-up", "replace-server --no-build --pull never"),
        ):
            with self.subTest(target=target), tempfile.TemporaryDirectory() as temporary:
                # Inspect the real shell-owned overlay directory; positional
                # stub arguments change when preparation flags are added.
                # Parse Make before changing TMPDIR: macOS's SDK lookup may
                # create xcrun_db, which is unrelated to the shell's overlay.
                commands = make_dry_run_commands(target)
                with patch.dict(os.environ, {"TMPDIR": temporary}), patch(
                    __name__ + ".make_dry_run_commands", return_value=commands
                ):
                    code, pull, derive, proof, up, _ = self._run_rollout_recipe(
                        target, command, proof_exit=0, hardware_exit=2
                    )
                self.assertNotEqual(code, 0)
                # docker-up resolves its read-only startup budget before Pi
                # preparation; image-up performs hardware preflight first.
                self.assertEqual(derive.exists(), target == "docker-up")
                self.assertFalse(any(marker.exists() for marker in (pull, proof, up)))
                self.assertTrue((pull.parent / "hardware-output-path").exists())
                self.assertEqual(list(Path(temporary).iterdir()), [])

    def test_a_failed_budget_proof_stops_the_rollout_before_it_touches_a_container(
        self,
    ):
        # The proof used to be a make prerequisite, so make itself guaranteed a
        # failed check stopped the deploy. It is now `&&` inside one recipe, so
        # the guarantee is shell-level and has to be exercised: a `;` here
        # would let a refused budget deploy anyway, and no assertion about the
        # recipe's text catches that.
        code, pull_marker, derive_marker, proof_marker, up_marker, _ = (
            self._run_rollout_recipe(
                "docker-up", "replace-server --no-build", proof_exit=2
            )
        )
        self.assertNotEqual(code, 0)
        self.assertFalse(pull_marker.exists())
        self.assertTrue(derive_marker.exists())
        self.assertTrue(proof_marker.exists())
        self.assertFalse(
            up_marker.exists(), "compose up ran after the budget proof failed"
        )

        code, pull_marker, derive_marker, proof_marker, up_marker, _ = (
            self._run_rollout_recipe(
                "docker-up", "replace-server --no-build", proof_exit=0
            )
        )
        self.assertEqual(code, 0)
        self.assertFalse(pull_marker.exists())
        self.assertTrue(derive_marker.exists())
        self.assertEqual(proof_marker.read_text(encoding="utf-8"), "2535s")
        self.assertTrue(up_marker.exists())
        # The period that was proved is the period that gets applied.
        self.assertEqual(up_marker.read_text(encoding="utf-8"), "2535s")
        # Nothing to share (no registry, dirty tree or pinned image): no push.
        self.assertFalse((up_marker.parent / "shared-image-push-ran").exists())

        # No node had shared this clean commit: build, then share it.
        code, _, _, _, up_marker, _ = self._run_rollout_recipe(
            "docker-up",
            "replace-server --no-build",
            proof_exit=0,
            shared_image="share " + "a" * 40,
        )
        self.assertEqual(code, 0)
        self.assertTrue(up_marker.exists())
        self.assertTrue((up_marker.parent / "shared-image-push-ran").exists())

    def test_no_rollout_target_replaces_the_container_without_asking_the_cluster(self):
        for target, count in (("docker-up", 2), ("docker-image-up", 1)):
            commands = "\n".join(make_dry_run_commands(target))
            self.assertNotIn("docker compose up", commands)
            self.assertEqual(commands.count("../scripts/replace-server"), count)
        self.assertIn('LABEL tv.plurx.replacement-admission="1"', read("Dockerfile"))

    def test_docker_up_starts_a_shared_commit_image_without_building(self):
        # Another node already built this commit: the source deploy must not
        # compile it again. The shared image ID is what gets proved and run.
        shared = "sha256:" + "2" * 64
        rollout = [
            line
            for line in make_dry_run_commands("docker-up")
            if "replace-server --no-build" in line
        ][0]
        pull = rollout.index("shared-image pull")
        # After the hardware overlay, so a Pi or override image is seen; before
        # the proof, so the shared image is what gets proved.
        self.assertGreater(pull, rollout.index("docker-hardware"))
        self.assertLess(pull, rollout.rindex("python3 ../scripts/validate-docker-startup-budget"))
        self.assertLess(
            rollout.index("replace-server --no-build --pull never"),
            rollout.index("docker compose build"),
        )
        # Built before the running server is asked, never between its answer
        # and the replacement.
        self.assertLess(
            rollout.index("docker compose build"),
            rollout.rindex("replace-server --no-build"),
        )
        # Shared before the running server is asked: a refused replacement must
        # not cost the next host a compile.
        self.assertLess(
            rollout.index("docker compose build"),
            rollout.index("shared-image push"),
        )
        self.assertLess(
            rollout.index("shared-image push"),
            rollout.rindex("replace-server --no-build"),
        )
        # Hosts started together go one at a time: the turn covers the lookup,
        # the build and the push, and a cluster member's return to health.
        self.assertLess(rollout.index("shared-image turn --pid"), pull)
        self.assertGreater(
            rollout.index("shared-image settle"), rollout.index("shared-image push"))

        code, _, derive_marker, proof_marker, up_marker, image_marker = (
            self._run_rollout_recipe(
                "docker-up",
                "replace-server --no-build",
                proof_exit=0,
                shared_image="use " + shared,
            )
        )
        self.assertEqual(code, 0)
        self.assertTrue(derive_marker.exists())
        self.assertEqual(proof_marker.read_text(encoding="utf-8"), "2535s")
        self.assertEqual(up_marker.read_text(encoding="utf-8"), "2535s")
        self.assertEqual(image_marker.read_text(encoding="utf-8"), shared)
        self.assertFalse((up_marker.parent / "shared-image-push-ran").exists())

        # A refused proof still leaves the running container alone.
        code, _, _, _, up_marker, _ = self._run_rollout_recipe(
            "docker-up",
            "replace-server --no-build",
            proof_exit=2,
            shared_image="use " + shared,
        )
        self.assertNotEqual(code, 0)
        self.assertFalse(up_marker.exists())

    def test_docker_up_shares_its_build_when_the_replacement_is_refused(self):
        # The cluster refuses a replacement while another voter is down. The
        # image is finished by then, and every other host needs the same one.
        # A push that dies must not stop the replacement either.
        for replace_exit, push_exit in ((0, 0), (1, 0), (0, 1)):
            with self.subTest(replace_exit=replace_exit, push_exit=push_exit):
                code, _, _, _, up_marker, _ = self._run_rollout_recipe(
                    "docker-up",
                    "replace-server --no-build",
                    proof_exit=0,
                    shared_image="share " + "a" * 40,
                    replace_exit=replace_exit,
                    push_exit=push_exit,
                )
                self.assertEqual(code, replace_exit)
                self.assertTrue((up_marker.parent / "compose-build-ran").exists())
                self.assertTrue(up_marker.exists())
                self.assertTrue((up_marker.parent / "shared-image-push-ran").exists())

    def test_prebuilt_image_rollout_matching_revision_proves_then_replaces(self):
        commands = make_dry_run_commands("docker-image-up")
        rollouts = [
            line
            for line in commands
            if "replace-server --no-build --pull never" in line
        ]
        self.assertEqual(len(rollouts), 1)
        rollout = rollouts[0]
        self.assertTrue(rollout.startswith("cd deploy && "))
        self.assertEqual(rollout.count("docker compose pull plurxd"), 1)
        self.assertEqual(rollout.count("--emit-start-period"), 1)
        proof = (
            'PLURX_IMAGE="$image_id" PLURX_HEALTH_START_PERIOD="$period" python3 '
            "../scripts/validate-docker-startup-budget"
        )
        up = "replace-server --no-build --pull never"
        self.assertIn(proof, rollout)
        self.assertLess(
            rollout.index("docker compose pull plurxd"),
            rollout.index("--emit-start-period"),
        )
        self.assertLess(rollout.index("--emit-start-period"), rollout.index(proof))
        self.assertLess(rollout.index(proof), rollout.index(up))
        self.assertIn(
            'PLURX_IMAGE="$image_id" PLURX_HEALTH_START_PERIOD="$period" PLURX_NODE_HOSTNAME=',
            rollout,
        )
        self.assertIn("docker image inspect --format '{{.Id}}'", rollout)
        self.assertIn('org.opencontainers.image.revision', rollout)
        self.assertIn('git status --porcelain --untracked-files=no', rollout)
        self.assertIn('git rev-parse HEAD', rollout)
        self.assertIn(
            'PLURX_IMAGE="$image_id" docker compose config --images plurxd plurx-discovery',
            rollout,
        )
        frozen_images = (
            'PLURX_IMAGE="$image_id" docker compose config --images '
            "plurxd plurx-discovery"
        )
        self.assertLess(
            rollout.index("org.opencontainers.image.revision"),
            rollout.index(frozen_images),
        )
        self.assertLess(
            rollout.index(frozen_images), rollout.index("--emit-start-period")
        )
        self.assertNotIn("PLURX_BUILD_REF", rollout)

        code, pull_marker, derive_marker, proof_marker, up_marker, _ = (
            self._run_rollout_recipe(
                "docker-image-up", up, proof_exit=2
            )
        )
        self.assertNotEqual(code, 0)
        self.assertTrue(pull_marker.exists(), "image was not pulled before the proof")
        self.assertTrue(derive_marker.exists())
        self.assertEqual(proof_marker.read_text(encoding="utf-8"), "2535s")
        self.assertFalse(
            up_marker.exists(), "compose up ran after the budget proof failed"
        )

        code, pull_marker, derive_marker, proof_marker, up_marker, image_marker = (
            self._run_rollout_recipe(
                "docker-image-up", up, proof_exit=0
            )
        )
        self.assertEqual(code, 0)
        self.assertTrue(pull_marker.exists())
        self.assertTrue(derive_marker.exists())
        self.assertEqual(proof_marker.read_text(encoding="utf-8"), "2535s")
        self.assertTrue(up_marker.exists())
        self.assertEqual(up_marker.read_text(encoding="utf-8"), "2535s")
        self.assertEqual(
            image_marker.read_text(encoding="utf-8"),
            "sha256:" + "1" * 64,
        )

        operations = read("docs/OPERATIONS.md")
        deploy_readme = read("deploy/README.md")
        for document in (operations, deploy_readme):
            self.assertIn("org.opencontainers.image.revision", document)
            self.assertIn("--no-build --pull never", document)
        self.assertNotIn("Restore `deploy/.env` to `latest`", operations)
        self.assertIn("restore\n`deploy/.env` to `main`", operations)

    def test_prebuilt_image_rollout_refuses_a_missing_revision_before_proof(self):
        up = "replace-server --no-build --pull never"
        code, pull_marker, derive_marker, proof_marker, up_marker, _ = (
            self._run_rollout_recipe(
                "docker-image-up", up, proof_exit=0, image_revision=""
            )
        )

        self.assertNotEqual(code, 0)
        self.assertTrue(pull_marker.exists())
        self.assertFalse(derive_marker.exists())
        self.assertFalse(proof_marker.exists())
        self.assertFalse(up_marker.exists())

    def test_prebuilt_image_rollout_refuses_revision_mismatch_before_proof(self):
        up = "replace-server --no-build --pull never"
        code, pull_marker, derive_marker, proof_marker, up_marker, _ = (
            self._run_rollout_recipe(
                "docker-image-up",
                up,
                proof_exit=0,
                image_revision="a" * 40,
                checkout_revision="b" * 40,
            )
        )

        self.assertNotEqual(code, 0)
        self.assertTrue(pull_marker.exists())
        self.assertFalse(derive_marker.exists())
        self.assertFalse(proof_marker.exists())
        self.assertFalse(up_marker.exists())

    def test_prebuilt_image_rollout_refuses_dirty_source_before_proof(self):
        up = "replace-server --no-build --pull never"
        code, pull_marker, derive_marker, proof_marker, up_marker, _ = (
            self._run_rollout_recipe(
                "docker-image-up", up, proof_exit=0, tracked_dirty=True
            )
        )

        self.assertNotEqual(code, 0)
        self.assertTrue(pull_marker.exists())
        self.assertFalse(derive_marker.exists())
        self.assertFalse(proof_marker.exists())
        self.assertFalse(up_marker.exists())

    def test_prebuilt_image_rollout_refuses_divergent_discovery_image(self):
        up = "replace-server --no-build --pull never"
        code, pull_marker, derive_marker, proof_marker, up_marker, _ = (
            self._run_rollout_recipe(
                "docker-image-up",
                up,
                proof_exit=0,
                discovery_image="registry.example/plurxd:other",
            )
        )

        self.assertNotEqual(code, 0)
        self.assertTrue(pull_marker.exists())
        self.assertFalse(derive_marker.exists())
        self.assertFalse(proof_marker.exists())
        self.assertFalse(up_marker.exists())

    def test_docker_up_preserves_override_discovery_and_stamps_the_build(self):
        commands = make_dry_run_commands("docker-up")
        command = "\n".join(commands)
        rollouts = [
            line for line in commands if "replace-server --no-build" in line
        ]
        self.assertEqual(len(rollouts), 1)
        rollout = rollouts[0]
        self.assertTrue(rollout.startswith("cd deploy && "))
        self.assertEqual(rollout.count("--emit-start-period"), 1)
        # Derive once, prove that period, then apply the period that was
        # proved. A preflight proving a number the mutation does not use is
        # not a preflight, so the proof and the mutation must read the same
        # shell variable and must not each derive their own.
        proof = (
            'PLURX_HEALTH_START_PERIOD="$period" python3 '
            "../scripts/validate-docker-startup-budget"
        )
        self.assertIn(proof, rollout)
        self.assertLess(rollout.index("--emit-start-period"), rollout.index(proof))
        self.assertLess(
            rollout.index(proof), rollout.index("replace-server --no-build")
        )
        self.assertIn('PLURX_HEALTH_START_PERIOD="$period" PLURX_BUILD_REF=', rollout)
        self.assertIn("PLURX_BUILD_SHA=", rollout)
        self.assertIn("PLURX_NODE_HOSTNAME=", rollout)
        self.assertNotIn("-f deploy/docker-compose.yml", command)

        makefile = read("Makefile")
        self.assertIn("HOST_SHORTNAME := $(shell hostname -s", makefile)
        self.assertIn("BUILD_SHA := $(shell git rev-parse HEAD", makefile)
        self.assertIn('PLURX_BUILD_SHA="$(BUILD_SHA)"', makefile)
        self.assertIn('PLURX_NODE_HOSTNAME="$(HOST_SHORTNAME)"', makefile)

        dockerfile = read("Dockerfile")
        compose = read("deploy/docker-compose.yml")
        self.assertIn('ARG PLURX_BUILD_REF=""', dockerfile)
        self.assertIn("ENV PLURX_BUILD_REF=${PLURX_BUILD_REF}", dockerfile)
        self.assertIn('ARG PLURX_BUILD_SHA=""', dockerfile)
        self.assertIn("ENV PLURX_BUILD_SHA=${PLURX_BUILD_SHA}", dockerfile)
        self.assertIn("PLURX_BUILD_REF: ${PLURX_BUILD_REF:-}", compose)
        self.assertIn("PLURX_BUILD_SHA: ${PLURX_BUILD_SHA:-}", compose)

        cluster_build = read("crates/plurx-cluster-check/build.rs")
        self.assertIn('.filter(|value| !value.is_empty())', cluster_build)

        stages = list(re.finditer(r"(?im)^[ \t]*from\b.*$", dockerfile))
        runtime_stage = re.search(
            r"(?im)^[ \t]*from[ \t]+runtime-assets[ \t]+as[ \t]+runtime[ \t]*$",
            dockerfile,
        )
        self.assertIsNotNone(runtime_stage)
        assert runtime_stage is not None
        # The default build target (no --target, as compose builds it) must be
        # the shipped runtime: either the runtime stage itself is last, or the
        # last stage is a bare `FROM runtime AS <alias>` that adds nothing.
        if runtime_stage.start() != stages[-1].start():
            self.assertRegex(
                stages[-1].group(0), r"(?i)^[ \t]*from[ \t]+runtime[ \t]+as[ \t]+\S+[ \t]*$"
            )
            self.assertEqual(dockerfile[stages[-1].end() :].strip(), "")
        runtime = dockerfile[runtime_stage.end() :]
        self.assertIn('ARG PLURX_BUILD_SHA=""', runtime)
        self.assertIn(
            'LABEL org.opencontainers.image.revision="${PLURX_BUILD_SHA}"', runtime
        )
        healthcheck_instructions = list(
            re.finditer(r"(?im)^[ \t]*healthcheck\b", dockerfile)
        )
        self.assertEqual(len(healthcheck_instructions), 1)
        self.assertGreater(healthcheck_instructions[0].start(), runtime_stage.end())
        healthcheck = re.search(
            r'(?im)^[ \t]*healthcheck[ \t]+--interval=(\S+)[ \t]+'
            r'--timeout=(\S+)[ \t]+'
            r'--start-period=(\S+) \\\n'
            r'[ \t]+cmd[ \t]+\["plurxd",[ \t]*"healthcheck"\][ \t]*$',
            runtime,
        )
        self.assertIsNotNone(healthcheck)
        assert healthcheck is not None
        interval, timeout, start_period = healthcheck.groups()
        self.assertEqual((interval, timeout), ("30s", "5s"))

        checker = runpy.run_path(str(ROOT / "scripts/validate-docker-startup-budget"))
        parse_duration = checker["parse_duration"]
        start_period_seconds = parse_duration(start_period, "Dockerfile start period")

        compose_start = re.search(
            r'(?m)^[ \t]*start_period:[ \t]*'
            r'"\$\{PLURX_HEALTH_START_PERIOD:-([^}]+)\}"[ \t]*$',
            compose,
        )
        self.assertIsNotNone(compose_start)
        assert compose_start is not None
        compose_start_seconds = parse_duration(
            compose_start.group(1), "Compose default start period"
        )
        self.assertEqual(compose_start_seconds, start_period_seconds)

        config_source = read("crates/plurx-core/src/config.rs")
        default_transfer = re.search(
            r"(?m)^pub const DEFAULT_SNAPSHOT_TRANSFER_TIMEOUT_SECS: u64 = "
            r"([\d_]+);$",
            config_source,
        )
        default_install = re.search(
            r"(?m)^pub const DEFAULT_INSTALL_SNAPSHOT_TIMEOUT_SECS: u64 = "
            r"([\d_]+);$",
            config_source,
        )
        source_max_transfer = re.search(
            r"(?m)^pub const MAX_SNAPSHOT_TRANSFER_TIMEOUT_SECS: u64 = "
            r"([\d_]+);$",
            config_source,
        )
        source_max_install = re.search(
            r"(?m)^pub const MAX_INSTALL_SNAPSHOT_TIMEOUT_SECS: u64 = ([\d_]+);$",
            config_source,
        )
        phases = dict(checker["load_source_limits"]().phase_seconds)
        self.assertEqual(set(phases), {
            "HIQLITE_HEALTH_TIMEOUT",
            "MEMBERSHIP_ADMISSION_TIMEOUT",
            "SNAPSHOT_CATCHUP_GRACE",
        })
        self.assertIsNotNone(default_transfer)
        self.assertIsNotNone(default_install)
        self.assertIsNotNone(source_max_transfer)
        self.assertIsNotNone(source_max_install)
        assert default_transfer is not None and default_install is not None
        assert source_max_transfer is not None and source_max_install is not None

        # Dockerfile owns the image default. Compose exposes independent
        # transfer/install overrides while the startup grace covers both.
        supported_default_startup_seconds = int(
            default_transfer.group(1).replace("_", "")
        ) + int(
            default_install.group(1).replace("_", "")
        ) + sum(phases.values())
        self.assertGreaterEqual(
            start_period_seconds, supported_default_startup_seconds
        )

        env_example = read("deploy/.env.example")
        rollout_transfer = re.search(
            r"# PLURX_CLUSTER_SNAPSHOT_TRANSFER_TIMEOUT_SECS=(\d+)", env_example
        )
        rollout_install = re.search(
            r"# PLURX_CLUSTER_INSTALL_SNAPSHOT_TIMEOUT_SECS=(\d+)", env_example
        )
        rollout_health = re.search(
            r"# PLURX_HEALTH_START_PERIOD=(\d+)([smh])", env_example
        )
        self.assertIsNotNone(rollout_transfer)
        self.assertIsNotNone(rollout_install)
        self.assertIsNotNone(rollout_health)
        assert rollout_transfer is not None and rollout_install is not None
        assert rollout_health is not None
        rollout_transfer_seconds = int(rollout_transfer.group(1))
        rollout_install_seconds = int(rollout_install.group(1))
        self.assertEqual(
            rollout_transfer_seconds,
            int(default_transfer.group(1).replace("_", "")),
        )
        self.assertEqual(rollout_install_seconds, 1200)
        rollout_health_seconds = parse_duration(
            "".join(rollout_health.groups()), ".env.example rollout health period"
        )
        supported_rollout_startup_seconds = (
            rollout_transfer_seconds
            + rollout_install_seconds
            + sum(phases.values())
        )
        self.assertGreaterEqual(
            rollout_health_seconds, supported_rollout_startup_seconds
        )

        supported_max_startup_seconds = int(
            source_max_transfer.group(1).replace("_", "")
        ) + int(source_max_install.group(1).replace("_", "")) + sum(phases.values())
        self.assertEqual(supported_max_startup_seconds, 18135)
        self.assertIn("`5h3m`", read("docs/OPERATIONS.md"))

    def test_runtime_assets_layer_drops_build_time_state(self):
        """P-02 M6: the media runtime layer must not carry build-time state.

        Two cold builds of one commit differed in that layer only by apt,
        dpkg and alternatives logs, ldconfig's aux-cache, fontconfig's caches,
        the static probe's `config.log` and (across days) the account's
        last-change day. Each is either removed or given a fixed input.
        """
        dockerfile = read("docker/Dockerfile.media-runtime")
        assets = dockerfile.split(" AS runtime-assets\n", 1)[1].split("\nFROM ", 1)[0]
        run = assets[assets.index("\nRUN ") :]
        removal = run.index("rm -rf /var/log/apt/* /var/log/*.log /var/cache/ldconfig/aux-cache")
        self.assertIn("/var/cache/fontconfig/*.cache-*", run[removal : removal + 200])
        # Removal comes after the last package operation in the layer.
        self.assertLess(run.rindex("apt-get autoremove -y"), removal)
        self.assertIn(
            'SOURCE_DATE_EPOCH=$(date -u -d "$snapshot_day" +%s) \\\n'
            "        useradd -r -g plurx -d /var/lib/plurx plurx",
            run,
        )
        self.assertIn("snapshot_day=$(printf '%s' \"$DEBIAN_SNAPSHOT\" | cut -c1-8)", run)
        # The commit's time would rebuild this layer on every commit.
        self.assertNotRegex(assets, r"(?m)^ARG SOURCE_DATE_EPOCH")

        probe = read("scripts/build-static-ffprobe")
        self.assertNotIn('"$documentation/config.log"', probe)
        self.assertIn('cp config.h "$documentation/config.h"', probe)
        self.assertIn('cp ffbuild/config.mak "$documentation/config.mak"', probe)

    def test_image_builds_pass_the_commit_time_as_source_date_epoch(self):
        """P-02 M6: two builds of one commit must be the same binary.

        `crates/plurxd/build.rs` used to stamp `built_at` from the compile
        clock, so no rebuild was ever byte-identical. It now honours
        `SOURCE_DATE_EPOCH`, which is only worth anything if every image build
        actually passes the commit's time: the Docker context has no `.git`.
        """
        dockerfile = read("Dockerfile")
        build_stage = dockerfile.split(" AS build\n", 1)[1].split("\nFROM ", 1)[0]
        self.assertRegex(build_stage, r"(?m)^ARG SOURCE_DATE_EPOCH$")
        self.assertLess(
            build_stage.index("ARG SOURCE_DATE_EPOCH"), build_stage.index("cargo build")
        )

        makefile = read("Makefile")
        self.assertIn(
            "SOURCE_DATE_EPOCH := $(if $(filter %-dirty,$(BUILD_REF)),,"
            "$(shell git log -1 --format=%ct 2>/dev/null))",
            makefile,
        )
        commit_time = subprocess.run(
            ["git", "log", "-1", "--format=%ct"],
            cwd=ROOT, check=True, text=True, stdout=subprocess.PIPE,
        ).stdout.strip()

        def docker_build(*variables: str, env: dict[str, str] | None = None) -> str:
            result = subprocess.run(
                ["make", "--no-print-directory", "-n", "docker", *variables],
                cwd=ROOT, check=True, text=True, stdout=subprocess.PIPE,
                env={**os.environ, **(env or {})},
            )
            (line,) = [c for c in result.stdout.splitlines() if "docker build" in c]
            return line

        # A clean tree is dated by HEAD, even with an unrelated value exported.
        clean = docker_build("BUILD_REF=v1.2.3", env={"SOURCE_DATE_EPOCH": "77"})
        self.assertIn(f'--build-arg SOURCE_DATE_EPOCH="{commit_time}"', clean)
        # A dirty tree is not HEAD: no date is passed, so build.rs reads the clock.
        dirty = docker_build("BUILD_REF=v1.2.3-4-gabc-dirty")
        self.assertIn('--build-arg SOURCE_DATE_EPOCH=""', dirty)
        (pinned,) = [
            c
            for c in make_dry_run_commands("docker", "SOURCE_DATE_EPOCH=1234")
            if "docker build" in c
        ]
        self.assertIn('--build-arg SOURCE_DATE_EPOCH="1234"', pinned)
        (rollout,) = [
            c
            for c in make_dry_run_commands("docker-up", "SOURCE_DATE_EPOCH=1234")
            if "replace-server --no-build" in c
        ]
        self.assertIn('SOURCE_DATE_EPOCH="1234" ', rollout)
        self.assertIn(
            "SOURCE_DATE_EPOCH: ${SOURCE_DATE_EPOCH:-}", read("deploy/docker-compose.yml")
        )

        push = read("scripts/registry-push")
        self.assertIn('SOURCE_DATE_EPOCH="$(git log -1 --format=%ct "$FULL_SHA")"', push)
        self.assertIn('--build-arg SOURCE_DATE_EPOCH="$SOURCE_DATE_EPOCH"', push)

        smoke = workflow_job_blocks(".forgejo/workflows/ci.yml")["package_smoke"]
        self.assertIn(
            'echo "source_date_epoch=$(git log -1 --format=%ct HEAD)" >> "$GITHUB_OUTPUT"',
            smoke,
        )
        self.assertIn(
            "SOURCE_DATE_EPOCH=${{ steps.binary-build.outputs.source_date_epoch }}", smoke
        )
        release = read(".forgejo/workflows/publish-release.yml")
        self.assertIn(
            'echo "source_date_epoch=$(git show -s --format=%ct "$commit_sha")"', release
        )
        self.assertIn(
            "source_date_epoch: ${{ steps.release.outputs.source_date_epoch }}", release
        )
        self.assertIn(
            "SOURCE_DATE_EPOCH=${{ needs.resolve.outputs.source_date_epoch }}", release
        )

        # The source date is stamped by the build stamp crate split out of plurxd.
        build_rs = read("crates/plurxd-version/build.rs")
        self.assertIn("cargo:rerun-if-env-changed=SOURCE_DATE_EPOCH", build_rs)
        self.assertIn('std::env::var("SOURCE_DATE_EPOCH")', build_rs)

    def test_docker_build_frees_each_ffmpeg_download_before_the_next(self):
        dockerfile = read("docker/Dockerfile.media-runtime")
        # Only the shipped media installer owns these two cache-clean points.
        # The CI tooling stage cleans its independently installed build tools.
        dockerfile = dockerfile.split("FROM runtime-assets AS linux-dolby-package-build", 1)[0]
        distro_install = dockerfile.index("intel-media-va-driver-non-free")
        first_clean = dockerfile.index("apt-get clean", distro_install)
        jellyfin_verify = dockerfile.index("sha256sum -c -", first_clean)
        jellyfin_install = dockerfile.index(
            'apt-get install -y --no-install-recommends "/tmp/${jellyfin_deb}"'
        )
        jellyfin_remove = dockerfile.index('rm -f "/tmp/${jellyfin_deb}"', jellyfin_install)
        second_clean = dockerfile.index("apt-get clean", jellyfin_install)

        self.assertLess(distro_install, first_clean)
        self.assertLess(first_clean, jellyfin_verify)
        self.assertLess(jellyfin_verify, jellyfin_install)
        self.assertLess(jellyfin_install, jellyfin_remove)
        self.assertLess(jellyfin_remove, second_clean)
        self.assertEqual(dockerfile.count("&& apt-get clean"), 2)

    def test_docker_build_requires_the_profile5_renderer_used_at_runtime(self):
        dockerfile = read("docker/Dockerfile.media-runtime")
        self.assertIn("-h filter=tonemapx", dockerfile)
        self.assertIn(
            "grep -q '^[[:space:]]*apply_dovi[[:space:]]'",
            dockerfile,
        )
        self.assertNotIn("-h filter=libplacebo", dockerfile)
        self.assertNotIn("apply_dolbyvision", dockerfile)

    def test_docker_build_requires_the_atsc3_audio_decoder(self):
        dockerfile = read("docker/Dockerfile.media-runtime")
        self.assertIn("jellyfin-ffmpeg8", dockerfile)
        self.assertIn("-decoders", dockerfile)
        self.assertIn("AC-4 decoder", dockerfile)

    def test_dockerfile_base_images_are_pinned_by_digest(self):
        # `rust:1-bookworm` and `debian:bookworm-slim` are moving tags. The
        # compiler was never the exposure -- `COPY . .` puts rust-toolchain.toml
        # in the build context and rustup honours it -- but the Debian system
        # libraries the daemon links against and the entire runtime userland
        # were whatever those tags pointed at on the day of the build. Two
        # images built from one commit could ship different libc, different
        # OpenSSL, and different fontconfig, and nothing in the tree would say
        # so.
        #
        # Digests are index digests (multi-platform), because the image is
        # built for amd64 and arm64 from the same `FROM`.
        dockerfile = read("Dockerfile") + "\n" + read("docker/Dockerfile.media-runtime")
        registry_bases = re.findall(
            r"(?m)^FROM\s+(\S+)\s+AS\s+(\S+)",
            dockerfile,
        )
        # `FROM runtime-assets AS runtime` names an earlier stage of this same
        # file, which has no registry reference to pin.
        stages = {stage for _, stage in registry_bases}
        # `scratch` is Docker's reserved empty base; it names no image and has
        # no digest to pin.
        unpinned = [
            (ref, stage)
            for ref, stage in registry_bases
            if ref not in stages and ref != "scratch" and "@sha256:" not in ref
        ]
        self.assertEqual(unpinned, [], "a base image is not pinned by digest")
        self.assertIn(
            "FROM rust:1-bookworm@sha256:"
            "93ce27a88655056a51dbdd8f5f2d7ddc071c7b0070fb288a37b5a285fc83971e AS build-toolchain\n",
            dockerfile,
        )
        self.assertIn(
            "FROM debian:bookworm-slim@sha256:"
            "3783cc01769c7b2b1b83a5c5ad96c815348e28ed7da68e2e3687004faa906251"
            " AS runtime-assets",
            dockerfile,
        )

    def test_release_build_takes_its_pinned_toolchain_from_a_stage_of_its_own(self):
        # The base is a floating-version rust image, so the first cargo that
        # sees rust-toolchain.toml makes rustup download the pinned compiler
        # and components from static.rust-lang.org. Inside the compile RUN
        # that recurred on every source change (run 9051). In a layer of the
        # `build` stage it recurred whenever a runner's builder had lost the
        # layer, which on the arm64 packaging guest was every job: four of
        # six `package and smoke (arm64)` jobs failed there on 2026-12-13/14.
        # The download therefore lives in a stage that sees nothing but
        # rust-toolchain.toml, so that CI can substitute a published image
        # for it, and nothing after it may fetch silently.
        dockerfile = read("Dockerfile")
        toolchain = dockerfile.split(" AS build-toolchain\n", 1)[1].split("\nFROM ", 1)[0]
        toolchain_install = "RUN rustup toolchain install --profile minimal --no-self-update"
        self.assertLess(toolchain.index("COPY rust-toolchain.toml ./"), toolchain.index(toolchain_install))
        # The stage is the image's whole recipe: no per-commit ARG or ENV, and
        # no other file of the tree.
        self.assertNotRegex(toolchain, r"(?m)^(ARG|ENV) ")
        self.assertEqual(re.findall(r"(?m)^(?:COPY|ADD) .*$", toolchain), ["COPY rust-toolchain.toml ./"])
        # It verifies the installed compiler against the channel the file
        # names, so the version is stated once.
        self.assertIn("rust-toolchain.toml)", toolchain.split(toolchain_install, 1)[1])
        self.assertRegex(
            (ROOT / "rust-toolchain.toml").read_text(),
            r'(?m)^channel = "\d+\.\d+\.\d+"$',
        )
        self.assertIn("\nFROM build-toolchain AS build\n", dockerfile)
        build = dockerfile.split(" AS build\n", 1)[1].split("\nFROM ", 1)[0]
        self.assertNotIn("rustup toolchain install", build)
        no_auto = build.index("ENV RUSTUP_AUTO_INSTALL=0")
        # Whatever stands in for the stage must carry this checkout's
        # compiler; the build says so offline before the source arrives.
        verify = build.index("RUN rustc --version | grep -F")
        copy_source = build.index("\nCOPY . .\n")
        self.assertLess(no_auto, build.index("COPY rust-toolchain.toml ./"))
        self.assertLess(build.index("COPY rust-toolchain.toml ./"), verify)
        self.assertIn("docs/ci/RUST-TOOLCHAIN-IMAGE.md", build[verify:copy_source])
        # Every ARG of the stage carries per-commit values (the build SHA, ref
        # and SOURCE_DATE_EPOCH CI passes), and BuildKit invalidates every
        # instruction after a changed one. The check comes before all of them.
        self.assertLess(verify, build.index("\nARG "))
        self.assertLess(build.index("ENV PLURX_BUILD_SHA"), copy_source)
        with tempfile.TemporaryDirectory() as scratch:
            output = Path(scratch) / "Dockerfile.binaries"
            subprocess.run(
                [
                    sys.executable, "-m", "validation.release_dockerfile",
                    "--binary-export", "Dockerfile", str(output),
                ],
                cwd=ROOT,
                check=True,
            )
            derived = output.read_text()
        # The binary export keeps the stage and its pin, so the job that
        # builds it can name the published image for the same Dockerfile.
        self.assertIn("RUSTUP_AUTO_INSTALL=0", derived)
        self.assertIn(" AS build-toolchain\n", derived)
        self.assertIn(toolchain_install, derived)
        self.assertIn("\nFROM build-toolchain AS build\n", derived)
        self.assertRegex(derived, r"(?m)^# build-toolchain-image: noirr/plurx-rust-toolchain@sha256:[0-9a-f]{64}$")

    def test_base_image_pin_drift_is_reported_weekly_and_gates_nothing(self):
        # A pin nobody looks at is a stale pin. The weekly dependency audit's
        # workflow already exists to say "upstream moved", so the report runs
        # there -- and without a verdict, because updating the userland the
        # daemon ships is a decision, not a build failure.
        workflow = read(".forgejo/workflows/rust-audit.yml")
        step = workflow.split("- name: Report base-image pin drift")
        self.assertEqual(len(step), 2, "the drift report step is missing")
        body = step[1].split("- name:")[0]
        self.assertIn("continue-on-error: true", body)
        # Its own job, so no audit step or job can skip it.
        job = workflow_job_blocks(".forgejo/workflows/rust-audit.yml")["base_image_drift"]
        self.assertIn("- name: Report base-image pin drift", job)
        self.assertIn("if: github.event_name == 'schedule'", job)
        self.assertNotRegex(job, r"(?m)^    needs:")
        self.assertNotRegex(body, r"(?m)^\s+if:")
        self.assertIn("scripts/image-base-drift Dockerfile", step[1])
        self.assertTrue((ROOT / "scripts/image-base-drift").exists())

    def test_docker_build_pins_and_verifies_disk_conversion_tools(self):
        media = read("docker/Dockerfile.media-runtime")
        dockerfile = read("Dockerfile")
        self.assertIn("ARG MKVTOOLNIX_VERSION=74.0.0-1", media)
        self.assertIn('"mkvtoolnix=${MKVTOOLNIX_VERSION}"', media)
        # dovi_tool is built from the pinned source with plurx's patched
        # parser, never downloaded: an upstream release drops the RPU
        # extension levels its parser has no type for.
        self.assertNotIn("releases/download/${DOVI_TOOL_VERSION}", media)
        self.assertNotIn("DOVI_TOOL_VERSION", media)
        dovi_stage = media.split(" AS dovi-tool-build\n", 1)[1].split("\nFROM ", 1)[0]
        for assertion in (
            "COPY vendor/dolby_vision vendor/dolby_vision/",
            "COPY vendor/bitvec_helpers vendor/bitvec_helpers/",
            "prepare-dovi-source.sh /build-inputs/sources /build-inputs/vendor",
            "cargo build --locked --release",
            "--bin dovi_tool",
            # Linked against glibc only: the runtime has no freetype or
            # fontconfig of its own, and the builder's would hide that.
            "FREETYPE2_NO_PKG_CONFIG=1",
            "ldd /opt/dovi-tool/dovi_tool",
            "bitvec_helpers-LICENSE",
            "COPY crates/plurx-core/tests/fixtures/dv-synthetic/ /build-inputs/dv-synthetic/",
            "sh /build-inputs/controls/test_dovi_tool_unknown_levels.sh",
        ):
            with self.subTest(dovi_tool_build=assertion):
                self.assertIn(assertion, dovi_stage)
        self.assertIn("dovi_tool --version | grep -qx 'dovi_tool 2\\.3\\.3'", media)
        self.assertIn('mkvmerge --version | grep -F "mkvmerge v74.0.0"', media)
        self.assertIn("PLURX_DOVI_TOOL=/usr/local/bin/dovi_tool", dockerfile)
        self.assertIn("PLURX_MKVMERGE=/usr/bin/mkvmerge", dockerfile)

        workflow = read(".forgejo/workflows/ci.yml")
        self.assertNotIn("docker/setup-qemu-action@v3", workflow)
        self.assertIn("name: package and smoke (${{ matrix.arch }})", workflow)
        self.assertIn("- arch: arm64", workflow)
        self.assertIn(
            "runs_on: "
            "'[\"self-hosted\",\"Linux\",\"ARM64\",\"lab\",\"ci-arm64\"]'",
            workflow,
        )
        self.assertIn("platforms: linux/${{ matrix.arch }}", workflow)
        self.assertIn("file: Dockerfile.release", workflow)

        # The stage boundary, not the image reference: this test is about
        # what the runtime-assets stage contains and in what order, and
        # the base image now carries a digest that will be refreshed
        # without anything here changing meaning.
        runtime_assets_marker = " AS runtime-assets"
        runtime_image_marker = "FROM runtime-assets AS runtime"
        runtime_assets = dockerfile.index(runtime_assets_marker)
        runtime_image = dockerfile.index(runtime_image_marker)
        binary_copy = dockerfile.index(
            "COPY --from=build /plurxd /usr/local/bin/plurxd"
        )
        self.assertLess(runtime_assets, runtime_image)
        self.assertLess(runtime_image, binary_copy)
        runtime_assets_stage = media.split(runtime_assets_marker, 1)[1].split("\nFROM ", 1)[0]
        for assertion in (
            "COPY --from=dovi-tool-build /opt/dovi-tool/dovi_tool /usr/local/bin/dovi_tool",
            "dovi_tool --version | grep -qx 'dovi_tool 2\\.3\\.3'",
            'mkvmerge --version | grep -F "mkvmerge v74.0.0"',
            "/usr/lib/jellyfin-ffmpeg/ffmpeg -hide_banner -bsfs",
            "/usr/lib/jellyfin-ffmpeg/ffmpeg -hide_banner -h filter=tonemapx",
        ):
            with self.subTest(runtime_asset_assertion=assertion):
                self.assertIn(assertion, runtime_assets_stage)

    def test_docker_build_keeps_cluster_validation_features_out_of_plurxd(self):
        dockerfile = read("Dockerfile")
        ci = read(".forgejo/workflows/ci.yml")
        release = read(".forgejo/workflows/publish-release.yml")
        self.assertNotIn(
            "cargo build --release -p plurxd -p plurx-cluster-check",
            dockerfile,
        )
        self.assertRegex(
            dockerfile,
            r"cargo build(?: --locked)? --release -p plurxd",
        )
        self.assertRegex(
            dockerfile,
            r"cargo build(?: --locked)? --release -p plurx-cluster-check",
        )
        self.assertIn("cargo tree --locked -p plurxd -e features", dockerfile)
        self.assertIn("grep -q 'cluster-read-cost-validation'", dockerfile)
        self.assertIn("CARGO_TARGET_DIR=/src/target-plurxd", dockerfile)
        # Cache-mounted target dirs must never serve a stale workspace crate.
        self.assertIn(
            "find crates vendor -type f -exec touch {} + \\\n"
            "    && ! cargo tree --locked -p plurxd",
            dockerfile,
        )
        self.assertIn("CARGO_TARGET_DIR=/src/target-cluster-check", dockerfile)
        self.assertIn("id=plurx-cargo-registry,sharing=locked", dockerfile)
        self.assertIn("id=plurx-target-plurxd-${TARGETARCH},sharing=locked", dockerfile)
        self.assertIn(
            "id=plurx-target-cluster-check-${TARGETARCH},sharing=locked",
            dockerfile,
        )
        self.assertIn("--binary-export", release)
        self.assertIn("target: release-binaries", release)
        self.assertIn("trusted-packaging/scripts/release-package-candidate", release)

        ci_package = workflow_job_blocks(".forgejo/workflows/ci.yml")["package_smoke"]
        ci_package_steps = workflow_step_blocks(ci_package)
        compile_step = ci_package_steps[
            "Compile and export the exact candidate binaries"
        ]
        bind_step = ci_package_steps["Bind the binary set to this candidate tree"]
        self.assertIn("file: Dockerfile.binaries", compile_step)
        self.assertIn("target: release-binaries", compile_step)
        # The compile never runs the toolchain stage: the published image is
        # named once, by the script that reads the Dockerfile's pin, and the
        # registry login and the image's own recipe record come first.
        self.assertIn(
            "          build-contexts: |\n"
            "            build-toolchain=docker-image://${{ steps.binary-build.outputs.toolchain_image }}\n",
            compile_step,
        )
        derive = ci_package_steps["Derive the binary-only Bookworm build"]
        # Assigned, not expanded inside `echo`: a refused pin fails this step
        # with the script's message, not the next one on an empty reference.
        self.assertIn("          set -euo pipefail\n", derive)
        self.assertIn(
            '          toolchain_image="$(scripts/rust-toolchain-image reference "$REGISTRY")"\n'
            '          echo "toolchain_image=$toolchain_image" >> "$GITHUB_OUTPUT"\n',
            derive,
        )
        self.assertNotRegex(ci_package, r"plurx-rust-toolchain@sha256:")
        names = list(ci_package_steps)
        login = names.index("Authenticate the builds to the private fleet registry")
        stamp = names.index("Require the toolchain image published from this tree")
        self.assertLess(login, stamp)
        self.assertLess(stamp, names.index("Compile and export the exact candidate binaries"))
        self.assertEqual(ci_package.count("docker/login-action@"), 1)
        self.assertIn(
            "| scripts/rust-toolchain-image require-published",
            ci_package_steps["Require the toolchain image published from this tree"],
        )
        self.assertIn("scripts/release-package-candidate", bind_step)
        self.assertIn("binary-export release-bin", bind_step)
        self.assertIn("for name in plurxd plurx-cluster-check", bind_step)
        retention_step = ci_package_steps[
            "Retain candidate binaries for push, tag, and qualification runs"
        ]
        artifact_paths = retention_step.split("\n          path: |\n", 1)[1].split(
            "\n          if-no-files-found:", 1
        )[0]
        self.assertEqual(
            [line.strip() for line in artifact_paths.splitlines() if line.strip()],
            [
                "release-bin/plurxd",
                "release-bin/plurx-cluster-check",
                "release-bin/*.dwp",
                "release-bin/build-manifest.json",
                "release-bin/*.sha256",
            ],
        )

    def test_ship_routes_real_mobile_targets_through_ansible(self):
        ship = read("scripts/ship")
        project = read("clients/apple/project.yml")
        android = read("clients/android/app/build.gradle.kts")
        subprocess.run(["bash", "-n", str(ROOT / "scripts/ship")], check=True)
        self.assertIn("plurx-iOS:", project)
        self.assertIn("plurx-tvOS:", project)
        self.assertIn('"$ANSIBLE_DIR/mobile.yml"', ship)
        self.assertIn('--tags "$MOBILE_TAGS"', ship)
        self.assertNotIn("deploy/ansible", ship)
        self.assertIn("alias(libs.plugins.android.application)", android)
        self.assertIn("deploy/docker-compose.override.yml or deploy/.env", ship)
        self.assertNotIn("environment: block in deploy/docker-compose.yml", ship)

        deploy_readme = read("deploy/README.md")
        self.assertIn("There is no direct-install step for the fleet", deploy_readme)

    def test_ship_physical_is_a_self_contained_device_path(self):
        script = read("scripts/ship-physical")
        subprocess.run(
            ["bash", "-n", str(ROOT / "scripts/ship-physical")], check=True
        )
        self.assertTrue(os.access(ROOT / "scripts/ship-physical", os.X_OK))

        # It builds for real hardware, in the same shape the Ansible role does.
        self.assertIn("-scheme plurx-iOS", script)
        self.assertIn("-scheme plurx-tvOS", script)
        self.assertIn("generic/platform=iOS", script)
        self.assertIn("generic/platform=tvOS", script)
        self.assertIn("-configuration Release", script)
        # Android ships the signed release variant: the debug APK is
        # `debuggable`, which lets `adb shell run-as` read the bearer.
        self.assertIn(":app:assembleRelease", script)
        self.assertIn("apk/release/app-release.apk", script)
        self.assertNotIn(":app:assembleDebug", script)
        self.assertNotIn("app-debug.apk", script)

        # A matching build number cannot prove that the device has this
        # exact source tree; every reachable Apple device gets the archive.
        self.assertIn('devicectl device install app --device "$ident" "$app"', script)
        self.assertNotIn('already on build $APPLE_BUILD', script)

        # The build number is derived from the release worktree's history,
        # refusing a shallow or truncated one, never read from a stored counter.
        self.assertIn('BUILD_NUMBER="$("$WORKTREE/scripts/build-number" --release)"', script)
        self.assertNotIn("CURRENT_PROJECT_VERSION", script)

        # Neither artifact reaches a device unverified.
        self.assertIn("codesign --verify --deep --strict", script)
        self.assertIn('"$APKSIGNER" verify', script)

        # TestFlight stays an Ansible-only path; this one never uploads.
        self.assertNotIn("exportArchive", script)
        self.assertNotIn("ASC_KEY_ID", script)

        # A downgrade retains /data and hands older code a newer schema.
        self.assertIn("install --no-streaming -r", script)
        self.assertNotIn("adb -s \"$serial\" install -d", script)
        self.assertNotIn("--allow-downgrade", script)

        # macOS ships bash 3.2 — no mapfile, no associative arrays.
        self.assertNotIn("mapfile", script.split("# Not `mapfile`")[0])
        self.assertNotIn("declare -A", script)

        result = subprocess.run(
            [str(ROOT / "scripts/ship-physical"), "--help"],
            cwd=ROOT,
            check=True,
            text=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
        )
        self.assertIn("--dry-run", result.stdout)
        self.assertIn("--allow-unknown", result.stdout)

    def test_ship_physical_preserves_adb_serials_with_spaces(self):
        script = read("scripts/ship-physical")
        android = script.split('if [[ $DO_ANDROID -eq 1 ]]; then\n  log ', 1)[1]
        android = 'if [[ $DO_ANDROID -eq 1 ]]; then\n  log ' + android.split(
            "# Summary", 1
        )[0]
        with tempfile.TemporaryDirectory() as tmp:
            adb = Path(tmp) / "adb"
            adb.write_text(textwrap.dedent("""\
                #!/bin/bash
                case "$1" in
                  start-server) exit 0 ;;
                  devices)
                    printf 'List of devices attached\\n'
                    printf 'adb-device (2)._adb-tls-connect._tcp\\tdevice\\n'
                    printf 'offline-device\\toffline\\n'
                    printf 'emulator-5554\\tdevice\\n'
                    printf 'plain-device\\tdevice\\n'
                    ;;
                  -s)
                    case "$3" in
                      shell)
                        cat >/dev/null
                        case "$4" in
                          getprop) printf 'Fixture Device\\n' ;;
                          dumpsys) printf 'versionCode=1\\n' ;;
                        esac
                        ;;
                      install) printf 'Success\\n' ;;
                    esac
                    ;;
                esac
                """))
            adb.chmod(0o755)
            harness = textwrap.dedent("""\
                set -euo pipefail
                ADB=$1
                DO_ANDROID=1
                ALLOW_UNKNOWN=1
                KNOWN_ANDROID_PATTERNS=(fixture)
                ANDROID_PACKAGE=fixture.app
                ANDROID_CODE=2
                VERSION=fixture
                APK=fixture.apk
                log() { :; }
                warn() { :; }
                record_installed() { printf '%s\\n' "$1"; }
                record_skipped() { :; }
                record_failed() { exit 1; }
                """) + android
            result = subprocess.run(
                ["bash", "-c", harness, "fixture", str(adb)],
                input="",
                text=True,
                check=True,
                stdout=subprocess.PIPE,
                timeout=10,
            )
        self.assertEqual(result.stdout.splitlines(), [
            "Fixture_Device [adb-device (2)._adb-tls-connect._tcp] → fixture (2)",
            "Fixture_Device [plain-device] → fixture (2)",
        ])

    def test_apple_developer_team_is_injected_instead_of_tracked(self):
        script = read("scripts/ship-physical")
        project = read("clients/apple/project.yml")
        export_options = read("clients/apple/ExportOptions.plist")

        assignment = re.search(
            r'^DEVELOPMENT_TEAM="\$\{PLURX_DEVELOPMENT_TEAM:-([^}]*)\}"$',
            script,
            re.MULTILINE,
        )
        self.assertIsNotNone(assignment)
        self.assertEqual(assignment.group(1), "")
        self.assertIn("PLURX_DEVELOPMENT_TEAM is required for Apple builds", script)
        self.assertIn('[[ "$DEVELOPMENT_TEAM" =~ ^[A-Z0-9]{10}$ ]]', script)
        self.assertIn('signed_team="$(codesign -d --verbose=4 "$artifact"', script)
        self.assertIn('if [[ "$signed_team" != "$DEVELOPMENT_TEAM" ]]', script)
        self.assertNotIn("DEVELOPMENT_TEAM:", project)
        self.assertNotIn("<key>teamID</key>", export_options)

    def test_publishing_documents_the_standalone_device_path(self):
        publishing = read("docs/PUBLISHING.md")
        self.assertIn("scripts/ship-physical", publishing)
        self.assertIn("When the controller cannot run the play", publishing)

    def test_ship_has_no_obsolete_lab4_port_exception(self):
        ship = read("scripts/ship")
        self.assertNotIn(
            "lab4's port is held by Plex; that is accepted, not a failure",
            ship,
        )

    def test_ship_selects_mobile_tags_and_optional_vars_file(self):
        with tempfile.TemporaryDirectory() as temporary:
            environment = os.environ.copy()
            environment["PLURX_ANSIBLE_DIR"] = temporary
            environment["PLURX_ANSIBLE_INVENTORY"] = str(
                Path(temporary) / "inventory.yml"
            )
            environment["PLURX_MOBILE_VARS_FILE"] = str(
                Path(temporary) / "vars.yml"
            )
            result = subprocess.run(
                [str(ROOT / "scripts/ship"), "--apple", "--android", "--dry-run"],
                cwd=ROOT,
                env=environment,
                check=True,
                text=True,
                stdout=subprocess.PIPE,
                stderr=subprocess.STDOUT,
            )

        output = result.stdout
        self.assertIn("targets: apple,android", output)
        self.assertIn(f"{temporary}/mobile.yml --tags apple,android", output)
        self.assertIn(f"-e @{temporary}/vars.yml", output)

    def test_ci_provisions_concrete_apple_devices_before_testing(self):
        workflow = read(".forgejo/workflows/ci.yml")
        makefile = read("Makefile")
        self.assertIn("/Applications/Xcode.app/Contents/Developer", workflow)
        self.assertNotIn("/Applications/Xcode_27.app/Contents/Developer", workflow)
        self.assertNotIn("brew install xcodegen", workflow)
        self.assertIn('grep -Fxq "Xcode 27.2"', workflow)
        self.assertIn('grep -Fxq "Build version 27B52"', workflow)
        self.assertIn('test "$(xcrun --sdk iphoneos --show-sdk-version)" = "27.2"', workflow)
        self.assertIn('test "$(xcrun --sdk appletvos --show-sdk-version)" = "27.2"', workflow)
        self.assertIn('= "Version: 2.46.0"', workflow)
        self.assertIn('python3 -m validation.apple_simulator_runtime iOS', workflow)
        self.assertIn('python3 -m validation.apple_simulator_runtime tvOS', workflow)
        self.assertNotIn('SimRuntime.iOS-26-5', workflow)
        self.assertNotIn('SimRuntime.tvOS-26-5', workflow)
        self.assertNotIn("sudo xcode", workflow)
        self.assertEqual(workflow.count("xcrun simctl create"), 3)
        self.assertIn("SimDeviceType.iPhone-17-Pro", workflow)
        self.assertIn("SimDeviceType.iPad-Pro-13-inch-M4-8GB", workflow)
        self.assertEqual(workflow.count('"$ios_runtime")'), 2)
        self.assertIn("SimDeviceType.Apple-TV-4K-3rd-generation-4K", workflow)
        self.assertIn('"$tvos_runtime")', workflow)
        self.assertIn('APPLE_IOS_SIM=platform=iOS Simulator,id=$ios_id', workflow)
        self.assertIn('APPLE_IPAD_SIM=platform=iOS Simulator,id=$ipad_id', workflow)
        self.assertIn('APPLE_TVOS_SIM=platform=tvOS Simulator,id=$tvos_id', workflow)
        self.assertIn("stale_ids=", workflow)
        self.assertIn('xcrun simctl shutdown "$stale_id"', workflow)
        self.assertIn('xcrun simctl delete "$stale_id"', workflow)
        self.assertIn('for simulator_id in "$ios_id" "$ipad_id" "$tvos_id"', workflow)
        self.assertIn('xcrun simctl boot "$simulator_id"', workflow)
        self.assertIn('xcrun simctl bootstatus "$simulator_id" -b', workflow)
        self.assertLess(workflow.index("stale_ids="), workflow.index("xcrun simctl create"))
        self.assertLess(workflow.index("xcrun simctl bootstatus"), workflow.index("run: make apple-test"))
        self.assertIn("name: Delete the run's simulators", workflow)
        self.assertIn("if: always()", workflow)
        self.assertIn('xcrun simctl delete "$udid"', workflow)
        self.assertIn('$${APPLE_IPAD_SIM:-}', makefile)
        self.assertLess(workflow.index("xcrun simctl create"), workflow.index("run: make apple-test"))

        # Each platform compiles once and every destination replays those
        # products: one iOS build-for-testing feeds the iPhone AND iPad
        # test-without-building runs, one tvOS build feeds Apple TV. A third
        # `test` (with building) invocation sneaking back in is the regression
        # this pins out.
        apple_target = makefile.split(".PHONY: apple-test", 1)[1].split(".PHONY:", 1)[0]
        self.assertEqual(apple_target.count("build-for-testing"), 2)
        self.assertEqual(apple_target.count("test-without-building"), 3)
        self.assertEqual(apple_target.count("-scheme plurx-iOS"), 3)
        self.assertEqual(apple_target.count("-scheme plurx-tvOS"), 2)
        self.assertNotRegex(
            apple_target, r"CODE_SIGNING_ALLOWED=NO test(?!-without-building)"
        )
        self.assertLess(
            apple_target.index("build-for-testing"),
            apple_target.index("test-without-building"),
        )
        self.assertEqual(apple_target.count('-derivedDataPath "$(APPLE_DERIVED_DATA)"'), 5)
        # DerivedData is reused by build/test destinations within this job only;
        # whole build state must not transfer between checkout roots.
        self.assertIn("APPLE_DERIVED_DATA := build/DerivedData", makefile)
        self.assertNotIn("path: clients/apple/build/DerivedData", workflow)

    def test_validation_workflows_do_not_compile_or_gate_windows(self):
        from validation.qualification import REQUIRED_JOBS

        self.assertNotIn("windows_compile", REQUIRED_JOBS)
        for path in (
            ".forgejo/workflows/ci.yml",
            ".forgejo/workflows/main-fast-lane.yml",
            ".forgejo/workflows/effort-ci.yml",
        ):
            with self.subTest(workflow=path):
                workflow = read(path)
                self.assertNotIn("windows_compile", workflow)
                self.assertNotIn("WINDOWS_RESULT", workflow)
                self.assertNotIn("windows-cross", workflow)
                self.assertNotIn("cargo xwin", workflow)
                self.assertNotIn("x86_64-pc-windows", workflow)
                self.assertNotIn("scripts/package-windows", workflow)
                jobs = workflow_job_blocks(path)
                for name, block in jobs.items():
                    self.assertTrue(set(workflow_job_needs(block)) <= jobs.keys(), name)

    def test_effort_compile_pool_checks_real_bounds_before_compilation(self):
        job = workflow_job_blocks(".forgejo/workflows/effort-ci.yml")["rust_compile"]
        header = job.split("    steps:", 1)[0]
        self.assertEqual(runner_fleet_module.workflow_label_sets(header), [("ci-fleet-plurx-heavy-v1",)])
        self.assertIn("options: --memory 20g --memory-swap 20g --cpus 4 --cpuset-cpus 0-3 --pids-limit 4096", header)
        steps = workflow_step_blocks(job)
        bound_check = steps["Verify effective nonvoter resource bounds"]
        for fact in (
            "memory.max=21474836480",
            "memory.swap.max=0",
            "cpu.max=400000 100000",
            "cpuset.cpus.effective=0-3",
            "pids.max=4096",
            'if [ "$actual" != "$expected" ]; then',
        ):
            self.assertIn(fact, bound_check)
        names = list(steps)
        self.assertLess(names.index("Verify effective nonvoter resource bounds"), names.index("Check out the candidate"))
        self.assertLess(names.index("Require the gate image built from this tree"),
                        names.index("Compile every Rust target without executing tests"))
        compile_step = steps["Compile every Rust target without executing tests"]
        self.assertIn("make effort-rust-check", compile_step)
        self.assertIn("make hiqlite-vendor-clippy", compile_step)
        self.assertNotIn("cargo test", job)

    def test_pr_ci_selects_expensive_surfaces_and_has_one_aggregate_gate(self):
        workflow = read(".forgejo/workflows/ci.yml")
        fast_lane = read(".forgejo/workflows/main-fast-lane.yml")

        self.assertIn("python3 -m validation.ci_scope", workflow)
        self.assertIn("name: fast policy and contract preflight", workflow)
        self.assertIn("name: mobile release version", workflow)
        self.assertIn("name: Check mobile release hygiene", workflow)
        self.assertLess(
            workflow.index("name: Audit corrective-history evidence"),
            workflow.index("name: Check validation catalog and contract unit tests"),
        )
        self.assertIn("name: Main promotion gate", workflow)
        self.assertIn("branches: [main]", fast_lane)
        self.assertIn("name: Main promotion gate", fast_lane)
        self.assertIn("effort/*|integration/*-into-main)", workflow)
        self.assertIn("scope_event=effort_qualification", workflow)
        self.assertIn("qualification: ${{ steps.scope.outputs.qualification }}", workflow)
        metadata_jobs = workflow_job_blocks(".forgejo/workflows/ci.yml")
        # The gate also reads the log of every shard of a full run.
        for name, minutes in (("scope", 10), ("pr_gate", 25)):
            self.assertRegex(metadata_jobs[name], rf"(?m)^    timeout-minutes: {minutes}$")
        fast_rust = workflow.split("  rust_compile:", 1)[1].split(
            "\n  check:", 1
        )[0]
        unit_rust = workflow.split("  check:", 1)[1].split(
            "\n  cluster_store_shards:", 1
        )[0]
        self.assertIn("name: fast Rust gate", fast_rust)
        self.assertIn("timeout-minutes: 60", fast_rust)
        compiler_pool = "runs-on: [ci-fleet-plurx-heavy-v1]"
        for compiler_job in (
            metadata_jobs["rust_compile"],
            workflow_job_blocks(".forgejo/workflows/effort-ci.yml")["rust_compile"],
        ):
            compiler_header = compiler_job.split("    steps:", 1)[0]
            self.assertIn(compiler_pool, compiler_header)
        for compiler_job in (
            fast_rust,
            metadata_jobs["cluster_wal"],
        ):
            compiler_header = compiler_job.split("    steps:", 1)[0]
            self.assertRegex(
                compiler_header,
                r'(?m)^      CARGO_BUILD_JOBS: "1"$',
            )
        # The effort and main-fast Rust compiles size Cargo from their
        # verified container instead (docs/ci/RUST-GATE-IMAGE.md).
        for path in (".forgejo/workflows/effort-ci.yml", ".forgejo/workflows/main-fast-lane.yml"):
            sized = workflow_job_blocks(path)["rust_compile"]
            self.assertNotIn("CARGO_BUILD_JOBS:", sized)
            self.assertIn('run: python3 scripts/ci-cargo-jobs --profile check >> "$GITHUB_ENV"', sized)
        self.assertIn("run: make effort-rust-check", fast_rust)
        self.assertNotIn("cargo test", fast_rust)
        fast_finalize = fast_rust.split(
            "- name: Enforce persistent Cargo bounds", 1
        )[1]
        self.assertIn("continue-on-error: true", fast_finalize)
        self.assertIn("name: Rust unit and SQLite contracts", unit_rust)
        self.assertIn("run: make ci-rust-gate", unit_rust)
        self.assertNotIn("scripts/validate run", fast_rust)
        self.assertNotIn("actions/setup-node", fast_rust)
        self.assertNotIn("./.github/actions/playwright", fast_rust)
        self.assertNotIn("uses: ./.github/actions/ffmpeg", fast_rust)
        self.assertIn("uses: ./.github/actions/ffmpeg", unit_rust)
        self.assertIn('major: "8"', unit_rust)
        self.assertIn("binary: /usr/lib/jellyfin-ffmpeg/ffmpeg", unit_rust)
        # The shipped-runtime qualification uses FFmpeg 8; the independent
        # main fast lane retains its pinned FFmpeg 6 compiler environment.
        self.assertIn(
            'major: "6"',
            workflow_job_blocks(".forgejo/workflows/main-fast-lane.yml")["rust_compile"],
        )
        # Membership alone would stay green with the step moved below the gate
        # it provisions, which is exactly the failure this contract records.
        self.assertLess(
            unit_rust.index("uses: ./.github/actions/ffmpeg"),
            unit_rust.index("run: make ci-rust-gate"),
        )
        self.assertIn("if: needs.scope.outputs.apple == 'true'", workflow)
        web_layout = workflow.split("\n  web_layout:", 1)[1].split(
            "\n  android_jvm:", 1
        )[0]
        android_device = workflow.split("\n  android_device:", 1)[1].split(
            "\n  package_smoke:", 1
        )[0]
        self.assertIn("if: needs.scope.outputs.web_layout == 'true'", web_layout)
        self.assertIn("needs.scope.outputs.android_device == 'true'", android_device)
        self.assertIn("needs: [scope, preflight, android_apks]", android_device)
        self.assertIn("!cancelled()", android_device)
        self.assertIn('run: test "$APK_BUILD_RESULT" = success', android_device)
        vod_web = workflow.split("\n  vod_web:", 1)[1].split(
            "\n  web_layout:", 1
        )[0]
        # A capacity edge: both Chromium gates can land on one physical host.
        self.assertIn("needs: [scope, structure, web_layout]", vod_web)
        self.assertIn("--cpuset-cpus 0-3", vod_web)
        self.assertIn("--cpuset-cpus 0-3", web_layout)
        self.assertNotIn("group: plurx-browser-heavy", web_layout)
        self.assertNotIn("group: plurx-browser-heavy", vod_web)
        self.assertIn("--case suspend-resume", vod_web)
        self.assertIn("cargo build --locked -p plurxd --features cluster", vod_web)
        self.assertIn('--server "${CARGO_TARGET_DIR:-target}/debug/plurxd"', vod_web)
        self.assertIn("docs/streaming/VOD-STEADY-ACCEPTANCE-HANDOFF.md", vod_web)
        self.assertIn(
            "if: needs.scope.outputs.release_build == 'true' || "
            "needs.scope.outputs.container == 'true'",
            workflow,
        )
        self.assertIn("needs.scope.outputs.hiqlite_spike == 'true'", workflow)
        self.assertIn("needs.scope.outputs.cluster_auth == 'true'", workflow)
        self.assertIn("name: replicated Store contracts", workflow)
        self.assertIn("name: replicated topology contracts", workflow)
        self.assertIn("name: replicated WAL recovery contracts", workflow)
        self.assertIn("name: cluster daemon contracts", workflow)
        self.assertIn("if: needs.scope.outputs.rust == 'true'", workflow)
        self.assertIn("needs: [scope, preflight]", workflow)
        windows_action = read(".github/actions/windows-cross/action.yml")
        self.assertIn("cargo-xwin --version", windows_action)
        self.assertIn("cargo install cargo-xwin --version 0.23.1 --locked", windows_action)
        self.assertIn('echo "XWIN_ARCH=x86_64"', windows_action)
        self.assertIn('echo "XWIN_CRT_VERSION=14.44.17.14"', windows_action)
        self.assertIn('echo "XWIN_HTTP_RETRIES=8"', windows_action)
        self.assertIn('echo "XWIN_SDK_VERSION=10.0.26100"', windows_action)
        self.assertIn('echo "XWIN_VARIANT=desktop"', windows_action)
        self.assertIn('echo "XWIN_VERSION=17"', windows_action)
        self.assertIn('} >> "$GITHUB_ENV"', windows_action)
        self.assertNotIn("XWIN_CACHE_DIR", windows_action)
        self.assertNotIn("cargo xwin cache xwin", windows_action)
        self.assertIn("command -v clang-cl", windows_action)
        self.assertIn('echo "$tool_dir" >> "$GITHUB_PATH"', windows_action)
        self.assertIn(
            "cargo xwin build --workspace --all-targets --locked", windows_action
        )
        self.assertIn("--target x86_64-pc-windows-msvc", windows_action)
        self.assertIn('CARGO_BUILD_JOBS: "1"', windows_action)
        self.assertIn('CARGO_PROFILE_DEV_DEBUG: "0"', windows_action)
        self.assertIn('CARGO_PROFILE_TEST_DEBUG: "0"', windows_action)
        self.assertIn("PREFLIGHT_RESULT: ${{ needs.preflight.result }}", workflow)
        self.assertIn(
            "MOBILE_VERSION_RESULT: ${{ needs.mobile_version.result }}",
            workflow,
        )
        self.assertIn(
            "CLUSTER_STORE_RESULT: ${{ needs.cluster_store.result }}", workflow
        )
        self.assertIn(
            "CLUSTER_TOPOLOGY_RESULT: ${{ needs.cluster_topology.result }}",
            workflow,
        )
        self.assertIn("CLUSTER_WAL_RESULT: ${{ needs.cluster_wal.result }}", workflow)
        self.assertIn(
            "CLUSTER_DAEMON_RESULT: ${{ needs.cluster_daemon.result }}", workflow
        )
        pr_gate = workflow.split("  pr_gate:", 1)[1]
        self.assertIn("      - mobile_version", pr_gate)
        self.assertIn("      - cluster_store", pr_gate)
        self.assertIn("      - cluster_topology", pr_gate)
        self.assertIn("      - cluster_wal", pr_gate)
        self.assertIn("      - cluster_daemon", pr_gate)
        self.assertIn("      - web_layout", pr_gate)
        self.assertIn("      - vod_web", pr_gate)
        self.assertIn("      - android_device", pr_gate)
        self.assertNotIn("      - hiqlite_spike", pr_gate)
        self.assertIn("needs: scope", workflow)
        self.assertNotIn("github.event_name == 'pull_request' && github.ref == 'refs/heads/main'", workflow)

        mobile = workflow.split("  mobile_version:", 1)[1].split("\n  preflight:", 1)[0]
        self.assertIn("needs: scope", mobile)
        self.assertNotIn("needs: [scope, preflight]", mobile)

        # Build numbers are derived at build time, so the job compares no
        # counter against a merge target and fetches none.
        self.assertIn("run: python3 -m validation.mobile_versions", mobile)
        self.assertNotIn("MERGE_TARGET", mobile)
        apple = workflow.split("\n  apple:\n", 1)[1].split(
            "\n  android_device:\n", 1
        )[0]
        self.assertIn("needs: [scope, preflight]", apple)
        self.assertNotIn("mobile_version", apple)
        self.assertIn(
            "PATH: /opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin",
            apple,
        )
        effort_apple = workflow_job_blocks(".forgejo/workflows/effort-ci.yml")[
            "apple_compile"
        ]
        self.assertIn(
            "PATH: /opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin",
            effort_apple,
        )

        # The post-merge publisher is independent of the test pipeline.
        self.assertNotIn("coverage", workflow_job_blocks(".forgejo/workflows/ci.yml"))

        # The badges live on the build status page, which the README links to.
        readme = read("README.md")
        build_status = read("docs/ci/BUILD-STATUS.md")
        self.assertIn("(docs/ci/BUILD-STATUS.md)", readme)
        for badge in (
            "https://raw.githubusercontent.com/pjunod/cinema/refs/heads/badges-ci/ci.svg",
            "https://raw.githubusercontent.com/pjunod/cinema/refs/heads/badges-lint/lint.svg",
            "https://raw.githubusercontent.com/pjunod/cinema/refs/heads/badges/coverage.svg",
        ):
            self.assertIn(badge, build_status)
            self.assertNotIn(badge, readme)
        self.assertEqual(build_status.count("[!["), 3)
        for page in (readme, build_status):
            self.assertNotIn("../badges-ci/ci.svg", page)
            self.assertNotIn("../badges-lint/lint.svg", page)
            self.assertNotIn("docs/img/badges/", page)
            self.assertNotRegex(
                page,
                r"https?://[^)]+/actions/workflows/[^)]+/badge\.svg",
            )
            self.assertNotIn("http://forge.lan:3000", page)
            self.assertNotRegex(
                page,
                r"(?:https?://|ssh://git@)forge\.lan(?:[:/]|$)",
            )
            self.assertNotIn("img.shields.io/endpoint", page)
            self.assertNotIn("raw.githubusercontent.com/pjunod/plurx/badges", page)

        badge = workflow_job_blocks(".forgejo/workflows/ci.yml")["badge"]
        self.assertIn(
            "if: !cancelled() && github.ref == 'refs/heads/main'",
            badge,
        )
        self.assertIn("scripts/publish-badge", badge)
        self.assertIn("--branch badges-ci", badge)
        self.assertIn("      - rust_compile\n", badge)
        self.assertIn("RUST_COMPILE_RESULT: ${{ needs.rust_compile.result }}", badge)
        self.assertIn("--message \"$message\"", badge)
        self.assertIn("success|skipped", badge)
        self.assertIn("message=failing; fill='#e05d44'; color=red", badge)

        fast_gate = workflow_job_blocks(".forgejo/workflows/main-fast-lane.yml")[
            "promotion_gate"
        ]
        step = "Require the reviewed head to remain current"
        self.assertIn(step, fast_gate)
        # Behaviour, not text: run the step itself against scratch repositories.
        # The jobs build the PR head alone, so the gate refuses a moved head
        # and accepts any movement of the base branch.
        currency = workflow_step_blocks(fast_gate)[step]
        script = textwrap.dedent(currency.split("        run: |\n", 1)[1])
        with tempfile.TemporaryDirectory() as scratch:
            root = Path(scratch)

            def git(*args: str, cwd: Path = root / "work") -> str:
                return subprocess.run(
                    ["git", "-c", "user.name=t", "-c", "user.email=t@t", *args],
                    cwd=cwd, check=True, capture_output=True, text=True,
                ).stdout.strip()

            (root / "work").mkdir()
            git("init", "-q", "-b", "main")
            git("commit", "-q", "--allow-empty", "-m", "base")
            git("checkout", "-q", "-b", "topic")
            git("commit", "-q", "--allow-empty", "-m", "tested head")
            tested = git("rev-parse", "HEAD")
            git("init", "-q", "--bare", str(root / "origin.git"), cwd=root)
            git("remote", "add", "origin", str(root / "origin.git"))
            git("push", "-q", "origin", "topic:refs/pull/7/head")

            def gate(pr_number: str = "7", head: str = tested) -> int:
                return subprocess.run(
                    ["bash", "--noprofile", "--norc", "-e", "-o", "pipefail", "-c", script],
                    cwd=root / "work", capture_output=True, text=True,
                    env={**os.environ, "PR_NUMBER": pr_number,
                         "EVENT_HEAD_SHA": head, "GITHUB_TOKEN": "token"},
                ).returncode

            self.assertEqual(gate(), 0, "an unchanged head passes")
            git("checkout", "-q", "main")
            git("commit", "-q", "--allow-empty", "-m", "main advanced")
            git("push", "-q", "origin", "main")
            self.assertEqual(gate(), 0, "an advanced base does not invalidate the lane")
            git("checkout", "-q", "--orphan", "rewritten")
            git("commit", "-q", "--allow-empty", "-m", "rewritten main")
            git("push", "-q", "--force", "origin", "rewritten:main")
            self.assertEqual(gate(), 0, "the base is not what the jobs built")
            git("checkout", "-q", "topic")
            git("commit", "-q", "--allow-empty", "-m", "untested push")
            git("push", "-q", "--force", "origin", "topic:refs/pull/7/head")
            self.assertNotEqual(gate(), 0, "a head pushed after the lane started is refused")
            self.assertNotEqual(gate(pr_number="", head=""), 0, "only a pull request can pass")
        self.assertIn("--branch badges-pr-ci", fast_gate)
        self.assertIn("--branch badges-pr-lint", fast_gate)
        self.assertIn("if: needs.rust_compile.result == 'success'", fast_gate)
        self.assertLess(
            fast_gate.index(step),
            fast_gate.index("Publish the qualified PR gate badge"),
        )

        package = workflow_job_blocks(".forgejo/workflows/ci.yml")["package_smoke"]
        self.assertNotIn("needs: check", package)
        self.assertIn("needs: [scope, structure]", package)

        preflight = workflow_job_blocks(".forgejo/workflows/ci.yml")["preflight"]
        operations_run = workflow_step_blocks(preflight)["Check CI, deploy, and shipping contracts"]
        self.assertEqual(workflow_step_literal(operations_run, "run"), [
            'if [ "$RETAIN_OPERATIONS_UNITS" = true ]; then',
            '  echo "Adopted authenticated complete operations unit discovery"',
            'elif [ -n "$PYTHON_SELECTION_SHA256" ]; then',
            '  python3 -m validation.native_python_execute operations',
            "else", "  make operations-check", "fi",
        ])
        self.assertIn("RETAIN_OPERATIONS_UNITS: ${{ needs.scope.outputs.retain_operations_units }}", operations_run)
        self.assertIn("PYTHON_SELECTION_SHA256: ${{ steps.python-continuation.outputs.selection_sha256 }}", operations_run)
        effort_preflight = workflow_job_blocks(".forgejo/workflows/effort-ci.yml")[
            "preflight"
        ]
        main_preflight = workflow_job_blocks(".forgejo/workflows/main-fast-lane.yml")[
            "preflight"
        ]
        for workflow, contract_preflight, unit_command in (
            ("ci", preflight, "make operations-check"),
            ("effort-ci", effort_preflight, "run: python3 -m validation.python_unit_receipts run"),
            ("main-fast-lane", main_preflight, "run: python3 -m validation.main_unit_receipts run"),
        ):
            # Node comes from the CI image the job runs in, not from a
            # per-run download.
            self.assertNotIn("actions/setup-node@", contract_preflight)
            self.assertIn("/noirr/plurx-ci@sha256:", contract_preflight.split("    steps:\n", 1)[0])
            self.assertIn(unit_command, contract_preflight)
            self.assertIn("node --version | grep -Fx 'v22.23.4'", read("Dockerfile"))
            # The shared player-input fixtures compile into no Rust and no
            # client on a fixture-only diff, so without this step a ruling
            # could be edited out of the contract with nothing to notice.
            if workflow == "effort-ci":
                self.assertNotIn("node tests/playback/player-input-contract.test.js", contract_preflight)
                self.assertNotIn("node tests/web/player-dom.test.js", contract_preflight)
            elif workflow == "main-fast-lane":
                player_step = workflow_step_blocks(contract_preflight)[
                    "Check the shared player input contract"
                ]
                self.assertEqual(
                    workflow_step_scalar(player_step, "run"),
                    "python3 -m validation.main_preflight_adoption node",
                )
                self.assertIn("GITHUB_TOKEN: ${{ github.token }}", player_step)
                # Only the attributable adapter executes these scripts; an
                # additional direct invocation would replay a retained pass.
                self.assertNotIn("node tests/playback/player-input-contract.test.js", contract_preflight)
                self.assertNotIn("node tests/web/player-dom.test.js", contract_preflight)
            else:
                self.assertIn("node tests/playback/player-input-contract.test.js", contract_preflight)
                self.assertIn("node tests/web/player-dom.test.js", contract_preflight)

        lint = read(".forgejo/workflows/lint.yml")
        self.assertNotIn("\n  pull_request:\n", lint)
        self.assertNotIn("\n  merge_group:\n", lint)
        self.assertIn("workflow_dispatch:", lint)
        self.assertIn("run: make fmt-check lint", lint)
        lint_job = workflow_job_blocks(".forgejo/workflows/lint.yml")["lint"]
        lint_steps = workflow_step_blocks(lint_job)
        self.assertIn("continue-on-error: true", lint_steps["Run rustfmt and Clippy"])
        self.assertIn(
            "if: ${{ !cancelled() && github.ref == 'refs/heads/main' }}",
            lint_steps["Publish the lint result"],
        )
        self.assertIn("--branch badges-lint", lint_steps["Publish the lint result"])
        self.assertIn("message=failing; fill='#e05d44'; color=red", lint_steps["Publish the lint result"])
        self.assertIn(
            "if: steps.lint.outcome != 'success'",
            lint_steps["Preserve the lint verdict"],
        )

        self.assertIn("target: release-binaries", package)
        self.assertIn("scripts/release-package-candidate", package)
        self.assertNotIn("actions/download-artifact", package)
        # Root container lanes still install ffmpeg through apt. Keep that one
        # package-manager boundary on the canonical archive with retries;
        # persistent runner jobs consume dependencies provisioned by Ansible.
        action = read(".github/actions/ffmpeg/action.yml")
        self.assertIn(
            "s|mirror+file:/etc/apt/apt-mirrors.txt"
            "|https://archive.ubuntu.com/ubuntu|g",
            action,
        )
        self.assertEqual(
            [],
            [
                line.strip()
                for line in action.splitlines()
                if "apt-get" in line
                and not line.lstrip().startswith("#")
                and "-o Acquire::Retries=3" not in line
            ],
            ".github/actions/ffmpeg/action.yml runs apt-get without retries",
        )
        self.assertNotIn("sudo apt-get update", workflow)
        self.assertNotIn("sudo apt-get install", workflow)
        self.assertNotIn(
            "cargo build --release --workspace --target ${{ matrix.target }}",
            workflow,
        )

    def test_manual_effort_scope_enables_every_compile_surface(self):
        from validation.ci_scope import resolve_scope

        scope = workflow_step_blocks(
            workflow_job_blocks(".forgejo/workflows/effort-ci.yml")["scope"]
        )["Select affected compile surfaces"]
        self.assertIn("--event workflow_dispatch", scope)
        self.assertNotIn("--base", scope)
        selected = resolve_scope("workflow_dispatch", None)
        for surface in ("rust", "apple", "android_jvm", "web_layout"):
            self.assertTrue(selected[surface], surface)
        self.assertFalse(selected["docs_only"])

    def test_coverage_refreshes_on_main_without_full_ci(self):
        workflow = read(".forgejo/workflows/coverage.yml")
        self.assertIn("  push:\n    branches: [main]", workflow)
        self.assertIn("  workflow_dispatch:", workflow)
        self.assertNotIn("schedule:", workflow)
        self.assertNotIn("pull_request:", workflow)
        self.assertIn("group: coverage-main", workflow)
        self.assertIn("cancel-in-progress: false", workflow)
        jobs = workflow_job_blocks(".forgejo/workflows/coverage.yml")
        self.assertEqual(set(jobs), {"coverage"})
        self.assertEqual(workflow_job_needs(jobs["coverage"]), ())
        self.assertIn("if: github.ref == 'refs/heads/main'", jobs["coverage"])
        self.assertIn("ref: ${{ github.sha }}", jobs["coverage"])
        self.assertIn("persist-credentials: false", jobs["coverage"])
        self.assertIn("python3 -m validation.coverage_publication", jobs["coverage"])
        self.assertNotIn("scripts/unit-coverage", workflow)
        self.assertNotIn("cargo test", workflow)

    def test_coverage_uses_general_runner_with_pinned_ffmpeg_container(self):
        # Keep the existing historical regression anchor.
        jobs = workflow_job_blocks(".forgejo/workflows/ci.yml")
        measure = jobs["rust_coverage"]
        self.assertIn("runs-on: [ci-nonvoter-heavy-amd64]\n", measure)
        self.assertNotIn("    container:", measure)
        self.assertIn("timeout-minutes: 180", measure)
        self.assertIn("needs.scope.outputs.measure_coverage == 'true'", measure)
        self.assertIn("scripts/unit-coverage --qualification", measure)
        # Coverage selects the cache on the host before launching the pinned image.
        self.assertLess(measure.index("rust-toolchain@"), measure.index("uses: ./.github/actions/cargo-cache"))
        self.assertIn('lane: coverage', measure)
        image_digest = re.search(r"plurx-ci@sha256:[0-9a-f]{64}", jobs["check"])[0]
        self.assertIn(image_digest, measure)
        self.assertIn("if-no-files-found: error", measure)
        self.assertIn("rust-coverage-workspace", measure)
        report = jobs["rust_coverage_report"]
        self.assertEqual(workflow_job_needs(report), ("scope", "rust_coverage", "cluster_store", "cluster_daemon"))
        self.assertIn("rust-qualification-coverage-report-", report)
        self.assertIn("validation.coverage_report", report)
        self.assertNotIn("cargo test", report)
        self.assertIn("measure-coverage: ${{ needs.scope.outputs.measure_coverage == 'true' }}",
                      jobs["cluster_store_shards"])
        default = workflow_step_blocks(jobs["check"])["Run format, Clippy, unit, and SQLite contracts"]
        self.assertIn("needs.scope.outputs.measure_coverage != 'true'", default)
        self.assertIn("make ci-rust-gate", default)
        other = workflow_step_blocks(jobs["check"])["Run the non-coverage Rust qualification checks"]
        self.assertIn("needs.scope.outputs.measure_coverage == 'true'", other)
        self.assertIn("cargo test --doc", other)
        self.assertNotIn("instrument-coverage", other)
        self.assertIn("needs.rust_coverage_report.result", jobs["pr_gate"])
        self.assertIn("rust_coverage_report", workflow_job_needs(jobs["pr_gate"]))
        for workflow in ("main-fast-lane.yml", "rust-units.yml"):
            self.assertNotIn("scripts/unit-coverage", read(".forgejo/workflows/" + workflow))
            self.assertNotIn("instrument-coverage", read(".forgejo/workflows/" + workflow))
        wrapper = read("scripts/unit-coverage")
        for package in ("libssl-dev", "libgtk-4-dev", "libdbus-1-dev", "ffmpeg"):
            self.assertIn(package, wrapper)
        for resource in ("--cpus", "--memory", "--memory-swap", "--pids-limit"):
            self.assertIn(resource, wrapper)
        campaign = read("scripts/unit_coverage/campaign.py")
        self.assertIn("LLVM_COV = '0.9.1'", campaign)
        self.assertIn("expected_ffmpeg = 8 if self.qualification else 6", campaign)
        self.assertIn("'--no-fail-fast'", campaign)
        self.assertIn("PLURX_SHARING_FIXTURE_IP", campaign)
        self.assertIn("cluster-integration-tests", campaign)
        self.assertIn("objects-default", campaign)

    def test_manual_qualification_dispatch_inputs_have_explicit_string_types(self):
        dispatch = read(".forgejo/workflows/ci.yml").split(
            "  workflow_dispatch:\n", 1
        )[1].split("\nenv:", 1)[0]
        self.assertTrue(dispatch.startswith("    inputs:\n"))
        coverage_input = (
            "      measure_coverage:\n"
            "        type: boolean\n"
            "        description: Measure Rust coverage during a fresh full qualification of main\n"
            "        required: false\n"
            "        default: false\n"
        )
        self.assertIn(coverage_input, dispatch)
        dispatch = dispatch.replace(coverage_input, "")
        starts = list(re.finditer(r"(?m)^      ([a-z_][a-z0-9_]*):\n", dispatch))
        descriptions = {
            "coverage_main_sha": "Exact landed commit for post-merge coverage on main",
            "retained_units_sha256": "Authenticated digest-addressed retained unit proof; no suite replay",
            "retained_units_attachment_id": "Private promotion PR evidence attachment ID",
            "retained_units_attachment_uuid": "Private promotion PR evidence attachment UUID",
            "workspace_rust_evidence": "Optional authenticated partial workspace test evidence descriptor",
            "python_unit_evidence": "Authenticated prior preflight and reviewed Python source coverage",
            "predecessor_run": "Earlier interrupted source gate identified in the live PR enrollment",
            "promotion_pr": "Optional open same-repo effort/integration promotion PR to main",
            "promotion_head_sha": "Immutable promotion head SHA; dispatch on that head branch",
            "promotion_base_sha": "Immutable current main SHA already merged into the promotion head",
        }
        self.assertEqual([entry.group(1) for entry in starts], list(descriptions))
        for index, entry in enumerate(starts):
            with self.subTest(input=entry.group(1)):
                end = starts[index + 1].start() if index + 1 < len(starts) else len(dispatch)
                fields = re.findall(r"(?m)^        ([a-z_]+): (.+)$", dispatch[entry.end():end])
                self.assertEqual(len(fields), 4, "dispatch inputs require exactly one explicit renderer type")
                self.assertEqual(dict(fields), {
                    "type": "string",
                    "description": '"' + descriptions[entry.group(1)] + '"',
                    "required": "false",
                    "default": '""',
                })
    def test_effort_compile_only_policy_preserves_required_checks_and_claims_no_units(self):
        workflow = read(".forgejo/workflows/effort-ci.yml")
        inputs = workflow.split("    inputs:\n", 1)[1].split("\nenv:\n", 1)[0]
        self.assertRegex(inputs, r"compile_only:[\s\S]*type: boolean[\s\S]*default: false")
        jobs = workflow_job_blocks(".forgejo/workflows/effort-ci.yml")
        steps = workflow_step_blocks(jobs["preflight"])
        for name in (
            "Restore attributable Python successes",
            "Publish Python attempt-start marker",
            "Provision checksummed public K08 oracle sources",
            "Check CI, deploy, and shipping contracts",
        ):
            with self.subTest(unit_step=name):
                self.assertIn("if: ${{ !inputs.compile_only }}", steps[name])
        self.assertIn("steps.receipts.outcome == 'success'", steps["Preserve Python success journal even on unit failure"])
        history_step = steps["Audit corrective-history evidence"]
        # Selection of the inherited-gap baseline is data, not permission to
        # skip the audit. Both dispatch modes must execute the authenticated
        # history check; only compile-only tasks use main as a merge target.
        self.assertNotRegex(history_step, r"(?m)^\s*if:")
        self.assertIn("run: make history-check", history_step)
        self.assertIn("PLURX_HISTORY_CONTEXT: effort-task", history_step)
        self.assertIn(
            "PLURX_HISTORY_MERGE_TARGET: ${{ inputs.compile_only && 'origin/main' || '' }}",
            history_step,
        )
        catalog_step = steps["Check validation catalog and contract unit tests"].split("      - uses:", 1)[0]
        self.assertIn("make validation-lint", catalog_step)
        self.assertNotIn("compile_only", catalog_step)
        for job in ("rust_compile", "web_static", "apple_compile", "android_compile", "effort_gate"):
            with self.subTest(required_job=job):
                self.assertNotIn("compile_only", jobs[job])
        for path in (".forgejo/workflows/ci.yml", ".forgejo/workflows/main-fast-lane.yml"):
            self.assertNotIn("compile_only", read(path), "main qualification has no task-unit bypass")

    def test_final_ci_gates_require_the_structural_gate(self):
        # Jobs that start on `structure` are skipped when it fails, and these
        # gates accept skipped jobs, so each must name it and require success.
        jobs = workflow_job_blocks(".forgejo/workflows/ci.yml")
        for name in ("publish_main", "pr_gate", "badge"):
            with self.subTest(job=name):
                job = jobs[name]
                self.assertIn("      - structure\n", job)
                self.assertIn("STRUCTURE_RESULT: ${{ needs.structure.result }}", job)
        for name in ("publish_main", "pr_gate"):
            self.assertIn('if [ "$STRUCTURE_RESULT" != success ]; then', jobs[name])
        self.assertIn('"$PREFLIGHT_RESULT" "$STRUCTURE_RESULT"', jobs["badge"])

    def test_native_macos_tray_is_independent_of_retained_mobile_evidence(self):
        def enabled(expression, *, apple, desktop, retained, tv_adopted=False, native_adopted=False,
                    lookup="success", all_adopted=False,
                    preflight="success", structure="success", requested=True, scope_success=True,
                    cancelled=False):
            values = {"apple": apple, "desktop_macos": desktop, "retain_apple": retained,
                      "lane_requested": requested}
            expression = re.sub(
                r"(steps\.native_receipts\.outputs\.tv_navigation != 'true')|"
                r"needs\.scope\.outputs\.(apple|desktop_macos|retain_apple|lane_requested) (==|!=) 'true'",
                lambda match: str(not tv_adopted) if match[1] else
                str(values[match[2]] if match[3] == "==" else not values[match[2]]),
                expression)
            expression = re.sub(r"needs\.preflight\.result == '(success|skipped)'",
                                lambda match: str(preflight == match[1]), expression)
            expression = expression.replace("needs.apple_receipts.result != 'success'", str(lookup != "success"))
            expression = expression.replace("needs.apple_receipts.outputs.all_adopted != 'true'", str(not all_adopted))
            expression = expression.replace("needs.scope.result == 'success'", str(scope_success))
            expression = expression.replace("needs.structure.result == 'success'", str(structure == "success"))
            expression = expression.replace("needs.preflight.outputs.apple_native_retained != 'true'",
                                            str(not native_adopted))
            expression = expression.replace("!cancelled()", str(not cancelled))
            expression = expression.replace("always()", "True").replace("&&", " and ").replace("||", " or ")
            self.assertRegex(expression, r"^[ ()TrueFalsandor]+$")
            return eval(expression, {"__builtins__": {}}, {})

        for path, job_name in (
            (".forgejo/workflows/effort-ci.yml", "apple_compile"),
            (".forgejo/workflows/main-fast-lane.yml", "apple_compile"),
            (".forgejo/workflows/ci.yml", "apple"),
        ):
            with self.subTest(path=path):
                jobs = workflow_job_blocks(path)
                self.assertIn("desktop_macos: ${{ steps.scope.outputs.desktop_macos }}", jobs["scope"])
                job = jobs[job_name]
                scalar = re.search(r"(?m)^    if: ([^\n]+)\n((?:      [^\n]*\n)*)", job)
                self.assertIsNotNone(scalar)
                condition = (" ".join(line.strip() for line in scalar[2].splitlines())
                             if scalar[1] in (">", ">-") else scalar[1])
                steps = workflow_step_blocks(job)
                desktop_name = ("Compile native macOS server tray" if "effort-ci" in path
                                else "Build and test native macOS server tray")
                desktop = steps[desktop_name]
                # Retained mobile evidence never suppresses the independent tray step.
                # Only its own authenticated native proof can adopt tray operations.
                self.assertTrue(enabled(condition, apple=False, desktop=True, retained=True))
                tray_guard = workflow_step_scalar(desktop, "if")
                self.assertTrue(enabled(tray_guard, apple=False, desktop=True, retained=True))
                if path.endswith("/ci.yml"):
                    self.assertFalse(enabled(tray_guard, apple=False, desktop=True, retained=False,
                                             native_adopted=True))
                self.assertFalse(enabled(condition, apple=False, desktop=False, retained=False))
                self.assertTrue(enabled(condition, apple=True, desktop=False, retained=False))
                self.assertFalse(enabled(workflow_step_scalar(desktop, "if"),
                                         apple=True, desktop=False, retained=False))
                if path.endswith("main-fast-lane.yml"):
                    # The macOS job waits only for the structural gate (preflight
                    # still gates promotion), and never runs when it did not pass.
                    for structure in ("failure", "skipped"):
                        self.assertFalse(enabled(condition, apple=False, desktop=True, retained=True,
                                                 structure=structure))
                    # Only a lookup that passed and adopted everything keeps it
                    # from running; a failed one leaves the decision here.
                    self.assertFalse(enabled(condition, apple=True, desktop=True, retained=False,
                                             all_adopted=True))
                    for lookup in ("failure", "cancelled", "skipped"):
                        self.assertTrue(enabled(condition, apple=True, desktop=True, retained=False,
                                                lookup=lookup, all_adopted=True))
                    # Apple is a requested-lane job (docs/ci/REQUESTED-LANE.md):
                    # a cheap push run never allocates the macOS runner.
                    self.assertFalse(enabled(condition, apple=True, desktop=True, retained=False,
                                             requested=False))
                    self.assertFalse(enabled(condition, apple=False, desktop=True, retained=True,
                                             structure="skipped", requested=False))
                    self.assertFalse(enabled(condition, apple=False, desktop=True, retained=True,
                                             cancelled=True))
                    receipts = steps["Authenticate compatible original native test receipts"]
                    self.assertNotIn("if:", receipts)
                    self.assertIn("run: python3 -m validation.native_receipts", receipts)
                    adoption = steps["Preserve native adoption provenance"]
                    self.assertEqual(workflow_step_scalar(adoption, "if"), "always()")
                    self.assertIn("path: .main-preflight-receipts/native/receipt.json", adoption)
                    self.assertIn("name: native-adoption-${{ github.run_id }}-${{ github.run_attempt }}", adoption)
                    tv_step = steps["Require native TV navigation journeys"]
                    tv_guard = workflow_step_scalar(tv_step, "if")
                    self.assertTrue(enabled(tv_guard, apple=True, desktop=False, retained=False,
                                            tv_adopted=False))
                    self.assertFalse(enabled(tv_guard, apple=True, desktop=False, retained=False,
                                             tv_adopted=True))
                    tv_artifact = steps["Preserve TV navigation evidence including failures"]
                    tv_artifact_guard = workflow_step_scalar(tv_artifact, "if")
                    self.assertTrue(enabled(tv_artifact_guard, apple=True, desktop=False, retained=False,
                                            tv_adopted=False))
                    self.assertFalse(enabled(tv_artifact_guard, apple=True, desktop=False, retained=False,
                                             tv_adopted=True))
                    # Reauthentication validates retained originals immediately
                    # before pending TV cases run; it executes no mobile tests.
                    reauthentication_name = "Reauthenticate original native cases before executing the pending selection"
                    reauthentication = steps[reauthentication_name]
                    self.assertEqual(workflow_step_scalar(reauthentication, "run"),
                                     "python3 -m validation.native_receipts --verify-tv-plan")
                    self.assertIn("GITHUB_TOKEN: ${{ github.token }}", reauthentication)
                    step_order = list(steps)
                    self.assertLess(step_order.index("Compile iOS and tvOS without running simulator tests"),
                                    step_order.index(reauthentication_name))
                    self.assertLess(step_order.index(reauthentication_name),
                                    step_order.index("Require native TV navigation journeys"))
                if path.endswith("/ci.yml"):
                    # The qualification settles its receipts before it runs any
                    # command they could answer for, and publishes what it decided.
                    order = list(steps)
                    receipts = steps["Authenticate compatible original native test receipts"]
                    guard = "needs.preflight.outputs.apple_native_retained != 'true'"
                    self.assertEqual(workflow_step_scalar(receipts, "if"), guard)
                    self.assertIn("fetch-depth: 0", job)
                    self.assertLess(order.index("Authenticate compatible original native test receipts"),
                                    order.index(desktop_name))
                    # Its upload can fail, so it comes after every test.
                    self.assertLess(order.index("Require native TV navigation journeys"),
                                    order.index("Preserve native adoption provenance"))
                    self.assertEqual(workflow_step_scalar(steps["Preserve native adoption provenance"], "if"),
                                     "always() && " + guard)
                    # The unit tests ignore every receipt, and the journeys step
                    # always runs: only its plan may leave a journey out, and that
                    # plan is authenticated again right before it.
                    units = steps["Run the shared XCTest suite on iPhone, iPad, and Apple TV"]
                    journeys = steps["Require native TV navigation journeys"]
                    plan = steps["Reauthenticate original native cases before executing the pending selection"]
                    for step in (units, journeys, plan):
                        self.assertNotIn("native_receipts.outputs", step)
                    self.assertEqual(workflow_step_scalar(units, "run"), "make apple-test")
                    self.assertNotIn("PLURX_TV_NAVIGATION_PLAN", units)
                    self.assertEqual(workflow_step_scalar(plan, "run"),
                                     "python3 -m validation.native_receipts --verify-tv-plan")
                    self.assertIn("PLURX_TV_NAVIGATION_PLAN: .main-preflight-receipts/native/receipt.json", journeys)
                    self.assertEqual(order[order.index("Require native TV navigation journeys") - 1],
                                     "Reauthenticate original native cases before executing the pending selection")
                    for step in (receipts, plan):
                        self.assertIn("GITHUB_TOKEN: ${{ github.token }}", step)
                        self.assertIn("PROMOTION_BINDING: ${{ needs.scope.outputs.promotion_binding }}", step)
                self.assertNotIn("xcodegen", steps["Verify the pinned Apple toolchain"])
                for name, step in steps.items():
                    if path.endswith(("main-fast-lane.yml", "/ci.yml")) and name in {
                        "Authenticate compatible original native test receipts",
                        "Preserve native adoption provenance",
                    }:
                        continue
                    if path.endswith("main-fast-lane.yml") and name in {
                        "Compile iOS and tvOS without running simulator tests",
                        "Reauthenticate original native cases before executing the pending selection",
                        "Require native TV navigation journeys",
                        "Preserve TV navigation evidence including failures",
                        "Preserve short-lived TV diagnostics",
                    }:
                        guard = workflow_step_scalar(step, "if")
                        for tv_adopted in (False, True):
                            self.assertFalse(enabled(guard, apple=False, desktop=True, retained=True,
                                                     tv_adopted=tv_adopted), name)
                        self.assertTrue(enabled(guard, apple=True, desktop=False, retained=False,
                                                tv_adopted=False), name)
                        self.assertFalse(enabled(guard, apple=True, desktop=False, retained=False,
                                                 tv_adopted=True), name)
                        continue
                    if name == "Preserve native macOS server tray check output":
                        self.assertTrue(enabled(workflow_step_scalar(step, "if"),
                                                apple=False, desktop=True, retained=True))
                        self.assertFalse(enabled(workflow_step_scalar(step, "if"),
                                                 apple=True, desktop=False, retained=False))
                        continue
                    if name == "Verify the pinned Apple toolchain":
                        self.assertNotIn("if:", step)
                        self.assertIn('grep -Fxq "Build version 27B52"', step)
                        continue
                    if name == desktop_name:
                        continue
                    if path.endswith("/ci.yml") and name == "Compile and verify the current iOS reader resource":
                        self.assertEqual(workflow_step_scalar(step, "if"),
                            "needs.preflight.outputs.apple_native_retained == 'true' && "
                            "needs.preflight.outputs.apple_current_reader_required == 'true'")
                        self.assertEqual(workflow_step_scalar(step, "run"),
                                         "python3 -m validation.selected_apple_preflight build-current-ios-reader")
                        continue
                    # Existing mobile work and its always-run artifacts/cleanup are
                    # conditional, so a tray-only selection creates no simulators.
                    guard = workflow_step_scalar(step, "if")
                    self.assertFalse(enabled(guard, apple=False, desktop=True, retained=True), name)
                    self.assertTrue(enabled(guard, apple=True, desktop=False, retained=False), name)
                    if path.endswith("main-fast-lane.yml"):
                        self.assertTrue(enabled(guard, apple=True, desktop=False, retained=False,
                                                tv_adopted=True), name)
                    if path.endswith("/ci.yml"):
                        self.assertFalse(enabled(guard, apple=True, desktop=True, retained=True), name)
                        self.assertFalse(enabled(guard, apple=True, desktop=False, retained=False,
                                                 native_adopted=True), name)

    def test_native_macos_tray_unit_output_does_not_pollute_mobile_receipts(self):
        case_line = "Test Case '-[PlurxTrayCoreTests.ProtocolTests testFixture]' passed (0.001 seconds)."
        for path, name in ((".forgejo/workflows/main-fast-lane.yml", "apple_compile"),
                           (".forgejo/workflows/ci.yml", "apple")):
            step = workflow_step_blocks(workflow_job_blocks(path)[name])[
                "Build and test native macOS server tray"]
            raw_commands = "\n".join(workflow_step_literal(step, "run"))
            for adopted in (False, True):
                commands = raw_commands.replace(
                    "${{ steps.native_receipts.outputs.desktop_macos }}", str(adopted).lower())
                for status in (0, 7):
                    with self.subTest(path=path, adopted=adopted, status=status), tempfile.TemporaryDirectory() as directory:
                        root = Path(directory)
                        fake_make = root / "make"
                        args_file = root / "make-args"
                        fake_make.write_text(
                            "#!/bin/sh\nprintf '%s\\n' \"$*\" > \"$NATIVE_TRAY_ARGS\"\nprintf '%s\\n' \"" +
                            case_line + "\"\nexit \"$NATIVE_TRAY_FAKE_EXIT\"\n", encoding="utf-8")
                        fake_make.chmod(0o755)
                        log = root / "target/validation/desktop-macos-check.log"
                        log.parent.mkdir(parents=True)
                        log.write_text("Test Suite 'All tests' passed\nExecuted 61 tests, with 0 failures (0 unexpected)\n")
                        completed = subprocess.run(
                            ["/bin/sh", "-eu", "-c", commands], cwd=root,
                            env={**os.environ, "PATH": str(root) + os.pathsep + os.environ["PATH"],
                                 "NATIVE_TRAY_FAKE_EXIT": str(status),
                                 "NATIVE_TRAY_ARGS": str(args_file)},
                            capture_output=True, text=True, check=False)
                        self.assertEqual(completed.returncode, 0 if adopted else status)
                        self.assertNotIn("Test Case", completed.stdout + completed.stderr)
                        log = root / "target/validation/desktop-macos-check.log"
                        if adopted:
                            self.assertFalse(args_file.exists(), "adopted builds and tests invoke no make target")
                            self.assertIn("builds and tests adopted", log.read_text())
                            self.assertIn("native-adoption artifact", log.read_text())
                            self.assertNotIn("Test Suite", log.read_text())
                            self.assertNotIn("Test Case", log.read_text())
                            from validation.native_receipts import verify_desktop
                            from validation.python_unit_receipts import ReceiptError
                            with self.assertRaises(ReceiptError):
                                verify_desktop(log.read_bytes())
                            self.assertIn("builds and tests adopted", completed.stdout)
                        else:
                            self.assertEqual(args_file.read_text().strip(), "desktop-macos-check")
                            self.assertEqual(log.read_text().strip(), case_line)
                        if not adopted and status == 0:
                            self.assertIn("checks passed", completed.stdout)
                        elif not adopted:
                            self.assertNotIn("tests adopted", completed.stdout)
                            self.assertNotIn("checks passed", completed.stdout)

    def test_effort_native_macos_tray_compiles_without_running_units(self):
        effort = workflow_job_blocks(".forgejo/workflows/effort-ci.yml")["apple_compile"]
        steps = workflow_step_blocks(effort)
        desktop = steps["Compile native macOS server tray"]
        self.assertEqual(workflow_step_scalar(desktop, "run"), "make desktop-macos-build")
        self.assertNotIn("compile_only", desktop)
        self.assertNotIn("desktop-macos-check", effort)
        self.assertNotIn("desktop-macos-test", effort)
        self.assertNotIn("swift test", effort)

    def test_native_macos_tray_checks_build_arm64_only_and_run_swift_tests(self):
        makefile = read("Makefile")
        build = makefile.split("\ndesktop-macos-build:", 1)[1].split("\ndesktop-macos-test:", 1)[0]
        test = makefile.split("\ndesktop-macos-test:", 1)[1].split("\ndesktop-macos-check:", 1)[0]
        self.assertNotIn("x86_64", build)
        self.assertIn("clients/server-tray/macos/build --configuration release", build)
        self.assertIn("--arch arm64", build)
        tray_build = read("clients/server-tray/macos/build")
        self.assertIn('[[ "$arch" == arm64 ]] || die "--arch must be arm64 (Intel Macs are not supported)"', tray_build)
        self.assertNotIn("x86_64", tray_build)
        self.assertIn('--scratch "$(CURDIR)/target/desktop-macos/scratch/arm64"', build)
        self.assertNotIn("swift test", build)
        self.assertIn("swift test --package-path clients/server-tray/macos", test)
        self.assertNotIn("--arch", test, "tests execute only on the actual runner architecture")
        self.assertIn("desktop-macos-check: desktop-macos-build desktop-macos-test", makefile)
        for path, name in ((".forgejo/workflows/main-fast-lane.yml", "apple_compile"),
                           (".forgejo/workflows/ci.yml", "apple")):
            steps = workflow_step_blocks(workflow_job_blocks(path)[name])
            desktop = steps["Build and test native macOS server tray"]
            commands = workflow_step_literal(desktop, "run")
            commands = [line.strip() for line in commands if line.strip()]
            if path.endswith("main-fast-lane.yml"):
                self.assertIn('if [ "${{ steps.native_receipts.outputs.desktop_macos }}" = "true" ]; then', commands)
                self.assertFalse(any("make desktop-macos-build" in command for command in commands))
                self.assertTrue(any("builds and tests adopted" in command and "> target/validation/desktop-macos-check.log" in command for command in commands))
                self.assertIn("else", commands)
                self.assertIn("make desktop-macos-check > target/validation/desktop-macos-check.log 2>&1", commands)
                self.assertTrue(any("tests adopted" in line for line in commands))
                self.assertTrue(any("checks passed" in line for line in commands))
            else:
                self.assertIn("make desktop-macos-check > target/validation/desktop-macos-check.log 2>&1", commands)
            self.assertFalse(any("tee " in command or "cat " in command for command in commands),
                             "desktop XCTest records must not enter the mobile receipt log")
            artifact = steps["Preserve native macOS server tray check output"]
            self.assertIn("path: target/validation/desktop-macos-check.log", artifact)
            self.assertIn("if-no-files-found: error", artifact)

    def test_main_qualification_is_full_and_effort_prs_are_compile_only(self):
        workflow = read(".forgejo/workflows/ci.yml")
        fast_lane = read(".forgejo/workflows/main-fast-lane.yml")
        effort = read(".forgejo/workflows/effort-ci.yml")
        effort_jobs = workflow_job_blocks(".forgejo/workflows/effort-ci.yml")
        effort_rust_steps = workflow_step_blocks(effort_jobs["rust_compile"])
        # Whole-job budget includes checkout/toolchain/cache setup plus the
        # unchanged all-target compile and vendored denied-warning Clippy.
        full_jobs = workflow_job_blocks(".forgejo/workflows/ci.yml")
        self.assertRegex(effort_jobs["rust_compile"], r"(?m)^    timeout-minutes: 60$")
        for lane, rust_job, minutes in (
            ("full compiler", full_jobs["rust_compile"], 60),
        ):
            with self.subTest(lane=lane):
                self.assertRegex(rust_job, rf"(?m)^    timeout-minutes: {minutes}$")
                rust_env = re.search(r"(?ms)^    env:\n(.*?)(?=^    \S)", rust_job)
                self.assertIsNotNone(rust_env, "bound Cargo concurrency at job scope")
                self.assertEqual(
                    [line.strip() for line in rust_env.group(1).splitlines()
                     if line.strip() and not line.strip().startswith("#")],
                    ['CARGO_BUILD_JOBS: "1"'],
                )
        full_compile_steps = workflow_step_blocks(full_jobs["rust_compile"])
        self.assertEqual(workflow_step_scalar(
            full_compile_steps["Compile every Rust target without executing tests"], "run"
        ), "make effort-rust-check")
        self.assertRegex(full_jobs["check"], r"(?m)^    timeout-minutes: 240$")
        fast_jobs = workflow_job_blocks(".forgejo/workflows/main-fast-lane.yml")
        # Main must also finish the cold full-unit fallback when prior receipts
        # cannot authenticate; effort retains its separate finite budget.
        self.assertIn("timeout-minutes: 30", fast_jobs["preflight"])
        # 30 since the job runs in the CI image: the budget also has to cover
        # a first pull of the image (docs/ci/GENERAL-LANE-IMAGE.md).
        self.assertIn("timeout-minutes: 30", effort_jobs["preflight"])
        self.assertIn("timeout-minutes: 60", effort_jobs["rust_compile"])
        effort_rust_header = effort_jobs["rust_compile"].split("\n    steps:", 1)[0]
        self.assertNotIn("CARGO_BUILD_JOBS", effort_rust_header.split("    runs-on:", 1)[1])
        self.assertEqual(
            re.findall(r"(?m)^[ \t]*CARGO_BUILD_JOBS: [^\n]+$", effort_jobs["rust_compile"]),
            [],
        )
        self.assertIn(
            "if: always() && steps.cargo-cache.outputs.local == 'true'",
            effort_rust_steps["Enforce persistent Cargo bounds"],
        )
        fast_rust_steps = workflow_step_blocks(fast_jobs["rust_compile"])
        lint = read(".forgejo/workflows/lint.yml")
        makefile = read("Makefile")
        precommit = read("scripts/pre-commit")
        catalog = tomllib.loads(read("validation/points.toml"))
        membership_web_tests = read("tests/web/cluster-membership.test.js")

        # Forgejo has no GitHub merge-queue event. The single required
        # aggregate workflow fires on every ready main-bound pull request -
        # no label, so no way to merge one the lane never saw. Runtime sweeps
        # are manual or release-tag only.
        self.assertNotIn("\n  merge_group:\n", workflow)
        self.assertNotIn("\n  merge_group:\n", lint)
        self.assertNotIn("\n  pull_request:\n", lint)
        self.assertNotIn("\n  pull_request:\n", workflow)
        self.assertIn("\n  workflow_dispatch:\n", workflow)
        self.assertIn("\n  pull_request:\n", fast_lane)
        self.assertIn("branches: [main]", fast_lane)
        self.assertIn("name: Main promotion gate", fast_lane)

        # Effort compilation is explicitly dispatched and executes none of the
        # slow release suites.
        self.assertNotIn("\n  pull_request:\n", effort)
        self.assertIn("\n  workflow_dispatch:\n", effort)
        self.assertIn("name: Effort development gate", effort)
        self.assertEqual(
            list(effort_rust_steps),
            [
                "Verify effective nonvoter resource bounds",
                "Check out the candidate",
                "Require the gate image built from this tree",
                "Size Cargo parallelism from the container's limits",
                "Restore the effort Rust cache",
                "Compile every Rust target without executing tests",
                "Report the build's memory use",
                "Enforce persistent Cargo bounds",
                "Restore persistent runner workspace ownership",
            ],
        )
        # The toolchain is baked into the pinned image; the job proves it.
        image_check = effort_rust_steps["Require the gate image built from this tree"]
        self.assertIn("rustc --version | grep -F 'rustc 1.97.1 '", image_check)
        self.assertIn("rustup-init -y --no-modify-path --profile minimal \\\n        --default-toolchain 1.97.1 --component rustfmt,clippy \\\n        --target aarch64-apple-darwin", read("docker/Dockerfile.rust-gate"))
        self.assertEqual(
            workflow_step_literal(
                effort_rust_steps["Compile every Rust target without executing tests"],
                "run",
            ),
            ["make effort-rust-check", "make hiqlite-vendor-clippy"],
        )
        self.assertEqual(
            list(fast_rust_steps),
            [
                "Verify effective nonvoter resource bounds",
                "Check out the candidate",
                "Require the gate image built from this tree",
                "Size Cargo parallelism from the container's limits",
                "Install the pinned FFmpeg",
                "Restore the main fast Rust cache",
                "Run the Rust gate",
                "Type-check the macOS release binaries",
                "Record the pass for reuse",
                "Publish the pass for reuse",
                "Report the build's memory use",
                "Enforce persistent Cargo bounds",
                "Restore persistent runner workspace ownership",
            ],
        )
        self.assertRegex(
            fast_jobs["rust_compile"],
            r"(?m)^      image: \$\{\{ vars\.FLEET_REGISTRY \|\| 'fleet-registry\.unset\.invalid' \}\}"
            r"/noirr/plurx-rust-gate@sha256:[0-9a-f]{64}$",
        )
        # What the job used to apt-install and download is in the image.
        image = read("docker/Dockerfile.rust-gate")
        self.assertIn("python3", image)
        self.assertIn("xz-utils", image)
        self.assertIn("node --version | grep -Fx 'v22.23.4'", image)
        self.assertIn("node --version | grep -Fx 'v22.23.4'", fast_jobs["rust_compile"])
        self.assertEqual(
            workflow_step_scalar(fast_rust_steps["Run the Rust gate"], "run"),
            "make fast-rust-gate",
        )
        gate = makefile.split("\nfast-rust-gate:", 1)[1].split("\n\n", 1)[0]
        self.assertIn("$(CARGO) clippy --locked -p plurxd --all-targets -- -D warnings", gate)
        self.assertIn("$(CARGO) clippy --workspace --locked --all-targets --features plurxd/cluster-integration-tests -- -D warnings", gate)
        self.assertIn("standalone-graph-check", gate)
        self.assertIn("$(MAKE) hiqlite-vendor-clippy", gate)
        self.assertNotIn("check --workspace", gate)
        # Full-suite execution belongs to manual CI. Exact step/command lists
        # keep a renamed unit step or an appended broad test command from
        # silently returning to the blocking PR lane.
        self.assertNotIn("make unit", fast_jobs["rust_compile"])
        self.assertNotIn("cargo test", fast_jobs["rust_compile"])
        self.assertIn('major: "6"', fast_rust_steps["Install the pinned FFmpeg"])
        self.assertIn("timeout-minutes: 60", fast_jobs["rust_compile"])
        fast_preflight = workflow_step_blocks(fast_jobs["preflight"])
        playback_contracts = workflow_step_scalar(
            fast_preflight["Check the shared player input contract"], "run"
        )
        self.assertEqual(playback_contracts, "python3 -m validation.main_preflight_adoption node")
        adapter = read("validation/main_preflight_adoption.py")
        # Parse the actual producer inventory rather than accepting script
        # names that occur only in a comment or another unrelated function.
        import ast

        producer = ast.parse(adapter)
        node_assignments = [
            node for node in producer.body
            if isinstance(node, ast.Assign)
            and any(isinstance(target, ast.Name) and target.id == "NODE"
                    for target in node.targets)
        ]
        self.assertEqual(len(node_assignments), 1)
        self.assertEqual(
            ast.literal_eval(node_assignments[0].value),
            (
                "tests/playback/player-input-contract.test.js",
                "tests/playback/web-policy.test.js",
                "tests/playback/web-control.test.js",
                "tests/web/seek-telemetry.test.js",
                "tests/web/player-dom.test.js",
                "tests/web/read-after.test.js",
                "tests/web/live-tv.test.js",
            ),
        )
        node_phase = adapter.split('    if phase == "node":', 1)[1].split(
            '    in_progress = {"phase": phase,', 1
        )[0]
        self.assertIn("for script in NODE:", node_phase)
        self.assertIn('if identity in journal["outcomes"]:', node_phase)
        self.assertIn(
            'command = ["node", "--test", script] if script.endswith("seek-telemetry.test.js") else ["node", script]',
            node_phase,
        )
        self.assertIn("subprocess.run(command, check=True)", node_phase)
        self.assertIn('record(identity, "success")', node_phase)
        # A superseded run is cancelled; Node successes of finished runs stay
        # adoptable and a cancelled run's are simply run again.
        self.assertIn("cancel-in-progress: true", fast_lane)
        self.assertEqual(
            make_dry_run_commands("hiqlite-vendor-clippy"),
            [
                "cargo clippy --locked --manifest-path vendor/hiqlite/Cargo.toml "
                "--lib --no-default-features "
                "--features auto-heal,cache,macros,sqlite -- -D warnings"
            ],
        )
        vendor_clippy = next(
            check
            for check in catalog["checks"]
            if check["id"] == "hiqlite-vendor-clippy"
        )
        self.assertEqual(
            vendor_clippy,
            {
                "id": "hiqlite-vendor-clippy",
                "title": (
                    "Vendored Hiqlite production snapshot transport "
                    "denied-warning Clippy"
                ),
                "command": "make hiqlite-vendor-clippy",
                "profiles": ["commit", "ci", "full", "nightly"],
                "requires": ["cargo", "make"],
                "missing": "fail",
                "timeout_seconds": 1800,
            },
        )
        unit_core = next(
            check for check in catalog["checks"] if check["id"] == "unit-core"
        )
        self.assertEqual(unit_core["expect_at_least"], 1100)
        self.assertEqual(
            unit_core["command"],
            "PLURX_EXPECT_TEST_COUNT_AT_LEAST=1100 make unit-core",
        )
        self.assertIn(
            "$(CARGO) test --locked -p plurx-core --features hiqlite-store --lib",
            makefile,
        )
        self.assertIn("PLURX_EXPECT_TEST_COUNT_AT_LEAST", makefile)
        core_point = next(
            point for point in catalog["points"] if point["id"] == "core.media"
        )
        self.assertIn("unit-core", core_point["checks"])
        cluster_point = next(
            point for point in catalog["points"] if point["id"] == "cluster.auth"
        )
        self.assertIn("hiqlite-vendor-clippy", cluster_point["checks"])
        self.assertIn(
            "benchmarks/cluster-transport-recovery-role.schema.json",
            cluster_point["paths"],
        )
        self.assertIn("run: make apple-build", effort)
        self.assertIn("run: make android", effort)
        self.assertIn("run: make effort-web-static-check", effort)
        web_check = makefile.split(".PHONY: web-check", 1)[1].split(".PHONY:", 1)[0]
        self.assertIn("web-check: web-unit-check ", web_check)
        web_unit_check = makefile.split(".PHONY: web-unit-check", 1)[1].split(".PHONY:", 1)[0]
        self.assertIn("node tests/web/cluster-membership.test.js", web_unit_check)
        self.assertIn(
            'test("transport recovery is attributed only to the receiving node"',
            membership_web_tests,
        )
        self.assertIn(
            'test("active transport stays visible through its server-projected deadline"',
            membership_web_tests,
        )
        self.assertIn(
            'test("transport observer age advances the repaint projection"',
            membership_web_tests,
        )
        self.assertIn(
            'test("rejected public and wrong-observer transport evidence cannot reappear"',
            membership_web_tests,
        )
        self.assertNotIn("make ci-rust-gate", effort)
        self.assertNotIn("make cluster-", effort)
        self.assertNotIn("make apple-test", effort)
        self.assertNotIn("make android-test", effort)
        self.assertNotIn("android-instrumentation", effort)
        self.assertNotIn("ui-check", effort)
        self.assertNotIn("playback-lab", effort)
        self.assertNotIn("docker/build-push-action", effort)
        self.assertIn("$(CARGO) check --workspace --locked --all-targets", makefile)
        self.assertIn("ROOT=$(git rev-parse --show-toplevel)", precommit)
        self.assertIn("make precommit-check", precommit)
        self.assertNotIn("PLURX_EFFORT_COMMIT", precommit)
        self.assertNotIn("history-check", precommit)
        self.assertNotIn("operations-check", precommit)
        self.assertNotIn("scripts/validate run", precommit)
        precommit_gate = makefile.split(".PHONY: precommit-check", 1)[1].split(
            ".PHONY:", 1
        )[0]
        self.assertIn(
            "precommit-check: validation-lint precommit-rust",
            precommit_gate,
        )
        # Skipping is the exception a proof earns: anything else runs Cargo.
        self.assertIn(
            "python3 -m validation.rust_gate staged || $(MAKE) --no-print-directory fmt-check lint",
            makefile,
        )
        self.assertIn("scripts/js-check", precommit_gate)

        # Five stable Rust verdicts own the PR: the fast gate plus Store,
        # topology, WAL, and daemon.
        gate = makefile.split(".PHONY: ci-rust-gate", 1)[1].split(".PHONY:", 1)[0]
        self.assertIn("--workspace --locked --exclude plurx-cluster-check", gate)
        # The lockfile check sits in front of Clippy on purpose. `tests/workspaces/
        # hiqlite-m0` is a separate workspace that path-depends on plurx-core,
        # so adding a dependency to plurx-core strands its lockfile — and the
        # thing that used to notice was `cargo clippy --locked` in a different
        # job, twenty minutes in. Running it first costs under a second and
        # fails with the same message.
        self.assertIn("ci-rust-gate: fmt-check spike-lock-check lint", gate)
        self.assertIn("spike-lock-check", makefile.split("\nunit:", 1)[1].split("\n\n", 1)[0])
        self.assertIn("run: make ci-rust-gate", workflow)
        self.assertIn("make fmt-check lint", lint)
        jobs = workflow_job_blocks(".forgejo/workflows/ci.yml")
        self.assertIn("make cluster-harness-check", jobs["cluster_topology"])
        self.assertNotIn("make cluster-store-check", jobs["cluster_topology"])
        harness_commands = make_dry_run_commands("cluster-harness-check")
        snapshot_launch_tests = (
            "a_legacy_launch_retains_the_production_snapshot_policy",
            "a_snapshot_threshold_round_trips_and_reaches_the_launched_voter_config",
            "an_invalid_snapshot_threshold_is_rejected_without_changing_production",
        )
        for test_name in snapshot_launch_tests:
            command = next(
                (command for command in harness_commands if test_name in command),
                None,
            )
            self.assertIsNotNone(
                command,
                f"cluster-harness-check does not run {test_name}",
            )
            self.assertIn("scripts/require-test-count", command)
        wal_run = workflow_step_blocks(jobs["cluster_wal"])["Run exact Hiqlite and WAL recovery regressions"]
        self.assert_wal_run_uses_workspace_scratch(wal_run)
        wal_commands = make_dry_run_commands("cluster-wal-check")
        self.assertTrue(
            all("scripts/require-test-count" in command for command in wal_commands),
            "every cluster WAL command must retain the nonzero test-count guard",
        )
        hiqlite_snapshot_tests = (
            "raw_write_frame_stays_idle_after_transport_recovers_until_an_explicit_flush",
            "deadline_less_retry_serializes_its_effective_fallback_stall_boundary",
            "real_tls_tail_backpressure_completes_for_every_payload_direction",
            "real_tls_no_backpressure_control_completes_without_an_extra_frame",
            "frame_completion_flushes_the_underlying_transport",
            "flush_failure_is_a_failed_frame_write",
            "permanently_blocked_flush_expires_the_combined_budget",
            "close_frame_uses_the_short_fixed_budget",
            "production_raft_request_writer_flushes_a_snapshot_chunk_through_tls",
            "production_raft_writer_reports_flush_failure_to_its_supervisor",
            "production_raft_response_writer_flushes_serialized_response_through_tls",
            "production_raft_response_writer_reports_flush_failure_and_closes",
            "production_api_request_writer_flushes_serialized_request_through_tls",
            "production_api_writer_reports_flush_failure_to_its_supervisor",
            "queued_leader_change_wins_before_queued_api_request",
            "queued_api_response_wins_before_queued_leader_change",
            "queued_api_response_wins_before_leader_during_writer_backpressure",
            "leader_handoff_settles_decoded_response_before_failing_unresolved_requests",
            "dedicated_leader_control_bypasses_application_backlog_during_writer_backpressure",
            "proxy_handoff_settles_decoded_response_before_failing_unresolved_requests",
            "dropped_caller_still_allows_its_proxy_refusal_to_claim_handoff",
            "concurrent_proxy_refusals_coalesce_into_one_endpoint_advance",
            "teardown_drained_proxy_refusal_claims_the_socket_handoff",
            "teardown_drained_non_proxy_refusal_preserves_terminal_ambiguity",
            "production_api_response_writer_flushes_serialized_response_through_tls",
            "production_api_response_writer_reports_flush_failure_and_closes",
            "production_raft_reader_reports_malformed_frames",
            "raft_transport_debug_logging_exposes_only_bounded_metadata",
            "production_api_reader_reports_malformed_frames",
            "silent_peer_cannot_hold_the_server_handshake_open",
            "pre_vote_variants_follow_every_deployed_raft_stream_ordinal",
            "only_the_exact_header_value_advertises_pre_vote",
            "an_older_server_never_receives_a_pre_vote_and_keeps_its_stream",
            "an_advertising_server_answers_the_pre_vote_itself",
            "both_raft_stream_handlers_advertise_and_answer_pre_vote",
            "a_local_only_answer_read_from_a_socket_is_refused",
            "an_unreachable_peer_gives_no_pre_vote_answer",
            "a_reconnect_renegotiates_pre_vote",
            "executor_runs_one_queues_one_and_drops_abandoned_queued_work",
            "shutdown_reports_running_work_without_cancelling_it",
            "cancelled_shutdown_wait_retains_the_executor_handle",
            "shutdown_before_submission_is_latched_and_admits_no_work",
            "admission_deadline_never_executes_the_timed_out_job",
            "accepted_partial_write_finishes_before_same_offset_retry",
            "production_snapshot_executor_worker_records_status_around_injected_installer",
            "production_snapshot_executor_fifo_status_ignores_later_admission_waiter",
            "production_snapshot_executor_ticket_order_survives_reverse_waiter_polling",
            "production_snapshot_status_follows_worker_start_after_pre_ticket_deschedule",
            "admission_waiter_budget_bounds_cancelled_ticket_retention_and_reports_busy",
            "production_shared_executor_retains_abandoned_other_peer_terminal_status",
            "inbound_result_disposition_distinguishes_mismatch_higher_vote_and_fatal",
            "handler_coordinator_consumes_retained_reset_when_request_queue_is_full",
            "replacement_socket_drops_cancelled_request_after_consuming_reset",
            "live_request_on_stale_socket_requires_reconnect",
            "reset_interrupts_write_enqueue_under_backpressure",
            "latched_reset_prevents_write_queue_ownership_transfer",
            "latched_reader_failure_prevents_write_queue_ownership_transfer",
            "shutdown_interrupts_write_enqueue_under_backpressure",
            "handler_coordinator_observes_writer_failure_while_reader_is_pending",
            "handler_coordinator_treats_writer_panic_as_terminal",
            "handler_coordinator_observes_reader_failure_while_writer_is_pending",
            "handler_coordinator_treats_reader_panic_as_terminal",
            "forced_reset_cleanup_does_not_wait_for_full_writer_queue",
            "dropping_connection_off_runtime_keeps_cleanup_owned",
            "repeated_connection_failures_return_supervised_tasks_to_baseline",
            "production_connection_supervisor_does_not_invent_snapshot_work",
            "production_natural_reconnect_advances_physical_socket_epoch_without_reset",
            "production_snapshot_catch_up_preserves_physical_socket_epoch_during_interleaving",
            "two_client_churn_cannot_overwrite_the_snapshot_connection_owner",
            "sqlite_install_snapshot_preserves_mismatch_for_offset_reset",
            "cache_install_snapshot_preserves_mismatch_for_offset_reset",
            "snapshot_chunk_deadlines_advance_without_renewing_the_transfer_window",
            "non_final_snapshot_rpc_uses_hard_ttl_when_it_is_shorter_than_chunk_budget",
            "final_install_deadline_latches_once_and_mismatch_restores_transfer_deadline",
            "final_install_respects_the_first_rpc_hard_cap_and_transfer_expiry",
            "mismatch_cannot_reenter_final_install_after_transfer_expiry",
            "watchable_snapshot_deadline_switches_to_the_active_phase",
            "simultaneous_final_phase_update_wins_over_stale_transfer_timer",
            "production_final_mismatch_restores_transfer_deadline_before_reread",
            "production_final_transport_error_retains_final_install_deadline_in_status",
            "production_higher_vote_response_never_advances_snapshot_acknowledgement",
            "sqlite_full_snapshot_enters_bounded_wrapper",
            "cache_full_snapshot_enters_bounded_wrapper",
            "advancing_transfer_may_exceed_one_chunk_window_and_finish_before_transfer_expiry",
            "unanswered_non_final_rpc_expires_at_chunk_budget_and_resets_socket",
            "repeated_mismatch_style_resets_expire_at_the_original_transfer_deadline",
            "final_install_may_exceed_chunk_window_but_cannot_renew_install_window",
            "stale_snapshot_guard_cannot_clear_a_newer_attempt",
            "caller_cancellation_drops_the_active_snapshot_rpc_guard_immediately",
            "aborting_snapshot_owner_publishes_attempt_guarded_terminal_status",
            "outbound_snapshot_attempt_bounds_identity_before_supervisor_logging",
            "snapshot_deadline_durations_are_bounded_before_instant_arithmetic",
            "outbound_snapshot_identity_is_bounded_before_retention",
            "inbound_snapshot_identity_is_bounded_before_retention",
            "outbound_attempted_offset_never_rolls_back_within_one_snapshot_attempt",
            "bounded_inbound_display_id_cannot_alias_semantic_snapshot_identity",
            "snapshot_fingerprint_correlates_raw_identity_across_directions_without_display_aliasing",
            "snapshot_fingerprint_is_optional_for_rolling_status_deserialization",
            "local_status_distinguishes_receive_ack_install_retry_and_completion",
            "receiver_bytes_are_not_reported_as_sender_acknowledgements",
            "inbound_progress_is_monotonic_and_new_identity_clears_attempt_state",
            "same_peer_inbound_install_and_outbound_transfer_do_not_collide",
            "terminal_wrapper_preserves_the_actionable_failure_category",
            "specific_terminal_failure_replaces_prior_transient_category",
            "outbound_live_socket_counts_the_first_reconnect",
            "production_supervisor_start_before_snapshot_attempt_counts_first_reconnect",
            "stale_inbound_completion_cannot_mutate_newer_snapshot_identity",
            "abandoned_inbound_admission_does_not_displace_worker_result",
            "inbound_socket_epoch_and_reconnect_count_are_attempt_local",
            "configured_inbound_inter_chunk_deadline_uses_minimum_and_maximum",
            "configured_peer_capacity_covers_both_groups_and_directions",
            "live_membership_add_remove_churn_rekeys_capacity_and_retired_allowance",
            "active_observation_remains_visible_through_deadline_then_expires",
            "live_install_longer_than_five_minutes_remains_visible_through_its_deadline",
            "configured_chunk_deadline_controls_awaiting_ack_stall_projection",
            "completed_observation_never_projects_as_stalled_and_eventually_expires",
            "valid_install_does_not_stall_at_the_chunk_window",
            "retired_peers_are_bounded",
            "production_transport_route_enforces_auth_and_returns_memory_only_json",
            "production_transport_client_uses_exact_authenticated_route_and_accepts_404",
            "snapshot_transport_peer_tracks_current_raft_membership_for_new_learner",
            "production_transport_client_rejects_oversized_unframed_response_body",
        )
        for test_name in hiqlite_snapshot_tests:
            matching = [command for command in wal_commands if test_name in command]
            self.assertEqual(len(matching), 1, test_name)
            command = matching[0]
            self.assertIn(
                "cargo test --locked --manifest-path vendor/hiqlite/Cargo.toml",
                command,
            )
            self.assertIn(
                "--no-default-features --features auto-heal,cache,macros,sqlite",
                command,
            )
            self.assertIn("--lib -- --exact", command)

        daemon_transport_tests = (
            "peer_fanout_applies_the_one_second_per_peer_deadline",
            "peer_fanout_never_exceeds_the_eight_peer_bound",
            "production_collector_labels_directory_overflow_without_probing_it",
            "peer_status_cache_is_fresh_for_five_seconds_then_expires",
            "full_refresh_cycle_keeps_cache_fresh_and_ages_transport_from_local_cache_time",
            "remote_status_freshness_uses_local_monotonic_age_despite_clock_skew",
            "stale_peer_sample_uses_local_elapsed_time_and_cannot_become_healthy",
            "absent_and_expired_cache_are_unavailable_never_peer_limited",
            "membership_status_cache_is_fresh_for_five_seconds_then_expires",
            "membership_projection_refresh_is_bounded_and_preserves_last_good_sample",
            "long_install_crosses_to_stalled_then_expires_after_the_post_deadline_window",
            "cached_fresh_active_transport_stalls_exactly_when_deadline_reaches_zero",
            "cached_deadline_less_active_transport_uses_the_producer_fallback_boundary",
            "cached_terminal_transport_observation_expires_at_five_minutes",
            "transport_projection_uses_local_monotonic_age_despite_remote_clock_skew",
            "peer_status_refresh_keeps_strict_cycle_overhead_margin",
            "aggregate_request_reads_only_node_owned_projections",
            "production_collector_preserves_private_transport_when_public_listener_is_closed",
            "slow_public_probe_cannot_discard_completed_private_transport",
            "identity_mismatch_discards_peer_local_state",
            "public_transport_fallback_requires_matching_observer_identity",
            "mutation_preflight_ages_local_transport_across_peer_collection",
            "restart_preparation_claims_and_releases_the_replicated_outage_slot",
            "cancelled_waiter_keeps_the_serialized_operation_gate_with_its_owner",
            "cleanup_retry_backoff_is_capped_and_shutdown_interruptible",
            "credential_revocation_uses_the_exact_committed_security_roster",
            "credential_revocation_accepts_more_than_the_diagnostics_probe_limit",
            "membership_added_between_begin_passes_is_fenced_before_store_admission",
            "replicated_membership_exclusion_spans_final_roster_read_and_peer_end",
            "replicated_exclusion_projection_outlives_remote_ttl_and_clock_skew",
            "cache_admin_revocation_operation_queue_is_bounded_and_raii_released",
            "local_apply_ack_wire_version_rejects_pre_barrier_receivers",
            "begin_ack_installs_memory_fence_before_waiting_for_exact_local_apply",
            "cancelled_local_apply_wait_leaves_peer_memory_fence_closed",
            "origin_waits_for_exact_claim_apply_before_observing_added_member",
            "automatic_activation_runs_outside_the_membership_projection",
            "full_roster_projection_activates_without_a_credential_mutation",
            "permanent_activation_stops_the_one_time_worker",
            "stuck_automatic_activation_does_not_block_membership_refresh_or_shutdown",
            "automatic_activation_checks_the_permanent_marker_before_taking_the_gate",
        )
        serving_fence_tests = (
            "unresolved_exact_release_keeps_admissions_fenced_past_the_lease_deadline",
            "restart_cancellation_cannot_clear_a_maintenance_owned_fence",
            "delayed_same_owner_cleanup_cannot_clear_a_successor_generation",
            "overlapping_cleanup_tokens_are_resolved_independently",
            "confirmed_release_resolves_latch_but_preserves_timed_fence",
            "confirmed_current_restart_cancel_resolves_a_preexisting_exact_latch",
            "confirmed_current_restart_cancel_resolves_an_expired_exact_latch",
            "confirmed_maintenance_exit_resolves_an_expired_exact_latch",
            "confirmed_maintenance_exit_preserves_a_restart_owned_latch",
            "stuck_restart_admission_cannot_outlive_the_exact_fence",
        )
        for test_name in daemon_transport_tests + serving_fence_tests:
            matching = [command for command in wal_commands if test_name in command]
            self.assertEqual(len(matching), 1, test_name)
            command = matching[0]
            if test_name in serving_fence_tests:
                self.assertIn("cargo test --locked -p plurxd-cluster --features cluster --lib", command)
                self.assertIn(f"serving_fence::tests::{test_name}", command)
            else:
                self.assertIn("cargo test --locked -p plurxd-http --features cluster --lib", command)
            self.assertIn("-- --exact", command)

        core_snapshot_tests = (
            "snapshot_install_timeout_is_bounded_and_env_values_are_parsed",
            "snapshot_chunk_and_transfer_timeouts_validate_bounds_and_relationship",
            "snapshot_budget_env_overrides_are_parsed_and_empty_values_do_not_override",
            "operations_peer_directory_preserves_identities_beyond_the_probe_limit",
            "operations_peer_query_materializes_only_the_committed_roster",
            "cache_admin_revocation_roster_includes_pending_removals_and_fails_on_omission",
            "membership_cannot_commit_after_final_roster_read_before_credential_store_write",
            "definitive_cache_admin_acquire_release_cycles_leave_no_receipts",
            "definitive_cache_admin_singleton_losers_leave_no_receipts",
            "zero_after_ambiguous_cache_admin_acquire_advances_watermark",
            "ambiguous_cache_admin_acquire_advances_watermark_and_cannot_resurrect",
            "repeated_ambiguous_cache_admin_cleanup_keeps_one_bounded_watermark",
            "server_commit_response_loss_and_crash_expire_cache_admin_exclusion_conservatively",
            "cache_admin_exclusion_is_separate_rolling_safe_and_capability_v4",
            "active_cache_revocation_exclusion_blocks_readiness_without_wall_clock_expiry",
            "cache_revocation_capability_keeps_a_joiner_closed_until_self_is_committed",
            "rollback_heartbeat_cannot_republish_retired_cache_revocation_capabilities",
            "rollback_credential_mutation_is_rejected_before_readiness_refresh",
            "three_voter_rolling_upgrade_activates_credential_guard_only_after_full_roster",
            "activated_guard_with_live_mutation_lease_is_not_an_activation_candidate",
            "status_protocol_query_materializes_only_the_committed_roster",
            "committed_roster_bound_fails_closed_instead_of_truncating",
            "released_planned_outage_claim_cannot_be_resurrected_by_a_delayed_write",
            "maintenance_and_exact_release_are_safe_in_both_commit_orders",
            "ambiguous_operation_acquire_retries_only_while_its_owned_claim_is_live",
            "previous_release_lifecycle_writes_cannot_cross_an_outage_lease",
            "production_timing_admits_recovery_after_upgrade_and_clean_rolling_restarts",
            "immediate_watermark_errors_cannot_starve_due_startup_log",
        )
        for test_name in core_snapshot_tests:
            matching = [command for command in wal_commands if test_name in command]
            self.assertEqual(len(matching), 1, test_name)
            command = matching[0]
            self.assertIn("cargo test --locked -p plurx-core", command)
            self.assertIn("--lib -- --exact", command)

        core_store_tests = (
            "password_and_session_revocation_roll_back_together_on_delete_failure",
            "failed_combined_promotion_never_authorizes_the_old_session",
            "concurrent_admin_demote_and_delete_preserve_one_administrator",
        )
        for test_name in core_store_tests:
            matching = [command for command in wal_commands if test_name in command]
            self.assertEqual(len(matching), 1, test_name)
            command = matching[0]
            self.assertIn("cargo test --locked -p plurx-core --lib", command)
            self.assertIn("-- --exact", command)

        clustered_store_tests = (
            "clustered_promotion_requires_the_exact_claim_and_rolls_back_on_token_failure",
            "login_token_insert_requires_the_verified_password_version",
        )
        for test_name in clustered_store_tests:
            matching = [command for command in wal_commands if test_name in command]
            self.assertEqual(len(matching), 1, test_name)
            command = matching[0]
            self.assertIn(
                "--features cluster-read-cost-validation,hiqlite-contract-tests",
                command,
            )
            self.assertIn("--test store_contract", command)
            self.assertIn("RUST_MIN_STACK=8388608", command)
            self.assertIn("-- --exact --test-threads=1", command)

        proxy_writer_test = (
            "server::proxy::stream::tests::"
            "production_proxy_response_writer_flushes_serialized_response_through_tls"
        )
        matching = [command for command in wal_commands if proxy_writer_test in command]
        self.assertEqual(len(matching), 1)
        self.assertIn("--no-default-features --features server", matching[0])
        self.assertIn("--lib -- --exact", matching[0])

        openraft_test = (
            "network::snapshot_transport::tests::"
            "test_chunked_reset_offset_if_snapshot_id_mismatch"
        )
        matching = [command for command in wal_commands if openraft_test in command]
        self.assertEqual(len(matching), 1)
        openraft_command = matching[0]
        # OpenRaft is vendored (C4 pre-vote), so its regressions run from the tree.
        self.assertIn(
            "cargo test --locked --manifest-path vendor/openraft/Cargo.toml", openraft_command
        )
        self.assertIn("--features generic-snapshot-data", openraft_command)
        self.assertIn("--lib -- --exact", openraft_command)
        pre_vote = [command for command in wal_commands if "engine::tests::pre_vote_test::" in command]
        self.assertEqual(len(pre_vote), 1)
        self.assertIn("PLURX_EXPECT_TEST_COUNT=14", pre_vote[0])
        self.assertIn("--manifest-path vendor/openraft/Cargo.toml", pre_vote[0])
        snapshot_metrics = [
            command
            for command in wal_commands
            if " snapshot_metrics --lib -- --test-threads=1" in command
        ]
        self.assertEqual(len(snapshot_metrics), 1)
        # 13 snapshot-metrics regressions, plus the two snapshot-builder cleanup
        # contracts from the dead-Raft-core exit (10af9426b) and the two
        # generation-odd restore/install contracts from patch 27 (88b29a2fc).
        self.assertIn("PLURX_EXPECT_TEST_COUNT=17", snapshot_metrics[0])
        self.assertIn('TMPDIR="$scratch" make cluster-daemon-check', workflow)

    def test_split_cluster_lanes_execute_and_propagate_the_exact_inventory(self):
        workflow = read(".forgejo/workflows/ci.yml")
        makefile = read("Makefile")
        jobs = workflow_job_blocks(".forgejo/workflows/ci.yml")
        topology = workflow_step_blocks(jobs["cluster_topology"])

        topology_run = topology["Run replicated topology contracts"]
        self.assertEqual(
            workflow_step_scalar(topology_run, "id"), "topology_contracts"
        )
        self.assertEqual(
            workflow_step_scalar(topology_run, "continue-on-error"), "true"
        )
        self.assertEqual(workflow_step_scalar(topology_run, "run"), "|")
        self.assertEqual(
            workflow_step_literal(topology_run, "run"),
            [
                "set -euo pipefail",
                "mkdir -p target/validation",
                "# The harness clusters stay in this job's workspace, never the host's",
                "# /tmp: a cancel kills the harness before it can clean up.",
                "{",
                '  if [ "$RUN_CLUSTER_AUTH" = true ]; then',
                "    make hiqlite-vendor-clippy",
                "    python3 -m validation.job_scratch run -- make cluster-harness-check",
                "  fi",
                '  if [ "$RUN_HIQLITE_SPIKE" = true ]; then',
                "    cargo clippy --locked --manifest-path "
                "tests/workspaces/hiqlite-m0/Cargo.toml \\",
                "      --tests --no-deps -- -D warnings",
                "    python3 -m validation.job_scratch run -- make hiqlite-spike",
                "  fi",
                "} 2>&1 | tee target/validation/cluster-topology.log",
            ],
        )

        topology_receipt = topology["Record the topology lane result"]
        self.assertEqual(workflow_step_scalar(topology_receipt, "if"), "always()")
        self.assertIn(
            "LANE_RESULT: ${{ steps.topology_contracts.outcome }}",
            topology_receipt,
        )
        self.assertIn('--result "$LANE_RESULT"', topology_receipt)
        self.assertIn(
            '          if [ "$RUN_CLUSTER_AUTH" = true ]; then\n'
            '            receipt+=(--command "make hiqlite-vendor-clippy")\n'
            '            receipt+=(--command "make cluster-harness-check")\n'
            '          fi\n',
            topology_receipt,
        )
        for command in (
            "make hiqlite-vendor-clippy",
            "make cluster-harness-check",
            "cargo clippy --locked --manifest-path tests/workspaces/hiqlite-m0/Cargo.toml "
            "--tests --no-deps -- -D warnings",
            "make hiqlite-spike",
        ):
            self.assertIn(f'--command "{command}"', topology_receipt)
        topology_upload = topology["Retain the topology lane log and receipt"]
        self.assertEqual(workflow_step_scalar(topology_upload, "if"), "always()")
        self.assertIn("target/validation/cluster-topology.log", topology_upload)
        self.assertIn(
            "target/validation/cluster-topology-receipt.json", topology_upload
        )
        topology_propagate = topology["Propagate the topology contract result"]
        self.assertEqual(
            workflow_step_scalar(topology_propagate, "if"),
            "always() && steps.topology_contracts.outcome != 'success'",
        )
        self.assertEqual(
            workflow_step_scalar(topology_propagate, "run"), "exit 1"
        )

        self.assertIn(
            "cluster-check: cluster-wal-check cluster-store-check "
            "cluster-harness-check cluster-daemon-check",
            makefile,
        )

    def test_cluster_daemon_fixture_container_mounts_actual_host_identity(self):
        job = workflow_job_blocks(".forgejo/workflows/ci.yml")["cluster_daemon"]
        options = job.split("      options: >-\n", 1)[1].split("      credentials:", 1)[0]
        self.assertIn(
            "--mount type=bind,src=/etc/machine-id,dst=/run/plurx-host-machine-id,readonly",
            options,
        )
        self.assertIn(
            "--mount type=bind,src=/proc/sys/kernel/random/boot_id,dst=/run/plurx-host-boot-id,readonly",
            options,
        )
        self.assertIn("--memory 16g --memory-swap 16g --cpus 4", options)
        self.assertIn("--cpuset-cpus 0-3 --pids-limit 4096", options)
        self.assertIn("      PLURX_BOUND_FFPROBE: /usr/local/lib/plurx/ffprobe", job)
        steps = workflow_step_blocks(job)
        media_tools = workflow_step_literal(steps["Verify the cluster fixture media tools"], "run")
        self.assertIn('test -x "$PLURX_BOUND_FFPROBE"', media_tools)
        run = steps["Run real-daemon activation and activity contracts"]
        self.assertEqual(workflow_step_scalar(run, "shell"), "bash")
        commands = workflow_step_literal(run, "run")
        self.assertIn('workspace="$(cd -P -- "$GITHUB_WORKSPACE" && pwd -P)"', commands)
        self.assertIn('scratch="$(mktemp -d -- "$workspace/.plurx-cluster-daemon.XXXXXXXX")"', commands)
        self.assertIn("""trap 'rm -rf --one-file-system -- "$scratch"' EXIT""", commands)
        self.assertIn("""read -r magic filesystem < <(stat -f -c '%t %T' -- "$scratch")""", commands)
        self.assertIn("  ef53|58465342|9123683e|2fc12fc1) ;;", commands)
        self.assertEqual(commands[-1], 'TMPDIR="$scratch" make cluster-daemon-check')

    def test_cluster_databases_stay_in_job_owned_scratch(self):
        # A cancel kills these jobs outright, so whatever they had put in the
        # host's /tmp stayed there: 2.7 GB on a host whose /tmp is memory.
        scratch = "python3 -m validation.job_scratch run -- "
        ci = workflow_job_blocks(".forgejo/workflows/ci.yml")
        store = workflow_job_blocks(".forgejo/workflows/store-shards.yml")
        for job, name, command in (
            (ci["cluster_transport_recovery_voter"], "Run 20 voter snapshot recovery cycles",
             "make cluster-transport-recovery-voter-check"),
            (ci["cluster_transport_recovery_learner"], "Run 20 learner snapshot recovery cycles",
             "make cluster-transport-recovery-learner-check"),
            (store["lineage"], "Verify the full schema-lineage bridge",
             "scripts/require-test-count cargo test"),
            (store["lineage"], "Verify the full schema-lineage bridge and record its profiles",
             "scripts/require-test-count python3 -m validation.coverage_profiles capture"),
            (ci["cluster_topology"], "Run replicated topology contracts",
             "make cluster-harness-check"),
            (ci["cluster_topology"], "Run replicated topology contracts",
             "make hiqlite-spike"),
        ):
            with self.subTest(step=name, command=command):
                step = workflow_step_blocks(job)[name]
                lines = [line.strip() for line in workflow_step_literal(step, "run")
                         if not line.lstrip().startswith("#")]
                commands = " ".join(lines).replace("\\ ", "")
                self.assertEqual(commands.count(command), 1)
                self.assertIn(scratch + command, commands)
                # A pipe to tee must still report the command's own failure.
                self.assertIn("set -euo pipefail", lines)
                self.assertNotIn("TMPDIR", step)

    def test_debug_fixture_checks_use_the_rust_test_stack(self):
        jobs = workflow_job_blocks(".forgejo/workflows/ci.yml")
        full_test = jobs["check"]
        stack = re.search(r'RUST_MIN_STACK: "[0-9]+"', full_test).group()
        steps = (
            ("cluster_daemon", "Run real-daemon activation and activity contracts"),
            ("cluster_daemon", "Run real-daemon contracts with coverage"),
            ("web_layout", "Check every affected web layout"),
        )
        for job, name in steps:
            run = workflow_step_blocks(jobs[job])[name]
            self.assertIn(stack, run)
        self.assertNotIn("RUST_MIN_STACK", jobs["package_smoke"])

    def test_release_package_smoke_binds_the_host_identity_its_unit_binds(self):
        # v0.9.1's Linux packages failed their install smoke because plurxd,
        # started there without systemd, had no host identity to read.
        job = workflow_job_blocks(".github/workflows/github-release.yml")["linux"]
        run_in = job.split("          run_in() {\n", 1)[1].split("          }\n", 1)[0]
        unit = (ROOT / "deploy/plurxd.service").read_text()
        for source, target in (
            ("/etc/machine-id", "/run/plurx-host-machine-id"),
            ("/proc/sys/kernel/random/boot_id", "/run/plurx-host-boot-id"),
        ):
            self.assertIn(f"BindReadOnlyPaths={source}:{target}", unit)
            self.assertIn(f"--mount type=bind,src={source},dst={target},readonly", run_in)

    def test_full_unit_suite_has_dedicated_bounded_resident_capacity(self):
        job = workflow_job_blocks(".forgejo/workflows/ci.yml")["check"]
        header = job.split("    steps:\n", 1)[0]
        # It runs in a one-job VM of the heavy label class.
        self.assertEqual(runner_fleet_module.workflow_label_sets(header), [("ci-fleet-plurx-heavy-v1",)])
        self.assertIn(
            "      options: --memory 16g --memory-swap 16g --cpus 4 --cpuset-cpus 0-3 --pids-limit 4096\n",
            header,
        )
        self.assertIn('    env:\n      CARGO_BUILD_JOBS: "1"\n      RUST_TEST_THREADS: "2"\n', header)
        self.assertIn('      RUST_MIN_STACK: "8388608"\n', header)
        self.assertRegex(header, r"(?m)^    timeout-minutes: 240$")
        self.assertIn(
            FLEET_REGISTRY_EXPR + "/noirr/plurx-ci@sha256:"
            "0bceeb18293884dc3dd0fb4a8b1516d8083f69bdde97f7ad779c81d2945b34bc",
            header,
        )
        self.assertEqual(
            workflow_step_scalar(workflow_step_blocks(job)[
                "Run format, Clippy, unit, and SQLite contracts"], "run"),
            "make ci-rust-gate",
        )
        steps = workflow_step_blocks(job)
        fixtures = steps["Prepare durable storage for Rust fixtures"]
        full_suite = steps["Run format, Clippy, unit, and SQLite contracts"]
        cleanup = steps["Remove temporary Rust fixture storage"]
        # Both evidence-free modes need it: this suite, and the checks beside the fan-out.
        needed = "inputs.workspace_rust_evidence == '' && needs.scope.outputs.measure_coverage != 'true'"
        self.assertEqual(workflow_step_scalar(fixtures, "if"), f"${{{{ {needed} }}}}")
        self.assertEqual(workflow_step_scalar(full_suite, "if"),
                         f"${{{{ needs.scope.outputs.rust_fanout != 'true' && {needed} }}}}")
        self.assertIn("TMPDIR: ${{ steps.rust-fixture-storage.outputs.path }}",
                      steps["Run the Rust checks the unit fan-out does not"])
        self.assertIn('mktemp -d -- "$GITHUB_WORKSPACE/.plurx-rust.', fixtures)
        self.assertIn("require_custody_filesystem(sys.argv[1])", fixtures)
        self.assertIn("TMPDIR: ${{ steps.rust-fixture-storage.outputs.path }}", full_suite)
        self.assertIn("always() && steps.rust-fixture-storage.outputs.path != ''", cleanup)
        self.assertNotIn("codegen-units", job)
        self.assertNotIn("CARGO_PROFILE_", job)
        self.assertNotIn("continue-on-error", job)
        fleet = runner_fleet()
        carriers = [row for row in fleet["runners"] if "ci-nonvoter-heavy-amd64" in row["labels"]]
        self.assertTrue(carriers, "the heavy lane needs a carrier")
        for row in carriers:
            self.assertNotIn(row["host"], fleet["voter_hosts"])
            self.assertIs(row.get("implicit_labels"), False)
            self.assertEqual((row["os"], row["arch"]), ("Linux", "X64"))
            # Every heavy slot also serves the bounded compile pool.
            self.assertIn("ci-nonvoter-compile-amd64", row["labels"])
        release = [row for row in fleet["runners"] if "ci-nonvoter-release-amd64" in row["labels"]]
        self.assertCountEqual([row["host"] for row in release], ["lab1", "jump1"])
        release_roles = {"ci-nonvoter-release-amd64", "ci-nonvoter-heavy-amd64",
                         "ci-nonvoter-compile-amd64", "ci-nonvoter-store"}
        for row in release:
            self.assertNotIn(row["host"], fleet["voter_hosts"])
            self.assertIs(row.get("implicit_labels"), False)
            self.assertEqual((row["os"], row["arch"]), ("Linux", "X64"))
            expected_roles = release_roles | {"incus"} if row["host"] == "lab1" else release_roles
            self.assertEqual(set(row["labels"]), expected_roles)
        compile_pool = [row for row in fleet["runners"] if "ci-nonvoter-compile-amd64" in row["labels"]]
        self.assertIn("lab5", {row["host"] for row in compile_pool})
        self.assertTrue(all(row["host"] not in fleet["voter_hosts"] for row in compile_pool))
        self.assertTrue(all(row.get("implicit_labels") is False for row in compile_pool))
        self.assertTrue(all((row["os"], row["arch"]) == ("Linux", "X64") for row in compile_pool))
        store = [row for row in fleet["runners"] if "ci-nonvoter-store" in row["labels"]]
        self.assertCountEqual([row["host"] for row in store], ["lab1", "jump1"])
        self.assertTrue(all(row["host"] not in fleet["voter_hosts"] for row in store))
        self.assertTrue(all((row["os"], row["arch"]) == ("Linux", "X64") for row in store))

    def test_new_role_carriers_reject_singleton_voter_and_swapped_physical_owners(self):
        # Unit fixtures exercise the new aliases' affirmative host boundary;
        # they are not enrollment evidence for an actually registered worker.
        lab1 = {"name": "fixture-lab1", "host": "lab1", "os": "Linux", "arch": "X64",
                "labels": ["ci-nonvoter-heavy-amd64", "ci-nonvoter-compile-amd64", "ci-nonvoter-store", "incus",
                            "ci-nonvoter-release-amd64"],
                 "implicit_labels": False}
        compile_carrier = {"name": "fixture-compile", "host": "lab5", "os": "Linux", "arch": "X64",
                           "labels": ["ci-nonvoter-compile-amd64"], "implicit_labels": False}
        store = {"name": "fixture-store", "host": "lab2", "os": "Linux", "arch": "X64",
                 "labels": ["ci-nonvoter-store"]}
        protected = ["media2", "lab3", "lab4", "lab6"]
        backup = {**lab1, "name": "fixture-release-backup", "host": "jump1",
                  "labels": [label for label in lab1["labels"] if label != "incus"]}

        def check_carriers(first, second=None, alternate=backup):
            # The dedicated lab2 Store slot retired on 2026-12-19, so
            # lab1 and its jump1 backup are the whole Store pool; any extra
            # Store-only carrier is unrostered capacity and must be refused.
            runners = [first, alternate, compile_carrier] + ([second] if second else [])
            fixture = {"voter_hosts": protected, "runners": runners}
            with mock.patch(__name__ + ".runner_fleet", return_value=fixture):
                self.test_full_unit_suite_has_dedicated_bounded_resident_capacity()
        check_carriers(lab1)
        for first, second in (({**lab1, "host": "lab5"}, None),
                              (lab1, store),
                              (lab1, {**store, "host": "lab5"}),
                              ({**lab1, "host": "lab2"}, {**store, "host": "lab1"}),
                              (lab1, {**store, "host": "lab1"})):
            with self.subTest(primary=first["host"], store=second["host"] if second else None), self.assertRaises(AssertionError):
                check_carriers(first, second)
        for host in ("lab1", "lab4"):
            with self.subTest(backup_host=host), self.assertRaises(AssertionError):
                check_carriers(lab1, alternate={**backup, "host": host})

    def test_publishing_jobs_use_the_qualified_release_pool(self):
        release = ("ci-nonvoter-release-amd64",)
        publishing = {
            (".forgejo/workflows/ci.yml", "publish_main"),
            (".forgejo/workflows/publish-release.yml", "image"),
            (".forgejo/workflows/media-runtime.yml", "platform"),
            (".forgejo/workflows/linux-player-apt.yml", "package"),
            (".forgejo/workflows/linux-player-apt.yml", "release"),
            (".forgejo/workflows/linux-player-jellyfin-apt.yml", "release"),
        }
        asking = set()
        for path in sorted((ROOT / ".forgejo/workflows").glob("*.yml")):
            relative = path.relative_to(ROOT).as_posix()
            if "\njobs:\n" not in read(relative):
                continue
            for name, block in workflow_job_blocks(relative).items():
                label_sets = self_hosted_label_sets(block)
                if any(release[0] in labels for labels in label_sets):
                    asking.add((relative, name))
                if (relative, name) in publishing:
                    with self.subTest(workflow=relative, job=name):
                        amd64 = [labels for labels in label_sets if "ARM64" not in labels]
                        self.assertEqual(amd64, [release])
        self.assertEqual(asking, publishing)
        carriers = [row for row in runner_fleet()["runners"] if release[0] in row["labels"]]
        self.assertCountEqual([row["name"] for row in carriers],
                              ["gha-lab1-plurx-heavy-01", "gha-jump1-plurx-heavy-01"])
        self.assertIn(release[0], runner_fleet()["host_exclusive_labels"])

    def test_web_layout_budget_covers_cold_build_and_all_browser_stages(self):
        job = workflow_job_blocks(".forgejo/workflows/ci.yml")["web_layout"]
        self.assertRegex(job, r"(?m)^    timeout-minutes: 75$")
        steps = workflow_step_blocks(job)
        required = (
            ("Check every affected web layout", "make ui-check"),
            ("Run the playback-control reporter in a real browser", "make control-browser-check"),
            ("Test Cinema remote browser contracts", "make cinema-remote-browser-check"),
            ("Test grouped library rows in a real browser", "make library-rows-browser-check"),
            ("Test subtitle model setup and generated-caption completion in a real browser", "make subtitle-generation-browser-check"),
        )
        positions = []
        for name, command in required:
            self.assertEqual(workflow_step_scalar(steps[name], "run"), command)
            positions.append(list(steps).index(name))
        self.assertEqual(positions, sorted(positions))
        self.assertNotIn("continue-on-error", job)
        ui = read("Makefile").split("ui-check:", 1)[1].split(".PHONY:", 1)[0]
        self.assertIn("scripts/ui-baseline --self-host --check", ui)
        self.assertIn("python3 scripts/live-tv-browser --self-host --out target/live-tv-browser", ui)
        capture = read("scripts/ui-baseline")
        self.assertIn('p.add_argument("--timeout", type=int, default=45000,', capture)
        self.assertRegex(capture, r"(?m)^                attempts = 2$")

    def test_full_runtime_job_allowances_preserve_the_existing_suites(self):
        jobs = workflow_job_blocks(".forgejo/workflows/ci.yml")
        package = jobs["package_smoke"]
        self.assertIn("timeout-minutes: ${{ matrix.timeout_minutes }}", package)
        self.assertRegex(package, r"(?m)^ +\- arch: amd64\n +timeout_minutes: 120$")
        self.assertRegex(package, r"(?m)^ +\- arch: arm64\n +timeout_minutes: 150$")
        self.assertEqual(re.findall(r"(?m)^ +timeout_minutes: (\d+)$", package), ["120", "150"])
        for name, minutes in (("preflight", 30), ("check", 240), ("cluster_wal", 120)):
            with self.subTest(job=name):
                self.assertRegex(jobs[name], rf"(?m)^    timeout-minutes: {minutes}$")
        unit = workflow_step_blocks(jobs["check"])
        self.assertEqual(workflow_step_scalar(
            unit["Run format, Clippy, unit, and SQLite contracts"], "run"), "make ci-rust-gate")
        wal = workflow_step_blocks(jobs["cluster_wal"])
        self.assertIn("make cluster-wal-check", "\n".join(workflow_step_literal(
            wal["Run exact Hiqlite and WAL recovery regressions"], "run")))
        makefile = read("Makefile")
        self.assertIn("--test store_contract -- --test-threads=1", makefile)
        self.assertIn("--features cluster-read-cost-validation,hiqlite-contract-tests", makefile)

    def test_full_runs_execute_the_rust_units_in_the_fan_out(self):
        # One workspace job exceeds the runners' 180-minute cap.
        jobs = workflow_job_blocks(".forgejo/workflows/ci.yml")
        caller = jobs["rust_units"]
        self.assertIn("    uses: ./.forgejo/workflows/rust-units.yml\n", caller)
        self.assertIn("      scope: workspace\n      adopt: false\n", caller)
        self.assertIn("      base: ${{ needs.scope.outputs.rust_fanout_base }}\n", caller)
        self.assertIn("needs.scope.outputs.rust == 'true' && needs.scope.outputs.retain_rust != 'true'"
                      " && needs.scope.outputs.rust_fanout == 'true'", caller)

        check = jobs["check"]
        self.assertIn("name: Rust unit and SQLite contracts", check)
        self.assertNotIn("matrix", check)
        steps = workflow_step_blocks(check)
        whole = steps["Run format, Clippy, unit, and SQLite contracts"]
        self.assertIn("needs.scope.outputs.rust_fanout != 'true' && inputs.workspace_rust_evidence == ''", whole)
        rest = steps["Run the Rust checks the unit fan-out does not"]
        self.assertEqual(workflow_step_scalar(rest, "if"), "needs.scope.outputs.rust_fanout == 'true'")
        # Together with the fan-out it covers what `make ci-rust-gate` does. The
        # fan-out runs the restart regressions, as declared serial ignored tests.
        recipe = read("Makefile").split("\nci-rust-gate: ", 1)[1].split("\n\n", 1)[0].splitlines()
        commands = workflow_step_literal(rest, "run")
        self.assertEqual(commands[0].split(), ["make", *recipe[0].split("#", 1)[0].split()])
        doctest = commands[1].split()
        self.assertEqual(doctest[:3], ["cargo", "test", "--doc"])
        self.assertEqual(sorted(doctest[3:]), sorted(recipe[1].split()[2:]))
        self.assertEqual(recipe[2].split()[1], "vodencode-restart-check")
        self.assertEqual(len(recipe), 3)
        restart = read("Makefile").split("\nvodencode-restart-check:", 1)[1].split("\n\n", 1)[0]
        for test in re.findall(r"vodserve::tests::\w+", restart):
            self.assertIn(f'"{test}"', read("validation/rust-unit-inputs.toml"))

    def test_full_promotion_qualification_fans_rust_out_like_main(self):
        jobs = workflow_job_blocks(".forgejo/workflows/ci.yml")
        scope = workflow_step_blocks(jobs["scope"])["Select where this kind of run executes the Rust units"]
        self.assertIn("WORKSPACE_RUST_EVIDENCE: ${{ inputs.workspace_rust_evidence }}", scope)
        for output in ("rust_fanout", "rust_fanout_base"):
            self.assertIn(f"      {output}: ${{{{ steps.rust_fanout.outputs.{output} }}}}\n", jobs["scope"])
        script = textwrap.dedent(scope.split("run: |\n", 1)[1])
        with tempfile.TemporaryDirectory() as directory:
            refused = subprocess.run(["bash", "-c", script], capture_output=True, text=True, env={
                "PATH": os.environ["PATH"], "GITHUB_OUTPUT": str(Path(directory) / "output"), "GITHUB_SHA": "a" * 40,
                "OFFICIAL_IMAGE": "true", "MEASURE_COVERAGE": "false", "WORKSPACE_RUST_EVIDENCE": "{}",
                "PROMOTION_BASE_SHA": "", "PROMOTION_BINDING": "", "PREDECESSOR_RUN": ""})
        self.assertEqual(refused.returncode, 1)
        self.assertIn("workspace_rust_evidence needs a promotion", refused.stderr)
        lines = script.splitlines()
        start = next(i for i, line in enumerate(lines) if line.startswith('if [ "$MEASURE_COVERAGE" != true ]'))
        selection = "\n".join(lines[start:])
        for mode, coverage, evidence, expected in (
                ("official-image", "false", "", "true"),
                ("official-image", "true", "", "false"),
                ("promotion", "false", "", "true"),
                ("promotion", "true", "", "false"),
                ("promotion", "false", '{"sha256":"x"}', "false"),
                ("source-gate", "false", "", "false")):
            base = "" if mode == "official-image" else "b" * 40
            with self.subTest(mode=mode, coverage=coverage, evidence=bool(evidence)):
                with tempfile.TemporaryDirectory() as directory:
                    output = Path(directory) / "output"
                    subprocess.run(["bash", "-euo", "pipefail", "-c", selection], check=True, env={
                        "PATH": os.environ["PATH"], "GITHUB_OUTPUT": str(output), "mode": mode,
                        "GITHUB_SHA": "a" * 40, "PROMOTION_BASE_SHA": base,
                        "MEASURE_COVERAGE": coverage, "WORKSPACE_RUST_EVIDENCE": evidence})
                    values = dict(line.split("=", 1) for line in output.read_text().splitlines())
                self.assertEqual(values, {"rust_fanout": expected, "rust_fanout_base": base or "a" * 40})

    def test_the_gate_and_the_publisher_verify_the_workspace_receipt(self):
        jobs = workflow_job_blocks(".forgejo/workflows/ci.yml")
        for job, condition, before in (
                # Not on the caller's own result: Forgejo calls a skipped reusable workflow a success.
                ("pr_gate", "needs.scope.outputs.rust_fanout == 'true' && needs.check.result == 'success'",
                 "Write the exact-tree effort qualification record"),
                ("publish_main", "inputs.measure_coverage != true", "Build once and publish the verified fleet image")):
            with self.subTest(job=job):
                self.assertIn("      - rust_units\n", jobs[job].split("    steps:\n", 1)[0])
                steps = workflow_step_blocks(jobs[job])
                download = steps["Download this run's workspace Rust unit receipt"]
                self.assertEqual(workflow_step_scalar(download, "if"), condition)
                self.assertIn("          name: rust-units-workspace-${{ github.run_id }}\n", download)
                directory = re.search(r"(?m)^          path: (\S+)$", download)[1]
                verify = steps["Require every workspace Rust unit test"]
                self.assertEqual(workflow_step_scalar(verify, "if"), condition)
                self.assertIn("          GITHUB_TOKEN: ${{ github.token }}\n", verify)
                self.assertIn(f"--receipt {directory}/receipt.json", verify)
                self.assertIn('--head "$GITHUB_SHA" --run "$GITHUB_RUN_ID" --require-no-adoption', verify)
                order = list(steps)
                self.assertLess(order.index("Require every workspace Rust unit test"), order.index(before))

    def test_the_gate_requires_the_fan_out_when_the_rust_job_ran_beside_it(self):
        # Forgejo reports a skipped reusable workflow as success (runs 21663 and 21664),
        # so a run without the fan-out shows either result and must pass with both.
        jobs = workflow_job_blocks(".forgejo/workflows/ci.yml")
        gate = workflow_step_blocks(jobs["pr_gate"])["Require every selected job to pass"]
        script = "\n".join(workflow_step_literal(gate, "run"))
        names = re.findall(r"(?m)^          ([A-Z_]+_RESULT): ", gate)
        self.assertIn("RUST_UNITS_RESULT", names)
        for fanout, check, units, passes in (
                ("true", "success", "success", True), ("true", "skipped", "skipped", True),
                ("false", "success", "skipped", True), ("true", "success", "skipped", False),
                ("true", "success", "failure", False), ("true", "success", "cancelled", False),
                ("false", "success", "success", True), ("true", "skipped", "success", True),
                ("false", "skipped", "success", True), ("true", "skipped", "failure", False),
                ("true", "failure", "failure", False)):
            with self.subTest(fanout=fanout, check=check, units=units):
                result = subprocess.run(["bash", "-e", "-c", script], capture_output=True, text=True, env={
                    "PATH": os.environ["PATH"], **dict.fromkeys(names, "success"), "MEASURE_COVERAGE": "false",
                    "RUST_FANOUT": fanout, "CHECK_RESULT": check, "RUST_UNITS_RESULT": units})
                self.assertEqual(result.returncode == 0, passes, result.stderr + result.stdout)

    def test_workflow_mapping_keys_are_separated_from_expressions(self):
        # YAML needs a space after a mapping key's colon; `KEY:${{` makes the
        # whole workflow unloadable, and no YAML parser runs in this suite.
        glued = re.compile(r'^\s*-?\s*[A-Za-z0-9_.-]+:\$\{\{', re.M)
        for path in sorted(Path('.forgejo/workflows').glob('*.yml')):
            with self.subTest(path=str(path)):
                self.assertEqual(glued.findall(path.read_text()), [])

    def test_vod_acceptance_runs_its_server_on_custody_storage(self):
        jobs = workflow_job_blocks(".forgejo/workflows/ci.yml")
        steps = workflow_step_blocks(jobs["vod_web"])
        prepare = steps["Prepare durable storage for the server under test"]
        self.assertIn('workspace="$(cd -P -- "$GITHUB_WORKSPACE" && pwd -P)"', prepare)
        self.assertIn('mktemp -d -- "$workspace/.plurx-vod.XXXXXXXX"', prepare)
        self.assertIn("require_custody_filesystem", prepare)
        self.assertIn("TMPDIR: ${{ steps.vod-storage.outputs.path }}", steps["Run VOD browser acceptance"])
        self.assertEqual(workflow_step_scalar(steps["Remove temporary VOD server storage"], "if"),
                         "always() && steps.vod-storage.outputs.path != ''")
        order = list(steps)
        self.assertLess(order.index("Prepare durable storage for the server under test"),
                        order.index("Run VOD browser acceptance"))
        self.assertLess(order.index("Run VOD browser acceptance"),
                        order.index("Remove temporary VOD server storage"))

    def test_full_store_verdict_requires_exact_shard_union_and_lineage(self):
        jobs = workflow_job_blocks(".forgejo/workflows/ci.yml")
        shard_jobs = workflow_job_blocks(".forgejo/workflows/store-shards.yml")
        scope = workflow_step_blocks(jobs["scope"])["Select where this kind of run executes the Rust units"]
        self.assertIn("mode=official-image", scope)
        self.assertIn("mode=promotion", scope)
        self.assertIn('if [ "$binding_schema" = 1 ]', scope)
        self.assertIn('[ -z "$PREDECESSOR_RUN" ]', scope)
        call = read(".forgejo/workflows/store-shards.yml").split("  workflow_call:\n", 1)[1]
        call = call.split("  workflow_dispatch:", 1)[0]
        self.assertNotRegex(call, r"(?m)^    secrets:")
        # Passing shards have needed 73 minutes, so 40 is not enough.
        self.assertRegex(shard_jobs["shard"], r"(?m)^    timeout-minutes: 175$")
        self.assertIn("tested_sha: ${{ steps.validate_store_shards.outputs.tested_sha }}",
                      shard_jobs["aggregate"])
        for condition in (
            "github.event_name == 'workflow_dispatch'",
            "github.ref == 'refs/heads/main'",
            "inputs.promotion_pr == ''",
            "inputs.promotion_head_sha == ''",
            "inputs.promotion_base_sha == ''",
            "steps.scope.outputs.qualification != 'true'",
        ):
            self.assertIn(condition, scope)
        lineage = shard_jobs["lineage"]
        # Lineage reads nothing from the shards, so it must not wait for them.
        self.assertNotIn("needs:", lineage)
        # Every caller gets it: a mode without it would drop the only
        # end-to-end test of the schema-lineage bridge.
        self.assertNotRegex(lineage, r"(?m)^    if: .*inputs")
        self.assertEqual(self_hosted_label_sets(lineage), [("ci-nonvoter-store",)])
        self.assertIn('RUST_MIN_STACK: "8388608"', lineage)
        self.assertIn("PLURX_EXPECT_TEST_NAMES: narrow_schema_lineage_bridge_preserves_and_refuses", lineage)
        self.assertIn("scripts/require-test-count cargo test --locked -p plurx-core", lineage)
        self.assertIn("--features cluster-read-cost-validation,hiqlite-contract-tests", lineage)
        self.assertIn("--test schema_lineage_upgrade -- --test-threads=1", lineage)
        aggregate = workflow_step_blocks(shard_jobs["aggregate"])
        proof = aggregate["Require and record the complete Store evidence"]
        self.assertIn("LINEAGE_RESULT: ${{ needs.lineage.result }}", proof)
        self.assertIn('test "$LINEAGE_RESULT" = success', proof)
        self.assertNotIn("        if:", proof)
        self.assertGreater(list(aggregate).index("Require and record the complete Store evidence"),
                           list(aggregate).index("Propagate the Store shard aggregate result"))
        publish = workflow_step_blocks(jobs["publish_main"])["Require the post-merge validation fan-out"]
        self.assertIn('[ "$CLUSTER_STORE_RESULT" != success ]', publish)

        verdict = workflow_step_blocks(jobs["cluster_store"])["Require the complete Store graph"]
        self.assertIn("VERIFIED: ${{ needs.cluster_store_shards.outputs.verified }}", verdict)
        self.assertIn("verified: ${{ steps.complete.outputs.verified }}", shard_jobs["aggregate"])
        script = "\n".join(workflow_step_literal(verdict, "run"))
        exact_sha = "a" * 40
        for shards, verified, tested_sha, accepted in (
            ("success", "true", exact_sha, True),
            ("success", "", exact_sha, False),
            ("success", "true", "", False),
            ("success", "true", "b" * 40, False),
            ("skipped", "true", exact_sha, False),
            ("failure", "true", exact_sha, False),
        ):
            with self.subTest(shards=shards, verified=verified, tested_sha=tested_sha):
                result = subprocess.run(["bash", "-c", script], capture_output=True, env={
                    **os.environ, "SHARD_RESULT": shards, "VERIFIED": verified,
                    "GITHUB_SHA": exact_sha, "TESTED_SHA": tested_sha,
                })
                self.assertEqual(result.returncode == 0, accepted)

    def test_every_dispatch_runs_the_one_store_graph(self):
        # A serial `cluster_store_legacy` job used to take every dispatch that
        # was not a promotion or a main image. The suite outgrew its deadline,
        # so those runs could never pass.
        jobs = workflow_job_blocks(".forgejo/workflows/ci.yml")
        self.assertEqual([name for name in jobs if name.startswith("cluster_store")],
                         ["cluster_store_shards", "cluster_store"])
        header = jobs["cluster_store_shards"]
        condition = " ".join(header.split("    if: >-\n", 1)[1].split("    uses:", 1)[0].split())
        self.assertEqual(condition, "needs.scope.outputs.cluster_auth == 'true' && inputs.predecessor_run == ''")
        for path in sorted((ROOT / ".forgejo/workflows").glob("*.yml")):
            with self.subTest(path=path.name):
                # Nothing runs the whole inventory serially, or switches graphs.
                self.assertNotIn("make cluster-store-check", path.read_text())
                self.assertNotIn("CI_EXECUTION_MODE", path.read_text())
                self.assertNotIn("inputs.execution-mode", path.read_text())

    def test_store_shards_are_dynamic_disjoint_and_stand_behind_one_verdict(self):
        shards = read(".forgejo/workflows/store-shards.yml")
        jobs = workflow_job_blocks(".forgejo/workflows/ci.yml")
        shard_jobs = workflow_job_blocks(".forgejo/workflows/store-shards.yml")
        required = jobs["cluster_store_shards"]
        shard = shard_jobs["shard"]
        aggregate = shard_jobs["aggregate"]
        verdict = jobs["cluster_store"]

        self.assertIn("uses: ./.forgejo/workflows/store-shards.yml", required)
        self.assertIn("CI_REGISTRY_PULL_TOKEN: ${{ secrets.CI_REGISTRY_PULL_TOKEN }}", required)
        # A failed job fails the run; only the steps that must still retain
        # their evidence may continue, and a later step propagates their result.
        for name, block in shard_jobs.items():
            self.assertNotRegex(block, r"(?m)^    continue-on-error:", name)

        # A dispatch by hand runs the same jobs. `github.event.inputs` is
        # dispatch-only and would be empty on every `workflow_call`.
        self.assertIn("  workflow_dispatch:\n\njobs:\n", shards)
        self.assertNotIn(
            "github.event.inputs", shards.split("\njobs:\n", 1)[1]
        )
        # The binary is built once on the Store build carriers; the shards run
        # in one-job CI Fleet VMs, all selecting the same label
        # (a per-shard runner class is what once produced `ci-store-shard-1`, a
        # label no runner carried).
        build_job = workflow_job_blocks(".forgejo/workflows/store-shards.yml")["build"]
        self.assertEqual([("ci-nonvoter-store",)], self_hosted_label_sets(build_job))
        self.assertIn("    runs-on: [ci-fleet-plurx-store-v1]\n", shard)
        self.assertIn("    needs: build\n", shard)
        self.assertIn("fail-fast: false", shard)
        # The count lives in one place and both invocations read it. The matrix
        # is the only unavoidable second mention — a matrix cannot be built
        # from `env` — so prove the two agree rather than pinning a literal
        # that every fleet change has to chase. A disagreement that somehow got
        # past this still fails closed, because `validation/store_shard.py`
        # rejects a receipt set whose size or index set does not match the
        # count the receipts declare.
        shard_count = store_shard_count()
        self.assertGreaterEqual(
            shard_count,
            2,
            "validation/store_shard.py rejects a shard count below two",
        )
        self.assertEqual(
            list(range(shard_count)),
            [
                int(index)
                for index in re.search(
                    r"(?m)^        shard_index: \[(.+)\]$", shard
                )
                .group(1)
                .split(",")
            ],
        )
        self.assertEqual(
            shard.count('--shard-count "$SHARD_COUNT"'),
            2,
            "both store_shard invocations must read the one declared count",
        )
        # No step may carry a literal count beside the one `env` declaration.
        self.assertNotRegex(shard, r"--shard-count \d")

        build = workflow_step_blocks(build_job)["Build the exact Store test binary"]
        self.assertIn(
            "uses: https://github.com/docker/build-push-action@"
            "10e90e3645eae34f1e60eeb005ba3a3d33f178e8",
            build,
        )
        self.assertIn("file: docker/Dockerfile.store-shard", build)
        self.assertIn("target: store-contract-binary", build)
        self.assertIn("platforms: linux/amd64", build)
        self.assertIn("outputs: type=local,dest=store-contract-export", build)
        self.assertIn("type=gha,scope=cluster-store-build", build)
        self.assertIn("type=gha,mode=max,scope=cluster-store-build", build)
        share = workflow_step_blocks(build_job)["Share the Store test binary with the shards"]
        self.assertIn("name: store-contract-binary", share)
        self.assertRegex(share, r"(?m)^          retention-days: 2$")
        # The aggregate collects `cluster-store-shard-*`; the binary must not match.
        self.assertFalse("store-contract-binary".startswith("cluster-store-shard-"))
        fetch = workflow_step_blocks(shard)["Fetch the shared Store test binary"]
        self.assertEqual(workflow_step_scalar(fetch, "continue-on-error"), "true")
        self.assertIn("name: store-contract-binary", fetch)
        shard_steps = workflow_step_blocks(shard)
        run = shard_steps["Run the assigned Store tests once"]
        self.assertEqual(workflow_step_scalar(run, "continue-on-error"), "true")
        self.assertIn("python3 -m validation.store_shard run", run)
        self.assertIn('--shard-count "$SHARD_COUNT"', run)
        self.assertIn("--shard-index ${{ matrix.shard_index }}", run)
        self.assertNotIn("cargo test", run)
        failure = shard_steps["Record a Store binary build failure"]
        self.assertIn(
            "if: always() && steps.build_store_binary.outcome != 'success'",
            failure,
        )
        self.assertIn("python3 -m validation.store_shard record-failure", failure)
        upload = shard_steps["Retain the Store shard log and receipt"]
        self.assertEqual(workflow_step_scalar(upload, "if"), "always()")
        propagate = shard_steps["Propagate the Store shard result"]
        self.assertIn("steps.build_store_binary.outcome != 'success'", propagate)
        self.assertIn("steps.store_shard.outcome != 'success'", propagate)

        self.assertIn("needs: [shard, lineage]", aggregate)
        self.assertIn("python3 -m validation.store_shard validate", aggregate)
        self.assertIn("mkdir -p target/validation", aggregate)
        self.assertIn("pattern: cluster-store-shard-*", aggregate)
        self.assertIn("merge-multiple: true", aggregate)
        self.assertIn("cluster-store-shard-aggregate.json", aggregate)
        self.assertIn("needs.shard.result != 'success'", aggregate)
        self.assertIn("steps.validate_store_shards.outcome != 'success'", aggregate)

        self.assertIn("name: replicated Store contracts", verdict)
        self.assertNotIn("make cluster-store-check", verdict)
        self.assertIn("needs.cluster_store_shards.result", verdict)
        pr_gate = jobs["pr_gate"]
        self.assertIn("      - cluster_store\n", pr_gate)
        self.assertNotIn("      - cluster_store_shards\n", pr_gate)

        dockerfile = read("docker/Dockerfile.store-shard")
        self.assertIn("FROM rust:1.97.1-bookworm", dockerfile)
        self.assertIn("WORKDIR /src", dockerfile)
        self.assertIn("id=plurx-cargo-registry,sharing=locked", dockerfile)
        self.assertIn(
            "id=plurx-target-store-contract-${TARGETARCH},sharing=locked",
            dockerfile,
        )
        self.assertIn("--test store_contract --no-run", dockerfile)
        self.assertIn(
            "find crates vendor -type f -exec touch {} + \\\n"
            "    && mkdir -p /src/target-store-contract/debug/deps",
            dockerfile,
        )
        self.assertIn('test "$#" -eq 1', dockerfile)
        self.assertIn("rustc -Vv > /rustc-vv.txt", dockerfile)
        self.assertIn("FROM scratch AS store-contract-binary", dockerfile)

    def test_amd_publisher_bounds_and_binds_all_four_actual_builds(self):
        publisher = workflow_job_blocks(".forgejo/workflows/publish-release.yml")["image"]
        header, steps = publisher.split("    steps:\n", 1)
        self.assertIn('runs_on: \'["ci-nonvoter-release-amd64"]\'', header)
        self.assertIn('runs_on: \'["self-hosted", "Linux", "ARM64", "lab", "release-arm64"]\'', header)
        self.assertTrue(steps.startswith("      - name: Verify effective nonvoter resource bounds\n"))
        guard = workflow_step_blocks(publisher)["Bound the AMD publisher builder before compilation"]
        self.assertEqual(workflow_step_scalar(guard, "if"), "matrix.arch == 'amd64'")
        self.assertNotIn("continue-on-error:", guard)
        self.assertIn("BUILDER: ${{ steps.release-builder.outputs.name }}", guard)
        self.assertIn("      - id: release-builder\n        uses: https://github.com/docker/setup-buildx-action@", publisher)
        self.assertIn("          name: plurx-publish-${{ github.run_id }}-${{ github.run_attempt }}-${{ matrix.arch }}\n", publisher)
        self.assertLess(publisher.index("- id: release-builder"), publisher.index(guard))
        builds = [step for step in workflow_step_blocks(publisher).values()
                  if "uses: https://github.com/docker/build-push-action@" in step]
        self.assertEqual(len(builds), 4)
        for build in builds:
            self.assertLess(publisher.index(guard), publisher.index(build))
            self.assertEqual(re.findall(r"(?m)^          builder: ([^\n]+)$", build),
                             ["${{ steps.release-builder.outputs.name }}"])
        package = workflow_job_blocks(".forgejo/workflows/ci.yml")["package_smoke"]
        package_guard = workflow_step_blocks(package)["Bound the AMD package builder before compilation"]
        self.assertEqual(re.split(r"(?m)^      - ", guard.split("        run: |\n", 1)[1], maxsplit=1)[0],
                         package_guard.split("        run: |\n", 1)[1])

    def test_amd_media_runtime_bounds_and_binds_both_actual_builds(self):
        publisher = workflow_job_blocks(".forgejo/workflows/media-runtime.yml")["platform"]
        header, steps = publisher.split("    steps:\n", 1)
        self.assertIn('runs_on: \'["ci-nonvoter-release-amd64"]\'', header)
        self.assertIn('runs_on: \'["self-hosted", "Linux", "ARM64", "lab", "release-arm64"]\'', header)
        self.assertTrue(steps.startswith("      - name: Verify effective nonvoter resource bounds\n"))
        guard = workflow_step_blocks(publisher)["Bound the AMD media builder before compilation"]
        self.assertEqual(workflow_step_scalar(guard, "if"), "matrix.arch == 'amd64'")
        self.assertNotIn("continue-on-error:", guard)
        self.assertIn("BUILDER: ${{ steps.media-builder.outputs.name }}", guard)
        self.assertIn("      - id: media-builder\n        uses: https://github.com/docker/setup-buildx-action@", publisher)
        self.assertIn("          name: plurx-media-${{ github.run_id }}-${{ github.run_attempt }}-${{ matrix.arch }}\n", publisher)
        self.assertLess(publisher.index("- id: media-builder"), publisher.index(guard))
        builds = [step for step in workflow_step_blocks(publisher).values()
                  if "uses: https://github.com/docker/build-push-action@" in step]
        # The audited package export, the runtime, the DV build dependencies and
        # the application helper qualification all compile on the bounded builder.
        self.assertEqual(len(builds), 4)
        for build in builds:
            self.assertLess(publisher.index(guard), publisher.index(build))
            self.assertEqual(re.findall(r"(?m)^          builder: ([^\n]+)$", build),
                             ["${{ steps.media-builder.outputs.name }}"])
        package = workflow_job_blocks(".forgejo/workflows/ci.yml")["package_smoke"]
        package_guard = workflow_step_blocks(package)["Bound the AMD package builder before compilation"]
        self.assertEqual(re.split(r"(?m)^      - ", guard.split("        run: |\n", 1)[1], maxsplit=1)[0],
                         package_guard.split("        run: |\n", 1)[1])

    def test_manual_main_publisher_binds_its_actual_docker_build(self):
        publisher = workflow_job_blocks(".forgejo/workflows/ci.yml")["publish_main"]
        self.assertIn("    runs-on: [ci-nonvoter-release-amd64]", publisher)
        self.assertTrue(publisher.split("    steps:\n", 1)[1].startswith(
            "      - name: Verify effective nonvoter resource bounds\n"))
        guard = workflow_step_blocks(publisher)["Bound the main publisher builder before compilation"]
        self.assertNotIn("        if:", guard)
        self.assertNotIn("continue-on-error:", guard)
        self.assertIn("BUILDER: ${{ steps.main-builder.outputs.name }}", guard)
        self.assertIn("      - id: main-builder\n        uses: https://github.com/docker/setup-buildx-action@", publisher)
        self.assertIn("          name: plurx-main-${{ github.run_id }}-${{ github.run_attempt }}\n", publisher)
        self.assertIn("          driver-opts: default-load=true\n", publisher)
        self.assertIn("          BUILDX_BUILDER: ${{ steps.main-builder.outputs.name }}\n", publisher)
        self.assertLess(publisher.index("- id: main-builder"), publisher.index(guard))
        self.assertLess(publisher.index(guard), publisher.index("run: scripts/registry-push"))
        self.assertIn("    docker build ", read("scripts/registry-push"))
        package = workflow_job_blocks(".forgejo/workflows/ci.yml")["package_smoke"]
        package_guard = workflow_step_blocks(package)["Bound the AMD package builder before compilation"]
        self.assertEqual(re.split(r"(?m)^      - ", guard.split("        run: |\n", 1)[1], maxsplit=1)[0],
                         package_guard.split("        run: |\n", 1)[1])

    def test_amd_package_bounds_its_active_builder_before_building(self):
        package = workflow_job_blocks(".forgejo/workflows/ci.yml")["package_smoke"]
        guard = workflow_step_blocks(package)["Bound the AMD package builder before compilation"]
        self.assertLess(package.index("uses: ./.github/actions/buildx-cache"), package.index(guard))
        self.assertLess(package.index(guard), package.index("uses: https://github.com/docker/build-push-action@"))
        self.assertEqual(workflow_step_scalar(guard, "if"), "matrix.arch == 'amd64'")
        self.assertNotIn("continue-on-error:", guard)
        for required in (
            "BUILDER: ${{ steps.buildx-cache.outputs.builder-name }}",
            "set -euo pipefail",
            '[[ "$BUILDER" =~ ^plurx-[a-z0-9_.-]+$ ]]',
            'docker buildx inspect "$BUILDER"',
            'data = sys.stdin.buffer.read(65537)',
            'len(data) <= 65536 or sys.exit("Buildx inspection exceeds 64 KiB")',
            'names != 1 || drivers != 1 || !nodes || invalid',
            'if (value != expected) invalid = 1',
            'if (value != "docker-container") invalid = 1',
            'container="buildx_buildkit_${BUILDER}0"',
            'test "$(docker inspect --format \'{{.Name}}\' "$container")" = "/$container"',
            'docker update --memory 20g --memory-swap 20g --pids-limit 4096 --cpuset-cpus 0-3 --cpu-period 100000 --cpu-quota 400000 "$container"',
            "{{.HostConfig.Memory}} {{.HostConfig.MemorySwap}} {{.HostConfig.CpuQuota}} {{.HostConfig.CpuPeriod}} {{.HostConfig.CpusetCpus}} {{.HostConfig.PidsLimit}}",
            "= '21474836480 21474836480 400000 100000 0-3 4096'",
        ):
            self.assertIn(required, guard)
        self.assertNotIn("docker buildx inspect --format", guard)
        build_steps = [step for step in workflow_step_blocks(package).values()
                       if "uses: https://github.com/docker/build-push-action@" in step]
        self.assertEqual(len(build_steps), 2)
        for step in build_steps:
            self.assertEqual(re.findall(r"(?m)^          builder: ([^\n]+)$", step),
                             ["${{ steps.buildx-cache.outputs.builder-name }}"])

    def test_arm_package_serializes_cargo_in_binary_export(self):
        package = workflow_job_blocks(".forgejo/workflows/ci.yml")["package_smoke"]
        matrix = package.split("    steps:\n", 1)[0]
        amd64, arm64 = matrix.split("- arch: arm64", 1)
        self.assertIn('compile_build_arg: ""', amd64)
        self.assertIn("compile_build_arg: CARGO_BUILD_JOBS=1", arm64)
        build = workflow_step_blocks(package)["Compile and export the exact candidate binaries"]
        self.assertIn("target: release-binaries", build)
        self.assertIn("build-args: |\n            ${{ matrix.compile_build_arg }}", build)
        self.assertIn("ARG CARGO_BUILD_JOBS", read("Dockerfile"))

    def test_required_arm_package_is_native_and_names_no_job_level_group(self):
        workflow = read(".forgejo/workflows/ci.yml")
        jobs = workflow_job_blocks(".forgejo/workflows/ci.yml")
        package = jobs["package_smoke"]
        apple = jobs["apple"]
        pr_gate = jobs["pr_gate"]
        matrix = package.split("    steps:\n", 1)[0].split("include:\n", 1)[1]
        amd64 = matrix.split("- arch: amd64", 1)[1].split("- arch: arm64", 1)[0]
        arm64 = matrix.split("- arch: arm64", 1)[1]

        self.assertIn(
            "runs-on: ${{ fromJSON(matrix.runs_on) }}",
            package,
        )
        self.assertIn(
            "runs_on: "
            "'[\"self-hosted\",\"Linux\",\"ARM64\",\"lab\",\"ci-arm64\"]'",
            package,
        )
        self.assertIn("target: x86_64-unknown-linux-gnu", amd64)
        self.assertIn("kernel_machine: x86_64", amd64)
        self.assertIn("docker_machine: x86_64", amd64)
        self.assertIn(
            "runs_on: "
            "'[\"ci-nonvoter-heavy-amd64\"]'",
            amd64,
        )
        self.assertIn("target: aarch64-unknown-linux-gnu", arm64)
        self.assertIn("kernel_machine: aarch64", arm64)
        self.assertIn("docker_machine: aarch64", arm64)
        self.assertIn(
            "runs_on: "
            "'[\"self-hosted\",\"Linux\",\"ARM64\",\"lab\",\"ci-arm64\"]'",
            arm64,
        )
        self.assertNotIn("docker/setup-qemu-action", package)
        proof = workflow_step_blocks(package)[
            "Prove the package runner and Docker engine are native"
        ]
        self.assertIn('test "$(uname -s)/$(uname -m)"', proof)
        self.assertIn("Linux/$KERNEL_ARCH", proof)
        self.assertIn("docker info --format '{{.OSType}}/{{.Architecture}}'", proof)
        self.assertIn("DOCKER_ARCH: ${{ matrix.docker_machine }}", package)
        self.assertIn("docker_machine: aarch64", package)
        self.assertIn("linux/$DOCKER_ARCH", proof)
        self.assertNotIn("persistent-eligible", package)
        self.assertIn(
            'run: scripts/ci-buildkit-prune "$BUILDER_NAME" 50', package
        )
        self.assertIn("package_smoke", workflow_job_needs(pr_gate))
        self.assertNotIn("native_arm_shadow", jobs)
        # Forgejo keeps a concurrency group per run, never per job. The
        # `plurx-apple-silicon-heavy` group these jobs named was accepted and
        # ordered nothing: in six runs of 2026-12-13/14 `apple` and the arm64
        # package row received their tasks in the same second. A guard that
        # does not hold is not restored; the non-standard `queue` key was
        # rejected by workflow schema validation and stays out too.
        for name in ("package_smoke", "apple", "android_device"):
            with self.subTest(job=name):
                self.assertNotRegex(jobs[name], r"(?m)^    concurrency:")
                self.assertNotIn("concurrency_group", jobs[name])
                self.assertNotIn("queue:", jobs[name])

    def test_ci_caches_are_keyed_to_what_they_cache(self):
        workflow = read(".forgejo/workflows/ci.yml")
        action = read(".github/actions/playwright/action.yml")
        jobs = workflow_job_blocks(".forgejo/workflows/ci.yml")

        # The Playwright pip pin and the browser-bundle cache key must move
        # together, or a version bump silently reuses the wrong browsers.
        action_pin = re.search(r'PLAYWRIGHT_VERSION: \$\{\{ inputs\.version \}\}', action)
        workflow_pin = re.search(
            r"uses: \./\.github/actions/playwright\n\s+with:\n\s+version: \"(\d+\.\d+\.\d+)\"",
            workflow,
        )
        cache_pin = re.search(r"playwright-\$\{\{ runner\.os \}\}-(\d+\.\d+\.\d+)", workflow)
        self.assertIsNotNone(action_pin)
        self.assertIsNotNone(workflow_pin)
        self.assertIsNotNone(cache_pin)
        self.assertEqual(workflow_pin.group(1), cache_pin.group(1))
        self.assertIn("PLURX_PLAYBACK_CHROME=$chromium", action)
        self.assertIn('test -x "$chromium"', action)
        self.assertNotIn("exit 0", action)

        # Both Android jobs reuse the Forgejo toolchain image keyed on the
        # Dockerfile hash, and the Makefile honors the pre-pull instead of
        # rebuilding the SDK image from scratch.
        self.assertEqual(
            workflow.count("sha256sum clients/android/Dockerfile"), 2
        )
        self.assertEqual(
            sum(
                jobs[name].count("secrets.LOCAL_REGISTRY_TOKEN")
                for name in ("android_jvm", "android_apks")
            ),
            3,
        )
        # The third login belongs only to an explicit source-gate continuation:
        # it pulls the already pinned toolchain image by digest and never runs
        # beside the ordinary reuse step above.
        continuation = jobs["android_jvm"].split(
            "- name: Authenticate the pinned Android toolchain image", 1
        )[1].split("\n      - ", 1)[0]
        self.assertIn("if: inputs.predecessor_run != ''", continuation)
        self.assertIn("secrets.LOCAL_REGISTRY_TOKEN", continuation)
        self.assertIn("noirr/android-build@$ANDROID_IMAGE_DIGEST", continuation)
        self.assertEqual(
            jobs["publish_main"].count("secrets.LOCAL_REGISTRY_TOKEN"), 1
        )
        self.assertIn(FLEET_REGISTRY_EXPR + "/noirr/android-build", workflow)
        self.assertEqual(workflow.count("PLURX_ANDROID_IMAGE_READY=1"), 4)
        makefile = read("Makefile")
        self.assertIn('if [ "$${PLURX_ANDROID_IMAGE_READY:-}" = "1" ]', makefile)

        # A restored AVD made the Compose focus suite fail after the same
        # emulator passed from a cold image. Keep the SDK outside the checkout
        # (so post-job hashFiles cannot traverse it) and build a disposable AVD
        # for every run instead of treating the snapshot as portable state.
        self.assertIn('echo "ANDROID_HOME=$RUNNER_TEMP/android-sdk"', workflow)
        self.assertIn('echo "ANDROID_SDK_ROOT=$RUNNER_TEMP/android-sdk"', workflow)
        self.assertNotIn("name: Cache the AVD snapshot", workflow)
        self.assertIn("force-avd-creation: true", workflow)
        self.assertIn("-no-snapshot-save", workflow)
        self.assertIn("api-level: 36", workflow)
        self.assertIn("target: android-tv", workflow)
        self.assertEqual(workflow.count("arch: arm64-v8a"), 2)
        self.assertIn("profile: tv_1080p", workflow)
        self.assertNotIn("clients/android/**/*.gradle*", workflow)
        self.assertEqual(workflow.count("clients/android/app/build.gradle.kts"), 2)
        android_device = workflow.split("  android_device:", 1)[1].split(
            "\n  package_smoke:", 1
        )[0]
        self.assertEqual(
            android_device.count(
                "uses: ./.github/actions/android-emulator-ready"
            ),
            2,
        )
        apk_build = jobs["android_apks"]
        self.assertIn("run: make android-instrumentation-build", apk_build)
        self.assertIn("name: android-tv-instrumentation-apks", apk_build)
        upload = workflow_step_blocks(apk_build)["Upload app and test APKs"]
        self.assertRegex(upload, r"(?m)^          retention-days: 2$")
        self.assertIn("name: android-tv-instrumentation-apks", android_device)
        self.assertIn('ANDROID_ADB_SERVER_PORT: "5138"', android_device)
        self.assertEqual(android_device.count("emulator-port: 5584"), 2)
        self.assertIn('node-version: "24.22.1"', android_device)
        self.assertIn("npm ci --prefix .github/actions/android-emulator-ready --ignore-scripts --omit=dev", android_device)
        provenance = read(".github/actions/android-emulator-ready/upstream.json")
        self.assertIn("4c44018e59b437e86cdfc41da381398f93ed8808", provenance)
        android_steps = workflow_step_blocks(android_device)
        first_attempt = android_steps[
            "Run the Compose and TV focus suite on a disposable emulator"
        ]
        freeze_attempt = android_steps[
            "Freeze whether the first instrumentation script started"
        ]
        retry_attempt = android_steps["Retry a pre-test emulator boot failure once"]
        propagate_failure = android_steps[
            "Propagate an instrumented-test failure without retrying it"
        ]

        self.assertEqual(
            workflow_step_scalar(first_attempt, "id"), "android_instrumentation"
        )
        self.assertEqual(
            workflow_step_scalar(first_attempt, "continue-on-error"), "true"
        )
        first_script_marker = "          script: |\n"
        self.assertEqual(first_attempt.count(first_script_marker), 1)
        self.assertEqual(
            first_attempt.split(first_script_marker, 1)[1],
            "            mkdir -p target/validation\n"
            "            touch target/validation/android-instrumentation-started\n"
            "            test \"$(adb -s \"emulator-${EMULATOR_PORT}\" shell getprop "
            "ro.product.cpu.abi | tr -d '\\r')\" = arm64-v8a\n"
            '            PLURX_ANDROID_SERIAL="emulator-${EMULATOR_PORT}" '
            "make android-instrumentation-run\n",
        )
        self.assertEqual(
            workflow_step_scalar(freeze_attempt, "id"),
            "android_instrumentation_first_attempt",
        )
        self.assertEqual(workflow_step_scalar(freeze_attempt, "if"), "always()")
        freeze_script_marker = "        run: |\n"
        self.assertEqual(freeze_attempt.count(freeze_script_marker), 1)
        self.assertEqual(
            freeze_attempt.split(freeze_script_marker, 1)[1],
            "          if [[ -f "
            "target/validation/android-instrumentation-started ]]; then\n"
            '            echo "started=true" >> "$GITHUB_OUTPUT"\n'
            "          else\n"
            '            echo "started=false" >> "$GITHUB_OUTPUT"\n'
            "          fi\n",
        )
        self.assertEqual(
            workflow_step_scalar(retry_attempt, "if"),
            "steps.android_instrumentation.outcome == 'failure' && "
            "steps.android_instrumentation_first_attempt.outputs.started == 'false'",
        )
        self.assertNotIn("continue-on-error:", retry_attempt)
        retry_script_marker = "          script: |\n"
        self.assertEqual(retry_attempt.count(retry_script_marker), 1)
        self.assertEqual(
            retry_attempt.split(retry_script_marker, 1)[1],
            "            mkdir -p target/validation\n"
            "            touch target/validation/android-instrumentation-started\n"
            "            test \"$(adb -s \"emulator-${EMULATOR_PORT}\" shell getprop "
            "ro.product.cpu.abi | tr -d '\\r')\" = arm64-v8a\n"
            '            PLURX_ANDROID_SERIAL="emulator-${EMULATOR_PORT}" '
            "make android-instrumentation-run\n",
        )
        self.assertEqual(
            workflow_step_scalar(propagate_failure, "if"),
            "steps.android_instrumentation.outcome == 'failure' && "
            "steps.android_instrumentation_first_attempt.outputs.started == 'true'",
        )
        self.assertEqual(workflow_step_scalar(propagate_failure, "run"), "exit 1")
        self.assertNotIn(
            "hashFiles('target/validation/android-instrumentation-started')",
            android_device,
        )
        self.assertLess(
            android_device.index("id: android_instrumentation_first_attempt"),
            android_device.index("Retry a pre-test emulator boot failure once"),
        )
        self.assertIn("uninstall tv.plurx.app.test", makefile)
        self.assertIn("uninstall tv.plurx.app", makefile)
        self.assertIn("target/validation/android-instrumentation.txt", makefile)
        self.assertIn("Android instrumentation did not report a passing suite", makefile)

        # Topology keeps its own cache, failure log, and exact-tree receipt.
        jobs = workflow_job_blocks(".forgejo/workflows/ci.yml")
        topology = jobs["cluster_topology"]
        wal = workflow.split("  cluster_wal:", 1)[1].split(
            "\n  cluster_daemon:", 1
        )[0]
        daemon = workflow.split("  cluster_daemon:", 1)[1].split(
            "\n  web_layout:", 1
        )[0]
        self.assertIn("uses: ./.github/actions/cargo-cache", topology)
        self.assertIn("lane: cluster-topology", topology)
        self.assertNotIn("persistent-eligible", topology)
        self.assertIn("uses: ./.github/actions/cargo-cache-finalize", topology)
        self.assertIn(
            "Resolve pinned Rust executables for the long contract run", topology
        )
        self.assertIn("rustup which --toolchain 1.97.1 cargo", topology)
        self.assertIn("rustup which --toolchain 1.97.1 rustc", topology)
        self.assertNotIn("CARGO: rustup run 1.97.1 cargo", topology)
        self.assertIn("make cluster-harness-check", topology)
        self.assertNotIn("make cluster-store-check", topology)
        self.assertIn("make hiqlite-spike", topology)
        self.assertIn("cluster-topology-receipt.json", topology)
        self.assertIn("if: always()", topology)
        wal_run = workflow_step_blocks(wal)["Run exact Hiqlite and WAL recovery regressions"]
        self.assert_wal_run_uses_workspace_scratch(wal_run)
        self.assertIn('TMPDIR="$scratch" make cluster-daemon-check', daemon)
        self.assertIn("name: Verify the cluster fixture media tools", daemon)
        self.assertIn("command -v ffmpeg", daemon)
        self.assertNotIn("tests/workspaces/hiqlite-m0/target", workflow)
        self.assertIn("name: cluster-topology-semantic", topology)
        self.assertIn(
            "path: target/validation/cluster-topology-semantic.json", topology
        )
        self.assertIn("if-no-files-found: error", topology)

    def test_transport_recovery_campaign_is_a_persistent_affected_linux_gate(self):
        workflow = read(".forgejo/workflows/ci.yml")
        jobs = workflow_job_blocks(".forgejo/workflows/ci.yml")
        contracts = jobs["cluster_transport_recovery_contracts"]
        voter = jobs["cluster_transport_recovery_voter"]
        learner = jobs["cluster_transport_recovery_learner"]
        recovery = jobs["cluster_transport_recovery"]
        contract_commands = make_dry_run_commands(
            "cluster-transport-recovery-contracts"
        )
        contract_run = workflow_step_blocks(contracts)["Run recovery schemas, validators, and focused regressions"]
        self.assertEqual(workflow_step_literal(contract_run, "run"), [
            "set -euo pipefail", "mkdir -p target/validation", "{",
            '  test "$(uname -s)" = Linux',
            "  make cluster-transport-recovery-contracts",
            "} 2>&1 | tee target/validation/cluster-transport-recovery-contracts.log",
        ])
        receipt = workflow_step_blocks(recovery)["Record the transport recovery lane result"]
        self.assertEqual(workflow_step_literal(receipt, "run"), [
            'set -euo pipefail',
            'python3 -m validation.ci_lane_receipt \\',
            '  --output target/validation/cluster-transport-recovery-receipt.json \\',
            '  --log target/validation/cluster-transport-recovery.log \\',
            '  --evidence target/validation/cluster-transport-recovery.json \\',
            '  --evidence-validator "$EVIDENCE_VALIDATOR" \\',
            '  --lane cluster-transport-recovery \\',
            '  --result "$LANE_RESULT" \\',
            '  --command "make cluster-transport-recovery-contracts" \\',
            '  --command "make cluster-transport-recovery-voter-check" \\',
            '  --command "make cluster-transport-recovery-learner-check" \\',
            '  --command "transport-recovery-assemble"',
        ])

        self.assertEqual(len(contract_commands), 7)
        self.assertEqual(contract_commands[0], 'test "$(uname -s)" = Linux')
        self.assertIn("PLURX_EXPECT_TEST_COUNT=86", contract_commands[1])
        self.assertIn("PLURX_EXPECT_TEST_NAMES=", contract_commands[1])
        self.assertIn("scripts/require-test-count", contract_commands[1])
        self.assertIn("transport_recovery --lib", contract_commands[1])
        exact_regressions = (
            "writer_exit_after_readiness_fails_the_recovery_promptly",
            "two_early_acknowledgements_cannot_hide_a_long_recovery_gap",
            "writer_must_cover_the_end_of_recovery",
            "whole_recovery_duration_cannot_exceed_the_absolute_deadline",
            "worst_transfer_duration_covers_the_complete_source_series",
            "artifact_publication_replaces_stale_bytes_without_exposing_a_partial_result",
            "owned_async_task_growth_has_no_resource_slack",
            "owned_async_task_guard_tracks_abort_safe_lifetime",
            "recovery_series_preserves_failed_retry_and_resets_after_completion",
            "outbound_retry_counts_only_when_openraft_issues_the_next_chunk",
            "recovery_series_counts_every_replacement_client_connection_attempt",
            "production_snapshot_executor_worker_is_counted_until_joined",
        )
        for regression in exact_regressions[:7]:
            self.assertIn("transport_recovery::tests::" + regression, contract_commands[1])
            self.assertTrue(all(regression not in command for command in contract_commands[2:]))
        for offset, regression in enumerate(exact_regressions[7:], start=2):
            self.assertIn(regression, contract_commands[offset])
            self.assertIn("scripts/require-test-count", contract_commands[offset])
            self.assertIn("--lib -- --exact", contract_commands[offset])
            self.assertIn("vendor/hiqlite/Cargo.toml", contract_commands[offset])

        voter_commands = make_dry_run_commands(
            "cluster-transport-recovery-voter-check"
        )
        learner_commands = make_dry_run_commands(
            "cluster-transport-recovery-learner-check"
        )
        smoke_commands = make_dry_run_commands("cluster-transport-recovery-smoke")
        full_commands = make_dry_run_commands("cluster-transport-recovery-check")
        self.assertIn("--role voter --cycles 20", voter_commands[1])
        self.assertIn("--role learner --cycles 20", learner_commands[1])
        self.assertIn("voter_status=0; learner_status=0", smoke_commands[1])
        self.assertIn("--cycles \"3\"", smoke_commands[1])
        self.assertIn("|| voter_status=$?", smoke_commands[1])
        self.assertIn("|| learner_status=$?", smoke_commands[1])
        self.assertIn("--role voter --cycles 20", full_commands[-1])
        self.assertIn("--role learner --cycles 20", full_commands[-1])
        self.assertIn("transport-recovery-assemble", full_commands[-1])
        self.assertIn("target/validation/cluster-transport-recovery.json", full_commands[-1])

        self.assertIn("cargo build --locked", voter_commands[1])
        self.assertIn("PLURX_BUILD_SHA=", voter_commands[1])
        external_binary_commands = make_dry_run_commands(
            "cluster-transport-recovery-voter-check", "RECOVERY_BINARY=/bin/true"
        )
        self.assertIn('test -x "/bin/true"', external_binary_commands[1])
        self.assertNotIn("cargo build", external_binary_commands[1])
        self.assertIn('option_env!("PLURX_BUILD_SHA")', read("crates/plurx-cluster-check/src/topology.rs"))
        self.assertIn(
            "qualification runner omitted its embedded PLURX_BUILD_SHA",
            read("crates/plurx-cluster-check/src/topology.rs"),
        )
        self.assertIn(
            'cargo:rerun-if-env-changed=PLURX_BUILD_SHA',
            read("crates/plurx-cluster-check/build.rs"),
        )

        for commands in (smoke_commands, full_commands):
            expanded = " ".join(commands)
            execution_ids = re.findall(
                r'--execution-id "(local-[^"]+)"', expanded
            )
            output_roots = re.findall(
                r'target/validation/transport-recovery/(local-[^/"]+)', expanded
            )
            self.assertGreaterEqual(len(execution_ids), 2)
            self.assertGreaterEqual(len(output_roots), 4)
            self.assertEqual(len(set((*execution_ids, *output_roots))), 1)

        for job in (contracts, voter, learner, recovery):
            self.assertIn("needs.scope.outputs.cluster_auth == 'true'", job)
            self.assertIn(
                "runs-on: [ci-nonvoter-store]", job
            )
            self.assertIn("rust-toolchain@4716b85f2fac3e324e64fa2810f6b5c3905760a5", job)
            self.assertNotIn("persistent-eligible", job)
            self.assertIn("uses: ./.github/actions/cargo-cache-finalize", job)
        self.assertEqual(
            workflow_job_needs(voter),
            ("scope", "structure", "cluster_transport_recovery_contracts"),
        )
        self.assertEqual(
            workflow_job_needs(learner),
            ("scope", "structure", "cluster_transport_recovery_contracts"),
        )
        self.assertNotIn("cluster_transport_recovery_learner", voter)
        self.assertNotIn("cluster_transport_recovery_voter", learner)
        recovery_needs = workflow_job_needs(recovery)
        self.assertIn("cluster_transport_recovery_contracts", recovery_needs)
        self.assertIn("cluster_transport_recovery_voter", recovery_needs)
        self.assertIn("cluster_transport_recovery_learner", recovery_needs)
        self.assertIn("if: always()", recovery)
        self.assertIn("CONTRACTS_RESULT", recovery)
        self.assertIn("VOTER_RESULT", recovery)
        self.assertIn("LEARNER_RESULT", recovery)
        self.assertIn("test \"$VOTER_RESULT\" = success", recovery)
        self.assertIn("test \"$LEARNER_RESULT\" = success", recovery)
        self.assertIn("name: cluster-transport-recovery-voter", recovery)
        self.assertIn("name: cluster-transport-recovery-learner", recovery)
        self.assertNotIn("run-id:", recovery)
        self.assertIn("ci-${GITHUB_RUN_ID}-${GITHUB_RUN_ATTEMPT}", recovery)
        self.assertIn("make cluster-transport-recovery-voter-check", voter)
        self.assertIn("make cluster-transport-recovery-learner-check", learner)
        self.assertIn("--profile transport-recovery", voter)
        self.assertIn("--profile transport-recovery", learner)
        self.assertIn("RECOVERY_CARGO_PROFILE=transport-recovery", voter)
        self.assertIn("RECOVERY_CARGO_PROFILE=transport-recovery", learner)
        self.assertIn("role_budget=$(( 13800 - elapsed ))", voter)
        self.assertIn("role_budget=$(( 13800 - elapsed ))", learner)
        self.assertIn("voter-diagnostics", voter)
        self.assertIn("learner-diagnostics", learner)
        self.assertIn("retention-days: 14", voter)
        self.assertIn("retention-days: 14", learner)
        self.assertIn("lane: cluster-transport-recovery", recovery)
        self.assertIn("cluster-transport-recovery-receipt.json", recovery)
        self.assertIn("target/validation/cluster-transport-recovery.json", recovery)
        self.assertIn(
            "--evidence target/validation/cluster-transport-recovery.json", recovery
        )
        self.assertIn(
            "EVIDENCE_VALIDATOR: ${{ steps.cargo-cache.outputs.target-dir }}/transport-recovery/plurx-cluster-check",
            recovery,
        )
        cargo = read("Cargo.toml")
        profile = cargo.split("[profile.transport-recovery]", 1)[1].split("[", 1)[0]
        self.assertRegex(profile, r'(?m)^inherits = "dev"$')
        self.assertRegex(profile, r"(?m)^opt-level = 2$")
        self.assertRegex(profile, r"(?m)^debug = 1$")
        self.assertRegex(profile, r"(?m)^debug-assertions = true$")
        self.assertRegex(profile, r"(?m)^overflow-checks = true$")
        build_script = read("crates/plurx-cluster-check/build.rs")
        self.assertIn('env::var("PROFILE")', build_script)
        self.assertIn('env::var("OPT_LEVEL")', build_script)
        self.assertIn('env::var("DEBUG")', build_script)
        self.assertIn('--evidence-validator "$EVIDENCE_VALIDATOR"', recovery)
        self.assertIn("if-no-files-found: error", recovery)
        self.assertIn("steps.transport_recovery.outcome != 'success'", recovery)
        receipt_contract = runpy.run_path(
            str(ROOT / "validation/ci_lane_receipt.py")
        )
        self.assertIn(
            "cluster-transport-recovery",
            receipt_contract["LANES"],
        )
        self.assertEqual(
            receipt_contract["FIRST_WORKFLOW_RUN_ATTEMPT"],
            "1",
        )

        for aggregate_name in ("publish_main", "pr_gate"):
            aggregate = jobs[aggregate_name]
            self.assertIn(
                "cluster_transport_recovery", workflow_job_needs(aggregate)
            )
            self.assertIn("CLUSTER_TRANSPORT_RECOVERY_RESULT", aggregate)
        self.assertIn(
            '"cluster_transport_recovery":"${{ needs.cluster_transport_recovery.result }}"',
            jobs["pr_gate"],
        )
        qualification_contract = runpy.run_path(
            str(ROOT / "validation/qualification.py")
        )
        self.assertEqual(
            qualification_contract["FIRST_WORKFLOW_RUN_ATTEMPT"],
            "1",
        )

        with (ROOT / "validation/points.toml").open("rb") as handle:
            catalog = tomllib.load(handle)
        checks = {entry["id"]: entry for entry in catalog["checks"]}
        campaign = checks["cluster-transport-recovery"]
        self.assertEqual(campaign["command"], "make cluster-transport-recovery-check")
        self.assertEqual(campaign["profiles"], ["full", "nightly"])
        self.assertEqual(campaign["platforms"], ["linux"])
        self.assertEqual(campaign["timeout_seconds"], 28800)
        points = {entry["id"]: entry for entry in catalog["points"]}
        for point in ("cluster.auth", "cluster.membership", "cluster.operations"):
            self.assertIn("cluster-transport-recovery", points[point]["checks"])

    def test_main_preflight_runtime_is_the_image_pinned_python_and_precedes_receipts(self):
        # The receipt runtime used to be downloaded into every preflight job
        # because host Pythons differed. The job now runs in the CI image, and
        # the image carries that same checksummed CPython as `python3`.
        preflight = workflow_job_blocks('.forgejo/workflows/main-fast-lane.yml')['preflight']
        self.assertIn('/noirr/plurx-ci@sha256:', preflight.split('    steps:\n', 1)[0])
        for gone in ('python-build-standalone', 'plurx-python312', 'PLURX_PYTHON_DIRECTORY',
                     'job-local Python receipt runtime', 'GITHUB_PATH'):
            self.assertNotIn(gone, preflight)
        ci_stage = read('Dockerfile').split('FROM runtime-assets AS ci', 1)[1].split(
            'FROM runtime-assets AS runtime', 1)[0]
        self.assertIn('curl -q --fail --location', ci_stage)
        self.assertIn("--proto '=https' --proto-redir '=https'", ci_stage)
        self.assertIn('https://github.com/astral-sh/python-build-standalone/releases/download/20261003/'
                      'cpython-3.12.15%2B20261003-${python_arch}-unknown-linux-gnu-install_only_stripped.tar.gz',
                      ci_stage)
        self.assertIn('amd64) python_arch=x86_64; '
                      'python_sha=731af898886c5f821890dc901eca3c651cca8e51fa7308c159d12a1194aeac91', ci_stage)
        self.assertIn('sha256sum --check --strict', ci_stage)
        self.assertIn('/opt/python/bin/python3 -m venv /opt/playwright-venv', ci_stage)
        self.assertIn('PATH=/usr/local/cargo/bin:/opt/playwright-venv/bin:${PATH}', ci_stage)
        self.assertIn('assert sys.version_info[:3] == (3, 12, 15)', ci_stage)
        self.assertLess(ci_stage.index('sha256sum --check --strict'), ci_stage.index('tar -xzf /tmp/python.tgz'))
        self.assertLess(preflight.index('Restore attributable main Python successes'),
                        preflight.index('Publish preflight attempt-start journal'))
        self.assertLess(preflight.index('Publish preflight attempt-start journal'),
                        preflight.index('Check validation catalog and static contracts'))

    def test_workflow_cancellation_preserves_qualification_and_python_receipts(self):
        workflow = read(".forgejo/workflows/ci.yml")
        effort_workflow = read(".forgejo/workflows/effort-ci.yml")

        for contract in (
            "github.event.pull_request.base.ref == 'main'",
            "startsWith(github.event.pull_request.head.ref, 'effort/')",
            "startsWith(github.event.pull_request.head.ref, 'integration/')",
            "endsWith(github.event.pull_request.head.ref, '-into-main')",
            "github.event.pull_request.head.ref != 'integration/-into-main'",
            "github.event_name == 'push' && github.ref == 'refs/heads/main'",
        ):
            self.assertIn(contract, workflow)
        self.assertIn("group: ci-${{ github.ref }}", workflow)
        self.assertNotIn("github.event.pull_request.number || github.ref", workflow)
        self.assertIn("cancel-in-progress: false", effort_workflow)
        self.assertNotIn("cancel-in-progress: true", effort_workflow)
        # A push supersedes the PR's in-flight fast-lane run: its gate would
        # refuse the moved head, and receipts adopt only finished runs'
        # journals (docs/ci/CI-THROUGHPUT.md).
        main_workflow = read(".forgejo/workflows/main-fast-lane.yml")
        self.assertIn("cancel-in-progress: true", main_workflow)
        self.assertNotIn("cancel-in-progress: false", main_workflow)
        main_preflight = workflow_job_blocks(".forgejo/workflows/main-fast-lane.yml")["preflight"]
        self.assertIn("validation.main_unit_receipts prepare", main_preflight)
        self.assertIn("validation.main_unit_receipts run --suite-dir tests/validation --suite-dir tests/operations", main_preflight)
        self.assertIn("if: always() && steps.receipts.outcome == 'success'", main_preflight)
        self.assertIn("name: ${{ steps.receipts.outputs.receipt_key }}-start-${{ github.run_id }}", main_preflight)
        self.assertIn("path: .main-python-unit-receipts/receipt.json", main_preflight)

        def cancels(
            event: str, *, ref: str = "", head: str = "", base: str = ""
        ) -> bool:
            promotion = base == "main" and (
                head.startswith("effort/")
                or (
                    head.startswith("integration/")
                    and head.endswith("-into-main")
                    and head != "integration/-into-main"
                )
            )
            return (event == "pull_request" and not promotion) or (
                event == "push" and ref == "refs/heads/main"
            )

        event_table = (
            ("effort task PR", "pull_request", "codex/task", "effort/project", "", True),
            ("ordinary main PR", "pull_request", "codex/task", "main", "", True),
            ("effort promotion", "pull_request", "effort/project", "main", "", False),
            ("integration promotion", "pull_request", "integration/project-into-main", "main", "", False),
            ("main push", "push", "", "", "refs/heads/main", True),
            ("release tag", "push", "", "", "refs/tags/v1.2.3", False),
        )
        for name, event, head, base, ref, expected in event_table:
            with self.subTest(name=name):
                self.assertEqual(
                    cancels(event, ref=ref, head=head, base=base), expected
                )

        pr_gate = workflow_job_blocks(".forgejo/workflows/ci.yml")["pr_gate"]
        resolve_refs = workflow_step_blocks(pr_gate)[
            "Resolve the current qualification refs"
        ]
        self.assertIn("refs/plurx/current-head", resolve_refs)
        self.assertIn("refs/plurx/current-base", resolve_refs)
        self.assertIn("PLURX_CURRENT_HEAD_SHA", resolve_refs)
        self.assertIn("PLURX_CURRENT_BASE_SHA", resolve_refs)

        # Hosted smoke keeps scoped GHA state; an eligible self-hosted smoke
        # uses the one named host builder and enforces its postcondition.
        package = workflow_job_blocks(".forgejo/workflows/ci.yml")["package_smoke"]
        self.assertIn("uses: ./.github/actions/buildx-cache", package)
        self.assertIn("type=gha,scope=package-compile-{0}", package)
        self.assertIn("type=gha,mode=max,scope=package-compile-{0}", package)
        self.assertIn("type=gha,scope=package-runtime-{0}", package)
        self.assertIn("type=gha,mode=min,scope=package-runtime-{0}", package)
        self.assertIn("PLURX_BUILD_SHA=${{ github.sha }}", package)
        self.assertIn("plurx-cluster-check", package)
        self.assertIn("build-identity", package)
        label_template = (
            "docker image inspect --format "
            "'{{ index .Config.Labels \"org.opencontainers.image.revision\" }}'"
        )
        self.assertEqual(workflow.count(label_template), 1)
        self.assertNotIn(r'index .Config.Labels \"', workflow)
        self.assertIn(
            'run: scripts/ci-buildkit-prune "$BUILDER_NAME" 50', package
        )

    def test_hiqlite_shutdown_budget_covers_its_deliberate_cluster_waits(self):
        management = read("vendor/hiqlite/src/client/mgmt.rs")
        signal_handler = read("vendor/hiqlite/src/client/shutdown_handle.rs")

        self.assertIn(
            "RAFT_SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(30)",
            management,
        )
        self.assertIn("tokio::time::timeout(\n                RAFT_SHUTDOWN_TIMEOUT", management)
        self.assertIn("use super::mgmt::RAFT_SHUTDOWN_TIMEOUT", signal_handler)
        self.assertIn("time::timeout(\n            RAFT_SHUTDOWN_TIMEOUT", signal_handler)

    def test_ci_artifacts_are_bounded_and_pr_builds_do_not_retain_binaries(self):
        workflow = read(".forgejo/workflows/ci.yml")

        # Every artifact has an explicit bound. Only the tiny qualification
        # receipt outlives the one-day diagnostic binaries.
        self.assertEqual(
            workflow.count(
                "uses: https://data.forgejo.org/forgejo/upload-artifact@"
                "16871d9e8cfcf27ff31822cac382bbb5450f1e1e"
            ),
            workflow.count("retention-days:"),
        )
        self.assertIn("retention-days: 14", workflow)

        # GitHub's v4 artifact clients reject every non-GitHub server. Forgejo
        # publishes patched v4 clients with that host check removed; all local
        # workflows must use those clients for both upload and download.
        for workflow_path in all_workflow_paths("*.yml"):
            workflow_text = workflow_path.read_text(encoding="utf-8")
            self.assertNotIn(
                "https://data.forgejo.org/actions/upload-artifact@v4",
                workflow_text,
                workflow_path.name,
            )
            self.assertNotIn(
                "https://data.forgejo.org/actions/download-artifact@v4",
                workflow_text,
                workflow_path.name,
            )

        # Ordinary PRs retain only the small identity/digest receipt. Pushes
        # and final qualifications retain exact binaries for one day.
        build = workflow_job_blocks(".forgejo/workflows/ci.yml")["package_smoke"]
        before_smoke = "Build the runtime from only the verified binaries"
        self.assertLess(
            build.index("Bind the binary set to this candidate tree"),
            build.index("Retain candidate binaries for push, tag, and qualification runs"),
        )
        self.assertLess(
            build.index("Retain candidate binaries for push, tag, and qualification runs"),
            build.index(before_smoke),
        )
        self.assertLess(
            build.index("Retain candidate binaries for non-qualification push and tag runs"),
            build.index(before_smoke),
        )
        self.assertLess(
            build.index("Back up the running image and restore it into a fresh container"),
            build.index("Retain the exact package receipt"),
        )
        self.assertIn(
            "name: Retain candidate binaries for push, tag, and qualification runs",
            build,
        )
        self.assertIn(
            "name: Retain candidate binaries for non-qualification push and tag runs",
            build,
        )
        self.assertIn("needs.scope.outputs.qualification == 'true'", build)
        self.assertIn("name: Retain the exact package receipt", build)
        self.assertIn("release-bin/*.sha256", build)
        blocking_upload = workflow_step_blocks(build)[
            "Retain candidate binaries for push, tag, and qualification runs"
        ]
        advisory_upload = workflow_step_blocks(build)[
            "Retain candidate binaries for non-qualification push and tag runs"
        ]
        self.assertNotIn("continue-on-error:", blocking_upload)
        self.assertEqual(
            workflow_step_scalar(advisory_upload, "continue-on-error"), "true"
        )
        self.assertIn("github.event_name == 'push'", advisory_upload)
        self.assertIn("name: package-smoke-binaries-${{ matrix.arch }}", build)
        self.assertIn("retention-days: 1", build)
        self.assertIn("retention-days: 14", build)

        gate = workflow.split("  pr_gate:", 1)[1]
        self.assertIn("python3 -m validation.qualification", gate)
        self.assertIn("qualification-receipt.json", gate)
        self.assertIn(
            "name: effort-qualification-${{ github.event.pull_request.number }}",
            gate,
        )

    def test_fleet_registry_variable_always_carries_its_fallback(self):
        # A bare `${{ vars.FLEET_REGISTRY }}` expands to "" when the variable
        # is missing, which turns `docker login`, `docker/login-action` and the
        # image tag into Docker Hub references. Every use must carry the
        # fallback, and the fallback must not be a real registry.
        seen = 0
        for path in sorted(path for directory in (".forgejo", ".github")
                           for path in (ROOT / directory).rglob("*.yml")):
            text = path.read_text(encoding="utf-8")
            bare = re.findall(r"vars\.FLEET_REGISTRY(?!\s*\|\|)", text)
            self.assertEqual(bare, [], f"{path.relative_to(ROOT)} uses FLEET_REGISTRY without a fallback")
            seen += text.count(FLEET_REGISTRY_EXPR)
        self.assertGreaterEqual(seen, 20)
        self.assertIn(".invalid", FLEET_REGISTRY_EXPR)

    def test_no_workflow_pipes_git_show_into_an_early_exiting_grep(self):
        # `git show <big file> | grep -q` under `set -o pipefail` fails when
        # grep exits at its first match and git show is killed by SIGPIPE:
        # the v0.7.0 publication reported a present changelog heading as
        # missing. Read the blob into a file, then grep the file.
        early_exit = re.compile(r"git show[^|\n]*\|\s*grep\s+-[A-Za-z]*q")
        for path in sorted(path for directory in (".forgejo", ".github")
                           for path in (ROOT / directory).rglob("*.yml")):
            text = path.read_text(encoding="utf-8")
            self.assertEqual(
                early_exit.findall(text), [],
                f"{path.relative_to(ROOT)} pipes git show into grep -q",
            )

    def test_local_reusable_workflow_calls_pass_the_secrets_they_use(self):
        # A job that calls a repository workflow gets no secrets unless it
        # passes them. release-tag.yml called publish-release.yml without
        # them, so v0.9.3's registry login ran with an empty token.
        job_start = re.compile(r"^  [A-Za-z0-9_-]+:\s*$", re.M)
        local_call = re.compile(r"^    uses:\s*\./(\S+\.ya?ml)\s*$", re.M)
        checked = 0
        for directory in (".forgejo", ".github"):
            for path in sorted((ROOT / directory / "workflows").glob("*.y*ml")):
                text = path.read_text(encoding="utf-8")
                jobs = text.split("\njobs:\n", 1)
                if len(jobs) != 2:
                    continue
                body = jobs[1]
                starts = [m.start() for m in job_start.finditer(body)] + [len(body)]
                for begin, end in zip(starts, starts[1:]):
                    block = body[begin:end]
                    call = local_call.search(block)
                    if not call:
                        continue
                    callee = (ROOT / call.group(1)).read_text(encoding="utf-8")
                    if "secrets." not in callee:
                        continue
                    checked += 1
                    self.assertRegex(
                        block, r"(?m)^    secrets:",
                        f"{path.relative_to(ROOT)} calls {call.group(1)}, which reads "
                        "secrets, without passing any",
                    )
        self.assertGreater(checked, 0)

    def test_release_publication_authenticates_every_remote_tag_read(self):
        # Every checkout drops its credentials and the repository is private,
        # so a bare `git ls-remote origin` gets a 401. The v0.11.0 recovery run
        # built and smoked both images, then failed in the alias job with
        # "could not read Username" before publishing anything.
        publisher = read(".forgejo/workflows/publish-release.yml")
        calls = re.findall(r"git(?: -c \S+=\"[^\"]*\")? \\?\s*ls-remote", publisher)
        self.assertGreater(len(calls), 0)
        for call in calls:
            self.assertIn('http.extraheader="AUTHORIZATION: basic $auth"', call)

    def test_release_verification_runs_each_architecture_natively(self):
        # The reuse job verified arm64 on an X64 runner under QEMU, where
        # plurxd's bound FFprobe fails with ENOSYS and the container smoke
        # never became ready, so v0.11.0's recovery could not attach aliases.
        publisher = read(".forgejo/workflows/publish-release.yml")
        for job in ("image", "reuse"):
            block = publisher.split(f"\n  {job}:\n", 1)[1].split("\n    steps:", 1)[0]
            self.assertIn("runs-on: ${{ fromJSON(matrix.runs_on) }}", block, job)
            rows = re.findall(r"- arch: (\w+)\n(?:\s+\w+: .*\n)*?\s+runs_on: '(\[[^']*\])'", block)
            runners = {arch: json.loads(labels) for arch, labels in rows}
            self.assertEqual(set(runners), {"amd64", "arm64"}, job)
            self.assertIn("ARM64", runners["arm64"], job)
            self.assertNotIn("X64", runners["arm64"], job)

    def test_release_registry_and_weekly_readiness_match_ci(self):
        ci = read(".forgejo/workflows/ci.yml")
        publisher = read(".forgejo/workflows/publish-release.yml")
        unraid = read("deploy/unraid-plurx.xml")
        readiness = read(".forgejo/workflows/release-readiness.yml")

        self.assertNotIn("publish-release.yml", ci)
        self.assertIn("uses: ./.forgejo/workflows/publish-release.yml", read(".forgejo/workflows/release-tag.yml"))
        self.assertIn("REGISTRY_IMAGE: " + FLEET_REGISTRY_EXPR + "/noirr/plurxd", publisher)
        self.assertEqual(publisher.count("secrets.LOCAL_REGISTRY_TOKEN"), 4)
        self.assertEqual(
            publisher.count("buildkitd-config-inline: |"),
            4,
        )
        self.assertIn(
            "<Repository>forge.lan:3000/noirr/plurxd:main</Repository>",
            unraid,
        )
        self.assertIn(
            "<Registry>http://forge.lan:3000/noirr/-/packages/container/plurxd/main</Registry>",
            unraid,
        )
        # Weekly, from a green scheduled run: the cadence Paul chose on
        # 2026-09-23 (docs/RELEASING.md "The weekly release tag"). The tag
        # job itself is pinned in tests/operations/test_release_cut.py.
        self.assertIn('  schedule:\n    - cron: "0 6 * * 1"\n', readiness)
        self.assertIn("workflow_dispatch:", readiness)
        self.assertIn('run: python3 -m validation.release_evidence --sha "$RELEASE_SHA"', readiness)
        self.assertIn("fetch-depth: 0", readiness)

    def test_effort_web_lints_source_without_provisioning_behavior_browser(self):
        web = workflow_job_blocks(".forgejo/workflows/effort-ci.yml")["web_static"]
        self.assertIn("run: make effort-web-static-check", web)
        self.assertNotIn("playwright", web.lower())
        self.assertNotIn("run: make web-check", web)

    def test_preflight_budgets_allow_full_history_and_contracts(self):
        for workflow in ("ci", "effort-ci", "main-fast-lane"):
            with self.subTest(workflow=workflow):
                preflight = workflow_job_blocks(
                    f".forgejo/workflows/{workflow}.yml"
                )["preflight"]
                budget = {"ci": 30, "effort-ci": 30, "main-fast-lane": 30}[workflow]
                self.assertIn(f"timeout-minutes: {budget}", preflight)
                for command in (
                    *(() if workflow == "main-fast-lane" else ("make history-check",)),
                    "make validation-lint",
                    "python3 -m validation.python_unit_receipts run"
                    if workflow == "effort-ci" else
                    "python3 -m validation.main_unit_receipts run"
                    if workflow == "main-fast-lane" else "make operations-check",
                ):
                    self.assertIn(command, preflight)

    def test_only_manual_main_dispatch_publishes_after_validation(self):
        workflow = read(".forgejo/workflows/ci.yml")
        jobs = workflow_job_blocks(".forgejo/workflows/ci.yml")
        publish = jobs["publish_main"]
        script = read("scripts/registry-push")

        self.assertIn("name: publish merged image (Forgejo registry)", publish)
        condition = publish.split("    if: >-\n", 1)[1].split("\n    runs-on:", 1)[0]
        self.assertEqual(
            " ".join(condition.split()),
            "always() && github.event_name == 'workflow_dispatch' && "
            "github.ref == 'refs/heads/main' && inputs.promotion_pr == '' && "
            "inputs.promotion_head_sha == '' && inputs.promotion_base_sha == '' && "
            "needs.scope.outputs.qualification != 'true'",
        )
        for field in ("promotion_pr", "promotion_head_sha", "promotion_base_sha"):
            self.assertIn(f"inputs.{field} == ''", condition)
        self.assertIn("needs.scope.outputs.qualification != 'true'", condition)
        triggers = workflow.split("on:\n", 1)[1].split("\njobs:", 1)[0]
        self.assertIn("workflow_dispatch:", triggers)
        self.assertNotIn("branches: [main]", triggers)
        self.assertNotIn("  schedule:", triggers)
        for dependency in (
            "check",
            "rust_coverage_report",
            "cluster_store",
            "cluster_topology",
            "cluster_wal",
            "cluster_daemon",
            "web_layout",
            "vod_web",
            "package_smoke",
        ):
            self.assertIn(f"      - {dependency}\n", publish)
        self.assertIn("Require the post-merge validation fan-out", publish)
        self.assertIn("COVERAGE_TEST_RESULT: ${{ needs.rust_coverage_report.result }}", publish)
        scope_steps = workflow_step_blocks(jobs["scope"])
        self.assertIn(
            'if [ "$MEASURE_COVERAGE" != true ] && { [ "$mode" = official-image ] ||',
            scope_steps["Select where this kind of run executes the Rust units"],
        )
        publish_steps = workflow_step_blocks(publish)
        self.assertIn("if: inputs.measure_coverage != true", publish_steps["Require every workspace Rust unit test"])
        self.assertIn("secrets.LOCAL_REGISTRY_TOKEN", publish)
        self.assertIn("run: scripts/registry-push", publish)
        self.assertIn("PLURX_BUILD_SHA: ${{ github.sha }}", publish)

        self.assertIn('IMMUTABLE_REF="$IMAGE:sha-$SHORT_SHA"', script)
        self.assertIn('FLEET_REF="$IMAGE:main"', script)
        self.assertNotIn('plurxd:latest', script)
        self.assertLess(
            script.index('verify_image "$IMMUTABLE_REF"'),
            script.index('docker push "$FLEET_REF"'),
        )
        self.assertIn('test "$fleet_digest" = "$immutable_digest"', script)
        self.assertIn("refusing to publish a checkout with tracked changes", script)
        self.assertIn("registry state is indeterminate; refusing to publish", script)

    def test_every_actions_job_has_an_explicit_timeout(self):
        for path in (
            ".forgejo/workflows/ci.yml",
            ".forgejo/workflows/effort-ci.yml",
            ".forgejo/workflows/lint.yml",
            ".forgejo/workflows/publish-release.yml",
            ".forgejo/workflows/release-readiness.yml",
            ".forgejo/workflows/rust-audit.yml",
        ):
            with self.subTest(path=path):
                jobs = workflow_job_blocks(path)
                self.assertTrue(jobs, f"{path} has no jobs")
                missing = [
                    name for name, block in jobs.items()
                    if "\n    timeout-minutes:" not in block
                    and "\n    uses:" not in block
                ]
                self.assertEqual([], missing, f"jobs without timeouts in {path}")

    def test_forgejo_workflows_do_not_declare_ignored_github_permissions(self):
        self.test_public_media_copy_scopes_github_permissions_to_its_manual_trusted_job()
        for path in all_workflow_paths():
            if path.relative_to(ROOT).as_posix() in GITHUB_ONLY_WORKFLOWS:
                continue  # GitHub honours permissions; the GitHub-only contract scopes them
            if path.relative_to(ROOT).as_posix() == ".github/workflows/media-runtime-public.yml":
                continue
            with self.subTest(path=path.relative_to(ROOT)):
                workflow = path.read_text(encoding="utf-8")
                self.assertNotRegex(workflow, r"(?m)^\s*permissions:\s*$")

    def test_public_media_copy_scopes_github_permissions_to_its_manual_trusted_job(self):
        path = ".github/workflows/media-runtime-public.yml"
        workflow = read(path)
        code = "\n".join(line for line in workflow.splitlines()
                         if not line.lstrip().startswith("#")) + "\n"
        triggers = re.search(r"(?m)^on:\n((?:(?:  .*)?\n)*)", code)
        self.assertIsNotNone(triggers)
        self.assertEqual(re.findall(r"(?m)^  ([a-z_]+):", triggers.group(1)), ["workflow_dispatch"])
        scopes = re.search(r"(?m)^permissions:\n((?:  .+\n)+)", code)
        self.assertIsNotNone(scopes)
        self.assertEqual(scopes.group(1), "  contents: read\n  packages: write\n")
        jobs = workflow_job_blocks(path)
        self.assertEqual(set(jobs), {"copy"})
        job = jobs["copy"]
        self.assertEqual(re.findall(r"(?m)^    if: (.+)$", job), ["github.server_url == 'https://github.com'"])
        self.assertEqual(self_hosted_label_sets(job), [("self-hosted", "Linux", "X64", "lab", "general")])
        self.assertNotRegex(job, r"(?m)^    permissions:")
        self.assertIn("copy --all --preserve-digests", job)
        self.assertIn('test "sha256:$actual" = "$digest"', job)
        self.assertRegex(job, r"quay\.io/skopeo/stable@sha256:[a-f0-9]{64}")
        for compiler in ("docker build", "build-push-action", "cargo ", "actions/checkout"):
            self.assertNotIn(compiler, job)

    def test_rust_audit_can_report_informational_advisories(self):
        workflow = read(".forgejo/workflows/rust-audit.yml")
        jobs = workflow_job_blocks(".forgejo/workflows/rust-audit.yml")

        for name in ("workspace", "fuzz"):
            with self.subTest(name=name):
                self.assertIn("if: github.event_name != 'schedule'", jobs[name])
        scheduled = jobs["scheduled"]
        self.assertIn("if: github.event_name == 'schedule'", scheduled)
        self.assertEqual(scheduled.count("uses: https://github.com/rustsec/audit-check@"), 1)
        self.assertIn("--additional-lock fuzz/Cargo.lock", scheduled)
        self.assertIn("working-directory: target/rust-audit", scheduled)
        self.assertEqual(workflow.count("token: ${{ secrets.FORGEJO_TOKEN }}"), 3)
        for name in ("workspace", "fuzz", "scheduled"):
            with self.subTest(best_effort_reporter=name):
                reporter = jobs[name].split("rustsec/audit-check@", 1)[1].split(
                    "\n      -", 1
                )[0]
                self.assertIn("continue-on-error: true", reporter)
        self.assertIn("run: cargo audit", jobs["workspace"])
        self.assertIn("run: cargo audit --file fuzz/Cargo.lock\n", jobs["fuzz"])
        # Inside `fuzz`, rustup would download that directory's nightly.
        self.assertNotRegex(
            jobs["fuzz"].split("- name: Audit the fuzz lockfile", 1)[1].split("\n      -", 1)[0],
            r"working-directory:",
        )
        self.assertIn(
            "run: cargo audit --file target/rust-audit/Cargo.lock", scheduled
        )
        # The CI image carries no cargo-audit. Each job puts the pinned,
        # checksummed release binary on PATH before the reporter, which would
        # otherwise compile the latest release from source.
        self.assertIn('\n  CARGO_AUDIT_VERSION: "0.23.0"\n', workflow)
        self.assertIn(
            "\n  CARGO_AUDIT_SHA256: "
            "b77993532b253fcbf550996d7716465ec3d734d4e74e7f87bfb65a19add0fb59\n",
            workflow,
        )
        for name in ("workspace", "fuzz", "scheduled"):
            with self.subTest(pinned_cargo_audit=name):
                self.assertIn("    runs-on: [ci-fleet-plurx-light-v1]\n", jobs[name])
                self.assertIn(
                    "      options: --memory 4g --cpus 3 --pids-limit 4096\n", jobs[name]
                )
                install = jobs[name].split("- name: Install the pinned cargo-audit", 1)
                self.assertEqual(2, len(install))
                self.assertNotIn("rustsec/audit-check@", install[0])
                body = install[1].split("\n      -", 1)[0]
                self.assertNotIn("continue-on-error", body)
                self.assertIn(
                    "https://github.com/rustsec/rustsec/releases/download/"
                    "cargo-audit/v$CARGO_AUDIT_VERSION/cargo-audit-x86_64-unknown-"
                    "linux-gnu-v$CARGO_AUDIT_VERSION.tgz",
                    body,
                )
                self.assertLess(
                    body.index('"$CARGO_AUDIT_SHA256" "$dir/cargo-audit.tgz" '
                               "| sha256sum --check --strict"),
                    body.index("tar -xzf"),
                )
                self.assertIn(
                    '"$dir/cargo-audit" audit --version '
                    '| grep -Fx "cargo-audit-audit $CARGO_AUDIT_VERSION"',
                    body,
                )
                self.assertIn('echo "$dir" >> "$GITHUB_PATH"', body)

    def test_ci_jobs_use_the_intended_runner_trust_boundary(self):
        def local(*labels):
            return f"    runs-on: [{', '.join(('self-hosted', *labels))}]"

        general = local("Linux", "X64", "lab", "general")
        # Container jobs that ran on `general` run in a one-job CI Fleet VM of
        # the light label class (FIRECRACKER_LABEL_CLASSES.md in noirr/ci-fleet);
        # host-mode jobs stay on `general` until the host class exists.
        light = "    runs-on: [ci-fleet-plurx-light-v1]"
        # Container-bounded heavy and compile jobs run in a one-job VM of the
        # heavy label class.
        heavy = "    runs-on: [ci-fleet-plurx-heavy-v1]"
        ffmpeg6 = local("Linux", "X64", "lab", "general", "ffmpeg-6")
        high_cpu_ffmpeg6 = local(
            "Linux", "X64", "lab", "general", "high-cpu", "ffmpeg-6"
        )
        android = local("Linux", "X64", "lab", "android-kvm")
        android_tv = local("macOS", "ARM64", "lab", "apple", "primary")
        apple = local("macOS", "ARM64", "lab", "apple", "xcode-27.2")
        ci_store = "    runs-on: [ci-nonvoter-store]"
        ci_topology = local("Linux", "X64", "lab", "ci-topology")
        release_high_cpu = (
            "    runs-on: [self-hosted, Linux, X64, lab, general, high-cpu]"
        )

        for path in (
            ".forgejo/workflows/ci.yml",
            ".forgejo/workflows/coverage.yml",
            ".forgejo/workflows/effort-ci.yml",
            ".forgejo/workflows/fix-evidence.yml",
            ".forgejo/workflows/lint.yml",
            ".forgejo/workflows/release-readiness.yml",
            ".forgejo/workflows/rust-audit.yml",
            ".forgejo/workflows/store-shards.yml",
            ".forgejo/workflows/validation-nightly.yml",
        ):
            for name, block in workflow_job_blocks(path).items():
                runs_on = re.search(r"(?m)^    runs-on: .+$", block)
                if runs_on is None:
                    self.assertIn("\n    uses:", block, f"{path}:{name} has no runner")
                    continue
                expected = light if "\n    container:" in block else general
                if (
                    path == ".forgejo/workflows/ci.yml" and name == "apple"
                ) or (
                    path == ".forgejo/workflows/effort-ci.yml"
                    and name == "apple_compile"
                ):
                    expected = apple
                elif path == ".forgejo/workflows/ci.yml" and name in {
                    "check", "cluster_daemon", "web_layout"
                }:
                    # Container-bounded heavy jobs run in a one-job CI Fleet VM
                    # of the heavy label class. The daemon suite's pinned image
                    # retains shipped FFmpeg 8.
                    expected = heavy
                elif path == ".forgejo/workflows/ci.yml" and name == "vod_web":
                    # Its Cargo cache demands 45 GB free, more than the
                    # class's 40 GiB guest disk.
                    expected = "    runs-on: [ci-nonvoter-heavy-amd64]"
                elif path == ".forgejo/workflows/ci.yml" and name == "rust_coverage":
                    expected = "    runs-on: [ci-nonvoter-heavy-amd64]"
                elif path == ".forgejo/workflows/ci.yml" and name == "package_smoke":
                    expected = "    runs-on: ${{ fromJSON(matrix.runs_on) }}"
                elif path == ".forgejo/workflows/ci.yml" and name == "publish_main":
                    expected = "    runs-on: [ci-nonvoter-release-amd64]"
                elif (
                    path == ".forgejo/workflows/store-shards.yml"
                    and name == "shard"
                ):
                    expected = "    runs-on: [ci-fleet-plurx-store-v1]"
                elif (
                    path == ".forgejo/workflows/store-shards.yml"
                    and name in {"build", "lineage"}
                ):
                    expected = ci_store
                elif path == ".forgejo/workflows/ci.yml" and name in {
                    "cluster_topology",
                    "cluster_transport_recovery_contracts",
                    "cluster_transport_recovery_voter",
                    "cluster_transport_recovery_learner",
                    "cluster_transport_recovery",
                }:
                    expected = ci_store
                elif path == ".forgejo/workflows/lint.yml" and name == "lint":
                    expected = heavy
                elif path == ".forgejo/workflows/ci.yml" and name == "cluster_wal":
                    expected = "    runs-on: [ci-nonvoter-heavy-amd64]"
                elif (
                    path in {
                        ".forgejo/workflows/ci.yml",
                        ".forgejo/workflows/effort-ci.yml",
                    }
                    and name == "rust_compile"
                ):
                    expected = heavy
                elif path == ".forgejo/workflows/ci.yml" and name in {
                    "android_jvm",
                    "android_apks",
                }:
                    expected = android
                elif path == ".forgejo/workflows/ci.yml" and name == "android_device":
                    expected = android_tv
                elif (
                    path == ".forgejo/workflows/effort-ci.yml"
                    and name == "android_compile"
                ):
                    expected = android
                elif (
                    path == ".forgejo/workflows/validation-nightly.yml"
                    and name in {"deep-validation", "mutation"}
                ):
                    expected = "    runs-on: [incus, ci-nonvoter-heavy-amd64]"
                elif (
                    path == ".forgejo/workflows/validation-nightly.yml"
                    and name == "ffmpeg8-pacing"
                ):
                    expected = general
                elif (
                    "uses: ./.github/actions/ffmpeg" in block
                    and "container: ubuntu:26.04" not in block
                ):
                    expected = ffmpeg6
                self.assertEqual(expected, runs_on.group(0), f"{path}:{name}")

        for path in all_workflow_paths("*.yml"):
            self.assertNotIn("CI_RUNNER_MODE", path.read_text(encoding="utf-8"))

        for path in (".forgejo/workflows/publish-release.yml", ".forgejo/workflows/media-runtime.yml"):
            for name, block in workflow_job_blocks(path).items():
                runs_on = re.search(r"(?m)^    runs-on: .+$", block)
                self.assertIsNotNone(runs_on, f"{path}:{name} has no runner")
                if name in {"image", "platform"}:
                    # Each architecture builds natively on its own runner:
                    # never arm64 under QEMU on an X64 host (v0.7.0, #1163).
                    self.assertEqual(
                        "    runs-on: ${{ fromJSON(matrix.runs_on) }}",
                        runs_on.group(0),
                        f"{path}:{name}",
                    )
                    self.assertEqual(
                        {
                            ("ci-nonvoter-release-amd64",),
                            ("self-hosted", "Linux", "ARM64", "lab", "release-arm64"),
                        },
                        set(self_hosted_label_sets(block)),
                        f"{path}:{name} must build each architecture on its own runner",
                    )
                    continue
                if path.endswith("publish-release.yml") and name == "reuse":
                    # Verifying an existing release starts plurxd per
                    # architecture, which cannot run under QEMU (v0.11.0).
                    self.assertEqual(
                        "    runs-on: ${{ fromJSON(matrix.runs_on) }}",
                        runs_on.group(0),
                        f"{path}:{name}",
                    )
                    self.assertEqual(
                        {
                            ("self-hosted", "Linux", "X64", "lab", "general", "high-cpu"),
                            ("self-hosted", "Linux", "ARM64", "lab", "release-arm64"),
                        },
                        set(self_hosted_label_sets(block)),
                        f"{path}:{name} must verify each architecture natively",
                    )
                    continue
                # Each uses the host's Docker daemon. Plain `general` also
                # selects container runners that have none: two media runtime
                # publications failed there on 2026-12-26.
                self.assertEqual(release_high_cpu, runs_on.group(0), f"{path}:{name}")

        audit_jobs = workflow_job_blocks(".forgejo/workflows/rust-audit.yml")
        # `base_image_drift` runs no Cargo (it only asks a registry for
        # digests), so it provisions no toolchain.
        self.assertEqual(
            {"workspace", "fuzz", "scheduled", "base_image_drift"}, set(audit_jobs)
        )
        for name in ("workspace", "fuzz", "scheduled"):
            self.assertIn(
                "uses: https://github.com/dtolnay/rust-toolchain@"
                "4716b85f2fac3e324e64fa2810f6b5c3905760a5",
                audit_jobs[name],
                f"rust-audit:{name} does not provision the pinned Cargo toolchain",
            )

    def test_linux_rust_compilers_use_the_pinned_image_on_the_shared_pool(self):
        for workflow in ("ci", "effort-ci", "main-fast-lane"):
            with self.subTest(workflow=workflow):
                job = workflow_job_blocks(f".forgejo/workflows/{workflow}.yml")["rust_compile"]
                self.assertEqual(runner_fleet_module.workflow_label_sets(job), [("ci-fleet-plurx-heavy-v1",)])
                self.assertNotIn("Install Rust gate prerequisites", workflow_step_blocks(job))
        image = read("docker/Dockerfile.rust-gate")
        self.assertIn("node-v22.23.4-linux-x64.tar.xz", image)
        self.assertIn("1805bcd35e6815559bd2eb97db438d3fdb0eb3a5e6a977b7c1badca76337e9ce", image)

    def test_native_arm_release_and_ci_have_separate_rostered_eligibility(self):
        # Recovering the release VM must not silently admit it to CI packaging.
        runners = rostered_runners()
        common = {"self-hosted", "Linux", "ARM64", "lab"}
        release = {name for name, labels in runners if common | {"release-arm64"} <= labels}
        ci = {name for name, labels in runners if common | {"ci-arm64"} <= labels}
        self.assertEqual(release, {"gha-maca-linux-arm-01"})
        self.assertEqual(ci, {"gha-maca-linux-arm-02"})
        self.assertFalse(release & ci, "CI fallback requires workload qualification")

    def test_native_arm_compiler_has_its_qualified_labels(self):
        runners = dict(rostered_runners())
        self.assertEqual(
            runners["gha-macb-linux-rust-01"],
            {"self-hosted", "Linux", "ARM64", "lab", "ubuntu-26.04", "high-cpu"},
        )

    def test_reserved_async_proof_label_has_one_existing_nonvoter_owner(self):
        # The branch consumer is absent from main; retain its provisioned route
        # without duplicating that branch's admission or qualification metadata.
        roster = runner_fleet()
        owners = [runner for runner in roster["runners"]
                  if "async-proof-owned" in runner["labels"]]
        self.assertEqual([runner["name"] for runner in owners], ["gha-lab5-general-03"])
        self.assertNotIn(owners[0]["host"], roster["voter_hosts"])
        self.assertTrue({"general", "high-cpu"} <= set(owners[0]["labels"]))

    def test_every_self_hosted_runs_on_is_satisfiable_by_a_rostered_runner(self):
        # A `runs-on` naming a label nothing carries is not an error GitHub
        # reports. The job queues, indefinitely, and is eventually cancelled
        # having never started — which is how the required Store lane spent
        # 2026-09-02 at 45 attempts, 15 started, 27 cancelled while queued, and
        # waits reaching 234 minutes, and how `store-shards.yml` came to pin a
        # shard to `ci-store-shard-1`, a label the fleet has never had. Nothing
        # in the repository knew what the fleet carries, so nothing could
        # object. `validation/runner-fleet.toml` is that knowledge and this is
        # the check that spends it, at preflight, in milliseconds.
        #
        # Discover the workflow files rather than listing them: a workflow
        # added after this test must not be exempt from it merely by being
        # newer than it.
        runners = rostered_runners()
        self.assertTrue(runners, "the runner roster is empty")
        labels_in_use = {label for _, carried in runners for label in carried}
        ephemeral = {}
        for profile in runner_fleet().get("ephemeral_jobs", []):
            key = (profile["workflow"], profile["job"])
            label = profile["label"]
            self.assertNotIn(key, ephemeral)
            self.assertRegex(label, r"^ci-fleet-[a-z0-9-]+$")
            self.assertNotIn(label, labels_in_use)
            labels_in_use.add(label)
            ephemeral[key] = profile
        # A label class's label is carried by no rostered runner either: ci-fleet
        # starts a one-job VM for any job of this repository's own branches that
        # asks for exactly that label, bounded by the class's hosts, lease limit
        # and ceiling (test_no_job_outgrows_its_label_class checks the ceiling).
        class_declarations = set()
        for row in runner_fleet_module.label_classes(runner_fleet()):
            self.assertNotIn(row["label"], labels_in_use)
            labels_in_use.add(row["label"])
            class_declarations.add(f"[{row['label']}]")
        # A scaler pool's labels are carried by no rostered runner: ci-fleet's AWS overflow
        # scaler launches a VM for each job that asks. Only the job the pool names may ask, and
        # that job must keep a rostered route for when the scaler is not to be used.
        scaler = {}
        for pool in runner_fleet_module.scaler_pools(runner_fleet()):
            labels = tuple(pool["labels"])
            self.assertNotIn(labels, scaler)
            self.assertFalse([runner for runner, carried in runners if set(labels) & carried])
            scaler[labels] = (pool["workflow"], pool["job"])
        self.assertEqual(set(scaler), set(runner_fleet_module.SCALER_LABEL_SETS))
        seen_scaler = set()

        workflow_paths = sorted(
            path.relative_to(ROOT).as_posix()
            for pattern in ("*.yml", "*.yaml")
            for path in all_workflow_paths(pattern)
        )
        self.assertIn(".forgejo/workflows/store-shards.yml", workflow_paths)

        selections = 0
        seen_ephemeral = set()
        seen_classes = set()
        for path in workflow_paths:
            workflow = read(path)
            ephemeral_declarations = []
            parsed: list[tuple[str, ...]] = []
            for name, block in workflow_job_blocks(path).items():
                profile = ephemeral.get((path, name))
                if profile:
                    seen_ephemeral.add((path, name))
                    main_only = "github.repository == 'noirr/plurx' && github.ref == 'refs/heads/main'"
                    declaration = f"[{profile['label']}]"
                    self.assertEqual(re.findall(r"(?m)^ +runs-on: (.+)$", block),
                                     [declaration])
                    ephemeral_declarations.append(declaration)
                    # A reusable workflow trusted as this repository's own branches runs
                    # for pull requests through its callers; it needs no switch or pin.
                    pull_request_job = (profile.get("trust") == "same_repository"
                                        and re.search(r"(?m)^  workflow_call:", workflow) is not None)
                    if pull_request_job:
                        self.assertFalse({"commit_variable", "switch_variable"} & set(profile))
                        # Its runs come from pull requests and their callers, never from
                        # a target-branch trigger that would run a fork's code as ours.
                        callers = [other for other in all_workflow_paths()
                                   if re.search(r"(?m)^ +uses: \./" + re.escape(path) + r"\s*$", other.read_text())]
                        self.assertTrue(callers, f"{path} has no caller")
                        for text in [workflow, *(other.read_text() for other in callers)]:
                            self.assertNotRegex(text, r"(?m)^  pull_request_target:")
                    elif profile.get("trust") == "same_repository":
                        # Trusted as this repository's own branches are: a dispatch on
                        # main that takes inputs, with no content pin or switch.
                        self.assertFalse({"commit_variable", "switch_variable"} & set(profile))
                        self.assertRegex(workflow, r"(?m)^on:\n  workflow_dispatch:\n    inputs:\n")
                        self.assertNotRegex(workflow, r"(?m)^  (push|pull_request|pull_request_target|schedule|workflow_call):")
                        self.assertEqual(re.findall(r"(?m)^    if: (.+)$", block), [f"${{{{ {main_only} }}}}"])
                    elif profile.get("trust") == "content":
                        # An unconditional production route still needs
                        # CI Fleet's reviewed content policy and the main ref.
                        self.assertFalse({"commit_variable", "switch_variable"} & set(profile))
                        self.assertRegex(workflow, r"(?m)^on:\n  workflow_dispatch:\n\njobs:\n")
                        self.assertNotRegex(workflow, r"(?m)^  (push|pull_request|pull_request_target|schedule|workflow_call):")
                        self.assertEqual(re.findall(r"(?m)^    if: (.+)$", block), [f"${{{{ {main_only} }}}}"])
                    else:
                        self.assertNotIn("trust", profile)
                        self.assertRegex(workflow, r"(?m)^on:\n  workflow_dispatch:\n\njobs:\n")
                        # A job is either pinned to one commit or routed by an
                        # explicit switch while CI Fleet checks its reviewed content.
                        self.assertEqual(len({"commit_variable", "switch_variable"} & set(profile)), 1)
                        route = (f"github.sha == vars.{profile['commit_variable']}" if "commit_variable" in profile
                                 else f"vars.{profile['switch_variable']} == '{profile['switch_value']}'")
                        expected = f"{main_only} && {route}"
                        self.assertEqual(re.findall(r"(?m)^    if: (.+)$", block), [f"${{{{ {expected} }}}}"])
                routes = self_hosted_label_sets(block)
                for labels in routes:
                    parsed.append(labels)
                    selections += 1
                    if labels in scaler:
                        # Not a subtest: a borrowed scaler label must stop the whole check.
                        self.assertEqual(scaler[labels], (path, name),
                                         f"{path}:{name} selects {list(labels)}, which only a "
                                         "scaler-launched VM carries and another job owns")
                        self.assertTrue([other for other in routes if other not in scaler],
                                        f"{path}:{name} has no rostered route beside the scaler's")
                        seen_scaler.add(labels)
                        continue
                    with self.subTest(path=path, job=name, labels=labels):
                        self.assertTrue(
                            [
                                runner
                                for runner, carried in runners
                                if set(labels) <= carried
                            ],
                            f"{path}:{name} selects {list(labels)}, which no "
                            "runner in validation/runner-fleet.toml carries. "
                            "Give a runner the label before a workflow asks "
                            "for it.",
                        )
            # The per-job parse above has to see every self-hosted selection in
            # the file. A `runs-on` spelling it cannot read would otherwise be
            # quietly exempt, which is the same "nothing was looking" failure
            # wearing a different hat, so compare against the whole file.
            self.assertEqual(
                sorted(parsed),
                sorted(self_hosted_label_sets(workflow)),
                f"{path} selects a self-hosted runner in a shape this test "
                "cannot parse; teach self_hosted_label_sets to read it",
            )
            if path in GITHUB_ONLY_WORKFLOWS:
                continue
            for declaration in re.findall(r"(?m)^ +runs-on: (.+)$", workflow):
                if declaration in ephemeral_declarations:
                    ephemeral_declarations.remove(declaration)
                    continue
                if declaration in class_declarations:
                    seen_classes.add(declaration)
                    continue
                self.assertTrue(
                    declaration.startswith("[self-hosted, ")
                    or declaration == "${{ fromJSON(matrix.runs_on) }}"
                    or bool(self_hosted_label_sets("    runs-on: " + declaration + "\n")),
                    f"{path} has a non-local runner declaration: {declaration}",
                )
        # Guard against the parser silently matching nothing at all and the
        # loop above passing vacuously.
        self.assertGreater(selections, 20)
        self.assertEqual(seen_ephemeral, set(ephemeral))
        self.assertEqual(seen_scaler, set(scaler))
        # A served class that no workflow asks for is a stale roster row.
        self.assertEqual(seen_classes, class_declarations)

    def test_a_scaler_pool_label_serves_only_the_job_its_pool_names(self):
        pool = runner_fleet_module.scaler_pools(runner_fleet())[0]
        original_read = read

        def add_job(path):
            workflow = original_read(path)
            if path == pool["workflow"]:
                sibling = f'\n  borrower:\n    runs-on: [{pool["labels"][0]}]\n'
                workflow = workflow.replace("\njobs:\n", "\njobs:" + sibling, 1)
            return workflow

        with mock.patch(f"{__name__}.read", side_effect=add_job):
            with self.assertRaisesRegex(AssertionError, "another job owns"):
                self.test_every_self_hosted_runs_on_is_satisfiable_by_a_rostered_runner()
        for broken in ({**pool, "labels": ["ci-nonvoter-compile-amd64"]}, {**pool, "labels": []},
                       {**pool, "job": ""}, {key: pool[key] for key in pool if key != "workflow"},
                       {**pool, "max_vms": 2}):
            with self.subTest(pool=broken), self.assertRaises(ValueError):
                runner_fleet_module.scaler_pools({"scaler_pools": [broken]})
        with self.assertRaises(ValueError):
            runner_fleet_module.scaler_pools({"scaler_pools": [pool, pool]})

    def test_no_job_outgrows_its_label_class(self):
        # ci-fleet refuses a label-class job that needs more than its class's
        # max_profile, and the job then waits until someone acts. The roster's
        # [[label_classes]] rows repeat each ceiling, so the workflow change
        # that outgrows a class fails here, on its own pull request.
        workflows = [runner_fleet_module.parse_workflow(path.relative_to(ROOT).as_posix(),
                                                        read(path.relative_to(ROOT).as_posix()))
                     for path in all_workflow_paths()]
        self.assertEqual(runner_fleet_module.class_ceiling_breaches(workflows, runner_fleet()), [])

    def test_a_label_class_ceiling_names_the_job_and_the_fix(self):
        row = {"label": "ci-fleet-plurx-light-v1", "max_vcpus": 3, "max_memory_mib": 9216, "max_disk_gib": 16,
               "guest_overhead_mib": 2048}
        workflow = runner_fleet_module.parse_workflow(".forgejo/workflows/example.yml", textwrap.dedent("""\
            jobs:
              fits:
                runs-on: ci-fleet-plurx-light-v1
                container:
                  image: example
                  options: --memory 7g --cpus 3 --pids-limit 4096
                steps:
                  - run: true
              grown:
                runs-on: [ci-fleet-plurx-light-v1]
                container:
                  image: example
                  options: --memory 8g --cpus 3
                steps:
                  - run: true
              unreadable:
                runs-on: ci-fleet-plurx-light-v1
                container:
                  image: example
                  options: |
                    --memory 64g
                steps:
                  - run: true
            """))
        found = runner_fleet_module.class_ceiling_breaches([workflow], {"label_classes": [row]})
        self.assertEqual(len(found), 2)
        self.assertIn("job `unreadable`", found[1])
        self.assertIn("cannot be checked", found[1])
        for part in ("job `grown`", "needs 3 vCPU / 10240 MiB", "maximum is 3 vCPU / 9216 MiB",
                     "move the job to a larger class", "max_profile in the ci-fleet controller config"):
            self.assertIn(part, found[0])
        for broken in ({**row, "max_vcpus": 0}, {**row, "extra": 1}, {**row, "label": "two words"}):
            with self.subTest(row=broken), self.assertRaises(ValueError):
                runner_fleet_module.label_classes({"label_classes": [broken]})
        with self.assertRaises(ValueError):
            runner_fleet_module.label_classes({"label_classes": [row, row]})

    def test_a_class_job_whose_cargo_cache_outgrows_the_guest_disk_is_refused(self):
        # vod_web's Cargo cache refuses to start below 45 GB free; a 40 GiB heavy
        # guest also holds the unpacked image, so every attempt would fail.
        row = {"label": "ci-fleet-plurx-heavy-v1", "max_vcpus": 4, "max_memory_mib": 22528,
               "max_disk_gib": 40, "guest_overhead_mib": 2048}

        def job(name, inputs):
            return (f"  {name}:\n    runs-on: [ci-fleet-plurx-heavy-v1]\n    container:\n"
                    f"      image: example\n      options: --memory 20g --cpus 4\n    steps:\n"
                    f"      - uses: ./.github/actions/cargo-cache\n        with:\n          lane: x\n{inputs}")

        workflow = runner_fleet_module.parse_workflow(".forgejo/workflows/example.yml", "jobs:\n" + "".join((
            job("default", ""),
            job("fits", "          disk-gb: '28' # measured\n"),
            # The guest's 4 GiB root image leaves 29 GB free of a 40 GiB budget.
            job("edge", '          disk-gb: "30"\n'),
            job("grown", '          disk-gb: "45" # browser\n'),
            job("expression", "          disk-gb: ${{ inputs.disk }}\n"),
            job("commented", '          disk-gb: "45"\n').replace("cargo-cache\n", "cargo-cache # c\n"),
            job("quoted", '          disk-gb: "45"\n').replace("./.github/actions/cargo-cache", '"./.github/actions/cargo-cache"'),
            job("inline", "").replace("with:\n          lane: x\n", 'with: {lane: x, disk-gb: "45"}\n'),
            job("inline_step", "").replace("- uses: ./.github/actions/cargo-cache\n        with:\n          lane: x\n",
                                           "- {uses: ./.github/actions/cargo-cache, with: {lane: x}}\n"),
        )))
        found = runner_fleet_module.class_ceiling_breaches([workflow], {"label_classes": [row]})
        by_job = {re.search(r"job `(\w+)`", entry)[1]: entry for entry in found}
        self.assertEqual(len(found), len(by_job), found)
        self.assertEqual(set(by_job), {"edge", "grown", "expression", "commented", "quoted", "inline", "inline_step"})
        for part in ("demands 45 GB free", "needs a 57 GiB disk", "maximum is 40 GiB"):
            self.assertIn(part, by_job["grown"])
        for name in ("commented", "quoted"):
            self.assertIn("demands 45 GB free", by_job[name])
        self.assertIn("is not a whole number", by_job["expression"])
        self.assertIn("is not one plain `disk-gb:` line", by_job["inline"])
        self.assertIn("is not one plain `uses:` line", by_job["inline_step"])

    def test_an_ephemeral_selector_cannot_be_reused_by_a_quoted_job(self):
        profile = next(profile for profile in runner_fleet()["ephemeral_jobs"]
                       if profile["job"] == "validation-markers")
        original_read = read

        def add_job(path):
            workflow = original_read(path)
            if path == profile["workflow"]:
                sibling = f'\n  "unauthorized":\n    runs-on: [{profile["label"]}]\n'
                workflow = workflow.replace("\njobs:\n", "\njobs:" + sibling, 1)
            return workflow

        with mock.patch(f"{__name__}.read", side_effect=add_job):
            with self.assertRaisesRegex(AssertionError, "has a non-local runner declaration"):
                self.test_every_self_hosted_runs_on_is_satisfiable_by_a_rostered_runner()

    def test_the_runner_roster_keeps_heavy_cluster_lanes_off_shared_hosts(self):
        # The roster is only worth what its own shape guarantees. `ci-store`
        # and `ci-topology` each select a three-voter hiqlite test; two of them
        # on one physical host is the loaded-runner quorum flake that produced
        # the artwork-fence failures, and one on a production voter is the same
        # bet with plurx's own availability as the stake. Both invariants are
        # deliberate, so both are written down here rather than remembered.
        fleet = runner_fleet()
        runners = fleet["runners"]
        voters = set(fleet["voter_hosts"])
        self.assertEqual(voters, {"lab4", "lab6", "media2"})

        names = [runner["name"] for runner in runners]
        self.assertEqual(len(names), len(set(names)), "duplicate runner name")
        for runner in runners:
            with self.subTest(runner=runner["name"]):
                # `gha-<host>-<role>-<NN>`. The host is in the name, so a
                # runner cannot be filed under the wrong machine and quietly
                # buy a second slot for its host.
                # One legacy registration kept its name after moving to a
                # former voter. Pin both its physical host and its limited labels.
                if runner["name"] == "gha-lab3-effort-compile-01":
                    self.assertEqual(runner["host"], "media1")
                    self.assertEqual(runner["labels"], ["lab", "baremetal", "ubuntu-26.04"])
                else:
                    self.assertEqual(runner["name"].split("-")[1], runner["host"])
                self.assertNotEqual(runner["host"], "lab3")
                self.assertIn(runner["os"], {"Linux", "macOS"})
                self.assertIn(runner["arch"], {"X64", "ARM64"})
                for implicit in ("self-hosted", runner["os"], runner["arch"]):
                    self.assertNotIn(
                        implicit,
                        runner["labels"],
                        "labels lists what the fleet assigns; GitHub adds this "
                        "one and ansible never writes it",
                    )

        for label in fleet["host_exclusive_labels"]:
            hosts = [
                runner["host"] for runner in runners if label in runner["labels"]
            ]
            with self.subTest(label=label):
                self.assertTrue(hosts, f"no rostered runner carries {label}")
                self.assertEqual(
                    sorted(hosts),
                    sorted(set(hosts)),
                    f"two {label} runners share a physical host",
                )
                self.assertEqual(
                    [],
                    sorted(set(hosts) & voters),
                    f"{label} is assigned to a production plurx voter",
                )

        # Store shards run replicated hiqlite clusters, so no persistent runner may take
        # one: they ask only for CI Fleet's ephemeral label, whose policy lists non-voter
        # slots whose budgets keep co-located shards from oversubscribing a host.
        store_shard_job = workflow_job_blocks(".forgejo/workflows/store-shards.yml")["shard"]
        self.assertIn("    runs-on: [ci-fleet-plurx-store-v1]\n", store_shard_job)
        self.assertFalse([r["name"] for r in runners if "ci-fleet-plurx-store-v1" in r["labels"]])
        self.assertIn("ci-fleet-plurx-store-v1",
                      {profile["label"] for profile in fleet.get("ephemeral_jobs", [])})

    def test_root_job_containers_restore_persistent_workspace_ownership(self):
        # A CI Fleet job's VM is fresh, but its Cargo cache disk is not.
        ephemeral = {(profile["workflow"], profile["job"]): f"    runs-on: [{profile['label']}]"
                     for profile in runner_fleet().get("ephemeral_jobs", [])}
        classes = {f"    runs-on: [{row['label']}]"
                   for row in runner_fleet_module.label_classes(runner_fleet())}
        for path in all_workflow_paths():
            relative = path.relative_to(ROOT).as_posix()
            for name, block in workflow_job_blocks(relative).items():
                if "\n    container:" not in block:
                    continue
                runs_on = re.search(r"(?m)^    runs-on: .+$", block)
                self.assertIsNotNone(runs_on, f"{relative}:{name} has no runner")
                self.assertTrue(self_hosted_label_sets(runs_on.group(0) + "\n")
                                or ephemeral.get((relative, name)) == runs_on.group(0)
                                or runs_on.group(0) in classes)
                self.assertIn(
                    "Restore persistent runner workspace ownership",
                    block,
                    f"{relative}:{name} does not repair root container output",
                )

    def test_every_general_lane_job_runs_in_the_pinned_ci_image(self):
        # The general lane and its bounded formal preflights can land on
        # multiple hosts in the fleet. On the host it inherited that host's
        # compiler, Python, Node and FFmpeg, so the same commit passed on one runner and
        # failed on the next (a C fixture under -Werror on one host's gcc;
        # Ubuntu 24.04 guests retired because host jobs behaved differently
        # there). Every such job runs in the one image the Rust unit shards
        # use, with the general-job resource cap and bash as its shell (a job
        # container's default is `sh`). The reference is read from the shard
        # job, so the digest is written in the workflows only.
        general = ("self-hosted", "Linux", "X64", "lab", "general")
        bounded_preflights = {
            (f".forgejo/workflows/{workflow}.yml", "preflight")
            for workflow in ("ci", "effort-ci", "main-fast-lane")
        }
        shard = workflow_job_blocks(".forgejo/workflows/rust-units.yml")["shard"]
        expected = re.search(
            r"(?m)^    container:\n      image: (.+)\n      options: (.+)\n"
            r"      credentials:\n        username: noirr\n"
            r"        password: \$\{\{ secrets\.CI_REGISTRY_PULL_TOKEN \}\}\n"
            r"    defaults:\n      run:\n        shell: bash\n",
            shard.split("    steps:\n", 1)[0],
        )
        self.assertIsNotNone(expected, "the shard job no longer pins the CI image")
        image = expected.group(1)
        self.assertRegex(
            image,
            "^" + re.escape(FLEET_REGISTRY_EXPR) + r"/noirr/plurx-ci@sha256:[0-9a-f]{64}$",
        )
        # The shards run in CI Fleet VMs sized to them. A job still on a
        # persistent `general` runner keeps the general-job cap in the same
        # image; a job of the light label class runs in a one-job VM sized
        # from its own container, so it declares one of the class's tiers
        # (FIRECRACKER_LABEL_CLASSES.md in noirr/ci-fleet; tiers from measured
        # peaks): 3 vCPUs and 7 GiB for the jobs that compile or fuzz, 3
        # and 4 GiB for the preflights, the web checks, paperwork and landing,
        # 2 and 2 GiB for the rest. Never swap: the VM has none, and ci-fleet's catalog
        # refuses it.
        self.assertEqual(
            "--memory 3072m --memory-swap 3072m --cpus 3 --cpuset-cpus 0-2 --pids-limit 4096",
            expected.group(2),
        )
        general_container = expected.group(0).replace(
            expected.group(2), "--memory 7g --memory-swap 14g --cpus 3 --pids-limit 4096"
        )
        light = ("ci-fleet-plurx-light-v1",)
        light_containers = {
            expected.group(0).replace(expected.group(2), options)
            for options in ("--memory 7g --cpus 3 --pids-limit 4096",
                            "--memory 4g --cpus 3 --pids-limit 4096",
                            "--memory 2g --cpus 2 --pids-limit 4096")
        }
        # The only general-lane jobs outside the image, each with the reason
        # it is outside. A job leaves this table by entering the image;
        # nothing is added to it without a reason of the same kind.
        outside = {
            # Its subject is the runner host's Docker daemon (registry copy);
            # a job container is given no daemon socket.
            (".github/workflows/media-runtime-public.yml", "copy"),
            # Runs the image `ci-image.yml` has just published, before any
            # lane pins it, with the same options, credential and shell.
            (".forgejo/workflows/ci-image.yml", "probe"),
            # The drift report needs a Docker daemon and buildx; it stays on
            # the runner until the VM class with Docker exists.
            (".forgejo/workflows/rust-audit.yml", "base_image_drift"),
            # Asserts the distribution FFmpeg 8 of ubuntu:26.04, in that
            # container; the image carries the Jellyfin build instead.
            (".forgejo/workflows/validation-nightly.yml", "ffmpeg8-pacing"),
        }

        def label_sets(where: str, block: str) -> list[tuple[str, ...]]:
            """Every label set the job can select; an unreadable selector fails."""
            if re.search(r"(?m)^    uses: \./\.(?:forgejo|github)/workflows/[a-z0-9-]+\.yml$", block):
                return []  # a call; the called workflow's own jobs are read
            values = re.findall(r"(?m)^    runs-on: (.+)$", block)
            self.assertEqual(1, len(values), f"{where}: no single-line runs-on")
            value = values[0]
            if re.fullmatch(r"\[[^\]]+\]", value):
                return [tuple(part.strip().strip("\"'") for part in value[1:-1].split(","))]
            if (value == "${{ fromJSON(matrix.runs_on) }}"
                    or runner_fleet_module.ARCHIVE_RUNS_ON.fullmatch("    runs-on: " + value)):
                found = runner_fleet_module.workflow_label_sets(block)
            elif value == "${{ matrix.runner }}":
                found = [(name,) for name in re.findall(r"(?m)^ +runner: (\S+)$", block)]
            elif re.fullmatch(r"(?:ubuntu|macos|windows)-[0-9a-z.-]+", value):
                found = [(value,)]
            else:
                self.fail(f"{where}: runs-on {value!r} cannot be read as label sets")
            self.assertTrue(found, f"{where}: runs-on {value!r} names no matrix value")
            return found

        seen = set()
        inside = set()
        digests = set()
        for path in all_workflow_paths():
            relative = path.relative_to(ROOT).as_posix()
            digests.update(re.findall(r"/noirr/plurx-ci@sha256:[0-9a-f]{64}", read(relative)))
            for name, block in workflow_job_blocks(relative).items():
                where = f"{relative}:{name}"
                selected = label_sets(where, block)
                if light in selected:
                    expected_labels = light
                else:
                    expected_labels = general
                    if not any(set(labels) == set(expected_labels) for labels in selected):
                        continue
                header = block.split("    steps:\n", 1)[0]
                with self.subTest(job=where):
                    # A matrix or reordered selector would hide the job from
                    # the rest of this test's reader.
                    self.assertIn("    runs-on: [" + ", ".join(expected_labels) + "]\n", header)
                    if (relative, name) in outside:
                        seen.add((relative, name))
                        self.assertNotIn(image, header, "this job entered the image; drop its row")
                        continue
                    if expected_labels == light:
                        self.assertTrue([c for c in light_containers if c in header],
                                        "a light-class job declares none of the class's tiers")
                    else:
                        self.assertIn(general_container, header)
                    self.assertEqual(1, len(re.findall(r"(?m)^    container:", block)))
                    # The image is the environment: nothing a job needs is
                    # downloaded into it per run.
                    self.assertNotIn("actions/setup-node@", block)
                    self.assertNotIn("python-build-standalone", block)
                    self.assertTrue(
                        re.sub(r"(?:\n *#.*|\n)+\Z", "", block).endswith(
                            "      - name: Restore persistent runner workspace ownership\n"
                            "        if: always()\n"
                            "        run: |\n"
                            "          owner=\"$(stat -c '%u:%g' \"$GITHUB_WORKSPACE\")\"\n"
                            "          chown -R \"$owner\" \"$GITHUB_WORKSPACE\""
                        )
                    )
                    inside.add((relative, name))
        self.assertLessEqual(
            bounded_preflights, inside, "a bounded formal preflight escaped image checks"
        )
        self.assertEqual(outside, seen, "a row names a job that is no longer on the general lane")
        self.assertEqual(1, len(digests), "the workflows pin more than one plurx-ci digest")
        for job in ("paperwork", "scope", "preflight", "web_compile", "promotion_gate"):
            self.assertIn((".forgejo/workflows/main-fast-lane.yml", job), inside)
        # The shard job, in its CI Fleet VM, is the source of `image` above.
        for job in ("select", "verdict", "gate"):
            self.assertIn((".forgejo/workflows/rust-units.yml", job), inside)
        self.assertNotIn((".forgejo/workflows/rust-units.yml", "shard"), inside)

        # The image has one definition and one publication path: the `ci`
        # stage, built and pushed by ci-image.yml, which then runs both
        # preflight suites inside it and fails on an unreviewed skip.
        dockerfile = read("Dockerfile")
        ci_stage = dockerfile.split("FROM runtime-assets AS ci", 1)[1].split(
            "FROM runtime-assets AS runtime", 1
        )[0]
        for needed in (
            "autoconf automake ",
            "curl=8.14.1-2+deb13u2~bpo13+1 libcurl4=8.14.1-2+deb13u2~bpo13+1",
            "snapshot.debian.org/archive/debian/20260928T000000Z bookworm-backports",
            "Package: curl libcurl4\\nPin: version 8.14.1-2+deb13u2~bpo13+1",
            "curl -q --version | sed -n 1p | grep -E '^curl 8\\.([4-9]|[1-9][0-9])\\.'",
            " dbus-daemon ",
            " openssl ",
            " procps ",
            "command -v dbus-run-session pgrep openssl xvfb-run xauth",
            " xauth xvfb ",
            "COPY --from=dv-processing-dependencies /opt/dv-dependencies/ffmpeg ",
            "pkg-config --atleast-version=63 libavformat",
            "PLURX_TEST_MANAGED_FFMPEG=/usr/lib/jellyfin-ffmpeg/ffmpeg",
            # Downloads a VM runner cannot make, verified against their owners' pins.
            "COPY tools/web-types/package.json tools/web-types/package-lock.json /opt/plurx-ci/web-types/",
            "npm_config_cache=/opt/plurx-ci/npm-cache",
            "npm_config_prefer_offline=true",
            "npm ci --offline --prefix /opt/plurx-ci/web-types",
            f'"{numpy_pin.URL}"',
            f"--output {numpy_pin.IMAGE_WHEEL} ",
            f"' {numpy_pin.PROFILE['wheel_sha256']} ",
            "COPY --from=ci-node-toolchain /usr/local/lib/node_modules/npm ",
            "COPY --from=ci-docker-cli /usr/local/bin/docker ",
            "/usr/local/libexec/docker/cli-plugins/docker-compose",
            "&& docker compose version",
            "&& npm --version",
            # The interpreter the main fast lane used to download per job.
            "/20261003/cpython-3.12.15%2B20261003-${python_arch}-unknown-linux-gnu-install_only_stripped.tar.gz",
            "python_sha=731af898886c5f821890dc901eca3c651cca8e51fa7308c159d12a1194aeac91",
            "sha256sum --check --strict",
            "/opt/python/bin/python3 -m venv /opt/playwright-venv",
            "assert sys.version_info[:3] == (3, 12, 15)",
            "&& ln -sf /opt/python/bin/python3 /usr/bin/python3",
        ):
            self.assertIn(needed, ci_stage)
        self.assertNotIn("&& python3 -m venv", ci_stage)
        # Each preflight refuses an image that lacks the 3.12 interpreter or a
        # toolchain command before it runs a suite, so a stale digest fails
        # instead of skipping its way to green.
        for relative in (".forgejo/workflows/ci.yml", ".forgejo/workflows/effort-ci.yml", ".forgejo/workflows/main-fast-lane.yml"):
            job = workflow_job_blocks(relative)["preflight"]
            self.assertIn("      - name: Check the ci image toolchain\n        run: bash scripts/ci-toolchain-check\n", job, relative)
            self.assertIn("          fetch-depth: 0\n      - name: Check the ci image toolchain\n", job, relative)
        toolchain = read("scripts/ci-toolchain-check")
        self.assertIn('"Python 3.12.15"', toolchain)
        self.assertIn("for tool in docker npm autoconf aclocal dbus-run-session xvfb-run xauth; do", toolchain)
        self.assertIn("for path in /opt/plurx-ci/npm-cache /opt/plurx-ci/wheels; do", toolchain)
        self.assertRegex(
            dockerfile,
            r"(?m)^FROM docker:[0-9.]+-cli@sha256:[0-9a-f]{64} AS ci-docker-cli$",
        )
        workflow = read(".forgejo/workflows/ci-image.yml")
        self.assertRegex(workflow, r"(?m)^on:\n  workflow_dispatch:\n\n")
        image_jobs = workflow_job_blocks(".forgejo/workflows/ci-image.yml")
        publish = image_jobs["publish"]
        self.assertIn("--target ci", publish)
        self.assertIn('--build-arg "PLURX_CI_SOURCE_SHA=$GITHUB_SHA"', publish)
        self.assertIn(
            '--build-arg "PLURX_MEDIA_RUNTIME_REPOSITORY=$REGISTRY/noirr/plurx-media-runtime"',
            publish,
        )
        self.assertNotIn("--pull", publish)
        # An inspect error other than "no such manifest" fails the job, and the
        # credential never rides an --insecure plain-HTTP fallback.
        self.assertNotIn("--insecure", publish)
        self.assertIn("no such manifest|manifest unknown", publish)
        self.assertIn("could not tell whether $tag exists", publish)
        # A publication never moves a tag: a rerun gets its own, and an
        # existing one stops the job before anything is built.
        self.assertIn(
            "/noirr/plurx-ci:source-$GITHUB_SHA-run$GITHUB_RUN_ID-attempt$GITHUB_RUN_ATTEMPT",
            publish,
        )
        order = [
            publish.index(marker)
            for marker in (
                "docker login",
                'docker manifest inspect "$tag"',
                "docker build ",
                "docker run --rm",
                "docker run --rm -i --network none",
                "docker push",
            )
        ]
        self.assertEqual(sorted(order), order)
        self.assertIn("docker image rm \"$tag\"", publish)
        self.assertIn("        shell: bash\n", publish)
        probe = image_jobs["probe"]
        self.assertIn("      image: ${{ needs.publish.outputs.image }}\n", probe)
        self.assertIn("      options: --memory 7g --cpus 3 --pids-limit 4096\n", probe)  # the light class's largest tier
        self.assertIn("    defaults:\n      run:\n        shell: bash\n", probe)
        self.assertIn("          fetch-depth: 0\n", probe)
        self.assertIn("python3 scripts/provision-hiqlite-upstream", probe)
        self.assertIn("        run: python3 scripts/ci-image-probe\n", probe)
        # Only the probe's last step, on success, tells the reader to pin.
        self.assertNotIn("pin \\`", publish)
        self.assertIn("      - name: Digest to pin\n        if: success()\n", probe)
        self.assertGreater(probe.index("      - name: Digest to pin"), probe.index("python3 scripts/ci-image-probe"))
        probe_script = read("scripts/ci-image-probe")
        self.assertIn('SUITES = ("tests/validation", "tests/operations")', probe_script)
        # The reviewed skips: every entry has a reason, and none excuses a
        # missing tool or the suite running as root.
        skips = tomllib.loads(read("tests/ci-image-skips.toml")).get("skip", [])
        for row in skips:
            self.assertEqual({"suite", "test", "reason"}, set(row))
            self.assertGreaterEqual(len(row["reason"].strip()), 20, row)
            for module in (
                "test_docker_https_ports",
                "test_docker_hardware",
                "test_compose_inspection",
                "test_ffmpeg_support_matrix",
                "test_ci_janitor",
                "test_desktop_release",
            ):
                self.assertNotIn(module, row["test"])
        self.assertNotIn("os.geteuid() == 0:\n            self.skipTest", read("tests/operations/test_ci_janitor.py"))

        # What the retained digest lacks is supplied the way ci.yml's own
        # image jobs supply it, before the first compile.
        for relative, name, desktop in (
            (".forgejo/workflows/lint.yml", "lint", True),
            (".forgejo/workflows/fix-evidence.yml", "revert-proof", True),
            (".forgejo/workflows/validation-nightly.yml", "parser-fuzz", False),
        ):
            block = workflow_job_blocks(relative)[name]
            dependency = "      - uses: ./.github/actions/rust-native-deps\n"
            if desktop:
                dependency += '        with:\n          desktop: "true"\n'
            self.assertIn(dependency, block, f"{relative}:{name}")
            self.assertLess(
                block.index("rust-toolchain@"), block.index(dependency), f"{relative}:{name}"
            )

    def test_workflows_have_no_hosted_runner_escape(self):
        script = ROOT / "scripts/ci-runner-mode"

        self.assertFalse(script.exists())
        for path in all_workflow_paths("*.yml"):
            workflow = path.read_text(encoding="utf-8")
            self.assertNotIn("CI_RUNNER_MODE", workflow)
            if path.relative_to(ROOT).as_posix() in GITHUB_ONLY_WORKFLOWS:
                continue  # GitHub-hosted by design; see the GitHub-only contract
            self.assertNotRegex(workflow, r"(?m)^ +runs-on: (?:ubuntu|macos)-")

    def test_utility_compile_runs_tokenless_with_verified_durable_scratch(self):
        job = raw_job_blocks(".forgejo/workflows/compile.yml")["compile"]
        step = workflow_step_blocks(job)["Run the command"]
        commands = workflow_step_literal(step, "run")

        self.assertIn('workspace="$(cd -P -- "$GITHUB_WORKSPACE" && pwd -P)"', commands)
        self.assertIn('scratch="$(mktemp -d -- "$workspace/.plurx-compile.XXXXXXXX")"', commands)
        self.assertIn("""trap 'rm -rf --one-file-system -- "$scratch"' EXIT""", commands)
        self.assertIn("""read -r magic filesystem < <(stat -f -c '%t %T' -- "$scratch")""", commands)
        self.assertIn("  ef53|58465342|9123683e|2fc12fc1) ;;", commands)
        self.assertIn('  *) echo "::error::The job volume cannot hold durable compile scratch"; exit 1 ;;', commands)
        self.assertEqual(
            commands[-1],
            'TMPDIR="$scratch" env -u GITHUB_TOKEN -u GITEA_TOKEN -u FORGEJO_TOKEN '
            '-u ACTIONS_RUNTIME_TOKEN bash -eo pipefail -c "$COMMAND"',
        )

    def test_every_forgejo_job_is_skipped_on_the_public_github_mirror(self):
        github = ROOT / mirror_guard.LEGACY_PREFIX
        self.assertEqual({path.name for path in github.glob("*.y*ml")}, mirror_guard.GITHUB_RUN)
        # Each Forgejo job also carries its original server guard, including on
        # historical branches whose workflow directory has yet to move.
        gate = "github.server_url != 'https://github.com'"
        checked = 0
        repository_gated = {
            ".forgejo/workflows/compile.yml",
            ".forgejo/workflows/uncapped-lane.yml",
            ".forgejo/workflows/validation-marker-units.yml",
        }
        for path in sorted(
            p for pattern in ("*.yml", "*.yaml") for p in all_workflow_paths(pattern)
        ):
            relative = path.relative_to(ROOT).as_posix()
            if relative in GITHUB_ONLY_WORKFLOWS or relative == ".github/workflows/media-runtime-public.yml":
                continue
            text = read_raw(relative)
            self.assertNotIn("pull_request_target", text, relative)
            for name, block in raw_job_blocks(relative).items():
                with self.subTest(job=f"{relative}:{name}"):
                    code = "\n".join(l for l in block.splitlines() if not l.lstrip().startswith("#"))
                    header = re.split(r"(?m)^    steps:", code, maxsplit=1)[0]
                    condition = re.search(r"(?ms)^    if:(.*?)(?=^    [a-z_-]+:|\Z)", header)
                    self.assertIsNotNone(condition, f"{relative}:{name} has no job-level if")
                    # The gate leads the condition and everything else is its
                    # right operand: `gate`, `gate && (...)` or the same inside
                    # `${{ }}`. `x || gate`, `!(gate)` and `gate || x` all start
                    # the job on the mirror and are refused.
                    flat = " ".join(condition.group(1).split())
                    flat = re.sub(r"^>-? ", "", flat)
                    if relative in repository_gated:
                        self.assertTrue(
                            flat.startswith("${{ github.repository == 'noirr/plurx' && "), relative)
                    elif flat == gate + " && github.ref == 'refs/heads/main'":
                        pass  # landing-check and mobile-channels: the original exact form
                    else:
                        self.assertRegex(
                            flat,
                            r"^(?:\$\{\{ )?" + re.escape(gate) + r"(?: && \(.*\))?(?: \}\})?$",
                            f"{relative}:{name} is not gated off on the mirror",
                        )
                    checked += 1
        self.assertGreater(checked, 80)

    def test_local_reusable_workflows_resolve_on_the_callers_forge(self):
        calls = {prefix: 0 for prefix in mirror_guard.PREFIXES}
        for path in all_workflow_paths():
            relative = path.relative_to(ROOT).as_posix()
            prefix = path.parent.relative_to(ROOT).as_posix() + "/"
            for job, block in raw_job_blocks(relative).items():
                for target in re.findall(r"(?m)^    uses: [\"']?\./([^\s\"']+)", block):
                    self.assertTrue(target.startswith(prefix), f"{relative}:{job} calls {target}")
                    self.assertEqual((ROOT / target).parent, path.parent)
                    self.assertTrue((ROOT / target).is_file(), target)
                    calls[prefix] += 1
        for prefix, count in calls.items():
            self.assertGreater(count, 0, f"no reusable workflow calls found under {prefix}")

    def test_github_only_workflows_never_reach_the_fleet(self):
        # Older Forgejo refs read .github/workflows, and the GitHub mirror
        # is public. A GitHub-only workflow is safe on both sides only while
        # (1) every job's whole condition is the github.com gate, which Forgejo
        # evaluates on the server and skips without a runner, (2) nothing in
        # it can select a self-hosted runner or a container, (3) it runs only
        # local actions and GitHub's two pinned artifact actions, (4) nothing
        # but a tag push or a dispatch can start it, so fork code never runs,
        # and (5) only the one job that builds nothing holds a write token.
        # Every check is an exact match: a gate that merely contains the
        # condition (`... || true`) or a permission set that merely starts
        # with the allowed scope must fail.
        gate = "github.server_url == 'https://github.com'"
        artifact_action = re.compile(r"actions/(?:upload|download)-artifact@[0-9a-f]{40}")
        for path in sorted(GITHUB_ONLY_WORKFLOWS):
            with self.subTest(path=path):
                workflow = read(path)
                code = "\n".join(
                    line for line in workflow.splitlines()
                    if not line.lstrip().startswith("#")
                ) + "\n"
                on = re.search(r"(?m)^on:\n((?:(?:  .*)?\n)*)", code)
                self.assertIsNotNone(on, path)
                triggers = re.findall(r"(?m)^  ([a-z_]+):", on.group(1))
                qualification = path == ".github/workflows/desktop-qualification.yml"
                if qualification:
                    self.assertEqual(["workflow_dispatch", "workflow_call"], triggers, path)
                else:
                    self.assertEqual(["push", "workflow_dispatch"], triggers, path)
                    push = on.group(1).split("  workflow_dispatch:", 1)[0]
                    self.assertEqual(["tags"], re.findall(r"(?m)^    ([a-z_]+):", push), path)
                self.assertEqual(
                    ["  contents: read\n  actions: read\n"],
                    re.findall(r"(?m)^permissions:\n((?:  .*\n)*)", code),
                    path,
                )
                if qualification:
                    self.assertNotRegex(code, r"(?m)^\s+(?:environment|secrets):")
                    self.assertNotIn("secrets.", code)
                for forbidden in ("self-hosted", "pull_request", "workflow_run"):
                    self.assertFalse(forbidden in code, f"{path} names {forbidden}")
                self.assertIsNone(re.search(r"(?m)^\s+(?:container|services):", code), path)
                for action in re.findall(r"(?m)^\s*(?:-\s+)?uses:\s+(\S+)", code):
                    self.assertTrue(
                        action.startswith("./.github/actions/")
                        or artifact_action.fullmatch(action)
                        or (path == ".github/workflows/github-release.yml" and action == "./.github/workflows/desktop-qualification.yml"),
                        f"{path} uses {action}",
                    )
                jobs = workflow_job_blocks(path)
                self.assertTrue(jobs)
                writers = []
                for name, block in jobs.items():
                    conditions = re.findall(r"(?m)^    if: (.+)$", block)
                    # Production metadata signing must be skipped entirely on
                    # dry runs so fixture qualification never enters a protected
                    # environment or requests owner signing credentials.
                    expected_gate = gate
                    if path == ".github/workflows/github-release.yml":
                        if name == "desktop_signing":
                            expected_gate += " && needs.resolve.outputs.mode == 'release' && needs.resolve.outputs.publish_updates == 'true'"
                        elif name == "publish":
                            expected_gate += " && !cancelled() && !failure() && needs.resolve.outputs.mode == 'release'"
                        elif name == "macos_signing":
                            expected_gate += " && needs.resolve.outputs.mode == 'release'"
                        elif name == "desktop_metadata":
                            expected_gate += " && !cancelled() && !failure() && needs.resolve.outputs.mode != 'qualification'"
                        elif name == "desktop_qualification":
                            expected_gate += " && needs.resolve.outputs.mode == 'qualification'"
                        elif name != "resolve":
                            self.assertIn(name, {"linux", "macos_source_parser", "macos_build", "macos", "windows", "windows_smoke", "windows_tests_build", "windows_tests", "desktop_metadata"})
                            expected_gate += " && needs.resolve.outputs.mode != 'qualification'"
                    self.assertEqual([expected_gate], conditions, f"{path}:{name}")
                    if path == ".github/workflows/github-release.yml" and name == "desktop_qualification":
                        self.assertIn("    needs: resolve\n", block)
                        self.assertIn("    uses: ./.github/workflows/desktop-qualification.yml\n", block)
                        self.assertIn("      candidate_sha: ${{ github.sha }}\n", block)
                        self.assertIn("      run_local_fixture_updates: true\n", block)
                        self.assertNotRegex(block, r"(?m)^    (?:permissions|runs-on|steps|environment|secrets):")
                        continue
                    self.assertIn("\n    timeout-minutes:", block, f"{path}:{name}")
                    runs_on = re.search(r"(?m)^    runs-on: (.+)$", block).group(1)
                    if runs_on == "${{ matrix.runner }}":
                        runners = set(re.findall(r"(?m)^ +runner: (\S+)$", block))
                    else:
                        runners = {runs_on}
                    self.assertTrue(runners, f"{path}:{name}")
                    self.assertLessEqual(runners, GITHUB_HOSTED_RUNNERS, f"{path}:{name}")
                    grants = re.findall(r"(?m)^    permissions:(.*)\n((?:      .*\n)*)", block)
                    if grants:
                        self.assertFalse(qualification, f"{path}:{name} may not hold job permission overrides")
                        if path == ".github/workflows/github-release.yml" and name == "windows_tests":
                            self.assertEqual([(" {}", "")], grants, f"{path}:{name}")
                            continue
                        self.assertEqual([("", "      contents: write\n")], grants, f"{path}:{name}")
                        writers.append(name)
                        # The writer runs nothing it was handed: no build, and
                        # nothing unpacked or executed from the artifacts.
                        for builder in (
                            "cargo", "./.github/actions/", "scripts/", "docker run",
                            "tar -x", "tar x", "unzip", "Expand-Archive", "dpkg",
                            "rpm -", "chmod", "bash assets", "sh assets", "./assets",
                        ):
                            self.assertNotIn(builder, block, f"{path}:{name} writes and runs {builder}")
                self.assertLessEqual(len(writers), 1, f"{path} has several writing jobs")

    def test_github_release_runs_windows_library_tests_as_evidence(self):
        # Nothing else runs Windows-only code before it ships, and
        # windows_smoke checks only --version. Dry runs and releases
        # cross-build a reviewed, fixed set of library tests and run them on
        # Windows; no dispatch input selects them. Publication needs no
        # Windows test result, so no job waits on them.
        path = ".github/workflows/github-release.yml"
        jobs = workflow_job_blocks(path)
        build = jobs["windows_tests_build"]
        run = jobs["windows_tests"]
        self.assertIn("    needs: resolve\n", build)
        self.assertIn("    runs-on: ubuntu-24.04\n", build)
        self.assertIn("      WINDOWS_TEST_PACKAGES: plurxd-media plurxd-media-core\n", build)
        self.assertIn("      WINDOWS_TEST_FEATURES: plurxd-media-core/cluster\n", build)
        self.assertIn("COMMIT: ${{ needs.resolve.outputs.commit }}", build)
        self.assertIn("uses: ./.github/actions/windows-cross", build)
        self.assertIn("cargo xwin test --no-run --lib --locked --target x86_64-pc-windows-msvc", build)
        self.assertIn("    needs: [resolve, windows_tests_build]\n", run)
        self.assertIn("    runs-on: windows-2022\n", run)
        self.assertIn("        producer_spawn::\n", run)
        self.assertIn(
            "        fragindex::tests::the_real_index_pass_proves_through_the_source_tap_on_every_platform\n",
            run,
        )
        # The FFmpeg the index test runs is pinned by digest, checked before
        # use, and the job holds no token permissions.
        self.assertIn("    permissions: {}\n", run)
        self.assertRegex(run, r"(?m)^      FFMPEG_SHA256: [0-9a-f]{64}$")
        self.assertIn("if ($hash -ne $env:FFMPEG_SHA256) { throw", run)
        self.assertIn('PLURX_FFPROBE=$ffprobe', run)
        self.assertIn("if ($failed) { throw", run)
        self.assertIn('if (-not $passed[$filter]) { throw "no passing tests matched $filter" }', run)
        for name, block in jobs.items():
            needs = re.search(r"(?m)^    needs: \[?([^\]\n]+)\]?$", block)
            if needs and name != "windows_tests":
                self.assertNotIn("windows_tests", needs.group(1).split(", "), name)
        self.assertNotIn("inputs.", build + run)

    def test_github_release_packages_what_the_workflow_publishes(self):
        workflow = read(".github/workflows/github-release.yml")
        self.assertIn('tags: ["v*.*.*"]', workflow)
        # The release is the tag's source, validated the way publish-release.yml
        # validates it, built with the stamp `plurxd --version` reports.
        self.assertIn('[[ "$tag" =~ ^v[0-9]+\\.[0-9]+\\.[0-9]+$ ]]', workflow)
        self.assertIn('test "$(git cat-file -t "refs/tags/$tag")" = tag', workflow)
        self.assertIn('grep -Fq "## [$version]" CHANGELOG.md', workflow)
        for key in ("PLURX_BUILD_REF", "PLURX_BUILD_SHA", "SOURCE_DATE_EPOCH"):
            self.assertGreaterEqual(workflow.count(f"      {key}: ${{{{ needs.resolve.outputs."), 3, key)
        # One packager per format, each pinned by digest or checksum.
        self.assertIn("scripts/package-linux --arch", workflow)
        self.assertIn("CARGO_TARGET_DIR=\"$PWD/release-source/target\" \\\n          PLURX_PKG_SOURCE_ROOT=\"$PWD/release-source\" \\\n            scripts/package-windows", workflow)
        self.assertIn("compile-workspace: \"false\"", workflow)
        self.assertRegex(workflow, r"BUILD_IMAGE: almalinux:8@sha256:[0-9a-f]{64}")
        self.assertEqual(len(re.findall(r"(?m)^ +rustup_sha256: [0-9a-f]{64}$", workflow)), 2)
        self.assertEqual(len(re.findall(r"(?m)^ +nfpm_sha256: [0-9a-f]{64}$", workflow)), 2)
        # The finished release holds exactly the six artifacts plus checksums,
        # and a back-filled older tag never becomes "latest".
        for asset in (
            "plurxd_${VERSION}-1_amd64.deb", "plurxd_${VERSION}-1_arm64.deb",
            "plurxd-${VERSION}-1.x86_64.rpm", "plurxd-${VERSION}-1.aarch64.rpm",
            "plurxd-${VERSION}-macos-arm64.tar.gz",
            "plurxd-${VERSION}-windows-x86_64.zip",
        ):
            self.assertIn(asset, workflow)
        self.assertIn("SHA256SUMS", workflow)
        self.assertIn('--notes-file notes.md --latest="$latest"', workflow)
        packaging = read("deploy/packaging/nfpm.yaml")
        self.assertIn("dst: /usr/lib/systemd/system/plurxd.service", packaging)
        self.assertIn("dst: /usr/lib/plurx/plurxd.dwp", packaging)
        self.assertNotIn("dst: /var/lib/plurx", packaging)
        self.assertIn("${PLURX_PKG_DEB_MEDIA_DEPENDENCY}", packaging)
        package_linux = read("scripts/package-linux")
        self.assertIn("ffmpeg (>= 7:5.1)", package_linux)
        self.assertIn("plurx-cinema-jellyfin-runtime (>= 8.1.3-1+plurx3)", package_linux)
        self.assertIn('install -d -o plurx -g plurx -m 0750 "$state"', read("deploy/packaging/postinstall"))
        self.assertIn("ExecStart=/usr/local/bin/plurxd run", read("deploy/plurxd.service"))
        windows = read(".github/actions/windows-cross/action.yml")
        self.assertIn("if: inputs.compile-workspace != 'false'", windows)
        self.assertIn('default: "true"', windows)

    def test_every_ffmpeg_lane_pins_the_build_it_asserts_against(self):
        # An unpinned `apt-get install -y ffmpeg` on `ubuntu-latest` made the
        # gate's ffmpeg whichever build GitHub promoted that week — which is why
        # ffmpeg 8 dropping the `-readrate_initial_burst` behaviour (#380) was
        # invisible to CI and would have arrived on `main` as a green-to-red
        # flip with no diff to blame. The pin is only worth as much as this
        # test: it is what keeps a change of ffmpeg build a reviewable diff.
        action = read(".github/actions/ffmpeg/action.yml")
        self.assertIn("apt-get -o Acquire::Retries=3 install -y ffmpeg", action)
        self.assertIn("WANT_MAJOR", action)
        self.assertIn('GITHUB_STEP_SUMMARY', action)
        self.assertIn('if [ "$got" != "$WANT_MAJOR" ]', action)

        workflow_paths = sorted(
            path.relative_to(ROOT).as_posix()
            for pattern in ("*.yml", "*.yaml")
            for path in all_workflow_paths(pattern)
        )
        # Discover workflows rather than maintaining an allowlist: a newly
        # added workflow must not be able to reintroduce a direct ffmpeg install
        # merely because this test predates it. Keep one formerly unlisted file
        # explicit as regression evidence for that failure mode.
        self.assertIn(".forgejo/workflows/fix-evidence.yml", workflow_paths)

        majors = set()
        for path in workflow_paths:
            with self.subTest(path=path):
                self.assertNotRegex(
                    read(path),
                    r"(?m)^\s*[^#\n]*apt-get[^\n]*install[^\n]*\bffmpeg\b",
                    f"{path} installs ffmpeg outside ./.github/actions/ffmpeg",
                )
                for name, block in workflow_job_blocks(path).items():
                    if "uses: ./.github/actions/ffmpeg" not in block:
                        continue
                    major = re.search(r'(?m)^ +major: "(\d+)"$', block)
                    self.assertIsNotNone(
                        major, f"{path}:{name} provisions ffmpeg without naming a major"
                    )
                    majors.add(major.group(1))
                    # A named major is a claim about the environment, so the
                    # environment has to be nameable too: a concrete runner
                    # image, or a container tag that overrides it.
                    self.assertTrue(
                        "runs-on: ubuntu-latest" not in block
                        or "\n    container:" in block,
                        f"{path}:{name} asserts an ffmpeg major on a floating image",
                    )

        # Both sides of the #380 split stay covered: the gate lanes on the major
        # their timing assumptions were written against, and a nightly lane on
        # the one every worker host already runs. Changing this set is allowed
        # and is the point — it is how a decision to move the fleet's ffmpeg
        # arrives as a reviewed diff rather than as a Tuesday.
        self.assertEqual(
            {"6", "8"},
            majors,
            "the ffmpeg majors CI covers changed; update docs/VALIDATION.md's "
            "'Which ffmpeg the profiles assume' in the same commit",
        )

    def test_desktop_libraries_are_build_dependencies_not_server_runtime(self):
        self.assertIn("libgtk-4-dev libdbus-1-dev", read("docker/Dockerfile.rust-gate"))
        for path in (".forgejo/workflows/ci.yml", ".forgejo/workflows/effort-ci.yml",
                     ".forgejo/workflows/main-fast-lane.yml"):
            with self.subTest(workflow=path):
                job = workflow_job_blocks(path)["rust_compile"]
                steps = workflow_step_blocks(job)
                self.assertIn("/noirr/plurx-rust-gate@sha256:", job)
                self.assertIn("Require the gate image built from this tree", steps)
                restore = steps["Restore persistent runner workspace ownership"]
                self.assertIn("if: always()", restore)
                self.assertIn('chown -R "$owner" "$GITHUB_WORKSPACE"', restore)
        dockerfile = read("Dockerfile")
        ci_stage = dockerfile.split("FROM runtime-assets AS ci", 1)[1].split(
            "FROM runtime-assets AS runtime", 1)[0]
        self.assertIn("libgtk-4-dev libdbus-1-dev", ci_stage)
        self.assertNotIn("libgtk-4-dev", dockerfile.split("FROM runtime-assets AS ci", 1)[0])
        self.assertNotIn("libgtk-4-dev", dockerfile.split("FROM runtime-assets AS runtime", 1)[1])
        self.assertIn("cargo build --locked --release -p plurxd", dockerfile)
        unit = workflow_job_blocks(".forgejo/workflows/ci.yml")["check"]
        self.assertIn('desktop: "true"', unit)
        self.assertLess(unit.index("uses: ./.github/actions/rust-native-deps"),
                        unit.index("run: make ci-rust-gate"))
        adapter = read(".github/actions/rust-native-deps/action.yml")
        self.assertIn("if: inputs.desktop == 'true'", adapter)
        self.assertIn("pkg-config --exists 'gtk4 >= 4.0' dbus-1", adapter)

    def test_container_rust_jobs_supply_openssl_before_compilation(self):
        ci_stage = read("Dockerfile").split("FROM runtime-assets AS ci", 1)[1].split(
            "FROM runtime-assets AS runtime", 1
        )[0]
        self.assertIn("libssl-dev", ci_stage)
        jobs = workflow_job_blocks(".forgejo/workflows/ci.yml")
        checked = set()
        for name, block in jobs.items():
            # Only job containers execute native dependency actions. The coverage
            # host passes the same image to scripts/unit-coverage instead.
            if not re.search(r"(?m)^    container:", block):
                continue
            if "/noirr/plurx-ci@sha256:" not in block:
                continue
            # The image is also the environment of the general lane's policy,
            # scope and verdict jobs; those compile nothing.
            if "rust-toolchain@" not in block:
                continue
            with self.subTest(job=name):
                dependency = "uses: ./.github/actions/rust-native-deps"
                self.assertIn(dependency, block)
                # Provision before the first compiler-capable local action.
                self.assertLess(block.index(dependency), block.index("uses: ./.github/actions/ffmpeg"))
                checked.add(name)
        self.assertEqual(checked, {"check", "cluster_daemon", "web_layout", "vod_web"})
        action = read(".github/actions/rust-native-deps/action.yml")
        self.assertIn("pkg-config --exists openssl", action)
        self.assertIn("#include <openssl/ssl.h>", action)
        self.assertIn("OPENSSL_init_ssl", action)
        self.assertIn('"$probe/openssl"', action)

    def test_m5_shipped_ffmpeg_jobs_use_one_digest_and_keep_burst_coverage(self):
        dockerfile = read("Dockerfile")
        self.assertIn("FROM runtime-assets AS ci", dockerfile)
        ci_stage = dockerfile.split("FROM runtime-assets AS ci", 1)[1].split(
            "FROM runtime-assets AS runtime", 1
        )[0]
        self.assertIn("COPY LICENSE NOTICE THIRD-PARTY-NOTICES.md /usr/share/doc/plurx/", ci_stage)
        self.assertIn("COPY licenses/ /usr/share/doc/plurx/licenses/", ci_stage)
        self.assertIn("PLAYWRIGHT_BROWSERS_PATH=/opt/playwright-browsers", dockerfile)
        self.assertLess(
            dockerfile.index("PLAYWRIGHT_BROWSERS_PATH=/opt/playwright-browsers"),
            dockerfile.index("python3 -m playwright install --with-deps chromium"),
        )
        self.assertIn("PLURX_FFMPEG=/usr/lib/jellyfin-ffmpeg/ffmpeg", dockerfile)
        self.assertIn("/usr/local/bin/ffmpeg", dockerfile)

        jobs = workflow_job_blocks(".forgejo/workflows/ci.yml")
        image = None
        self.assertNotIn("coverage", jobs)
        for name in ("check", "cluster_daemon", "web_layout", "vod_web"):
            with self.subTest(job=name):
                block = jobs[name]
                self.assertNotIn("ffmpeg-6", block)
                self.assertIn('major: "8"', block)
                self.assertIn(
                    "binary: /usr/lib/jellyfin-ffmpeg/ffmpeg", block
                )
                steps = workflow_step_blocks(block)
                capture = steps["Capture mounted runner workspace owner"]
                restore = steps["Restore persistent runner workspace ownership"]
                self.assertIn('dirname -- "$GITHUB_WORKSPACE"', capture)
                self.assertIn('echo "HOST_WORKSPACE_OWNER=$owner"', capture)
                self.assertIn('"${owner%%:*}" = 0', capture)
                self.assertIn('"${owner##*:}" = 0', capture)
                self.assertIn('chown -R "$HOST_WORKSPACE_OWNER"', restore)
                self.assertNotIn('stat -c', restore)
                self.assertIn("    container:\n", block)
                match = re.search(r"(?m)^      image: (.+)$", block)
                self.assertIsNotNone(match)
                pinned = match.group(1)
                self.assertRegex(
                    pinned,
                    r"^\$\{\{ vars\.FLEET_REGISTRY \|\| 'fleet-registry\.unset\.invalid' \}\}"
                    r"/noirr/plurx-ci@sha256:[0-9a-f]{64}$",
                )
                if image is None:
                    image = pinned
                self.assertEqual(image, pinned)
                self.assertIn("      credentials:\n        username: noirr\n", block)
                self.assertIn(
                    "        password: ${{ secrets.CI_REGISTRY_PULL_TOKEN }}", block
                )
                self.assertNotIn("secrets.LOCAL_REGISTRY_TOKEN", block.split("    steps:", 1)[0])

        fast = workflow_job_blocks(".forgejo/workflows/main-fast-lane.yml")[
            "rust_compile"
        ]
        self.assertIn("/noirr/plurx-rust-gate@sha256:", fast)
        self.assertIn("FROM ubuntu:24.04@sha256:", read("docker/Dockerfile.rust-gate"))
        self.assertIn('major: "6"', fast)
        self.assertIn("make fast-rust-gate", fast)
        self.assertNotIn("make unit", fast)
        coverage = jobs["rust_coverage"]
        self.assertIn(f"IMAGE: {image}", coverage)
        self.assertIn("scripts/unit-coverage --qualification --image", coverage)
        campaign = read("scripts/unit_coverage/campaign.py")
        self.assertIn("expected_ffmpeg = 8 if self.qualification else 6", campaign)
        self.assertIn("qualification requires the CI image descriptor-bound ffprobe", campaign)
        action = read(".github/actions/ffmpeg/action.yml")
        self.assertIn('if [ -n "$WANT_BINARY" ]', action)

    def test_ci_flake_ledger_records_real_job_outcomes_and_durations(self):
        script = ROOT / "scripts/ci-flake-report"
        subprocess.run([str(script), "--help"], check=True, stdout=subprocess.PIPE)
        reporter = script.read_text(encoding="utf-8")
        self.assertIn('default="http://forge.lan:3000/api/v1"', reporter)
        self.assertIn('default="noirr/plurx"', reporter)
        self.assertIn('os.environ.get("FORGEJO_TOKEN")', reporter)
        self.assertNotIn("api.github.com", reporter)
        ledger = json.loads(read("validation/ci-flake-ledger.json"))

        self.assertEqual(ledger["schema"], 1)
        self.assertEqual(ledger["repository"], "pjunod/plurx")
        self.assertEqual(ledger["workflow"], "ci.yml")
        self.assertGreaterEqual(ledger["source"]["completed_runs_returned"], 1)
        self.assertTrue(ledger["jobs"])
        self.assertTrue(ledger["summary"])
        for job in ledger["jobs"]:
            self.assertIsInstance(job["conclusion"], str)
            self.assertIsInstance(job["duration_seconds"], (int, float))
            self.assertGreaterEqual(job["duration_seconds"], 0)
            self.assertIsInstance(job["timestamp_anomaly"], bool)

    def test_container_smoke_keeps_non_root_state_port_and_cleanup_contracts(self):
        smoke = read("scripts/container-smoke")
        subprocess.run(["sh", "-n", str(ROOT / "scripts/container-smoke")], check=True)
        self.assertIn('data_volume="$(docker volume create)"', smoke)
        self.assertIn('--mount "type=volume,src=$data_volume,dst=/var/lib/plurx,volume-nocopy"', smoke)
        self.assertIn("chown plurx /var/lib/plurx && chmod 0700 /var/lib/plurx", smoke)
        self.assertIn('docker volume rm "$data_volume"', smoke)
        self.assertNotIn("chmod 0777", smoke)
        self.assertIn("trap cleanup EXIT", smoke)
        self.assertIn("trap 'exit 143' TERM", smoke)
        self.assertIn("--publish 127.0.0.1:0:32400", smoke)
        self.assertIn('container_user="$(docker image inspect', smoke)
        self.assertIn('if [ "$container_user" != "plurx" ]', smoke)
        self.assertIn("--user 0:0", smoke)
        self.assertEqual(len(re.findall(r'docker port "\$name" 32400/tcp', smoke)), 2)
        self.assertIn('PLURX_CONTAINER_READY_TIMEOUT_SECONDS:-60', smoke)
        self.assertIn('curl -fsS --max-time 2 "$base/readyz"', smoke)
        self.assertIn("wait_ready 'on startup'", smoke)
        self.assertIn("wait_ready 'after stop/start'", smoke)
        package = workflow_job_blocks(".forgejo/workflows/ci.yml")["package_smoke"]
        matrix = package.split("          - arch:", 2)
        self.assertIn("ready_timeout_seconds: 60", matrix[1])
        self.assertIn("ready_timeout_seconds: 120", matrix[2])
        steps = workflow_step_blocks(package)
        self.assertIn("PLURX_CONTAINER_READY_TIMEOUT_SECONDS: ${{ matrix.ready_timeout_seconds }}",
                      steps["Verify architecture, identity, and stop/start runtime"])
        self.assertIn('curl -fsS "$base/metrics"', smoke)
        self.assertNotRegex(smoke, r"curl [^\n]+\| grep -q")
        self.assertIn('test "$instance_before" = "$instance_after"', smoke)

    def test_container_restore_smoke_drills_backup_and_offline_restore(self):
        # K-01 M4: the packaged image backs up a running instance through the
        # operator CLI, verifies and restores the artefact offline into an
        # empty second volume, and the restored instance keeps its identity,
        # users, tokens and libraries. The container lane runs it after the
        # stop/start smoke, and `make container-smoke` runs both.
        drill = read("scripts/container-restore-smoke")
        subprocess.run(
            ["sh", "-n", str(ROOT / "scripts/container-restore-smoke")], check=True
        )
        self.assertIn("trap cleanup EXIT", drill)
        self.assertIn("trap 'exit 143' TERM", drill)
        self.assertIn("--publish 127.0.0.1:0:32400", drill)
        self.assertIn("--user 0:0", drill)
        self.assertIn("plurxd cluster backup", drill)
        self.assertIn("plurx-native-backup-*)", drill)
        self.assertIn('test "$backup_backend" = sqlite', drill)
        self.assertIn('test "$backup_instance" = "$instance_source"', drill)
        self.assertIn("--token-file /tmp/restore-smoke.token", drill)
        self.assertIn("umask 077", drill)
        self.assertNotIn("--token ", drill)
        self.assertNotIn("docker exec -e", drill)
        self.assertNotIn("Bearer $", drill)
        self.assertIn("chown plurx /source /restored && chmod 0700 /source /restored", drill)
        self.assertNotIn("chmod 0777", drill)
        self.assertIn('restore --verify --archive "/source/backups/$archive"', drill)
        self.assertIn(
            'restore --archive "/source/backups/$archive" --data-dir /var/lib/plurx', drill
        )
        self.assertIn('docker stop --time 10 "$source_name"', drill)
        self.assertIn("a second restore over the restored data directory was accepted", drill)
        self.assertIn('test "$instance_source" = "$instance_restored"', drill)
        self.assertIn('"$restored_base/api/v1/auth/login"', drill)
        self.assertIn('"$restored_base/api/v1/libraries"', drill)
        self.assertNotRegex(drill, r"curl [^\n]+\| grep -q")

        makefile = read("Makefile")
        target = makefile.split("container-smoke: docker", 1)[1].split("\n\n", 1)[0]
        self.assertIn("@scripts/container-smoke plurx/plurxd:latest", target)
        self.assertIn("@scripts/container-restore-smoke plurx/plurxd:latest", target)
        workflow = read(".forgejo/workflows/ci.yml")
        package = workflow.split("  package_smoke:", 1)[1].split("\n  publish:", 1)[0]
        self.assertLess(
            package.index('scripts/container-smoke "$IMAGE"'),
            package.index('run: scripts/container-restore-smoke "$IMAGE"'),
        )

    def test_container_restore_smoke_keeps_secrets_off_every_command_line(self):
        # K-01 M4 review of #542: the drill's passwords and bearer tokens must
        # not appear in any process's argv (curl, the host `docker` client, or a
        # `docker exec -e` environment, which is argv to the client and is
        # recorded on the exec instance). Run the real script against recording
        # `docker` and `curl` stand-ins that emulate just enough of the image
        # and the API, and inspect every argv they were given.
        admin_token = "SECRET-admin-token-4b1d"
        tokens = {
            "admin": admin_token,
            "viewer": "SECRET-viewer-token-77c2",
            "relogin": "SECRET-relogin-token-90ae",
        }
        stub = textwrap.dedent(
            f"""\
            #!{sys.executable}
            import json, os, pathlib, sys
            state = pathlib.Path(os.environ["RESTORE_SMOKE_STUB_STATE"])
            name = pathlib.Path(sys.argv[0]).name
            args = sys.argv[1:]
            with open(state / "argv.jsonl", "a") as log:
                log.write(json.dumps([name, *args]) + "\\n")
            TOKENS = {json.dumps(tokens)}

            def docker():
                verb = args[0]
                if args == ["volume", "create"]:
                    counter = state / "volume-count"
                    count = 1 + (int(counter.read_text()) if counter.exists() else 0)
                    counter.write_text(str(count))
                    print(f"smoke-data-{{count}}")
                elif verb == "port":
                    print("127.0.0.1:4" + ("1" if "source" in args[1] else "2") + "000")
                elif verb == "exec" and "-i" in args:
                    (state / "exec-stdin").write_bytes(sys.stdin.buffer.read())
                elif verb == "exec" and "cluster" in args and "backup" in args:
                    delivered = (state / "exec-stdin").read_text().strip()
                    if "--token-file" not in args or delivered != TOKENS["admin"]:
                        sys.exit(2)
                    print('{{"status": "ok", "path": '
                          '"/var/lib/plurx/backups/plurx-native-backup-20260926T000000Z-stub",'
                          ' "manifest": {{"storage_backend": "sqlite", "instance_id": "stub-instance"}}}}')
                elif verb == "run" and "--data-dir" in args:
                    marker = state / "restored"
                    if marker.exists():
                        sys.exit(1)
                    marker.touch()

            def curl():
                headers, body, url, it = [], None, None, iter(args)
                for arg in it:
                    if arg == "-H":
                        value = next(it)
                        if value.startswith("@"):
                            headers += pathlib.Path(value[1:]).read_text().splitlines()
                        else:
                            headers.append(value)
                    elif arg in ("--data", "--data-binary", "-d"):
                        value = next(it)
                        body = (pathlib.Path(value[1:]).read_text()
                                if value.startswith("@") else value)
                    elif not arg.startswith("-"):
                        url = arg
                path = "/" + url.split("/", 3)[3]
                bearer = {{h.split("Bearer ", 1)[1].strip() for h in headers
                          if h.lower().startswith("authorization: bearer ")}}
                admin = {{TOKENS["admin"], TOKENS["relogin"]}}
                if path == "/readyz":
                    print("ok")
                elif path == "/api/v1/server":
                    print('{{"instance_id": "stub-instance"}}')
                elif path == "/api/v1/setup":
                    print(json.dumps({{"token": TOKENS["admin"]}}))
                elif path == "/api/v1/auth/login":
                    user = json.loads(body)
                    if not user.get("password"):
                        sys.exit(22)
                    key = "viewer" if user["username"] == "restore-viewer" else "relogin"
                    print(json.dumps({{"token": TOKENS[key]}}))
                elif path in ("/api/v1/users", "/api/v1/libraries"):
                    if not bearer & admin:
                        sys.exit(22)
                    print('[{{"name": "Restore Smoke Movies"}}]' if body is None else "{{}}")
                else:
                    sys.exit(22)

            docker() if name == "docker" else curl()
            """
        )
        with tempfile.TemporaryDirectory() as temporary:
            temporary_path = Path(temporary)
            stubs = temporary_path / "bin"
            state = temporary_path / "state"
            scratch = temporary_path / "tmp"
            for directory in (stubs, state, scratch):
                directory.mkdir()
            for name in ("docker", "curl"):
                (stubs / name).write_text(stub)
                (stubs / name).chmod(0o755)
            result = subprocess.run(
                ["sh", str(ROOT / "scripts/container-restore-smoke"), "stub-image"],
                cwd=ROOT,
                env=dict(
                    os.environ,
                    PATH=f"{stubs}:{os.environ['PATH']}",
                    TMPDIR=str(scratch),
                    RESTORE_SMOKE_STUB_STATE=str(state),
                ),
                text=True,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                timeout=60,
            )
            invocations = [
                json.loads(line)
                for line in (state / "argv.jsonl").read_text().splitlines()
            ]
            secrets = [*tokens.values(), "restore-smoke-admin-", "restore-smoke-viewer-"]
            leaks = [
                " ".join(argv)
                for argv in invocations
                if any(secret in arg for arg in argv for secret in secrets)
            ]
            self.assertEqual([], leaks, "a secret reached a command line")
            self.assertEqual(0, result.returncode, result.stderr)
            self.assertIn("container restore smoke passed", result.stdout)
            created = [args for args in invocations if args[:2] == ["docker", "create"]]
            self.assertEqual(2, len(created))
            self.assertIn("type=volume,src=smoke-data-1,dst=/var/lib/plurx,volume-nocopy", created[0])
            self.assertIn("type=volume,src=smoke-data-2,dst=/var/lib/plurx,volume-nocopy", created[1])
            self.assertTrue(all("--user" not in args for args in created))
            restores = [
                args for args in invocations
                if args[:2] == ["docker", "run"] and "--data-dir" in args
            ]
            self.assertEqual(2, len(restores))
            for args in restores:
                self.assertIn("type=volume,src=smoke-data-1,dst=/source,readonly,volume-nocopy", args)
                self.assertIn("type=volume,src=smoke-data-2,dst=/var/lib/plurx,volume-nocopy", args)
            for volume in ("smoke-data-1", "smoke-data-2"):
                self.assertIn(["docker", "volume", "rm", volume], invocations)
            # The stand-ins only answer authenticated calls when the bearer
            # arrived through a header file, and the in-container token file
            # received exactly the admin token over stdin.
            self.assertEqual(admin_token, (state / "exec-stdin").read_text().strip())
            self.assertTrue(
                any(argv[:2] == ["docker", "exec"] and "backup" in argv for argv in invocations)
            )
            self.assertEqual([], list(scratch.iterdir()), "the drill left scratch state")

    def test_perf_report_counts_copy_video_as_a_real_session(self):
        namespace = runpy.run_path(str(ROOT / "scripts/perf-report"))
        lines = []
        logs = [
            {"message": "transcode ffmpeg args: encoder=software pipeline=cpu"},
            {"message": "copy-video HLS ffmpeg args: -c:v copy"},
        ]

        namespace["log_section"](lines.append, logs, {}, None)

        report = "\n".join(lines)
        self.assertIn("1 transcode · 1 copy-video", report)
        self.assertIn("most recent copy-video command", report)

    def test_android_player_renders_the_marker_display_label(self):
        player = read(
            "clients/android/app/src/main/java/tv/plurx/app/player/PlayerScreen.kt"
        )

        self.assertIn("Text(activeMarker.displayLabel", player)


if __name__ == "__main__":
    unittest.main()
