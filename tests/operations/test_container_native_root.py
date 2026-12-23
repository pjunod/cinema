"""The opt-in container native root kit (deploy/container-native-root/).

The scripts run against fixture directories that stand in for /etc, /proc and
/sys/fs/cgroup, with systemctl and docker faked, so no cgroup, unit or
container is read or touched. What the kernel, systemd and Docker really do is
the job of `vm-proof` in a disposable VM; these tests cover the decisions the
scripts make, and hold the kit to the rules the daemon's Rust enforces.
"""
from __future__ import annotations

import contextlib
import importlib.machinery
import importlib.util
import io
import json
from pathlib import Path
import re
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
KIT = ROOT / "deploy/container-native-root"
CORE = ROOT / "crates/plurx-core/src"
GIB = 1024**3


def _load(name: str):
    loader = importlib.machinery.SourceFileLoader("container_native_root_" + name.replace("-", "_"), str(KIT / name))
    module = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
    # Dataclasses resolve their string annotations through sys.modules.
    sys.modules[loader.name] = module
    loader.exec_module(module)
    return module


check = _load("check")
setup = check.setup
proof = _load("vm-proof")

CONFIG = {"uid": 1000, "memory_max": 2 * GIB, "pids_max": 512, "daemon_memory_low": 3 * GIB}
ARGUMENTS = ["install", "--uid", "1000", "--memory-max", str(2 * GIB), "--pids-max", "512", "--daemon-memory-low", str(3 * GIB)]


class Machine(check.Host):
    """A fixture directory, plus a systemd just real enough for the scripts."""

    def __init__(self, prefix: str):
        super().__init__(prefix)
        self.commands: list[tuple[str, ...]] = []
        self.owners: dict[str, int] = {}
        self.privileged = 0
        self.enabled = False
        self.put("/proc/meminfo", "MemTotal:       16777216 kB\n")
        self.put("/proc/sys/kernel/pid_max", "4194304\n")
        self.put(f"{setup.MOUNT}/cgroup.controllers", "cpuset cpu io memory pids\n")
        self.put("/usr/bin/python3", "")
        self.path("/run/systemd/system").mkdir(parents=True)

    def put(self, name: str, text: str) -> None:
        self.path(name).parent.mkdir(parents=True, exist_ok=True)
        self.path(name).write_text(text)

    def files(self) -> dict[str, str]:
        return {str(p.relative_to(self.prefix)): p.read_text() for p in self.prefix.rglob("*") if p.is_file()}

    def euid(self) -> int:
        return self.privileged

    def page_size(self) -> int:
        return 4096

    def chown(self, name: str, uid: int) -> None:
        self.owners[name] = uid

    def owner(self, name: str) -> int:
        return self.owners.get(name, 0)

    def run(self, *argv: str) -> None:
        self.commands.append(argv)
        if argv[:3] == ("systemctl", "enable", "--now"):
            self.enabled = True
            if not self.path(setup.NATIVE_ROOT).exists():
                self.start()
        elif argv[:2] == ("systemctl", "restart"):
            self.remove(setup.SERVICE_CGROUP)
            self.start()
        elif argv[:3] == ("systemctl", "disable", "--now"):
            self.enabled = False
            self.remove(setup.SERVICE_CGROUP)
        elif argv[:2] == ("systemctl", "stop"):
            self.remove(setup.SLICE_CGROUP)

    def start(self) -> None:
        self.put(f"{setup.SLICE_CGROUP}/cgroup.procs", "")
        self.put(f"{setup.SERVICE_CGROUP}/cgroup.procs", "")
        self.put("/proc/self/cgroup", "0::" + setup.SERVICE_CGROUP.removeprefix(setup.MOUNT) + "\n")
        setup.create_root(self, setup.installed(self))
        for name, text in {
            "cgroup.type": "domain\n",
            "cgroup.controllers": "memory pids\n",
            "cgroup.events": "populated 0\nfrozen 0\n",
            "memory.swap.max": "max\n",
        }.items():
            self.put(f"{setup.NATIVE_ROOT}/{name}", text)
        # The kernel reads back names; the script writes `+name`.
        self.put(f"{setup.NATIVE_ROOT}/cgroup.subtree_control",
                 self.read(f"{setup.NATIVE_ROOT}/cgroup.subtree_control").replace("+", ""))

    def remove(self, name: str) -> None:
        for path in sorted(self.path(name).rglob("*"), reverse=True):
            path.rmdir() if path.is_dir() else path.unlink()
        if self.path(name).exists():
            self.path(name).rmdir()

    def occupy(self, cgroup: str) -> None:
        self.put(f"{cgroup}/cgroup.events", "populated 1\nfrozen 0\n")


