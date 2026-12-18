from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import plistlib
import re
import runpy
import tempfile
from types import SimpleNamespace
import unittest


ROOT = Path(__file__).resolve().parents[2]
VARIANT = runpy.run_path(str(ROOT / "scripts/plurxd-variant"))
BUDGET = SimpleNamespace(**runpy.run_path(str(ROOT / "scripts/validate-docker-startup-budget")))


def native(**options: object) -> tuple[str, str]:
    arguments = argparse.Namespace(config=None, default_data_dir=None, systemd_unit=None, launchd_plist=None)
    environment = dict(options.pop("environment", {}) or {})
    for name, value in options.items():
        setattr(arguments, name, value)
    decision = VARIANT["native"](arguments, environment)
    return decision.variant, decision.reason


class PlurxdVariantTests(unittest.TestCase):
    def setUp(self) -> None:
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)

    def data(self, name: str, manifest: str | None = None, legacy: str | None = None) -> Path:
        path = self.root / name
        path.mkdir()
        if manifest is not None:
            (path / "storage-mode.json").write_text(json.dumps({"mode": manifest}))
        if legacy is not None:
            (path / legacy).mkdir()
        return path

    def config(self, text: str) -> Path:
        path = self.root / "plurx.toml"
        path.write_text(text)
        return path

    def test_a_fresh_installation_builds_standalone(self):
        self.assertEqual(native(default_data_dir=str(self.root / "missing"))[0], "standalone")
        self.assertEqual(native(default_data_dir=str(self.data("empty")))[0], "standalone")

    def test_the_storage_manifest_decides_an_existing_root(self):
        self.assertEqual(native(default_data_dir=str(self.data("a", "sqlite")))[0], "standalone")
        self.assertEqual(native(default_data_dir=str(self.data("b", "standalone")))[0], "standalone")
        self.assertEqual(native(default_data_dir=str(self.data("c", "cluster")))[0], "cluster")
        self.assertEqual(native(default_data_dir=str(self.data("d", "future")))[0], "cluster")

    def test_legacy_state_without_a_manifest_fails_closed_to_cluster(self):
        for name in VARIANT["LEGACY_EVIDENCE"]:
            with self.subTest(name=name):
                variant, reason = native(default_data_dir=str(self.data(f"legacy-{name}", legacy=name)))
                self.assertEqual(variant, "cluster")
                self.assertIn(name, reason)

    def test_a_retirement_in_progress_is_finished_by_either_build(self):
        path = self.data("retiring", legacy="hiqlite")
        (path / "native-legacy-retirement.json").write_text("{}")
        self.assertEqual(native(default_data_dir=str(path))[0], "standalone")

    def test_cluster_settings_select_cluster_but_the_shared_credential_key_does_not(self):
        empty = str(self.data("empty"))
        cluster = self.config('[cluster]\nadvertise_host = "10.0.0.2"\n')
        self.assertEqual(native(config=str(cluster), default_data_dir=empty)[0], "cluster")
        shared = self.config('[cluster]\ncredential_key_file = "/keys/master"\n')
        self.assertEqual(native(config=str(shared), default_data_dir=empty)[0], "standalone")
        environment = {"PLURX_CLUSTER_READ_POOL_SIZE": "4"}
        self.assertEqual(native(default_data_dir=empty, environment=environment)[0], "cluster")
        self.assertEqual(native(default_data_dir=empty, environment={"PLURX_CLUSTER_READ_POOL_SIZE": ""})[0], "standalone")

    def test_the_explicit_override_wins_and_is_validated(self):
        legacy = str(self.data("legacy", legacy="hiqlite"))
        self.assertEqual(native(default_data_dir=legacy, environment={"PLURXD_VARIANT": "standalone"})[0], "standalone")
        self.assertEqual(native(default_data_dir=str(self.data("empty")), environment={"PLURXD_VARIANT": "cluster"})[0], "cluster")
        self.assertEqual(native(default_data_dir=legacy, environment={"PLURXD_VARIANT": "auto"})[0], "cluster")
        with self.assertRaises(SystemExit):
            native(environment={"PLURXD_VARIANT": "raft"})

    def test_environment_and_config_name_the_data_directory_before_the_default(self):
        clustered = self.data("clustered", "cluster")
        empty = self.data("empty")
        environment = {"PLURX_DATA_DIR": str(clustered)}
        self.assertEqual(native(default_data_dir=str(empty), environment=environment)[0], "cluster")
        config = self.config(f'[storage]\ndata_dir = "{clustered}"\n')
        self.assertEqual(native(config=str(config), default_data_dir=str(empty))[0], "cluster")

    def test_a_missing_or_broken_explicit_config_fails_closed(self):
        empty = str(self.data("empty"))
        self.assertEqual(native(config=str(self.root / "absent.toml"), default_data_dir=empty)[0], "cluster")
        broken = self.config("[cluster\n")
        self.assertEqual(native(config=str(broken), default_data_dir=empty)[0], "cluster")

    def test_a_launchd_service_supplies_the_daemon_environment(self):
        clustered = self.data("clustered", "cluster")
        plist = self.root / "agent.plist"
        plist.write_bytes(plistlib.dumps({
            "ProgramArguments": ["/usr/local/bin/plurxd", "run"],
            "EnvironmentVariables": {"PLURX_DATA_DIR": str(clustered)},
        }))
        # The installer's own shell environment is not the daemon's.
        variant, _ = native(launchd_plist=str(plist), default_data_dir=str(self.data("empty")),
                            environment={"PLURX_CLUSTER_READ_POOL_SIZE": "4"})
        self.assertEqual(variant, "cluster")
        plist.write_bytes(plistlib.dumps({"ProgramArguments": ["/usr/local/bin/plurxd", "run"]}))
        variant, _ = native(launchd_plist=str(plist), default_data_dir=str(self.data("fresh")),
                            environment={"PLURX_CLUSTER_READ_POOL_SIZE": "4"})
        self.assertEqual(variant, "standalone")

    def compose_document(self, *, data: Path, environment: dict[str, str] | None = None,
                         args: dict[str, str] | None = None, config: Path | None = None) -> dict[str, object]:
        volumes = [{"type": "bind", "source": str(data), "target": "/var/lib/plurx"}]
        if config is not None:
            volumes.append({"type": "bind", "source": str(config), "target": "/etc/plurx/plurx.toml"})
        return {"services": {"plurxd": {
            "build": {"args": args or {}},
            "environment": {"PLURX_DATA_DIR": "/var/lib/plurx", **(environment or {})},
            "volumes": volumes,
        }}}

    def compose(self, document: dict[str, object], host: dict[str, str] | None = None) -> str:
        return VARIANT["compose"](document, BUDGET, host or {}).variant

    def test_compose_reads_the_mounted_data_directory_and_config(self):
        self.assertEqual(self.compose(self.compose_document(data=self.data("fresh"))), "standalone")
        self.assertEqual(self.compose(self.compose_document(data=self.data("voter", "cluster"))), "cluster")
        config = self.config('[cluster]\njoin_url = "http://10.0.0.1:32400"\n')
        self.assertEqual(self.compose(self.compose_document(data=self.data("joining"), config=config)), "cluster")
        blank_tuning = {"PLURX_CLUSTER_SNAPSHOT_CHUNK_TIMEOUT_SECS": ""}
        self.assertEqual(self.compose(self.compose_document(data=self.data("tuned"), environment=blank_tuning)), "standalone")

    def test_compose_honours_the_override_from_dot_env_or_the_caller(self):
        voter = self.data("voter", "cluster")
        resolved = self.compose_document(data=voter, args={"PLURXD_VARIANT": "standalone"})
        self.assertEqual(self.compose(resolved), "standalone")
        fresh = self.compose_document(data=self.data("fresh"))
        self.assertEqual(self.compose(fresh, {"PLURXD_VARIANT": "cluster"}), "cluster")

    def test_compose_fails_closed_when_the_data_directory_is_opaque(self):
        document = {"services": {"plurxd": {
            "environment": {"PLURX_DATA_DIR": "/var/lib/plurx"},
            "volumes": [{"type": "volume", "source": "plurx-data", "target": "/var/lib/plurx"}],
        }}}
        self.assertEqual(self.compose(document), "cluster")

    def test_legacy_evidence_matches_the_daemon(self):
        source = (ROOT / "crates/plurx-core/src/storage/native_retirement.rs").read_text()
        listed = re.search(r"const LEGACY_EVIDENCE: \[&str; \d+\] = \[(.*?)\];", source, re.S).group(1)
        aliases = {"ACTIVE": "hiqlite", "ACTIVATED": "hiqlite-activated.json", "MEMBERSHIP": "membership.json"}
        migration = (ROOT / "crates/plurx-core/src/cluster/migration.rs").read_text()
        self.assertIn('pub const HIQLITE_ACTIVE_DIRNAME: &str = "hiqlite";', migration)
        self.assertIn('pub const ACTIVATED_SOURCE_FILENAME: &str = "hiqlite-activated.json";', migration)
        self.assertIn('const MEMBERSHIP: &str = "membership.json";', source)
        self.assertIn('const INTENT: &str = "native-legacy-retirement.json";', source)
        names = [aliases.get(entry.strip(), entry.strip().strip('"'))
                 for entry in listed.split(",") if entry.strip()]
        self.assertEqual(tuple(names), VARIANT["LEGACY_EVIDENCE"])
        mode = (ROOT / "crates/plurx-core/src/storage/mode.rs").read_text()
        self.assertIn('pub const MANIFEST_FILENAME: &str = "storage-mode.json";', mode)


if __name__ == "__main__":
    unittest.main()
