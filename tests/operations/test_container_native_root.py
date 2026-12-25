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
import math
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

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
        for program in ("/usr/bin/python3", "/usr/bin/sleep"):
            self.put(program, "")
            self.path(program).chmod(0o755)
        self.accounts: dict[int, tuple[str, str]] = {}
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

    def account(self, uid: int) -> tuple[str, str] | None:
        return self.accounts.get(uid)

    def remove_cgroup(self, name: str) -> None:
        self.remove(name)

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
            "cgroup.stat": "nr_descendants 0\nnr_dying_descendants 0\n",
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

    def test_the_root_holds_leaves_only_and_never_swaps(self):
        self.install()
        limits = {name: self.host.read(f"{setup.NATIVE_ROOT}/{name}")
                  for name in ("memory.swap.max", "cgroup.max.depth", "cgroup.max.descendants")}
        self.assertEqual(limits, {"memory.swap.max": "0", "cgroup.max.depth": "1", "cgroup.max.descendants": "256"})

    def test_a_person_who_logs_in_is_refused_unless_accepted(self):
        session = f"{setup.MOUNT}/user.slice/user-1000.slice"
        cases = {
            "a session": lambda: self.host.path(session).mkdir(parents=True),
            "a login shell": lambda: self.host.accounts.update({1000: ("alex", "/bin/bash")}),
            "the default shell": lambda: self.host.accounts.update({1000: ("alex", "")}),
        }
        for name, arrange in cases.items():
            with self.subTest(name):
                self.setUp()
                arrange()
                before = self.host.files()
                status, output = self.call(*ARGUMENTS)
                self.assertEqual(status, 1, output)
                self.assertIn("kill or freeze", output)
                self.assertEqual((self.host.files(), self.host.commands), (before, []))
                status, output = self.call(*ARGUMENTS, "--accept-login-uid")
                self.assertEqual(status, 0, output)
                self.assertEqual(self.call(*ARGUMENTS)[0], 1, "acceptance is given each time")

    def test_a_service_account_needs_no_acceptance(self):
        for shell in ("/usr/sbin/nologin", "/sbin/nologin", "/bin/false"):
            with self.subTest(shell):
                self.setUp()
                self.host.accounts[1000] = ("plurx", shell)
                self.install()

    def test_both_programs_the_service_runs_are_checked_first(self):
        for program in ("/usr/bin/python3", "/usr/bin/sleep"):
            with self.subTest(program):
                self.setUp()
                self.host.path(program).chmod(0o644)
                status, output = self.call(*ARGUMENTS)
                self.assertEqual(status, 1)
                self.assertIn(program, output)
                self.assertEqual(self.host.commands, [])

    def test_an_old_tree_is_replaced_and_never_adopted(self):
        self.install()
        native = self.host.path(setup.NATIVE_ROOT)
        self.host.put("/proc/self/cgroup", "0::" + setup.SERVICE_CGROUP.removeprefix(setup.MOUNT) + "\n")
        (native / "plurx-leftover").mkdir()
        (native / "memory.max").write_text("1")
        self.host.path(f"{setup.SERVICE_CGROUP}/holder").mkdir(exist_ok=True)
        setup.create_root(self.host, setup.installed(self.host))
        self.assertFalse((native / "plurx-leftover").exists())
        self.assertEqual((native / "memory.max").read_text(), str(2 * GIB))
        self.host.occupy(setup.NATIVE_ROOT)
        with self.assertRaisesRegex(setup.Refused, "still run"):
            setup.create_root(self.host, setup.installed(self.host))

    def test_removing_a_cgroup_is_rmdir_alone_children_first(self):
        directory = self.host.path("/tree")
        (directory / "leaf/below").mkdir(parents=True)
        setup.Host(str(self.host.prefix)).remove_cgroup("/tree")
        self.assertFalse(directory.exists())
        self.host.put("/tree/leaf/file", "kept")
        with self.assertRaises(OSError):
            setup.Host(str(self.host.prefix)).remove_cgroup("/tree")
        self.assertEqual(self.host.read("/tree/leaf/file"), "kept")

    def test_needrestart_leaves_the_service_alone(self):
        self.install()
        rule = self.host.path(setup.NEEDRESTART)
        self.assertIn("plurx-native-root", rule.read_text())
        if not shutil.which("perl"):
            self.skipTest("needrestart's configuration is Perl")
        # As needrestart applies it: skip a service whose name matches a 0.
        program = """our %nrconf; do $ARGV[0]; die $@ if $@; my @kept;
            for my $rc (@ARGV[1..$#ARGV]) { for (keys %{$nrconf{override_rc}}) {
                push @kept, $rc if $rc =~ /$_/ && !$nrconf{override_rc}{$_} } } print "@kept";"""
        kept = subprocess.run(["perl", "-e", program, str(rule), setup.SERVICE, "docker.service", "plurx-native-root-2.service"],
                              capture_output=True, text=True, check=True).stdout
        self.assertEqual(kept, setup.SERVICE)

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
        for present in ("", "/etc/needrestart", "/etc/needrestart/conf.d", "/usr/local/lib"):
            with self.subTest(present):
                self.setUp()
                if present:
                    self.host.path(present).mkdir(parents=True)
                self.assert_undo_is_exact()

    def directories(self) -> set[str]:
        return {str(path) for top in ("etc", "usr") for path in self.host.path(top).rglob("*") if path.is_dir()}

    def assert_undo_is_exact(self):
        self.host.put("/etc/systemd/system/other.service", "untouched\n")
        before, directories = self.host.files(), self.directories()
        self.install()
        self.install()  # a rerun must not forget what the first one created
        status, output = self.call("undo")
        self.assertEqual(status, 0, output)
        after = self.host.files()
        after.pop("proc/self/cgroup")  # the fixture's own service membership
        self.assertEqual(after, before)
        self.assertEqual(self.directories(), directories)
        self.assertEqual(self.host.owners[f"{setup.SLICE_CGROUP}/cgroup.procs"], 0)
        self.assertEqual(self.call("undo"), (0, "nothing is installed\n"))

    def test_an_older_record_can_still_be_undone(self):
        before, directories = self.host.files(), self.directories()
        self.install()
        record = json.loads(self.host.read(setup.CONFIG))
        for key in (setup.ACCEPT_LOGIN, "created"):
            del record[key]
        del record["sha256"][setup.NEEDRESTART]
        self.host.path(setup.NEEDRESTART).unlink()
        for name in ("/etc/needrestart/conf.d", "/etc/needrestart"):
            self.host.path(name).rmdir()
        self.host.put(setup.CONFIG, json.dumps(record))
        self.assertEqual(self.call("undo")[0], 0)
        after = self.host.files()
        after.pop("proc/self/cgroup")
        self.assertEqual(after, before)
        kits = {str(self.host.path(name).parent) for name in (setup.CONFIG, setup.PROGRAM)}
        self.assertFalse(kits & self.directories())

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
            "State": {"Running": True, "Status": "running", "Pid": 77, "StartedAt": "2026-01-01T00:00:00.123456789Z"},
            "Config": {"Env": [f"PLURX_NATIVE_CGROUP_ROOT={setup.NATIVE_ROOT}"]},
            "HostConfig": {
                "CgroupnsMode": "host",
                "Init": False,
                "SecurityOpt": ["no-new-privileges:true", "seccomp=" + json.dumps(json.loads(check.PROFILE.read_text()))],
            },
            "Mounts": [{"Source": setup.MOUNT, "Destination": setup.MOUNT, "RW": True}],
        }
        self.host.put("/proc/77/status", "Uid:\t1000\t1000\t1000\t1000\nCapBnd:\t0000000000000000\nNoNewPrivs:\t1\nSeccomp:\t2\n")
        self.host.put("/proc/77/cgroup", "0::/plurx.slice/plurx-cinema.slice/docker-abc.scope\n")
        self.host.put("/proc/77/comm", "plurxd\n")
        self.holder = 88
        self.start_time(77, 5000)
        self.start_time(88, 4000)
        self.host.machine = lambda: "x86_64"
        self.host.landlock_abi = lambda: 6
        self.host.output = self.output

    def start_time(self, pid: int, ticks: int) -> None:
        # Fields 3 to 21, then starttime; the name may hold ") ".
        self.host.put(f"/proc/{pid}/stat", f"{pid} (a) b) S {' '.join(['1'] * 18)} {ticks} 9 9\n")

    def output(self, *argv: str) -> str:
        if argv[:2] == ("docker", "info"):
            return json.dumps(self.info)
        if argv[:2] == ("docker", "inspect"):
            return json.dumps([self.container])
        if argv[:2] == ("docker", "logs"):
            return self.logs
        if argv == ("systemctl", "show", setup.SERVICE, "--property=MainPID", "--value"):
            return f"{self.holder}\n"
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
            "login uid": lambda: self.host.accounts.update({1000: ("alex", "/bin/bash")}),
            "room for leaves": lambda: self.host.put(f"{native}/cgroup.stat", "nr_descendants 241\n"),
            "ownership": lambda: self.host.owners.update({f"{setup.SLICE_CGROUP}/cgroup.procs": 0}),
        }
        self.assert_each_alone(cases)

    def test_each_container_precondition_fails_alone(self):
        cases = {
            "daemon uid": lambda: self.host.put("/proc/77/status", self.host.read("/proc/77/status").replace("1000", "1001")),
            "daemon cgroup": lambda: self.host.put("/proc/77/cgroup", "0::/plurx.slice/docker-abc.scope\n"),
            "cgroup namespace": lambda: self.container["HostConfig"].update(CgroupnsMode="private"),
            "no init": lambda: self.container["HostConfig"].update(Init=None),
            "cgroup mount": lambda: self.container["Mounts"][0].update(RW=False),
            "root variable": lambda: self.container["Config"].update(Env=[]),
            "seccomp profile": lambda: self.container["HostConfig"].update(SecurityOpt=["no-new-privileges:true"]),
            "privileges": lambda: self.host.put("/proc/77/status", self.host.read("/proc/77/status").replace("NoNewPrivs:\t1", "NoNewPrivs:\t0")),
            "leaf limits": lambda: self.container["Config"]["Env"].append("PLURX_NATIVE_CGROUP_LEAF_LIMITS=134217728,16"),
            "same root": lambda: self.start_time(88, 5001),
            "daemon verdict": lambda: setattr(self, "logs", "INFO no delegated native root; finite producers run uncontained\n"),
        }
        self.assert_each_alone(cases)

    def test_a_root_without_its_process_is_not_the_same_root(self):
        self.holder = 0
        self.host.put("/proc/0/stat", self.host.read("/proc/88/stat"))
        self.assertEqual(self.failures(), {"same root"})

    def test_the_process_that_makes_the_root_is_the_one_systemd_names(self):
        """What lets the check read the root's age from MainPID."""
        self.assertIn(f"ExecStart=/usr/bin/python3 -I {setup.PROGRAM} serve\n", setup.service_unit())
        self.assertIn('os.execv("/usr/bin/sleep"', (KIT / "setup").read_text())

    def test_with_dockers_init_the_daemon_is_its_child(self):
        """Docker names the init; every row must look at plurxd itself."""
        # Even when Docker reports no init, PID 1 must be plurxd.
        self.container["State"]["Pid"] = 70
        self.host.put("/proc/70/comm", "docker-init\n")
        self.host.put("/proc/70/task/70/children", "71 72 77 \n")  # 71 has ended
        self.host.put("/proc/70/status", "Uid:\t0\t0\t0\t0\nCapBnd:\tff\nNoNewPrivs:\t0\nSeccomp:\t0\n")
        self.host.put("/proc/72/comm", "ffmpeg\n")
        self.assertEqual(self.failures(), {"no init"})
        self.start_time(77, 3000)
        self.assertEqual(self.failures(), {"no init", "same root"})
        self.host.put("/proc/77/comm", "sh\n")
        self.assertEqual(self.failures(), {"container"})

    def test_a_container_that_runs_something_else_is_not_the_daemon(self):
        self.host.put("/proc/77/comm", "sleep\n")
        self.assertEqual(self.failures(), {"container"})
        self.host.path("/proc/77/comm").unlink()
        self.assertEqual(self.failures(), {"container"})

    def assert_each_alone(self, cases):
        for name, spoil in cases.items():
            with self.subTest(name):
                self.setUp()
                spoil()
                self.assertEqual(self.failures(), {name})

    def test_each_limit_and_a_kernel_without_swap_accounting_are_noticed(self):
        for name in ("memory.max", "pids.max", "cgroup.max.depth", "cgroup.max.descendants"):
            with self.subTest(name):
                self.setUp()
                self.host.put(f"{setup.NATIVE_ROOT}/{name}", "max\n")
                self.assertEqual(self.failures(), {"root limits"})
        self.setUp()
        self.host.path(f"{setup.NATIVE_ROOT}/memory.swap.max").unlink()
        self.assertEqual(self.failures(), {"root limits", "swap accounting"})

    def test_an_accepted_login_uid_passes_and_is_named(self):
        self.call("undo")
        self.host.accounts[1000] = ("alex", "/bin/bash")
        self.assertEqual(self.call(*ARGUMENTS, "--accept-login-uid")[0], 0)
        self.assertEqual(self.failures(), set())
        self.assertIn("alex", self.call(script=check)[1])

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
        for line in ("cgroup_parent: plurx-cinema.slice", "cgroup: host", "init: false", "source: /sys/fs/cgroup", "target: /sys/fs/cgroup",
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
        # The daemon reads no other limit of its root, so the kit may set them;
        # and it makes leaves directly below the root, which depth 1 allows.
        self.assertNotIn("cgroup.max", self.linux)
        self.assertIn("mkdirat(created.parent.as_raw_fd()", self.linux)
        self.assertIn(f"const MAX_NATIVE_DOMAINS: usize = {setup.DAEMON_LEAVES};", self.linux)
        document = re.search(r"fn adaptive_planning_document_limits.*?NativeDomainLimits::new\((\d+) \* 1024 \* 1024, (\d+)\)", self.runtime, re.DOTALL)
        self.assertEqual((int(document[1]) * 1024**2, int(document[2])), (setup.MIN_MEMORY, setup.MIN_PIDS))

    def test_the_host_requirements_match_the_startup_probe(self):
        sandbox = (CORE / "process/contained_launch/sandbox.rs").read_text()
        self.assertIn(f"const MIN_ABI: libc::c_long = {check.LANDLOCK_ABI};", sandbox)
        self.assertIn(f'"{check.REFUSAL}; finite producers run uncontained"', self.runtime)
        self.assertEqual(proof.REFUSAL, check.REFUSAL)

    def test_a_used_root_is_refused_only_with_leaf_limits_and_swept_only_at_startup(self):
        """The rule behind `setup reset` and the check's leaf-limits line."""
        self.assertIn("root.leaf_limits.is_some(),\n        ) {", self.runtime)
        self.assertIn("if require_clean_parent {\n            require_clean_finite_parent(", self.linux)
        # Every removal acts on a directory this process created and still holds,
        # but one: before its first launch, the empty leaves of earlier daemons.
        production = self.linux[: self.linux.index("\nmod tests {")]
        self.assertEqual(production.count("read_dir"), 1)
        self.assertNotIn("getdents", production)
        sweep = production[production.index("fn remove_ended_leaves("):]
        sweep = sweep[: sweep.index("\n    }\n")]
        self.assertIn("read_dir", sweep)
        self.assertIn("Uuid::try_parse", sweep)
        self.assertEqual(self.runtime.count("remove_ended_leaves("), 1)

    def test_a_replaced_root_is_refused_and_never_bypassed(self):
        """The rule behind the check's same-root line and the needrestart rule."""
        for reason in proof.ROOT_REPLACED:
            self.assertIn(reason, self.linux)
        # Every such refusal in that file but the one about a new leaf.
        given = re.findall(r'"([^"]*(?:identity changed|link replaced|no longer names)[^"]*)"', self.linux)
        given.remove("created native directory identity changed")
        for reason in given:
            self.assertTrue(any(part in reason for part in proof.ROOT_REPLACED), reason)
        operations = (CORE / "adaptive_resources/runtime/operations/finite_vod.rs").read_text()
        self.assertIn("original.verify_finite_limits()?;", operations)
        # What runs contained is decided from what startup found, not again.
        self.assertIn("pub fn has_finite_native_root(&self) -> bool {\n        self.native_root.is_some()", self.runtime)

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

    def test_the_guides_install_example_uses_a_dedicated_account(self):
        guide = (ROOT / "docs/performance/ADAPTIVE-PLAYBACK-CONTAINER-ROOT.md").read_text()
        self.assertIn('setup install --uid "$(id -u plurx)"', guide)
        self.assertNotIn("--uid 1000", guide)
        self.assertIn("kill or freeze", guide)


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
        for word in ("apt-get", "curl", 'docker", "pull', 'docker", "build', 'docker", "load'):
            self.assertNotIn(word, source)

    INSPECTED = {
        "Config": {"User": "1500:1500"},
        "HostConfig": {
            "CgroupnsMode": "host", "CgroupParent": "plurx-cinema.slice", "CapDrop": ["ALL"], "CapAdd": None,
            "GroupAdd": None, "Privileged": False,
            "SecurityOpt": ["no-new-privileges:true", 'seccomp={"defaultAction":"x"}'],
        },
        "Mounts": [{"Source": "/srv/data", "Destination": "/var/lib/plurx", "RW": True},
                   {"Source": "/sys/fs/cgroup", "Destination": "/sys/fs/cgroup", "RW": True}],
    }

    def test_the_tests_get_the_boundary_docker_reports(self):
        profile = self.machine(None) / "profile.json"
        flags = proof.boundary(self.INSPECTED, profile)
        self.assertEqual(flags, [
            "--user", "1500:1500", "--cgroupns", "host", "--cgroup-parent", "plurx-cinema.slice", "--cap-drop", "ALL",
            "--security-opt", "no-new-privileges:true", "--security-opt", f"seccomp={profile}",
            "-v", "/sys/fs/cgroup:/sys/fs/cgroup:rw",
        ])
        self.assertEqual(profile.read_text(), '{"defaultAction":"x"}')
        # A setting plurxd did not get, or got beyond the kit's, shows.
        weaker = json.loads(json.dumps(self.INSPECTED))
        weaker["HostConfig"].update(CapDrop=None, CapAdd=["SYS_ADMIN"], SecurityOpt=["seccomp=unconfined"], Privileged=True)
        weaker["Mounts"][1]["RW"] = False
        flags = proof.boundary(weaker, profile)
        self.assertNotIn("--cap-drop", flags)
        self.assertNotIn("--init", flags)
        weaker["HostConfig"]["Init"] = True
        self.assertIn("--init", proof.boundary(weaker, profile))
        self.assertLessEqual({"SYS_ADMIN", "seccomp=unconfined", "--privileged", "/sys/fs/cgroup:/sys/fs/cgroup:ro"}, set(flags))

    def process(self, proc: Path, pid: int, command: str, cgroup: str, parent: int) -> None:
        (proc / str(pid)).mkdir(parents=True)
        (proc / str(pid) / "cmdline").write_text(command.replace(" ", "\0"))
        (proc / str(pid) / "cgroup").write_text(f"0::{cgroup}\n")
        (proc / str(pid) / "stat").write_text(f"{pid} (a) b) S {parent} 1 1\n")

    def test_only_the_daemons_own_encode_in_a_leaf_counts(self):
        proc = self.machine(None) / "proc"
        native = proof.NATIVE.removeprefix("/sys/fs/cgroup")
        encode = "/proc/self/fd/9 -i /dev/fd/3 -c:v libx264"
        self.process(proc, 10, encode, f"{native}/plurx-a", 77)
        self.process(proc, 11, encode, "/plurx.slice/plurx-cinema.slice/docker-a.scope", 77)
        self.process(proc, 12, encode, f"{native}/plurx-b", 5)
        self.process(proc, 13, "ffmpeg -f lavfi -i color -c:v libx264", "/plurx.slice/docker-a.scope", 77)
        self.process(proc, 14, "ffprobe /dev/fd/3", f"{native}/plurx-c", 77)
        (proc / "15").mkdir()  # it ended while being read
        (proc / "self").mkdir()
        seen = proof.encoders(proc)
        self.assertEqual(set(seen), {10, 11, 12})
        self.assertEqual([pid for pid in sorted(seen) if proof.contained(seen[pid], 77)], [10])
        # The recognized names are the ones the daemon really passes.
        self.assertIn('Encoder::Software => "libx264"', (CORE / "transcode/encoder.rs").read_text())
        self.assertIn('PathBuf::from("/dev/fd/3")', (CORE / "adaptive_resources/runtime/finite_vod/command.rs").read_text())

    FMP4 = b"\0\0\0\x08styp" + b"\0\0\0\x0cmoofabcd" + b"\0\0\0\x0cmdatdata"
    TS = (b"\x47\x40\0\x10" + b"\xff" * 184) + (b"\x47\x41\0\x10\0\0\1\xe0" + b"\xff" * 180)

    def fake_build(self, seen: dict, peaks: list[int], segment: bytes = FMP4) -> dict:
        """`build` with the daemon, /proc and the kernel's peak replaced."""
        root = self.machine(None) / "native"
        root.mkdir()
        (root / "memory.peak").write_text("")
        (root / "pids.peak").write_text("9\n")
        run = proof.Proof({"files": [1]})
        run.ready = run.container = lambda: {"Pid": 77}
        run.play = lambda file, wait, height: ("session", segment)
        run.ask = lambda *_: (204, b"")
        with mock.patch.object(proof, "NATIVE", str(root)), mock.patch.object(proof, "encoders", lambda _: seen), \
                mock.patch.object(proof, "contained", lambda process, daemon: process["inside"] and daemon == 77), \
                mock.patch.object(proof.os, "pread", lambda *_: str(peaks.pop(0)).encode()):
            return run.build(0)

    def test_a_served_build_alone_is_not_proof(self):
        inside, outside = {"inside": True, "cgroup": "a"}, {"inside": False, "cgroup": "b"}
        self.assertEqual(self.fake_build({1: inside}, [10, 20])["memory_peak"], [10, 20])
        for name, seen, peaks in (("no encode seen", {}, [10, 20]), ("an encode outside", {1: inside, 2: outside}, [10, 20]),
                                  ("only outside", {2: outside}, [10, 20]), ("no memory used", {1: inside}, [10, 10])):
            with self.subTest(name), self.assertRaises(proof.Failed):
                self.fake_build(seen, peaks)

    def test_a_segment_must_be_real_media_in_either_container(self):
        self.assertEqual(proof.container_format(self.FMP4), "fragmented MP4")
        self.assertEqual(proof.container_format(self.TS), "MPEG-TS")
        moof, mdat = b"\0\0\0\x0cmoofabcd", b"\0\0\0\x0cmdatdata"
        wide = b"\0\0\0\1mdat" + (20).to_bytes(8, "big") + b"data"
        self.assertEqual(proof.container_format(moof + wide), "fragmented MP4")
        bad = {
            "empty": b"", "the names alone": b"moof mdat", "an error page": b'{"code":"moof mdat"}' * 20, "no fragment": mdat,
            "media before its header": mdat + moof, "empty media": moof + b"\0\0\0\x08mdat", "cut short": (moof + mdat)[:-1],
            "lost sync": self.TS[:188] + b"\0" + self.TS[189:], "tables alone": self.TS[:188] * 2,
        }
        for name, segment in bad.items():
            with self.subTest(name), self.assertRaises(proof.Failed):
                proof.container_format(segment)
        inside = {1: {"inside": True, "cgroup": "a"}}
        self.assertEqual(self.fake_build(inside, [10, 20], self.TS)["segment"], "MPEG-TS")
        with self.assertRaises(proof.Failed):
            self.fake_build(inside, [10, 20], b"moof mdat")

    def played(self, answers, logs: str = "", wait: int = 900):
        """`play` against `answers(method)`, and the seconds it took."""
        now = [0.0]
        run = proof.Proof({})
        run.log = io.StringIO()
        run.ask = lambda method, path, body=None: answers(method, path, now[0])
        run.run = lambda *argv, **_: logs
        with mock.patch.object(proof.time, "monotonic", lambda: now[0]), \
                mock.patch.object(proof.time, "sleep", lambda seconds: now.__setitem__(0, now[0] + seconds)):
            try:
                return run.play(1, wait), now[0]
            except proof.Unplayed as error:
                return error, now[0]

    STARTED = json.dumps({"session_id": "s", "playlist_url": "/api/v1/hls/s/index.m3u8"}).encode()
    BUSY = json.dumps({"code": proof.CAPACITY, "error": f"{proof.ADMISSION}: HardLimit(Memory)"}).encode()

    def test_a_refused_admission_ends_the_wait_and_says_so(self):
        error, seconds = self.played(lambda *_: (503, self.BUSY))
        self.assertIn("HardLimit(Memory)", str(error))
        self.assertIn("admission refused", str(error))
        self.assertLess(seconds, 60)
        # The session was granted, and its producer refused behind it.
        behind = lambda method, *_: (200, self.STARTED) if method == "POST" else (503, b"starting")
        error, seconds = self.played(behind, f"WARN x\nWARN producer failed: {proof.ADMISSION}: StaleEpoch\nINFO y\n")
        self.assertIn("StaleEpoch", str(error))
        self.assertLess(seconds, 60)

    def test_a_slow_index_or_a_brief_refusal_is_waited_for(self):
        def answers(method, path, now):
            if method == "POST":
                return (200, self.STARTED) if now > 300 else (503, self.BUSY if now % 60 < 30 else b'{"code":"vod_index_pending"}')
            return (200, b"#EXTM3U\n0.m4s\n") if path.endswith("m3u8") else (200, b"media")

        (session, segment), seconds = self.played(answers)
        self.assertEqual((session, segment), ("s", b"media"))
        self.assertGreater(seconds, 300)

    def test_the_refusals_are_the_ones_the_daemon_gives(self):
        create = (ROOT / "crates/plurxd-http/src/http/hls/create.rs").read_text()
        self.assertRegex(create, rf'if code == "vod_family_capacity" {{\s+return ApiError::TypedRetry {{\s+[^}}]+code: "{proof.CAPACITY}"')
        software = (ROOT / "crates/plurxd-media-core/src/vod/finite_software.rs").read_text()
        self.assertEqual(software.count(f'format!("{proof.ADMISSION}: {{refusal:?}}")'), 2)

    def test_a_six_gib_vm_admits_one_build(self):
        """The proof's arithmetic against the constants admission charges."""
        profile = (ROOT / "crates/plurxd-media-core/src/vod/finite_profile.rs").read_text()
        names = {"MIB": 1024**2, "COPY_SEGMENT_MAX_BYTES": 64 * 1024**2}
        self.assertIn("pub const COPY_SEGMENT_MAX_BYTES: usize = 64 * 1024 * 1024;", (CORE / "transcode/mod.rs").read_text())
        for name, value in re.findall(r"^(?:pub\(super\) )?const (\w+): \w+ = (\w+(?: \* \w+)*);", profile, re.MULTILINE):
            names[name] = math.prod(names[part] if part in names else int(part) for part in value.split(" * "))
        charged = ("FILE_BYTES", "READ_CHUNK_BYTES", "RETAINED_FRAGMENT_MEMORY_BYTES", "INIT_MEMORY_BYTES", "MERGE_WORKSPACE_BYTES",
                   "MERGE_OUTPUT_BYTES", "PREFIX_MEMORY_BYTES", "SPLIT_MEMORY_BYTES", "PUBLISHED_BATCH_BYTES",
                   "RESIDENT_MEMORY_BYTES", "BOOTSTRAP_MEMORY_BYTES", "CLIENT_STATE_BYTES")
        demand = sum(names[name] for name in charged) + 2 * names["FILE_BYTES"]
        self.assertIn("required_partition_bytes(FILE_BYTES, 2)", profile)
        # The rest is metadata, all in KiB, so the margin stays small.
        self.assertLessEqual(demand, proof.BUILD_MEMORY)
        self.assertLess(proof.BUILD_MEMORY - demand, 16 * 1024**2)
        self.assertLess(proof.BUILD_MEMORY + proof.MEMORY_MAX, 5.5 * GIB)

    def replaced(self, outcome, logs: str = "") -> dict:
        run = proof.Proof({"files": [1, 2, 3]})
        run.fresh = run.accepted = run.compose = lambda *_, **__: {}
        run.build = lambda *_, **__: {"segment_bytes": 1}

        def play(*_, **__):
            if isinstance(outcome, Exception):
                raise outcome
            return outcome

        run.play = play
        run.run = lambda *argv, **_: "FAIL  same root" if argv[0].endswith("check") else logs
        with mock.patch.object(proof, "encoders", lambda _: {}):
            return run.replaced_root()

    def test_a_replaced_root_must_be_the_reason_nothing_was_served(self):
        slow = proof.Unplayed("no segment within 60 seconds", 503)
        for reason in proof.ROOT_REPLACED:
            self.assertEqual(self.replaced(slow, f"WARN {reason}\n")["reason_seen"], [reason])
        self.assertEqual(self.replaced(proof.Unplayed("the playlist answered 500", 500))["status"], 500)
        for name, outcome in {"slow": slow, "busy": proof.Unplayed("admission refused", 503), "gone": proof.Unplayed("no answer", 0),
                              "served": ("session", b"")}.items():
            with self.subTest(name), self.assertRaises(proof.Failed):
                self.replaced(outcome)

    def test_libraries_are_counted_as_the_daemon_counts_them(self):
        listing = ("\tlinux-vdso.so.1 (0x00007ffd)\n\tlibx264.so.164 => /usr/lib/jellyfin-ffmpeg/lib/libx264.so.164 (0x1)\n"
                   "\tlibc.so.6 => /lib/x86_64-linux-gnu/libc.so.6 (0x2)\n\t/lib64/ld-linux-x86-64.so.2 (0x3)\n")
        self.assertEqual(len(proof.libraries(listing)), 3)
        with self.assertRaisesRegex(proof.Failed, "lacks a library"):
            proof.libraries("\tlibOpenCL.so.1 => not found\n")
        native = (CORE / "process/contained_launch/finite_profile.rs").read_text()
        self.assertIn(f"const MAX_OBJECTS: usize = {proof.MAX_LIBRARIES + 2};", native)
        self.assertIn("libraries.len() > MAX_OBJECTS - 2", native)

    def test_the_proof_watches_and_kills_the_daemon_not_dockers_init(self):
        shown = {"Id": "a", "RestartCount": 0, "State": {"Pid": 70, "Running": True}, "HostConfig": {"Init": True}}
        run = proof.Proof({})
        run.inspected = lambda: shown
        with mock.patch.object(proof.check, "daemon_pid", lambda _, inspected: 77 if inspected is shown else 0):
            self.assertEqual(run.container()["Pid"], 77)

    def test_a_container_without_its_daemon_is_not_ready(self):
        run, now = proof.Proof({}), [0.0]
        run.container = lambda: {"Running": True, "Pid": 0}
        answer = mock.MagicMock()
        answer.__enter__.return_value.status = 200
        with mock.patch.object(proof.urllib.request, "urlopen", lambda *_, **__: answer), \
                mock.patch.object(proof.time, "monotonic", lambda: now[0]), \
                mock.patch.object(proof.time, "sleep", lambda seconds: now.__setitem__(0, now[0] + seconds)):
            self.assertRaises(proof.Failed, run.ready, not_pid=5)

    def test_one_failed_phase_is_never_a_proven_run(self):
        results = {name: {"proven": True} for name in proof.BEFORE + proof.AFTER}
        self.assertEqual(proof.verdict(results), "proven")
        self.assertIn("daemon_builds", results)
        for name in results:
            for spoiled in ({**results, name: {"proven": False}}, {key: results[key] for key in results if key != name}):
                self.assertEqual(proof.verdict(spoiled), f"not proven: {name}")

    def proof_with_commands(self, answer) -> tuple[object, list]:
        """A proof whose commands go to `answer`, and the calls made."""
        calls = []

        def run(argv, **options):
            calls.append((argv, options))
            return answer(argv, options)

        patched = mock.patch.object(proof.subprocess, "run", run)
        patched.start()
        self.addCleanup(patched.stop)
        subject = proof.Proof({"tests": "/t", "build_root": "/w/r", "image": "i"})
        subject.log = io.StringIO()
        return subject, calls

    def test_a_timed_out_container_is_removed_by_name(self):
        def answer(argv, options):
            if argv[1] == "run":
                raise subprocess.TimeoutExpired(argv, options["timeout"], b"partial")
            return subprocess.CompletedProcess(argv, 0, "", None)

        subject, calls = self.proof_with_commands(answer)
        with self.assertRaisesRegex(proof.Failed, "did not finish within 900 seconds"):
            subject.test_container(arguments=("--list",), timeout=900)
        with self.assertRaises(proof.Failed):
            subject.image_run("/usr/bin/ldd")
        self.assertEqual(calls.pop()[0], ("docker", "rm", "--force", proof.CONTAINER))
        started, removed, _ = (argv for argv, _ in calls)
        self.assertEqual(started[started.index("--name") + 1], proof.CONTAINER)
        self.assertEqual(removed, ("docker", "rm", "--force", proof.CONTAINER))
        self.assertIn("partial", subject.log.getvalue())

    def test_the_kernel_tests_get_fifteen_minutes(self):
        listing = "".join(f"m::{name}: test\n" for name in proof.ALL_TESTS)

        def answer(argv, options):
            text = json.dumps([self.INSPECTED]) if argv[1] == "inspect" else f"test result: ok. {len(proof.KERNEL_TESTS)} passed; 0 failed"
            return subprocess.CompletedProcess(argv, 0, text, None)

        subject, calls = self.proof_with_commands(answer)
        subject.state["listing"] = listing
        with mock.patch.object(proof, "WORK", str(self.machine(None))):
            subject.tests(*proof.KERNEL_TESTS)
        ran = next((argv, options) for argv, options in calls if argv[1] == "run")
        self.assertEqual(ran[1]["timeout"], 900)
        self.assertIn(f"m::{proof.BORN_INSIDE}", ran[0])

    def test_compose_runs_where_the_profiles_path_resolves(self):
        subject, calls = self.proof_with_commands(lambda argv, _: subprocess.CompletedProcess(argv, 0, "", None))
        with mock.patch.object(proof, "WORK", str(self.machine(None))):
            subject.up("kit")
        argv, options = calls[0]
        self.assertEqual(Path(options["cwd"]), ROOT / "deploy")
        self.assertEqual(argv[argv.index("--project-directory") + 1], str(ROOT / "deploy"))
        profile = re.search(r"seccomp:(\S+)", ContractTests.compose)[1]
        self.assertTrue((options["cwd"] / profile).is_file())

    def test_one_or_more_clone3_refusals_are_accepted_and_nothing_else(self):
        reason = f"{proof.REFUSAL}; clone3 is blocked"
        for lines, good in (([reason], True), ([reason, reason], True), ([], False), ([f"{proof.REFUSAL}; no Landlock"], False)):
            with self.subTest(lines):
                subject = proof.Proof({})
                subject.up = subject.compose = lambda *_: None
                subject.ready = lambda: {"StartedAt": ""}
                subject.refusals = lambda _: lines
                if good:
                    subject.default_refuses()
                else:
                    self.assertRaises(proof.Failed, subject.default_refuses)

    def test_the_control_matches_what_the_daemon_prints(self):
        self.assertIn(f'refuse("{proof.LEAF_REFUSAL}")', ContractTests.linux)
        # The whole chain goes to stderr, which `docker logs` shows.
        self.assertIn('eprintln!("{error:#}");\n            std::process::exit(code);', (ROOT / "crates/plurxd/src/lib.rs").read_text())
        self.assertGreater(int(proof.LEAF_TOO_LARGE.split(",")[0]), proof.MEMORY_MAX)

    def preflight(self, compiled: str, listing: str, libraries: int = 188, memory: int = 6000 * 1024**2):
        binary = self.machine(None) / "tests"
        binary.write_bytes(b"\0" + compiled.encode() + b"\0")
        loaded = "".join(f"\tlib{n}.so => /lib/lib{n}.so (0x1)\n" for n in range(libraries))
        subject, calls = self.proof_with_commands(
            lambda argv, _: subprocess.CompletedProcess(argv, 0, loaded if "/usr/bin/ldd" in argv else listing, None))
        subject.state["tests"] = str(binary)
        rows = [check.Row(name, True, "", "") for name in ("x86-64", "Landlock", "unified cgroup v2", "Docker engine")]
        with mock.patch.object(proof.check, "host_rows", lambda _: rows), \
                mock.patch.object(proof.check.setup, "memory_total", lambda _: memory):
            subject.preflight()
        return calls

    def test_preflight_lists_the_tests_inside_the_image(self):
        listing = "".join(f"m::{name}: test\n" for name in proof.ALL_TESTS)
        calls = self.preflight("/w/r/crates/plurx-core", listing)
        self.assertEqual((calls[0][0][:2], calls[0][0][-2:]), (("docker", "run"), ("--list", "--ignored")))
        with self.assertRaisesRegex(proof.Failed, "not compiled in /w/r"):
            self.preflight("/other/crates/plurx-core", listing)
        with self.assertRaisesRegex(proof.Failed, "0 ignored tests named"):
            self.preflight("/w/r/crates/plurx-core", "")
        with self.assertRaisesRegex(proof.Failed, "one needs 2144 MiB and this VM has 2000 MiB"):
            self.preflight("/w/r/crates/plurx-core", listing, memory=2000 * 1024**2)
        with self.assertRaisesRegex(proof.Failed, "has 249 libraries .* a finding about the daemon"):
            self.preflight("/w/r/crates/plurx-core", listing, libraries=249)


if __name__ == "__main__":
    unittest.main()
