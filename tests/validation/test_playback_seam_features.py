"""Keep the seam census's test-support classification true for normal builds."""

import tempfile
import tomllib
import unittest
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
TEST_SUPPORT = "test-support"
PRODUCTION_TABLES = ("dependencies", "build-dependencies", "build_dependencies")
ALL_TABLES = (*PRODUCTION_TABLES, "dev-dependencies", "dev_dependencies")


def dependency_declarations(manifest, shared_dependencies, tables):
    sections = [("", manifest)]
    sections.extend((f"target.{target}.", config) for target, config in manifest.get("target", {}).items())
    for prefix, config in sections:
        for table in tables:
            for alias, spec in config.get(table, {}).items():
                local = spec if isinstance(spec, dict) else {}
                shared = shared_dependencies[alias] if local.get("workspace") else {}
                inherited = shared if isinstance(shared, dict) else {}
                yield prefix + table, alias, local, inherited


def workspace_manifests(root, workspace):
    """Include path dependencies Cargo makes workspace members implicitly."""
    excluded = {
        path.resolve() for pattern in workspace.get("exclude", []) for path in root.glob(pattern)
    }
    pending = {
        path.resolve() for pattern in workspace["members"] for path in root.glob(pattern)
    }
    if "package" in tomllib.loads((root / "Cargo.toml").read_text()):
        pending.add(root)
    manifests = {}
    shared = workspace.get("dependencies", {})
    while pending:
        directory = pending.pop()
        if directory in excluded or directory in manifests or not directory.is_relative_to(root):
            continue
        manifest = tomllib.loads((directory / "Cargo.toml").read_text())
        manifests[directory] = manifest
        for _, _, local, inherited in dependency_declarations(manifest, shared, ALL_TABLES):
            if "path" in local:
                pending.add((directory / local["path"]).resolve())
            elif "path" in inherited:
                pending.add((root / inherited["path"]).resolve())
    return manifests


def production_feature_uses(manifest, shared_dependencies, seam_crates):
    """Find Cargo declarations that can turn on a seam crate's test support."""
    aliases = set()
    for table, alias, local, inherited in dependency_declarations(
        manifest, shared_dependencies, PRODUCTION_TABLES
    ):
        package = inherited.get("package", local.get("package", alias))
        if package not in seam_crates:
            continue
        aliases.add(alias)
        if TEST_SUPPORT in local.get("features", ()) or TEST_SUPPORT in inherited.get("features", ()):
            yield f"[{table}] {alias} enables {package}/{TEST_SUPPORT}"

    features = manifest.get("features", {})
    for feature, enabled in features.items():
        # A test-only feature may forward to another crate's test-only feature.
        # Any other feature that enables it would make that forwarding unsafe.
        if feature == TEST_SUPPORT:
            continue
        for entry in enabled:
            alias, _, forwarded = entry.partition("/")
            local_feature = entry == TEST_SUPPORT and TEST_SUPPORT in features
            dependency_feature = forwarded == TEST_SUPPORT and alias.rstrip("?") in aliases
            if local_feature or dependency_feature:
                yield f"[features] {feature} enables {entry}"


class PlaybackSeamFeaturesTest(unittest.TestCase):
    def test_workspace_keeps_seam_features_test_only(self):
        root = tomllib.loads((ROOT / "Cargo.toml").read_text())
        workspace = root["workspace"]
        self.assertIn(workspace.get("resolver"), {"2", "3"}, "dev features must resolve separately")
        packages = workspace_manifests(ROOT, workspace)
        seam_crates = {
            manifest["package"]["name"]
            for manifest in packages.values()
            if TEST_SUPPORT in manifest.get("features", {})
        }
        self.assertIn("plurxd-playback", seam_crates)
        violations = [
            f"{path.relative_to(ROOT) / 'Cargo.toml'}: {violation}"
            for path, manifest in sorted(packages.items())
            for violation in production_feature_uses(manifest, workspace.get("dependencies", {}), seam_crates)
        ]
        self.assertEqual(violations, [])

    def test_target_and_workspace_dependencies_cannot_enable_test_support(self):
        manifest = tomllib.loads(
            """
            [build_dependencies]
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
                "[build_dependencies] seam enables plurxd-playback/test-support",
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

    def test_unrelated_implicit_optional_feature_is_allowed(self):
        manifest = tomllib.loads(
            """
            [dependencies]
            test-support = { package = "unrelated", optional = true }
            [features]
            default = ["test-support"]
            """
        )
        self.assertEqual(list(production_feature_uses(manifest, {}, {"plurxd-playback"})), [])

    def test_workspace_discovers_implicit_path_members(self):
        source = {
            "Cargo.toml": '[workspace]\nmembers = ["app"]\n[workspace.dependencies]\nwrapper = { path = "wrapper" }',
            "app/Cargo.toml": '[package]\nname = "app"\n[dependencies]\nwrapper = { workspace = true }',
            "wrapper/Cargo.toml": (
                '[package]\nname = "wrapper"\n[dependencies]\n'
                'plurxd-playback = { path = "../playback", features = ["test-support"] }'
            ),
            "playback/Cargo.toml": '[package]\nname = "plurxd-playback"\n[features]\ntest-support = []',
        }
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory).resolve()
            for path, text in source.items():
                file = root / path
                file.parent.mkdir(parents=True, exist_ok=True)
                file.write_text(text)
            workspace = tomllib.loads(source["Cargo.toml"])["workspace"]
            manifests = workspace_manifests(root, workspace)
            self.assertEqual({path.name for path in manifests}, {"app", "wrapper", "playback"})
            self.assertEqual(
                list(production_feature_uses(manifests[root / "wrapper"], {}, {"plurxd-playback"})),
                ["[dependencies] plurxd-playback enables plurxd-playback/test-support"],
            )
