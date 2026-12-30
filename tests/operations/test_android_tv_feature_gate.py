"""The built APK must require only features Google TVs advertise.

The fixtures are real `aapt2 dump badging` / `xmltree` output from
`:app:assembleDebug`: `badging-current.txt` from the manifest as it is, and
`*-portrait-implied.*` from the same build with its
`android.hardware.screen.portrait` declaration removed, which is how Play came
to report Cinema incompatible with Google TVs.
"""

from __future__ import annotations

import contextlib
import importlib.machinery
import importlib.util
import io
from pathlib import Path
import re
import unittest

from validation.ci_scope import scope_for_paths
from validation.runner import load_catalog

ROOT = Path(__file__).resolve().parents[2]
FIXTURES = Path(__file__).resolve().parent / "android-tv-feature-fixtures"
_loader = importlib.machinery.SourceFileLoader("android_tv_feature_gate", str(ROOT / "scripts/android-tv-feature-gate"))
_spec = importlib.util.spec_from_loader(_loader.name, _loader)
gate = importlib.util.module_from_spec(_spec)
_loader.exec_module(gate)

CURRENT = (FIXTURES / "badging-current.txt").read_text(encoding="utf-8")
PORTRAIT = (FIXTURES / "badging-portrait-implied.txt").read_text(encoding="utf-8")
TREE = (FIXTURES / "manifest-tree-portrait-implied.txt").read_text(encoding="utf-8")
SCANNER = "com.google.mlkit.vision.codescanner.internal.GmsBarcodeScanningDelegateActivity"


def with_feature_lines(*lines: str) -> str:
    assert "feature-group: label=''\n" in CURRENT, "fixture lost its feature-group anchor"
    return CURRENT.replace("feature-group: label=''\n", "feature-group: label=''\n" + "".join(f"  {l}\n" for l in lines))


class AndroidTvFeatureGate(unittest.TestCase):
    def test_current_build_passes(self) -> None:
        self.assertEqual(gate.violations(CURRENT, TREE), [])

    def test_portrait_implied_by_a_library_activity_fails_and_names_it(self) -> None:
        found = gate.violations(PORTRAIT, TREE)
        self.assertEqual(len(found), 1, found)
        self.assertIn("android.hardware.screen.portrait", found[0])
        self.assertIn(SCANNER, found[0])

    def test_permission_implied_feature_names_the_permission(self) -> None:
        badging = with_feature_lines(
            "uses-feature: name='android.hardware.camera'",
            "uses-implied-feature: name='android.hardware.camera' reason='requested android.permission.CAMERA permission'",
        )
        found = gate.violations(badging, TREE)
        self.assertEqual(len(found), 1, found)
        self.assertIn("android.hardware.camera", found[0])
        self.assertIn("permission android.permission.CAMERA", found[0])

    def test_explicit_required_feature_points_at_the_merger_report(self) -> None:
        found = gate.violations(with_feature_lines("uses-feature: name='android.hardware.telephony'"), TREE)
        self.assertEqual(len(found), 1, found)
        self.assertIn("android.hardware.telephony", found[0])
        self.assertIn("manifest-merger", found[0])

    def test_features_google_tvs_advertise_pass(self) -> None:
        badging = with_feature_lines(
            "uses-feature: name='android.hardware.screen.landscape'",
            "uses-feature: name='android.software.leanback_only'",
        )
        self.assertEqual(gate.violations(badging, TREE), [])

    def test_only_portrait_locked_activities_are_named(self) -> None:
        self.assertEqual(gate.portrait_activities(TREE), [SCANNER])

    def test_cli_exit_codes(self) -> None:
        def run(name: str) -> int:
            with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(io.StringIO()):
                return gate.main(["--badging", str(FIXTURES / name),
                                  "--manifest-tree", str(FIXTURES / "manifest-tree-portrait-implied.txt")])

        self.assertEqual(run("badging-current.txt"), 0)
        self.assertEqual(run("badging-portrait-implied.txt"), 1)
        self.assertEqual(run("manifest-tree-portrait-implied.txt"), 1, "non-badging input must not pass")


class AndroidTvFeatureGateWiring(unittest.TestCase):
    """The gate runs on the APKs the lane and releases already build."""

    def recipe(self, target: str) -> str:
        makefile = (ROOT / "Makefile").read_text(encoding="utf-8")
        match = re.search(rf"(?m)^{re.escape(target)}:.*\n((?:\t.*\n)+)", makefile)
        self.assertIsNotNone(match, target)
        return match.group(1)

    def test_fast_android_compile_gates_the_debug_apk(self) -> None:
        lane = (ROOT / ".forgejo/workflows/main-fast-lane.yml").read_text(encoding="utf-8")
        job = lane[lane.index("  android_compile:"):lane.index("  promotion_gate:")]
        self.assertRegex(job, r"(?m)^\s+run: make android$")
        self.assertIn(
            ":app:assembleDebug && python3 /workspace/scripts/android-tv-feature-gate app/build/outputs/apk/debug/app-debug.apk",
            self.recipe("android"),
        )

    def test_changing_the_gate_runs_the_fast_android_compile(self) -> None:
        scope = scope_for_paths(load_catalog(), ("scripts/android-tv-feature-gate",))
        self.assertTrue(scope["android_jvm"])

    def test_release_builds_gate_the_signed_apk(self) -> None:
        self.assertIn(
            "sign-android-release && python3 /workspace/scripts/android-tv-feature-gate app/build/outputs/apk/release/app-release.apk",
            self.recipe("android-release"),
        )
        ship = (ROOT / "scripts/ship-physical").read_text(encoding="utf-8")
        self.assertIn('python3 "$WORKTREE/scripts/android-tv-feature-gate" "$APK"', ship)


if __name__ == "__main__":
    unittest.main()
