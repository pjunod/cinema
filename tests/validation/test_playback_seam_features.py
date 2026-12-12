"""Keep the seam census's test-support classification true for normal builds."""

import tomllib
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
TEST_SUPPORT = "test-support"


def production_feature_uses(manifest, shared_dependencies, seam_crates):
    """Find Cargo declarations that can turn on a seam crate's test support."""
    tables = [("", manifest)]
    tables += [(f"target.{target}.", config) for target, config in manifest.get("target", {}).items()]
    aliases = set()
    for prefix, config in tables:
        for table in ("dependencies", "build-dependencies"):
            for alias, spec in config.get(table, {}).items():
                local = spec if isinstance(spec, dict) else {}
                shared = shared_dependencies[alias] if local.get("workspace") else {}
                inherited = shared if isinstance(shared, dict) else {}
                package = inherited.get("package", local.get("package", alias))
                if package not in seam_crates:
                    continue
                aliases.add(alias)
                if TEST_SUPPORT in local.get("features", ()) or TEST_SUPPORT in inherited.get("features", ()):
                    yield f"[{prefix}{table}] {alias} enables {package}/{TEST_SUPPORT}"

    for feature, enabled in manifest.get("features", {}).items():
        # A test-only feature may forward to another crate's test-only feature.
        # Any other feature that enables it would make that forwarding unsafe.
        if feature == TEST_SUPPORT:
            continue
        for entry in enabled:
            alias, _, forwarded = entry.partition("/")
            if entry == TEST_SUPPORT or (forwarded == TEST_SUPPORT and alias.rstrip("?") in aliases):
                yield f"[features] {feature} enables {entry}"


class PlaybackSeamFeaturesTest(unittest.TestCase):
    def test_workspace_keeps_seam_features_test_only(self):
        root = tomllib.loads((ROOT / "Cargo.toml").read_text())
        workspace = root["workspace"]
        self.assertIn(workspace.get("resolver"), {"2", "3"}, "dev features must resolve separately")
        excluded = {path for pattern in workspace.get("exclude", []) for path in ROOT.glob(pattern)}
        manifests = {
            directory / "Cargo.toml"
            for pattern in workspace["members"]
            for directory in ROOT.glob(pattern)
            if directory not in excluded and (directory / "Cargo.toml").is_file()
        }
        packages = {path: tomllib.loads(path.read_text()) for path in sorted(manifests)}
        seam_crates = {
            manifest["package"]["name"]
            for manifest in packages.values()
            if TEST_SUPPORT in manifest.get("features", {})
        }
        self.assertIn("plurxd-playback", seam_crates)
        violations = [
            f"{path.relative_to(ROOT)}: {violation}"
            for path, manifest in packages.items()
            for violation in production_feature_uses(manifest, workspace.get("dependencies", {}), seam_crates)
        ]
        self.assertEqual(violations, [])

    def test_target_and_workspace_dependencies_cannot_enable_test_support(self):
        manifest = tomllib.loads(
            """
            [build-dependencies]
            seam = { workspace = true }
            [target.'cfg(unix)'.dependencies]
            local = { package = "plurxd-playback", features = ["test-support"] }
            [dev-dependencies]
            dev = { package = "plurxd-playback", features = ["test-support"] }
            """
        )
        shared = {"seam": {"package": "plurxd-playback", "features": ["test-support"]}}
        self.assertEqual(
            list(production_feature_uses(manifest, shared, {"plurxd-playback"})),
            [
                "[build-dependencies] seam enables plurxd-playback/test-support",
                "[target.cfg(unix).dependencies] local enables plurxd-playback/test-support",
            ],
        )

    def test_normal_features_cannot_forward_test_support(self):
        manifest = tomllib.loads(
            """
            [dependencies]
            renamed = { package = "plurxd-playback", optional = true }
            [features]
            test-support = ["renamed/test-support"]
            default = ["test-support"]
            shipping = ["renamed?/test-support"]
            """
        )
        self.assertEqual(
            list(production_feature_uses(manifest, {}, {"plurxd-playback"})),
            ["[features] default enables test-support", "[features] shipping enables renamed?/test-support"],
        )
