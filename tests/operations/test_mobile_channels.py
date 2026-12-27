"""Exercise release selection and the real controller command without stores."""

from __future__ import annotations

import fcntl
import contextlib
import io
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import unittest
from unittest.mock import patch

from validation.mobile_versions import APPLE_RELEASE_FILES, BUNDLED_RELEASE_FILES
from validation.mobile_channels import (
    changed_platforms,
    main,
    pinned_source,
    platforms_for_paths,
    releasable_platforms,
    release,
)

ROOT = Path(__file__).resolve().parents[2]


class MobileChannelsCase(unittest.TestCase):
    def setUp(self) -> None:
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name).resolve()
        self.source = self.root / "source"
        self.source.mkdir()
        self.run_git("init", "-b", "main")
        self.run_git("config", "user.name", "Test")
        self.run_git("config", "user.email", "test@example.invalid")
        self.run_git("remote", "add", "origin", str(self.source))
        self.base = self.commit("README.md")
        self.ansible = self.root / "ansible"
        self.ansible.mkdir()
        (self.ansible / "mobile-channels.yml").touch()
        (self.ansible / "inventory.yml").touch()
        self.bin = self.root / "bin"
        self.bin.mkdir()
        fake = self.bin / "ansible-playbook"
        fake.write_text(
            "#!/usr/bin/env python3\nimport json, os, sys\n"
            "from pathlib import Path\n"
            "Path(os.environ['CAPTURE']).write_text(json.dumps(sys.argv[1:]))\n"
            "sys.exit(int(os.environ.get('PLAY_EXIT', '0')))\n"
        )
        fake.chmod(0o755)
        self.env = patch.dict(os.environ, {
            "PLURX_MOBILE_SOURCE_REPO": str(self.source),
            "PLURX_ANSIBLE_DIR": str(self.ansible),
            "PLURX_ANSIBLE_INVENTORY": str(self.ansible / "inventory.yml"),
            "PLURX_MOBILE_STATE_DIR": str(self.root / "state"),
            "PLURX_MOBILE_VARS_FILE": "",
            "CAPTURE": str(self.root / "command.json"),
            "PATH": str(self.bin) + os.pathsep + os.environ["PATH"],
        })
        self.env.start()
        self.addCleanup(self.env.stop)

    def run_git(self, *args: str) -> str:
        return subprocess.check_output(
            ["git", "-C", str(self.source), *args], text=True, stderr=subprocess.PIPE
        ).strip()

    def commit(self, path: str, text: str | None = None) -> str:
        target = self.source / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(path if text is None else text)
        self.run_git("add", ".")
        self.run_git("commit", "-m", "fixture")
        return self.run_git("rev-parse", "HEAD")

    def bump(self, platform: str, build: int) -> str:
        if platform == "apple":
            return self.commit("clients/apple/project.yml", f'CURRENT_PROJECT_VERSION: "{build}"\n')
        return self.commit("clients/android/app/build.gradle.kts", f"versionCode = {build}\n")

    def scope(self, base: str, head: str) -> tuple[list[str], str]:
        err = io.StringIO()
        with contextlib.redirect_stderr(err):
            platforms = releasable_platforms(self.source, head, changed_platforms(self.source, base, head))
        return platforms, err.getvalue()

    def test_selection_uses_the_complete_range_and_ignores_tests_and_docs(self) -> None:
        self.commit("clients/apple/Sources/Shared/Player.swift")
        self.commit("clients/android/app/src/main/AndroidManifest.xml")
        head = self.commit("docs/PUBLISHING.md")
        self.assertEqual(changed_platforms(self.source, self.base, head), ["ios", "tvos", "android"])
        self.assertEqual(platforms_for_paths(("clients/apple/Tests/PlayerTests.swift", "docs/PUBLISHING.md")), [])

    def test_removed_or_renamed_mobile_source_still_selects_release(self) -> None:
        old = self.commit("clients/android/app/src/main/old.kt")
        self.run_git("mv", "clients/android/app/src/main/old.kt", "old.kt")
        self.run_git("commit", "-m", "move source out of app")
        self.assertEqual(changed_platforms(self.source, old, self.run_git("rev-parse", "HEAD")), ["android"])

    def test_build_metadata_selects_its_platform(self) -> None:
        self.assertEqual(platforms_for_paths(("clients/apple/project.yml",)), ["ios", "tvos"])
        self.assertEqual(platforms_for_paths(("clients/android/app/build.gradle.kts",)), ["android"])

    def test_files_bundled_from_outside_the_clients_select_the_platforms_that_ship_them(self) -> None:
        project = (ROOT / "clients/apple/project.yml").read_text().split("\nschemes:\n")[0]
        blocks = dict(re.findall(r"(?ms)^  (plurx-\w+):\n(.*?)(?=^  \S|\Z)", project))
        shipped: dict[str, set[str]] = {}
        for target, platform in (("plurx-iOS", "ios"), ("plurx-tvOS", "tvos"), ("plurx-tvOSTopShelf", "tvos")):
            for path in re.findall(r"- path: \.\./\.\./(\S+)", blocks[target]):
                shipped.setdefault(path, set()).add(platform)
            entitlements = re.search(r"CODE_SIGN_ENTITLEMENTS: (\S+)", blocks[target])
            self.assertIn(f"clients/apple/{entitlements[1]}", APPLE_RELEASE_FILES)
        gradle = (ROOT / "clients/android/app/build.gradle.kts").read_text()
        for folder, names in re.findall(
            r'sourceDirectory\.set\(layout\.projectDirectory\.dir\("\.\./\.\./\.\./([^"]+)"\)\)\s+'
            r"assetNames\.set\(listOf\(([^)]*)\)\)", gradle):
            for name in re.findall(r'"([^"]+)"', names):
                shipped.setdefault(f"{folder}/{name}", set()).add("android")
        self.assertEqual(shipped, {path: set(platforms) for path, platforms in BUNDLED_RELEASE_FILES.items()})
        self.assertEqual(platforms_for_paths(("crates/plurxd/src/web/reader.js",)), ["ios", "android"])

    def test_first_upload_selects_only_existing_mobile_sources_and_invalid_revision_fails(self) -> None:
        self.assertEqual(changed_platforms(self.source, "0" * 40, self.base, first_upload=True), [])
        head = self.commit("clients/apple/Sources/Shared/Player.swift")
        self.assertEqual(changed_platforms(self.source, "0" * 40, head, first_upload=True), ["ios", "tvos"])
        with self.assertRaises(ValueError):
            changed_platforms(self.source, "--option", self.base)

    def test_queued_release_includes_newer_main_and_enforces_internal_track(self) -> None:
        trigger = self.bump("apple", 2)
        self.bump("android", 2)
        with patch.dict(os.environ, {"PLURX_MOBILE_VARS_FILE": str(self.root / "local vars.yml")}):
            release(self.base, trigger)
        command = json.loads((self.root / "command.json").read_text())
        variables = json.loads(command[-1])
        self.assertEqual(variables["mobile_release_channels_apps"], ["cinema"])
        self.assertEqual(variables["mobile_release_channels_platforms"], ["ios", "tvos", "android"])
        self.assertEqual(variables["mobile_release_channels_android_track"], "internal")
        self.assertIs(variables["mobile_release_channels_upload"], True)
        self.assertEqual(command[-4:-2], ["-e", "@" + str(self.root / "local vars.yml")])
        head = self.run_git("rev-parse", "HEAD")
        pin = Path(variables["mobile_release_repositories"]["cinema"]["source_path"])
        self.assertEqual(pin, self.root / "state" / "pinned-source.git")
        self.assertEqual(subprocess.check_output(["git", "-C", str(pin), "rev-parse", "main"], text=True).strip(), head)
        self.assertEqual(variables["mobile_release_expected_commits"], {"cinema": head})

    def receipt(self, platform: str, build: int, commit: str) -> None:
        state = self.root / "state"
        state.mkdir(exist_ok=True)
        (state / f"cinema-tv.plurx.app-{platform}-track-1.0.0-{build}.json").write_text(json.dumps({
            "app": "cinema", "platform": platform, "build": str(build), "commit": commit, "outcome": "uploaded",
        }))

    def published(self, head: str) -> list[str]:
        """Run a scheduled release and record its uploads as the controller would."""
        capture = self.root / "command.json"
        capture.unlink(missing_ok=True)
        with contextlib.redirect_stdout(io.StringIO()):
            release("", head)
        if not capture.exists():
            return []
        variables = json.loads(json.loads(capture.read_text())[-1])
        commit = variables["mobile_release_expected_commits"]["cinema"]
        for platform in variables["mobile_release_channels_platforms"]:
            self.receipt(platform, int(self.run_git("rev-list", "--count", commit)), commit)
        return variables["mobile_release_channels_platforms"]

    def test_runs_queued_behind_one_change_upload_it_once(self) -> None:
        start = self.commit("scripts/build-number", "#!/usr/bin/env python3\n")
        android = self.commit("clients/android/app/src/main/One.kt")
        apple = self.commit("clients/apple/Sources/Player.swift")
        # The run was queued before the Apple change and publishes it too.
        self.assertEqual(self.published(android), ["ios", "tvos", "android"])
        self.commit("crates/server.rs")
        self.assertEqual(self.published(apple), [])
        later = self.commit("clients/android/app/src/main/Two.kt")
        self.assertEqual(self.published(later), ["android"])

    def test_a_failed_upload_goes_out_with_the_next_mobile_release(self) -> None:
        start = self.commit("scripts/build-number", "#!/usr/bin/env python3\n")
        for platform in ("ios", "tvos", "android"):
            self.receipt(platform, 2, start)
        apple = self.commit("clients/apple/Sources/Player.swift")
        with patch.dict(os.environ, {"PLAY_EXIT": "9"}), self.assertRaises(subprocess.CalledProcessError):
            self.published(apple)
        # iOS got through before the failure; tvOS did not.
        self.receipt("ios", 3, apple[:10])
        android = self.commit("clients/android/app/src/main/One.kt")
        self.assertEqual(self.published(android), ["tvos", "android"])

    def test_an_upload_from_outside_main_does_not_count_as_published(self) -> None:
        start = self.commit("scripts/build-number", "#!/usr/bin/env python3\n")
        self.run_git("switch", "-q", "-c", "side")
        self.receipt("ios", 99, self.commit("clients/apple/Sources/Player.swift"))
        self.run_git("switch", "-q", "main")
        apple = self.commit("clients/apple/Sources/Player.swift", "main's own")
        self.assertEqual(self.published(apple), ["ios", "tvos"])

    def test_manual_recovery_uses_its_own_baseline_despite_a_receipt(self) -> None:
        start = self.commit("scripts/build-number", "#!/usr/bin/env python3\n")
        apple = self.commit("clients/apple/Sources/Player.swift")
        self.assertEqual(self.published(apple), ["ios", "tvos"])
        (self.root / "command.json").unlink()
        release(start, apple)
        command = json.loads((self.root / "command.json").read_text())
        self.assertEqual(json.loads(command[-1])["mobile_release_channels_platforms"], ["ios", "tvos"])

    def test_store_failure_is_not_reported_as_success(self) -> None:
        head = self.bump("android", 2)
        with patch.dict(os.environ, {"PLAY_EXIT": "9"}):
            with self.assertRaises(subprocess.CalledProcessError):
                release(self.base, head)

    def test_apple_only_update_never_builds_or_submits_android(self) -> None:
        self.commit("clients/apple/Sources/Shared/Player.swift")
        head = self.bump("apple", 2)
        release(self.base, head)
        command = json.loads((self.root / "command.json").read_text())
        self.assertEqual(json.loads(command[-1])["mobile_release_channels_platforms"], ["ios", "tvos"])

    def test_android_only_update_never_builds_or_submits_apple(self) -> None:
        self.commit("clients/android/app/src/main/AndroidManifest.xml")
        head = self.bump("android", 2)
        release(self.base, head)
        command = json.loads((self.root / "command.json").read_text())
        self.assertEqual(json.loads(command[-1])["mobile_release_channels_platforms"], ["android"])

    def test_manual_retry_requires_a_real_change_baseline(self) -> None:
        with self.assertRaisesRegex(ValueError, "full commit SHAs"):
            release("main", self.base)
        with self.assertRaisesRegex(ValueError, "real ancestor commit"):
            release("0" * 40, self.base)
        self.assertFalse((self.root / "command.json").exists())

    def test_merges_between_runs_go_out_together_once(self) -> None:
        self.commit("scripts/build-number", "#!/usr/bin/env python3\n")
        self.commit("clients/apple/Sources/Player.swift")
        first = self.commit("clients/android/app/src/main/One.kt")
        self.assertEqual(self.published(first), ["ios", "tvos", "android"])
        self.assertEqual(self.published(first), [])
        self.commit("clients/apple/Sources/A.swift")
        self.commit("crates/server.rs")
        self.commit("clients/apple/Sources/B.swift")
        second = self.commit("docs/PUBLISHING.md")
        self.assertEqual(self.published(second), ["ios", "tvos"])
        self.assertEqual(self.published(second), [])

    def test_scheduled_and_manual_runs_reach_the_release_without_a_baseline(self) -> None:
        head = self.commit("docs/PUBLISHING.md")
        for event in ("schedule", "workflow_dispatch"):
            with self.subTest(event=event), patch.dict(os.environ, {
                "GITHUB_REF": "refs/heads/main", "GITHUB_EVENT_NAME": event, "MOBILE_BASE": "", "MOBILE_SHA": head,
            }), patch("sys.argv", ["mobile_channels", "release"]), patch(
                "validation.mobile_channels.release") as run:
                self.assertEqual(main(), 0)
                run.assert_called_once_with("", head, (), False)

    def test_the_workflow_passes_the_baseline_the_publisher_reads(self) -> None:
        workflow = (ROOT / ".forgejo/workflows/mobile-channels.yml").read_text()
        wiring = dict(re.findall(r"(?m)^          (MOBILE_\w+): \$\{\{ (\S+) \}\}$", workflow))
        self.assertEqual(wiring["MOBILE_BASE"], "inputs.base_sha")
        self.assertEqual(wiring["MOBILE_SHA"], "github.sha")
        self.assertEqual(wiring["MOBILE_PLATFORMS"], "inputs.platforms")
        self.assertEqual(wiring["MOBILE_REBUILD"], "inputs.rebuild")
        self.assertIn('    - cron: "41 */6 * * *"\n', workflow)
        self.assertNotIn("  push:", workflow)
        with patch.dict(os.environ, {
            "GITHUB_REF": "refs/heads/main", "GITHUB_EVENT_NAME": "workflow_dispatch",
            "MOBILE_BASE": self.base, "MOBILE_SHA": self.base,
        }), patch("sys.argv", ["mobile_channels", "release"]), patch("validation.mobile_channels.release") as run:
            self.assertEqual(main(), 0)
            run.assert_called_once_with(self.base, self.base, (), False)

    def asked(self, head: str, *wanted: str, rebuild: bool = False) -> list[str]:
        capture = self.root / "command.json"
        capture.unlink(missing_ok=True)
        with contextlib.redirect_stdout(io.StringIO()):
            release("", head, wanted, rebuild)
        return json.loads(json.loads(capture.read_text())[-1])["mobile_release_channels_platforms"] if capture.exists() else []

    def test_a_request_builds_the_named_platforms_that_changed(self) -> None:
        start = self.commit("scripts/build-number", "#!/usr/bin/env python3\n")
        for platform in ("ios", "tvos", "android"):
            self.receipt(platform, 2, start)
        head = self.commit("clients/apple/Sources/Player.swift")
        self.assertEqual(self.asked(head, "ios", "android"), ["ios"])
        self.assertEqual(self.asked(head, "android"), [])
        self.assertEqual(self.asked(head, "android", rebuild=True), ["android"])
        self.assertEqual(self.asked(head), ["ios", "tvos"])

    def test_a_rebuild_names_known_platforms(self) -> None:
        with self.assertRaisesRegex(ValueError, "names its platforms"):
            release("", self.base, (), True)
        with self.assertRaisesRegex(ValueError, "must be some of"):
            release("", self.base, ("watch",))
        self.assertFalse((self.root / "command.json").exists())

    def test_a_mistyped_rebuild_is_refused_instead_of_ignored(self) -> None:
        with patch.dict(os.environ, {
            "GITHUB_REF": "refs/heads/main", "GITHUB_EVENT_NAME": "workflow_dispatch", "MOBILE_BASE": "",
            "MOBILE_SHA": self.base, "MOBILE_PLATFORMS": "ios", "MOBILE_REBUILD": "yes",
        }), patch("sys.argv", ["mobile_channels", "release"]), patch(
            "validation.mobile_channels.release") as run, contextlib.redirect_stderr(io.StringIO()):
            self.assertEqual(main(), 1)
            run.assert_not_called()

    def test_a_pause_stops_scheduled_runs_and_not_requested_ones(self) -> None:
        state = self.root / "state"
        state.mkdir()
        for paused, event, runs in (({"cinema": ["automatic"]}, "schedule", 0), ({"cinema": ["automatic"]}, "workflow_dispatch", 1),
                                    ({"cinema": ["external"], "effort": ["automatic"]}, "schedule", 1)):
            (state / "pauses.json").write_text(json.dumps(paused))
            with self.subTest(paused=paused, event=event), patch.dict(os.environ, {
                "GITHUB_REF": "refs/heads/main", "GITHUB_EVENT_NAME": event, "MOBILE_BASE": "", "MOBILE_SHA": self.base,
                "MOBILE_PLATFORMS": "ios android", "MOBILE_REBUILD": "true",
            }), patch("sys.argv", ["mobile_channels", "release"]), patch(
                "validation.mobile_channels.release") as run, contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(main(), 0)
                self.assertEqual(run.call_count, runs)
                if runs:
                    run.assert_called_once_with("", self.base, ("ios", "android"), True)

    def test_non_ancestor_baseline_never_invokes_the_publisher(self) -> None:
        other = self.commit("clients/apple/project.yml")
        self.run_git("reset", "--hard", self.base)
        head = self.commit("docs/PUBLISHING.md")
        with self.assertRaises(subprocess.CalledProcessError):
            release(other, head)
        self.assertFalse((self.root / "command.json").exists())

    def test_release_cli_refuses_non_main_push_and_pull_request_events(self) -> None:
        for ref, event in (("refs/heads/topic", "workflow_dispatch"), ("refs/heads/main", "pull_request"), ("refs/heads/main", "push")):
            with self.subTest(ref=ref, event=event), patch.dict(os.environ, {
                "GITHUB_REF": ref, "GITHUB_EVENT_NAME": event,
            }), patch("sys.argv", ["mobile_channels", "release", "--head", self.base]), contextlib.redirect_stderr(io.StringIO()):
                self.assertEqual(main(), 1)
        self.assertFalse((self.root / "command.json").exists())

    def test_non_mobile_push_does_not_invoke_publisher(self) -> None:
        for path in ("docs/PUBLISHING.md", "clients/apple/Tests/PlayerTests.swift",
                     "clients/android/app/src/test/PlayerTest.kt", "crates/plurxd/src/main.rs"):
            with self.subTest(path=path):
                head = self.commit(path)
                release(self.base, head)
                self.assertFalse((self.root / "command.json").exists())

    def test_controller_lock_prevents_overlapping_publishers(self) -> None:
        state = self.root / "state"
        state.mkdir()
        with (state / "publish.lock").open("a") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
            with self.assertRaisesRegex(ValueError, "another mobile"):
                release(self.base, self.base)
        self.assertFalse((self.root / "command.json").exists())

    def test_client_change_without_a_bump_is_skipped_not_failed(self) -> None:
        bumped = self.bump("apple", 2)
        self.bump("android", 2)
        head = self.commit("clients/apple/Sources/Shared/Player.swift")
        platforms, warning = self.scope(bumped, head)
        self.assertEqual(platforms, ["android"])
        self.assertIn("skipping Cinema apple", warning)
        self.assertIn("clients/apple/Sources/Shared/Player.swift", warning)
        platforms, _ = self.scope(self.base, head)
        self.assertEqual(platforms, ["android"])
        only_apple = self.commit("clients/apple/Sources/Shared/Other.swift")
        with contextlib.redirect_stderr(io.StringIO()):
            release(head, only_apple)
        self.assertFalse((self.root / "command.json").exists())

    def test_a_tree_that_derives_build_numbers_selects_by_changed_paths_alone(self) -> None:
        # Once scripts/build-number is in the tree, every main commit has its
        # own derived number, so no platform can be "changed after its last
        # bump"; the stored-counter skip is a legacy-tree rule only.
        self.bump("apple", 2)
        self.bump("android", 2)
        derived = self.commit("scripts/build-number", "#!/usr/bin/env python3\n")
        head = self.commit("clients/apple/Sources/Shared/Player.swift")
        self.assertEqual(self.scope(derived, head), (["ios", "tvos"], ""))
        both = self.commit("clients/android/app/src/main/AndroidManifest.xml")
        self.assertEqual(self.scope(derived, both), (["ios", "tvos", "android"], ""))
        self.assertEqual(self.scope(both, self.commit("docs/PUBLISHING.md"))[0], [])
        release(head, both)
        command = json.loads((self.root / "command.json").read_text())
        self.assertEqual(json.loads(command[-1])["mobile_release_channels_platforms"], ["android"])

    def test_the_derived_rule_reads_the_head_tree_not_the_checkout(self) -> None:
        # A legacy head keeps the stored-counter guard even when the checkout
        # running this job already derives its numbers.
        bumped = self.bump("apple", 2)
        legacy = self.commit("clients/apple/Sources/Shared/Player.swift")
        self.commit("scripts/build-number", "#!/usr/bin/env python3\n")
        platforms, warning = self.scope(bumped, legacy)
        self.assertEqual(platforms, [])
        self.assertIn("skipping Cinema apple", warning)

    def test_merged_bump_counts_even_when_older_than_the_branch_sources(self) -> None:
        # The controller guard took the last non-merge bump commit, so a
        # branch that bumped early and edited sources afterwards was refused
        # after it merged. Main's first-parent history sees one merge.
        self.bump("apple", 2)
        main_tip = self.run_git("rev-parse", "HEAD")
        self.run_git("switch", "-q", "-c", "feature")
        self.bump("apple", 3)
        self.commit("clients/apple/Sources/Shared/Player.swift")
        self.run_git("switch", "-q", "main")
        self.commit("docs/PUBLISHING.md")
        self.run_git("merge", "--no-ff", "-q", "-m", "merge feature", "feature")
        merged = self.run_git("rev-parse", "HEAD")
        platforms, warning = self.scope(main_tip, merged)
        self.assertEqual((platforms, warning), (["ios", "tvos"], ""))
        later = self.commit("clients/apple/Resources/Strings.txt")
        self.assertEqual(self.scope(merged, later)[0], [])

    def test_merges_during_the_build_do_not_move_the_published_commit(self) -> None:
        # The controller fetches origin/main before the build and again before
        # publishing and refuses if they differ; the pin keeps them equal.
        (self.bin / "ansible-playbook").write_text(
            "#!/usr/bin/env python3\nimport json, os, subprocess, sys\n"
            "from pathlib import Path\n"
            "repo = json.loads(sys.argv[-1])['mobile_release_repositories']['cinema']['source_path']\n"
            "def main():\n"
            "    subprocess.run(['git', '-C', repo, 'fetch', '-q', 'origin', '+refs/heads/main:refs/remotes/origin/main'], check=True)\n"
            "    return subprocess.check_output(['git', '-C', repo, 'rev-parse', 'origin/main'], text=True).strip()\n"
            "before = main()\n"
            "tree = os.environ['CAPTURE'] + '.' + before[:12]\n"
            "subprocess.run(['git', '-C', repo, 'worktree', 'add', '-q', '--detach', tree, before], check=True)\n"
            "src = os.environ['PLURX_MOBILE_SOURCE_REPO']\n"
            "subprocess.run(['git', '-C', src, 'commit', '-q', '--allow-empty', '-m', 'merged meanwhile'], check=True)\n"
            "after = main()\n"
            "head = subprocess.check_output(['git', '-C', tree, 'rev-parse', 'HEAD'], text=True).strip()\n"
            "Path(os.environ['CAPTURE']).write_text(json.dumps([before, after, head]))\n"
        )
        head = self.bump("android", 2)
        release(self.base, head)
        before, after, built = json.loads((self.root / "command.json").read_text())
        self.assertEqual((before, after, built), (head, head, head))
        self.assertNotEqual(self.run_git("rev-parse", "HEAD"), head)
        # A later release re-pins to the newer main.
        newer = self.bump("android", 3)
        release(head, newer)
        self.assertEqual(json.loads((self.root / "command.json").read_text())[0], newer)

    def test_controller_with_the_old_guard_is_refused_before_building(self) -> None:
        guard = self.ansible / "library" / "noirr_mobile_release_guard.py"
        guard.parent.mkdir()
        guard.write_text('["log", "-1", "--format=%H", "-G"]\n')
        head = self.bump("android", 2)
        with self.assertRaisesRegex(ValueError, "first-parent"):
            release(self.base, head)
        self.assertFalse((self.root / "command.json").exists())
        guard.write_text('["log", "-1", "--first-parent", "--diff-merges=first-parent", "-G"]\n')
        with contextlib.redirect_stdout(io.StringIO()):
            release(self.base, head)
        self.assertTrue((self.root / "command.json").exists())

    def test_pin_drops_refs_left_by_an_earlier_run(self) -> None:
        state = self.root / "state"
        state.mkdir()
        first = self.bump("android", 2)
        pin = pinned_source(self.source, state, first)
        subprocess.run(["git", "-C", str(pin), "update-ref", "refs/remotes/origin/stale", first], check=True)
        second = self.bump("android", 3)
        pinned_source(self.source, state, second)
        refs = subprocess.check_output(["git", "-C", str(pin), "for-each-ref", "--format=%(refname)"], text=True).split()
        self.assertEqual(refs, ["refs/heads/main"])
        self.assertEqual(subprocess.check_output(["git", "-C", str(pin), "rev-parse", "main"], text=True).strip(), second)

    def test_rewritten_history_does_not_publish_an_unrelated_main(self) -> None:
        trigger = self.commit("clients/apple/project.yml")
        self.run_git("reset", "--hard", self.base)
        with self.assertRaises(subprocess.CalledProcessError):
            release(self.base, trigger)
        self.assertFalse((self.root / "command.json").exists())


if __name__ == "__main__":
    unittest.main()
