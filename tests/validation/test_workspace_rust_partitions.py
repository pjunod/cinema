import json
import os
import sys
import tempfile
import unittest
from functools import partial
from pathlib import Path
from subprocess import PIPE, CalledProcessError, run
from unittest.mock import Mock, patch

from validation import workspace_rust_partitions as release


class WorkspaceRustPartitionTests(unittest.TestCase):
    def test_large_server_library_stays_in_daemon_shards_after_http_extraction(self):
        for name in release.DAEMON_PARTITIONS:
            self.assertTrue(release.target_belongs_to("plurxd_http@src/lib.rs", name))
            self.assertFalse(release.target_belongs_to("plurxd@src/lib.rs", name))
        self.assertTrue(release.target_belongs_to("plurxd@src/lib.rs", "core"))
        self.assertFalse(release.target_belongs_to("plurxd_http@src/lib.rs", "core"))

    def test_media_core_runs_in_only_one_daemon_partition(self):
        self.assertEqual([name for name in release.PARTITIONS
                          if release.target_belongs_to(release.MEDIA_CORE_TARGET, name)],
                         ["daemon-2"])

    def test_large_daemon_targets_match_cargo_keys(self):
        workspace = release.workspace
        packages = {
            "plurxd-http": release.DAEMON_TARGET,
            "plurxd-media-core": release.MEDIA_CORE_TARGET,
        }
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            metadata = {"packages": []}
            events = []
            expected = {}
            for package, key in packages.items():
                crate = root / "crates" / package
                binary = root / f"{package.replace('-', '_')}-0123456789abcdef"
                binary.touch()
                metadata["packages"].append({"id": package, "manifest_path": str(crate / "Cargo.toml")})
                events.append({"reason": "compiler-artifact", "profile": {"test": True},
                               "package_id": package, "executable": str(binary),
                               "target": {"src_path": str(crate / "src/lib.rs"), "kind": ["lib"]}})
                expected[str(binary)] = key
            stdout = "\n".join(map(json.dumps, events))
            with patch.object(workspace.subprocess, "run", return_value=Mock(stdout=stdout)), \
                    patch.object(workspace.subprocess, "check_output", return_value=json.dumps(metadata)):
                self.assertEqual(workspace.compiled_targets(), expected)

    daemon_inventory = sorted(f"daemon::case_{index}" for index in range(30))
    daemon_ignored = {daemon_inventory[0]}

    def daemon_cases(self, name):
        assigned = release.daemon_assignment(self.daemon_inventory, name)
        return {"inventory": self.daemon_inventory, "ignored": sorted(self.daemon_ignored),
                "outcomes": release.daemon_outcomes(assigned, self.daemon_ignored)}

    def receipts(self):
        inventory = sorted([
            "plurx_core@src/lib.rs",
            release.DAEMON_TARGET,
            release.MEDIA_CORE_TARGET,
            "store_contract@tests/store_contract.rs",
            "hiqlite_encoded_bootstrap@tests/hiqlite_encoded_bootstrap.rs",
        ])
        receipts = {}
        for name in release.PARTITIONS:
            receipts[name] = {"partition": name, "inventory": inventory,
                              "passed": [target for target in inventory
                                         if release.target_belongs_to(target, name)]}
            if name in release.DAEMON_PARTITIONS:
                receipts[name]["daemon_cases"] = self.daemon_cases(name)
        return receipts

    def refuse(self, receipts, message=""):
        with self.assertRaisesRegex(RuntimeError, message):
            release.verify_receipts(list(receipts.values()))

    def test_rejects_missing_or_inconsistent_partitions(self):
        receipts = self.receipts()
        release.verify_receipts(list(receipts.values()))
        store = receipts["store"]
        for changes in (
            {"partition": "core"},
            {"passed": []},
            {"passed": store["passed"] + store["passed"]},
            {"inventory": store["inventory"][:-1]},
        ):
            with self.subTest(changes=changes):
                self.refuse({**receipts, "store": {**store, **changes}})
        self.refuse({name: receipt for name, receipt in receipts.items() if name != "store"})

    def test_daemon_receipt_requires_the_whole_media_core_target(self):
        receipts = self.receipts()
        receipts["daemon-2"]["passed"].remove(release.MEDIA_CORE_TARGET)
        self.refuse(receipts, "Missing or inconsistent Rust partition: daemon-2")

    def test_daemon_receipts_require_the_agreed_inventory_and_every_assigned_case(self):
        receipts = self.receipts()
        name = release.DAEMON_PARTITIONS[1]
        cases = receipts[name]["daemon_cases"]
        assigned = dict(cases["outcomes"])
        assigned.pop(next(iter(assigned)))
        for changes in (
            {"outcomes": assigned},
            {"inventory": cases["inventory"][:-1]},
            {"ignored": []},
            {"outcomes": {**cases["outcomes"], "unexpected": "ok"}},
        ):
            with self.subTest(changes=changes):
                self.refuse({**receipts, name: {**receipts[name], "daemon_cases": {**cases, **changes}}})

    def test_daemon_shard_requires_real_exact_libtest_outcomes(self):
        name = release.DAEMON_PARTITIONS[0]
        cases = self.daemon_cases(name)
        rows = [f"{outcome}{': no, not here' if outcome == 'ignored' else ''} {case}\n"
                for case, outcome in reversed(list(cases["outcomes"].items()))]
        passed = next(row for row in rows if row.startswith("ok "))
        with tempfile.TemporaryDirectory() as temp:
            output = Path(temp)
            executable = output / "daemon"
            inventories = [set(cases["inventory"]), set(cases["ignored"]), set(cases["outcomes"])]

            def shard(log):
                # A test that ran itself in a child: its outcome is in the
                # shared output twice, and in the log file once.
                outcome = f"test {passed.split()[1]} ... ok"
                executable.write_text("#!/bin/sh\nfor log; do :; done\n"
                                      f"echo '{outcome}'; echo '{outcome}'\n"
                                      + (f"cat > \"$log\" <<'EOF'\n{''.join(log)}EOF\n" if log is not None else ""))
                executable.chmod(0o755)
                with patch.object(release, "OUTPUT", output), \
                        patch.object(release.workspace, "list_body", side_effect=inventories), \
                        patch.object(release.subprocess, "run", side_effect=partial(run, stdout=PIPE)) as spawn, \
                        patch("builtins.print"):
                    release.run_daemon_shard(str(executable), name, {"PATH": os.defpath})
                return spawn.call_args.args[0]

            failed = [passed.replace("ok ", "failed ", 1)]
            for invalid in (None, [], rows[:-1], rows + rows[:1], rows[:-1] + rows[:1],
                            [row for row in rows if row != passed] + failed):
                with self.assertRaisesRegex(RuntimeError, "libtest outcomes"):
                    shard(invalid)
                self.assertFalse(output.joinpath("daemon-cases.json").exists())
            command = shard(rows)
            self.assertEqual(json.loads(output.joinpath("daemon-cases.json").read_text()), cases)
            self.assertEqual(command, [str(executable), "--exact", *cases["outcomes"], "--format=pretty",
                                       "--logfile", str(output / "daemon-libtest.log")])

    def test_runner_only_executes_assigned_binary_and_rejects_a_failed_target(self):
        with tempfile.TemporaryDirectory() as temp:
            output = Path(temp)
            core = output / "core"
            store = output / "store"
            for program, status in ((core, 0), (store, 1)):
                program.write_text(f"#!/bin/sh\nexit {status}\n")
                program.chmod(0o755)
            plan = output / "plan.json"
            targets = {
                str(core.resolve()): "plurx_core@src/lib.rs",
                str(store.resolve()): "store_contract@tests/store_contract.rs",
            }
            with patch.object(release, "OUTPUT", output), patch.object(release, "PLAN", plan), \
                 patch.dict("os.environ", {release.workspace.RUNNER_VARIABLE: "fixture"}):
                plan.write_text(json.dumps({"partition": "core", "targets": targets}))
                release.run_target(str(core))
                release.run_target(str(store))
                self.assertEqual([file.read_text() for file in output.glob("passed-*")],
                                 ["plurx_core@src/lib.rs"])
                plan.write_text(json.dumps({"partition": "store", "targets": targets}))
                with self.assertRaises(CalledProcessError):
                    release.run_target(str(store))

    def test_mixed_daemon_job_shards_http_and_runs_media_core_whole(self):
        with tempfile.TemporaryDirectory() as temp:
            output = Path(temp).resolve()
            http = output / "http"
            media = output / "media"
            http.touch()
            media.touch()
            plan = output / "plan.json"
            plan.write_text(json.dumps({
                "partition": release.MEDIA_CORE_PARTITION,
                "targets": {str(http): release.DAEMON_TARGET, str(media): release.MEDIA_CORE_TARGET},
            }))
            with patch.object(release, "OUTPUT", output), patch.object(release, "PLAN", plan), \
                    patch.object(release.sys, "platform", "darwin"), \
                    patch.object(release, "run_daemon_shard") as shard, \
                    patch.object(release.subprocess, "run") as run:
                release.run_target(str(http))
                release.run_target(str(media))
            shard.assert_called_once()
            self.assertEqual(shard.call_args.args[:2], (str(http), release.MEDIA_CORE_PARTITION))
            run.assert_called_once()
            self.assertEqual(run.call_args.args, ([str(media)],))
            self.assertTrue(run.call_args.kwargs["check"])
            self.assertEqual({file.read_text() for file in output.glob("passed-*")},
                             {release.DAEMON_TARGET, release.MEDIA_CORE_TARGET})

    def test_linux_daemon_target_matches_inherited_hard_file_limit(self):
        resource = Mock(RLIMIT_NOFILE=7)
        resource.getrlimit.side_effect = [(1024, 524288), (524288, 524288)]
        with tempfile.TemporaryDirectory() as temp:
            output = Path(temp)
            daemon = output / "daemon"
            daemon.touch()
            plan = output / "plan.json"
            plan.write_text(json.dumps({
                "partition": release.DAEMON_PARTITIONS[0],
                "targets": {str(daemon.resolve()): release.DAEMON_TARGET},
            }))
            with patch.object(release, "OUTPUT", output), patch.object(release, "PLAN", plan), \
                    patch.object(release.sys, "platform", "linux"), \
                    patch.dict(sys.modules, {"resource": resource}), \
                    patch.object(release.crash_evidence, "CrashEvidence"), \
                    patch.object(release, "run_daemon_shard") as run:
                def check_launch(*_args, **_kwargs):
                    resource.setrlimit.assert_called_once_with(
                        resource.RLIMIT_NOFILE, (524288, 524288)
                    )

                run.side_effect = check_launch
                release.run_target(str(daemon))
                run.assert_called_once()


if __name__ == "__main__":
    unittest.main()
