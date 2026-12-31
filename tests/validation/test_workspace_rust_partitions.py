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


class OfficialWorkspaceRustTests(unittest.TestCase):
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

    def test_compile_stack_does_not_change_the_partition_test_stack(self):
        environment = {"RUST_MIN_STACK": "8388608", "TMPDIR": "/checkout/test-scratch"}
        error = CalledProcessError(1, ["cargo", "test"])
        with patch.dict("os.environ", environment, clear=True), \
                patch.object(release.workspace.subprocess, "run", side_effect=error) as compile_run:
            with self.assertRaises(CalledProcessError):
                release.workspace.compiled_targets()
            self.assertIn("--no-run", compile_run.call_args.args[0])
            self.assertEqual(compile_run.call_args.kwargs["env"],
                             {**environment, "RUST_MIN_STACK": "33554432"})
            self.assertEqual(dict(release.os.environ), environment)

    def daemon_cases(self, name):
        assigned = release.daemon_assignment(self.daemon_inventory, name)
        return {"inventory": self.daemon_inventory, "ignored": sorted(self.daemon_ignored),
                "outcomes": release.daemon_outcomes(assigned, self.daemon_ignored)}

    def fixture(self, directory):
        identity = {"run": "123", "sha": "4" * 40}
        inventory = sorted([
            "plurx_core@src/lib.rs",
            release.DAEMON_TARGET,
            release.MEDIA_CORE_TARGET,
            "store_contract@tests/store_contract.rs",
            "hiqlite_encoded_bootstrap@tests/hiqlite_encoded_bootstrap.rs",
        ])
        for name in release.PARTITIONS:
            assigned = [target for target in inventory if release.target_belongs_to(target, name)]
            data = {**identity, "partition": name, "inventory": inventory, "passed": assigned}
            if name in release.DAEMON_PARTITIONS:
                data["daemon_cases"] = self.daemon_cases(name)
            (directory / f"official-rust-{name}.json").write_text(json.dumps(data))
        return identity

    def test_release_checks_track_the_original_workspace_recipe(self):
        makefile = (release.workspace.ROOT / "Makefile").read_text()
        recipe = makefile.split("\nci-rust-gate: ", 1)[1].split("\n\n", 1)[0]
        prerequisites, run, restart = recipe.splitlines()
        self.assertEqual(prerequisites.split("#", 1)[0].split(), list(release.PREREQUISITES))
        self.assertEqual(run.strip().split()[2:], [*release.workspace.WORKSPACE, "--no-fail-fast"])
        self.assertEqual(restart.strip().split()[1], release.RESTART_CHECK)

    def test_rejects_missing_coverage_or_receipts_from_another_run(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            identity = self.fixture(directory)
            path = directory / "official-rust-store.json"
            correct = json.loads(path.read_text())
            with patch.object(release, "identity", return_value=identity):
                release.verify(directory)
                for changes in (
                    {"run": "122"},
                    {"sha": "8" * 40},
                    {"partition": "core"},
                    {"passed": []},
                    {"passed": correct["passed"] + correct["passed"]},
                    {"inventory": correct["inventory"][:-1]},
                ):
                    with self.subTest(changes=changes):
                        path.write_text(json.dumps({**correct, **changes}))
                        with self.assertRaises(RuntimeError):
                            release.verify(directory)
                path.unlink()
                with self.assertRaises(FileNotFoundError):
                    release.verify(directory)

    def test_daemon_receipt_requires_the_whole_media_core_target(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            identity = self.fixture(directory)
            path = directory / "official-rust-daemon-2.json"
            receipt = json.loads(path.read_text())
            receipt["passed"].remove(release.MEDIA_CORE_TARGET)
            path.write_text(json.dumps(receipt))
            with patch.object(release, "identity", return_value=identity):
                with self.assertRaisesRegex(RuntimeError, "Missing or inconsistent Rust partition: daemon-2"):
                    release.verify(directory)

    def test_daemon_receipts_require_the_agreed_inventory_and_every_assigned_case(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            identity = self.fixture(directory)
            name = release.DAEMON_PARTITIONS[1]
            path = directory / f"official-rust-{name}.json"
            correct = json.loads(path.read_text())
            cases = correct["daemon_cases"]
            assigned = dict(cases["outcomes"])
            assigned.pop(next(iter(assigned)))
            with patch.object(release, "identity", return_value=identity):
                release.verify(directory)
                for changes in (
                    {"outcomes": assigned},
                    {"inventory": cases["inventory"][:-1]},
                    {"ignored": []},
                    {"outcomes": {**cases["outcomes"], "unexpected": "ok"}},
                ):
                    with self.subTest(changes=changes):
                        path.write_text(json.dumps({**correct, "daemon_cases": {**cases, **changes}}))
                        with self.assertRaises(RuntimeError):
                            release.verify(directory)
                path.unlink()
                with self.assertRaises(FileNotFoundError):
                    release.verify(directory)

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

    def test_discovery_and_execution_respect_disabled_binary_harness(self):
        # Cargo --bins explicitly opts the daemon stub back in despite test=false.
        workspace = release.workspace
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp).resolve()
            metadata = {"packages": [{"id": "daemon", "manifest_path": str(root / "Cargo.toml")}]}
            library = root / "daemon-0123456789abcdef"
            library.touch()
            event = {"reason": "compiler-artifact", "profile": {"test": True},
                     "package_id": "daemon", "executable": str(library),
                     "target": {"src_path": str(root / "src/lib.rs"), "kind": ["lib"]}}
            with patch.object(workspace.subprocess, "run", return_value=Mock(stdout=json.dumps(event))) as run, \
                    patch.object(workspace.subprocess, "check_output", return_value=json.dumps(metadata)):
                self.assertEqual(workspace.compiled_targets(), {str(library): "daemon@src/lib.rs"})
            command = ["cargo", "test", *workspace.WORKSPACE, "--no-fail-fast", "--tests"]
            self.assertEqual(run.call_args.args[0], [*command, "--no-run", "--message-format=json"])
            self.assertEqual(workspace.test_command(), command)

    def test_all_partitions_use_private_checkout_scratch(self):
        targets = {
            "core": "plurx_core@src/lib.rs",
            "store": "store_contract@tests/store_contract.rs",
            **dict.fromkeys(release.DAEMON_PARTITIONS, release.DAEMON_TARGET),
        }
        for name, target in targets.items():
            with self.subTest(partition=name):
                self.check_partition_scratch(name, target)

    def check_partition_scratch(self, name, target):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            output = root / "target/validation/official-rust"
            plan = output / "plan.json"
            binary = root / "test-binary"
            binary.touch()
            identity = {"run": "123", "sha": "4" * 40}
            commands = []
            test = ["cargo", "test", *release.workspace.WORKSPACE, "--no-fail-fast"]
            unit = [*test, "--tests"]

            def run(command, *, env, check, cwd=None):
                commands.append(command)
                self.assertTrue(check)
                scratch = Path(env["TMPDIR"])
                self.assertEqual(scratch.parent, output)
                self.assertEqual(scratch.stat().st_mode & 0o777, 0o700)
                filesystem.assert_called_once_with(str(scratch))
                disk.assert_called_once_with(str(scratch))
                self.assertEqual(env["RUST_TEST_THREADS"], "2")
                if command == unit:
                    self.assertEqual(cwd, root)
                    self.assertIn(release.workspace.RUNNER_VARIABLE, env)
                    with patch.dict("os.environ", env, clear=True):
                        release.run_target(str(binary))
                else:
                    self.assertNotIn(release.workspace.RUNNER_VARIABLE, env)
                    if command == [str(binary)]:
                        scratch.joinpath("fixture").touch()
                    else:
                        self.assertEqual(cwd, root)

            def daemon(executable, partition, env):
                commands.append([executable])
                self.assertEqual(partition, name)
                self.assertNotIn(release.workspace.RUNNER_VARIABLE, env)
                scratch = Path(env["TMPDIR"])
                self.assertEqual(scratch.parent, output)
                scratch.joinpath("fixture").touch()
                output.joinpath("daemon-cases.json").write_text(json.dumps(self.daemon_cases(name)))

            with patch.object(release.workspace, "ROOT", root), \
                    patch.object(release.workspace, "compiled_targets",
                                 return_value={str(binary): target}), \
                    patch.object(release, "identity", return_value=identity), \
                    patch.object(release, "OUTPUT", output), patch.object(release, "PLAN", plan), \
                    patch.object(release, "require_custody_filesystem") as filesystem, \
                    patch.object(release.rust_units, "require_test_disk") as disk, \
                    patch.object(release.subprocess, "run", side_effect=run), \
                    patch.object(release, "run_daemon_shard", side_effect=daemon), \
                    patch.dict("os.environ", {"TMPDIR": str(root), "RUST_TEST_THREADS": "2"}):
                release.run_partition(name)
                self.assertEqual(release.os.environ["TMPDIR"], str(root))

            expected = [unit, [str(binary)]]
            if name == "core":
                expected.insert(0, ["make", *release.PREREQUISITES])
                expected.append([*test, "--doc"])
            if name == release.MEDIA_CORE_PARTITION:
                expected.append(["make", release.RESTART_CHECK])
            self.assertEqual(commands, expected)
            self.assertFalse(Path(disk.call_args.args[0]).exists())
            receipt = json.loads((output / f"official-rust-{name}.json").read_text())
            expected_receipt = {**identity, "partition": name, "inventory": [target], "passed": [target]}
            if name in release.DAEMON_PARTITIONS:
                expected_receipt["daemon_cases"] = self.daemon_cases(name)
            self.assertEqual(receipt, expected_receipt)

    def test_scratch_leaves_room_for_a_daemon_socket_in_the_ci_checkout(self):
        # crates/plurxd/tests/sharing_daemon_restart.rs refuses a longer path.
        socket = "/xxxx/r/sharing-node/tailscaled.sock"
        output = Path("/workspace/noirr/plurx") / release.OUTPUT.relative_to(release.workspace.ROOT)
        with tempfile.TemporaryDirectory() as temp:
            for name in release.PARTITIONS:
                with self.subTest(name), \
                        patch.object(release, "identity", return_value={}), \
                        patch.object(release, "OUTPUT", Path(temp) / name), \
                        patch.object(release, "require_custody_filesystem",
                                     side_effect=InterruptedError) as filesystem:
                    with self.assertRaises(InterruptedError):
                        release.run_partition(name)
                    scratch = output / Path(filesystem.call_args.args[0]).name
                    self.assertLessEqual(len(f"{scratch}{socket}"), 103)

    def test_unsupported_checkout_scratch_fails_before_cargo_and_cleans_up(self):
        with tempfile.TemporaryDirectory() as temp:
            output = Path(temp) / "official-rust"
            with patch.object(release, "identity", return_value={}), \
                    patch.object(release, "OUTPUT", output), \
                    patch.object(release.sys, "platform", "linux"), \
                    patch.object(release.subprocess, "check_output", return_value="794c7630 overlayfs") as stat, \
                    patch.object(release.subprocess, "run") as run, \
                    patch.object(release.workspace, "compiled_targets") as compiled_targets:
                with self.assertRaisesRegex(RuntimeError, "overlayfs"):
                    release.run_partition("core")
            self.assertEqual(stat.call_args.args[0][:-1], ["stat", "-f", "-c", "%t %T", "--"])
            run.assert_not_called()
            compiled_targets.assert_not_called()
            self.assertEqual(list(output.iterdir()), [])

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
