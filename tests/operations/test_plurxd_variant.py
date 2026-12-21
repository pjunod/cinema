from __future__ import annotations

import argparse
import json
import os
from pathlib import Path
import plistlib
import re
import runpy
import sys
import tempfile
from types import SimpleNamespace
import unittest
from unittest import mock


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

    def test_the_startup_budget_is_registered_before_it_runs(self):
        # Python 3.14's dataclasses look up sys.modules[cls.__module__] for the
        # budget's string annotations; an unregistered load broke docker-up.
        sys.modules.pop("validate_docker_startup_budget", None)
        try:
            budget = VARIANT["budget_module"]()
            self.assertIs(sys.modules.get("validate_docker_startup_budget"), budget)
        finally:
            sys.modules.pop("validate_docker_startup_budget", None)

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

    def test_the_shipped_compose_default_does_not_override_detection(self):
        # deploy/docker-compose.yml resolves PLURXD_VARIANT into a build argument,
        # which this script reads as the operator's choice. A non-empty default
        # there built every cluster member standalone; they then refused to start.
        compose_file = (ROOT / "deploy" / "docker-compose.yml").read_text()
        match = re.search(r"^\s*PLURXD_VARIANT:\s*\$\{PLURXD_VARIANT:-([^}]*)\}\s*$", compose_file, re.MULTILINE)
        self.assertIsNotNone(match, "deploy/docker-compose.yml no longer passes PLURXD_VARIANT")
        unset = match.group(1)
        # The Dockerfile accepts only these; `auto` would detect here and then
        # fail a bare `docker compose up --build`.
        self.assertIn(unset, ("", "standalone", "cluster"))
        voter = self.compose_document(data=self.data("voter", "cluster"), args={"PLURXD_VARIANT": unset})
        self.assertEqual(self.compose(voter), "cluster")
        fresh = self.compose_document(data=self.data("fresh"), args={"PLURXD_VARIANT": unset})
        self.assertEqual(self.compose(fresh), "standalone")

    def test_the_image_builds_standalone_for_an_empty_variant(self):
        # The empty Compose default must still build and label a standalone image.
        dockerfile = (ROOT / "Dockerfile").read_text()
        self.assertIn('case "${PLURXD_VARIANT:-standalone}" in', dockerfile)
        self.assertIn('LABEL tv.plurx.plurxd-variant="${PLURXD_VARIANT:-standalone}"', dockerfile)
        self.assertNotIn('LABEL tv.plurx.plurxd-variant="${PLURXD_VARIANT}"', dockerfile)

    def test_compose_fails_closed_when_the_data_directory_is_opaque(self):
        document = {"services": {"plurxd": {
            "environment": {"PLURX_DATA_DIR": "/var/lib/plurx"},
            "volumes": [{"type": "volume", "source": "plurx-data", "target": "/var/lib/plurx"}],
        }}}
        self.assertEqual(self.compose(document), "cluster")

    def test_shared_cache_variables_request_a_cluster_like_the_daemon(self):
        empty = str(self.data("empty"))
        for name in ("PLURX_SHARED_CACHE_DIR", "PLURX_SHARED_CACHE_ID"):
            with self.subTest(name=name):
                self.assertEqual(native(default_data_dir=empty, environment={name: "x"})[0], "cluster")
        self.assertEqual(native(default_data_dir=empty, environment={"PLURX_CREDENTIAL_KEY_FILE": "/k"})[0], "standalone")

    def test_every_variable_that_sets_cluster_settings_is_recognised(self):
        # config.rs: an env_var("PLURX_…") whose next lines write a cluster field
        # (other than the shared credential key) makes requests_cluster() true.
        source = (ROOT / "crates/plurx-core/src/config.rs").read_text()
        source = source.split("#[cfg(test)]", 1)[0]
        lines = source.splitlines()
        names = set()
        for index, line in enumerate(lines):
            for name in re.findall(r'env_var\("(PLURX_[A-Z0-9_]+)"\)', line):
                window = " ".join(lines[index:index + 3])
                if "cluster" in window and "credential_key_file" not in window:
                    names.add(name)
        self.assertIn("PLURX_SHARED_CACHE_DIR", names)
        recognise = VARIANT["environment_requests_cluster"]
        for name in sorted(names):
            with self.subTest(name=name):
                self.assertIsNotNone(recognise({name: "1"}))

    def systemd(self, values: dict[str, str]):
        def run(command, **_):
            prop = command[3].removeprefix("--property=")
            return SimpleNamespace(returncode=0, stdout=values.get(prop, ""))
        return mock.patch("subprocess.run", side_effect=run)

    def test_systemd_environment_files_override_environment_like_systemd(self):
        cluster = self.data("srv-cluster", "cluster")
        empty = self.data("var-lib")
        env_file = self.root / "plurxd.env"
        env_file.write_text(f"# operator drop-in\nexport PLURX_DATA_DIR={cluster}\n")
        values = {"LoadState": "loaded", "Environment": f"PLURX_DATA_DIR={empty} PLURX_BIND=0.0.0.0:32400",
                  "EnvironmentFiles": f"{env_file} (ignore_errors=yes)",
                  "ExecStart": "{ path=/usr/local/bin/plurxd ; argv[]=/usr/local/bin/plurxd run ; }"}
        with self.systemd(values):
            variant, reason = native(systemd_unit="plurxd", default_data_dir=str(empty))
        self.assertEqual(variant, "cluster")
        self.assertIn("srv-cluster", reason)

    def test_an_unreadable_environment_file_fails_closed(self):
        values = {"LoadState": "loaded", "EnvironmentFiles": f"{self.root} (ignore_errors=no)"}
        with self.systemd(values):
            variant, reason = native(systemd_unit="plurxd", default_data_dir=str(self.data("empty")))
        self.assertEqual(variant, "cluster")
        self.assertIn("EnvironmentFile", reason)
        with self.systemd(values):
            self.assertEqual(native(systemd_unit="plurxd", environment={"PLURXD_VARIANT": "standalone"})[0],
                             "standalone")

    def test_a_python_without_tomllib_fails_closed_only_when_a_config_exists(self):
        empty = str(self.data("empty"))
        config = self.config('[server]\nbind = "0.0.0.0:32400"\n')
        with mock.patch.dict(VARIANT["native"].__globals__, {"tomllib": None}):
            self.assertEqual(native(config=str(config), default_data_dir=empty)[0], "cluster")
            self.assertEqual(native(default_data_dir=empty)[0], "standalone")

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