class KitCase(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.host = Machine(directory.name)

    def call(self, *argv: str, script=setup) -> tuple[int, str]:
        output = io.StringIO()
        with contextlib.redirect_stdout(output), contextlib.redirect_stderr(output):
            status = script.main(list(argv), self.host)
        return status, output.getvalue()

    def install(self) -> None:
        status, output = self.call(*ARGUMENTS)
        self.assertEqual(status, 0, output)


class SetupTests(KitCase):
    def test_install_builds_the_root_the_operator_described(self):
        self.install()
        self.assertEqual(self.host.read(f"{setup.NATIVE_ROOT}/memory.max"), str(2 * GIB))
        self.assertEqual(self.host.read(f"{setup.NATIVE_ROOT}/pids.max"), "512")
        self.assertIn(f"MemoryLow={3 * GIB}", self.host.read(setup.SLICE_UNIT))
        self.assertTrue(self.host.enabled)

    def test_the_daemon_gains_two_files_and_never_its_own_limits(self):
        self.install()
        self.assertEqual(self.host.owners, {setup.NATIVE_ROOT: 1000, f"{setup.SLICE_CGROUP}/cgroup.procs": 1000})

    def test_every_limit_is_required(self):
        for missing in ("--uid", "--memory-max", "--pids-max", "--daemon-memory-low"):
            at = ARGUMENTS.index(missing)
            with self.subTest(missing), self.assertRaises(SystemExit) as stopped:
                self.call(*ARGUMENTS[:at], *ARGUMENTS[at + 2:])
            self.assertEqual(stopped.exception.code, 2)

    def test_unsafe_input_is_refused_before_anything_is_written(self):
        before = self.host.files()
        cases = {
            "root uid": ("--uid", "0"),
            "kernel's no-change uid": ("--uid", str(2**32 - 1)),
            "part of a page": ("--memory-max", str(2 * GIB + 1)),
            "no memory": ("--memory-max", "0"),
            "smaller than a planning leaf": ("--memory-max", str(64 * 1024**2)),
            "more than the host has": ("--memory-max", str(14 * GIB)),
            "too few tasks": ("--pids-max", "15"),
            "no real task limit": ("--pids-max", "4194304"),
            "protection of part of a page": ("--daemon-memory-low", "1"),
        }
        for name, (flag, value) in cases.items():
            arguments = list(ARGUMENTS)
            arguments[arguments.index(flag) + 1] = value
            with self.subTest(name):
                status, output = self.call(*arguments)
                self.assertEqual(status, 1, output)
                self.assertIn("refused:", output)
        for value in ("max", "-1", "2G", "+5", "1_0", "0x10", "", "٣"):
            arguments = list(ARGUMENTS)
            arguments[arguments.index("--memory-max") + 1] = value
            with self.subTest(value), self.assertRaises(SystemExit):
                self.call(*arguments)
        self.assertEqual(self.host.files(), before)
        self.assertEqual(self.host.commands, [])

    def test_it_needs_root(self):
        self.host.privileged = 1000
        for command in (ARGUMENTS, ["undo"], ["reset"]):
            self.assertEqual(self.call(*command)[0], 1)
        self.assertEqual(self.host.commands, [])

    def test_a_second_install_keeps_the_running_root(self):
        self.install()
        marker = self.host.path(f"{setup.NATIVE_ROOT}/marker")
        marker.write_text("same root")
        before = self.host.files()
        self.install()
        self.assertEqual(self.host.files(), before)

    def test_new_limits_replace_the_installation_only_when_unused(self):
        self.install()
        arguments = list(ARGUMENTS)
        arguments[arguments.index("--pids-max") + 1] = "256"
        scope = f"{setup.SLICE_CGROUP}/docker-abc.scope"
        self.host.occupy(scope)
        status, output = self.call(*arguments)
        self.assertEqual(status, 1)
        self.assertIn("stop the plurxd container first", output)
        self.assertEqual(self.host.read(f"{setup.NATIVE_ROOT}/pids.max"), "512")
        self.host.remove(scope)
        self.assertEqual(self.call(*arguments)[0], 0)
        self.assertEqual(self.host.read(f"{setup.NATIVE_ROOT}/pids.max"), "256")

    def test_an_interrupted_install_can_be_finished_or_undone(self):
        for finish in (ARGUMENTS, ["undo"]):
            with self.subTest(finish[0]):
                self.install()
                self.host.path(setup.SERVICE_UNIT).unlink()
                self.host.path(setup.PROGRAM).unlink()
                status, output = self.call(*finish)
                self.assertEqual(status, 0, output)

    def test_files_it_did_not_write_are_left_alone(self):
        self.host.put(setup.SERVICE_UNIT, "somebody else's unit\n")
        self.assertEqual(self.call(*ARGUMENTS)[0], 1)
        self.assertEqual(self.call("undo")[0], 1)
        self.assertEqual(self.host.read(setup.SERVICE_UNIT), "somebody else's unit\n")

    def test_a_file_changed_by_hand_is_never_removed(self):
        self.install()
        self.host.put(setup.SLICE_UNIT, "[Slice]\nMemoryLow=1G\n")
        for command in (["undo"], ["reset"], ARGUMENTS):
            status, output = self.call(*command)
            self.assertEqual(status, 1)
            self.assertIn("was changed after installation", output)

    def test_a_symlinked_target_is_refused(self):
        victim = self.host.path("/etc/victim")
        self.host.put("/etc/victim", "keep")
        self.host.path(setup.SLICE_UNIT).parent.mkdir(parents=True)
        self.host.path(setup.SLICE_UNIT).symlink_to(victim)
        self.assertEqual(self.call(*ARGUMENTS)[0], 1)
        self.assertEqual(victim.read_text(), "keep")

    def test_undo_restores_the_machine_exactly(self):
        self.host.put("/etc/systemd/system/other.service", "untouched\n")
        before = self.host.files()
        self.install()
        status, output = self.call("undo")
        self.assertEqual(status, 0, output)
        after = self.host.files()
        after.pop("proc/self/cgroup")  # the fixture's own service membership
        self.assertEqual(after, before)
        self.assertFalse(self.host.path(setup.CONFIG).parent.exists())
        self.assertFalse(self.host.path(setup.PROGRAM).parent.exists())
        self.assertEqual(self.host.owners[f"{setup.SLICE_CGROUP}/cgroup.procs"], 0)
        self.assertEqual(self.call("undo"), (0, "nothing is installed\n"))

    def test_undo_and_reset_refuse_while_the_root_is_in_use(self):
        self.install()
        for busy in (f"{setup.SLICE_CGROUP}/docker-abc.scope", setup.NATIVE_ROOT):
            self.host.occupy(busy)
            for command in ("undo", "reset"):
                with self.subTest(busy=busy, command=command):
                    before = list(self.host.commands)
                    self.assertEqual(self.call(command)[0], 1)
                    self.assertEqual(self.host.commands, before)
            self.host.put(f"{busy}/cgroup.events", "populated 0\n")

    def test_reset_replaces_a_used_root_with_an_empty_one(self):
        self.install()
        self.host.path(f"{setup.NATIVE_ROOT}/plurx-leftover").mkdir()
        self.assertEqual(self.call("reset")[0], 0)
        self.assertFalse(self.host.path(f"{setup.NATIVE_ROOT}/plurx-leftover").exists())

    def test_only_the_kits_own_units_are_ever_named(self):
        self.install()
        self.call("reset")
        self.call("undo")
        named = {part for command in self.host.commands for part in command[2:] if not part.startswith("--")}
        self.assertEqual(named, {setup.SERVICE, setup.SLICE})
        self.assertEqual({command[0] for command in self.host.commands}, {"systemctl"})

    def test_serve_refuses_outside_its_own_service(self):
        self.install()
        self.host.put("/proc/self/cgroup", "0::/user.slice/session-1.scope\n")
        self.host.remove(setup.SERVICE_CGROUP)
        self.assertEqual(self.call("serve")[0], 1)
        self.assertFalse(self.host.path(setup.NATIVE_ROOT).exists())

    def test_the_service_stays_running_and_is_ordered_not_bound_to_docker(self):
        unit = setup.service_unit()
        # An exited oneshot's empty cgroups are pruned, the root with them.
        self.assertIn("Type=notify\n", unit)
        self.assertNotIn("oneshot", unit)
        self.assertIn("Delegate=memory pids\n", unit)
        self.assertIn("OOMPolicy=continue\n", unit)
        self.assertIn("Before=docker.service\n", unit)
        for binding in ("Requires=", "BindsTo=", "PartOf=", "WantedBy=docker"):
            self.assertNotIn(binding, unit)


class CheckTests(KitCase):
    def setUp(self):
        super().setUp()
        self.install()
        self.logs = "INFO plurxd: listening\n"
        self.info = {"CgroupDriver": "systemd", "CgroupVersion": "2", "SecurityOptions": ["name=seccomp,profile=builtin"]}
        self.container = {
            "State": {"Running": True, "Status": "running", "Pid": 77, "StartedAt": "2026-01-01T00:00:00Z"},
            "Config": {"Env": [f"PLURX_NATIVE_CGROUP_ROOT={setup.NATIVE_ROOT}"]},
            "HostConfig": {
                "CgroupnsMode": "host",
                "SecurityOpt": ["no-new-privileges:true", "seccomp=" + json.dumps(json.loads(check.PROFILE.read_text()))],
            },
            "Mounts": [{"Source": setup.MOUNT, "Destination": setup.MOUNT, "RW": True}],
        }
        self.host.put("/proc/77/status", "Uid:\t1000\t1000\t1000\t1000\nCapBnd:\t0000000000000000\nNoNewPrivs:\t1\nSeccomp:\t2\n")
        self.host.put("/proc/77/cgroup", "0::/plurx.slice/plurx-cinema.slice/docker-abc.scope\n")
        self.host.machine = lambda: "x86_64"
        self.host.landlock_abi = lambda: 6
        self.host.output = self.output

    def output(self, *argv: str) -> str:
        if argv[:2] == ("docker", "info"):
            return json.dumps(self.info)
        if argv[:2] == ("docker", "inspect"):
            return json.dumps([self.container])
        if argv[:2] == ("docker", "logs"):
            return self.logs
        if argv[:2] == ("systemctl", "show"):
            return "ActiveState=active\nSubState=running\nUnitFileState=enabled\n"
        raise AssertionError(argv)

    def failures(self) -> set[str]:
        status, output = self.call(script=check)
        failed = set(re.findall(r"^FAIL  ([^:]+):", output, re.MULTILINE))
        self.assertEqual(status, 1 if failed else 0, output)
        self.assertEqual(output.count("      fix: "), len(failed), output)
        return failed

    def test_a_complete_installation_passes_and_nothing_is_written(self):
        before = self.host.files()
        self.assertEqual(self.failures(), set())
        self.assertEqual(self.host.files(), before)

    def test_each_host_precondition_fails_alone(self):
        native = setup.NATIVE_ROOT
        cases = {
            "x86-64": lambda: setattr(self.host, "machine", lambda: "aarch64"),
            "Landlock": lambda: setattr(self.host, "landlock_abi", lambda: 5),
            "unified cgroup v2": lambda: self.host.put(f"{setup.MOUNT}/cgroup.controllers", "cpu io\n"),
            "Docker engine": lambda: self.info.update(CgroupDriver="cgroupfs"),
            "root limits": lambda: self.host.put(f"{native}/memory.max", "max\n"),
            "root controllers": lambda: self.host.put(f"{native}/cgroup.subtree_control", "memory\n"),
            "swap accounting": lambda: self.host.path(f"{native}/memory.swap.max").unlink(),
            "ownership": lambda: self.host.owners.update({f"{setup.SLICE_CGROUP}/cgroup.procs": 0}),
        }
        self.assert_each_alone(cases)

    def test_each_container_precondition_fails_alone(self):
        cases = {
            "daemon uid": lambda: self.host.put("/proc/77/status", self.host.read("/proc/77/status").replace("1000", "1001")),
            "daemon cgroup": lambda: self.host.put("/proc/77/cgroup", "0::/plurx.slice/docker-abc.scope\n"),
            "cgroup namespace": lambda: self.container["HostConfig"].update(CgroupnsMode="private"),
            "cgroup mount": lambda: self.container["Mounts"][0].update(RW=False),
            "root variable": lambda: self.container["Config"].update(Env=[]),
            "seccomp profile": lambda: self.container["HostConfig"].update(SecurityOpt=["no-new-privileges:true"]),
            "privileges": lambda: self.host.put("/proc/77/status", self.host.read("/proc/77/status").replace("NoNewPrivs:\t1", "NoNewPrivs:\t0")),
            "leaf limits": lambda: self.container["Config"]["Env"].append("PLURX_NATIVE_CGROUP_LEAF_LIMITS=134217728,16"),
            "daemon verdict": lambda: setattr(self, "logs", "INFO no delegated native root; finite producers run uncontained\n"),
        }
        self.assert_each_alone(cases)

    def assert_each_alone(self, cases):
        for name, spoil in cases.items():
            with self.subTest(name):
                self.setUp()
                spoil()
                self.assertEqual(self.failures(), {name})

    def test_a_profile_that_only_resembles_the_kits_fails(self):
        for profile in ("unconfined", (KIT / "seccomp-upstream-v0.3.0.json").read_text()):
            self.container["HostConfig"]["SecurityOpt"] = ["seccomp=" + profile]
            self.assertEqual(self.failures(), {"seccomp profile"})

    def test_nothing_installed_and_no_container_are_failures_not_errors(self):
        self.call("undo")
        self.container["State"].update(Running=False, Status="exited")
        failed = self.failures()
        self.assertLessEqual({"kit files", "root limits", "root controllers", "ownership", "container"}, failed)


class ContractTests(unittest.TestCase):
    """What the kit sets must be what the daemon's Rust asks for."""

    compose = (KIT / "docker-compose.native-root.example.yml").read_text()
    linux = (CORE / "process/containment/linux.rs").read_text()
    launch = (CORE / "process/contained_launch.rs").read_text()
    runtime = (CORE / "adaptive_resources/runtime/finite_native.rs").read_text()

    def test_the_variables_are_the_ones_the_daemon_reads(self):
        startup = (ROOT / "crates/plurxd-media-core/src/vod/resource_startup.rs").read_text()
        for name in (check.ROOT_VARIABLE, check.LEAF_VARIABLE):
            self.assertIn(f'var_os("{name}")', startup)
        self.assertIn(f"\n      {check.ROOT_VARIABLE}: {setup.NATIVE_ROOT}\n", self.compose)

    def test_the_example_gives_the_membership_and_mount_the_daemon_checks(self):
        # Same mount, rooted at `/`, holding both the root and the daemon.
        self.assertIn('mount_root != Some("/")', self.linux)
        self.assertIn("path.starts_with(mount_point)", self.linux)
        for line in ("cgroup_parent: plurx-cinema.slice", "cgroup: host", "source: /sys/fs/cgroup", "target: /sys/fs/cgroup",
                     "- seccomp:./container-native-root/seccomp.json", "- no-new-privileges:true", "- ALL"):
            self.assertRegex(self.compose, rf"(?m)^ +(- )?{re.escape(line)}$")
        self.assertNotRegex(self.compose, r"(?m)^ +read_only: true")
        # The common ancestor of a sibling leaf is the slice the kit chowns.
        self.assertIn("let ancestor = common_cgroup_ancestor(path, &self_path);", self.linux)
        self.assertEqual(str(Path(setup.SERVICE_CGROUP).parent), setup.SLICE_CGROUP)

    def test_the_controllers_and_limits_are_the_ones_the_daemon_checks(self):
        needed = re.search(r'!\[("memory", "pids")\]', self.linux)
        self.assertEqual(tuple(json.loads(f"[{needed[1]}]")), setup.CONTROLLERS)
        self.assertIn('read_limit(c"memory.max")', self.linux)
        self.assertIn('read_limit(c"pids.max")', self.linux)
        document = re.search(r"fn adaptive_planning_document_limits.*?NativeDomainLimits::new\((\d+) \* 1024 \* 1024, (\d+)\)", self.runtime, re.DOTALL)
        self.assertEqual((int(document[1]) * 1024**2, int(document[2])), (setup.MIN_MEMORY, setup.MIN_PIDS))

    def test_the_host_requirements_match_the_startup_probe(self):
        sandbox = (CORE / "process/contained_launch/sandbox.rs").read_text()
        self.assertIn(f"const MIN_ABI: libc::c_long = {check.LANDLOCK_ABI};", sandbox)
        self.assertIn(f'"{check.REFUSAL}; finite producers run uncontained"', self.runtime)
        self.assertEqual(proof.REFUSAL, check.REFUSAL)

    def test_a_used_root_is_refused_only_with_leaf_limits_and_never_swept(self):
        """The rule behind `setup reset` and the check's leaf-limits line."""
        self.assertIn("root.leaf_limits.is_some(),\n        ) {", self.runtime)
        self.assertIn("if require_clean_parent {\n            require_clean_finite_parent(", self.linux)
        # Every removal acts on a directory this process created and still holds.
        production = self.linux[: self.linux.index("\nmod tests {")]
        self.assertNotIn("read_dir", production)
        self.assertNotIn("getdents", production)

    def test_the_seccomp_profile_is_upstreams_with_clone3_allowed(self):
        upstream = json.loads((KIT / "seccomp-upstream-v0.3.0.json").read_text())
        derived = json.loads(check.PROFILE.read_text())
        rules = derived.pop("syscalls")
        expected = []
        for rule in upstream.pop("syscalls"):
            if rule["names"] == ["clone3"]:
                self.assertEqual((rule["action"], rule["errnoRet"]), ("SCMP_ACT_ERRNO", 38))
                continue
            expected.append({**rule, "names": [name for name in rule["names"] if name != "clone3"]})
        changed = [rule for rule in rules if "clone3" in rule["names"]]
        self.assertEqual([(rule["names"], rule["action"], set(rule)) for rule in changed],
                         [(["clone3"], "SCMP_ACT_ALLOW", {"names", "action", "comment"})])
        self.assertEqual([rule for rule in rules if rule not in changed], expected)
        self.assertEqual(derived, upstream)

    def test_the_profile_allows_every_syscall_the_launcher_makes(self):
        allowed = {name for rule in json.loads(check.PROFILE.read_text())["syscalls"]
                   if rule["action"] == "SCMP_ACT_ALLOW" and "includes" not in rule for name in rule["names"]}
        sources = self.linux + (CORE / "process/contained_launch/linux.rs").read_text() + self.launch[: self.launch.index("\nmod tests {")]
        made = set(re.findall(r"libc::SYS_(\w+)", sources))
        self.assertIn("clone3", made)
        self.assertLessEqual(made | {"landlock_create_ruleset", "landlock_add_rule", "landlock_restrict_self", "seccomp"}, allowed)

    def test_no_default_installation_uses_the_kit(self):
        for name in ("docker-compose.yml", "docker-compose.override.example.yml", ".env.example", "plurxd.service", "install"):
            text = (ROOT / "deploy" / name).read_text()
            self.assertNotIn("NATIVE_CGROUP", text)
            self.assertNotIn("container-native-root", text)


class ProofTests(unittest.TestCase):
    def machine(self, marker: str | None) -> Path:
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        root = Path(directory.name)
        (root / "etc").mkdir()
        (root / "etc/machine-id").write_text("a" * 32 + "\n")
        if marker is not None:
            (root / proof.MARKER.lstrip("/")).write_text(marker)
        return root

    def test_it_runs_only_in_a_marked_fresh_virtual_machine(self):
        good = self.machine("a" * 32 + "\n")
        self.assertEqual(proof.guard(good, True, "", 0, True), [])
        refusals = {
            "bare metal": (good, False, "", 0),
            "no marker": (self.machine(None), True, "", 0),
            "another machine's marker": (self.machine("b" * 32), True, "", 0),
            "empty marker": (self.machine(""), True, "", 0),
            "containers present": (good, True, "abc123\n", 0),
            "not root": (good, True, "", 1000),
        }
        for name, case in refusals.items():
            with self.subTest(name):
                self.assertEqual(len(proof.guard(*case, True)), 1)
        (good / "srv/plurx").mkdir(parents=True)
        self.assertEqual(len(proof.guard(good, True, "", 0, True)), 1)
        self.assertEqual(proof.guard(good, True, "abc123\n", 0, False), [])

    def test_a_machine_without_an_identity_is_refused(self):
        blank = self.machine("")
        (blank / "etc/machine-id").write_text("")
        self.assertEqual(len(proof.guard(blank, True, "", 0, True)), 1)

    def test_it_runs_real_ignored_tests_and_names_the_kits_paths(self):
        sources = "".join((CORE / name).read_text() for name in (
            "process/contained_launch.rs", "process/containment/linux.rs",
            "adaptive_resources/runtime/operations/copy_vod/runtime_tests.rs",
            "adaptive_resources/runtime/finite_vod/tests/retirement_readers.rs",
        ))
        for name in (*proof.KERNEL_TESTS, proof.COPY_TEST, proof.INDEXED_TEST):
            with self.subTest(name):
                self.assertRegex(sources, rf"#\[ignore = \"[^\"]+\"\]\s+(async )?fn {name}\(\)")
        self.assertEqual((proof.NATIVE, proof.SLICE, proof.SERVICE), (setup.NATIVE_ROOT, setup.SLICE, setup.SERVICE))

    def test_every_phase_exists_and_the_proof_downloads_nothing(self):
        for name in proof.BEFORE + proof.AFTER:
            self.assertTrue(callable(getattr(proof.Proof, name)))
        source = (KIT / "vm-proof").read_text()
        for word in ("apt-get", "curl", "docker\", \"pull", "docker\", \"build", "docker\", \"load"):
            self.assertNotIn(word, source)


if __name__ == "__main__":
    unittest.main()
