"""scripts/shared-image: build the plurxd image once per commit, pull it elsewhere."""

from __future__ import annotations

import importlib.machinery
import importlib.util
import json
import os
import re
import shutil
import signal
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from unittest import mock
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts" / "shared-image"
SHA = "a" * 40
IMAGE_ID = "sha256:" + "3" * 64
REPOSITORY = "registry.example:5000/you/plurxd"
REF = f"{REPOSITORY}:build-{SHA}-amd64-standalone"

GIT_STUB = """#!/bin/sh
case "$*" in
  "rev-parse HEAD") echo "$STUB_HEAD" ;;
  status*) [ "$STUB_DIRTY" = 1 ] && echo "?? stray.txt"; exit 0 ;;
  *) exit 99 ;;
esac
"""

DOCKER_STUB = """#!/bin/sh
printf '%s\\n' "$*" >> "$STUB_LOG"
case "$*" in
  pull*) [ "$STUB_PULL_EXIT" = 0 ] || { echo "$STUB_PULL_ERROR" >&2; exit 1; } ;;
  *"compose config --images plurxd plurx-discovery"*)
    if [ "$STUB_PINNED" = 1 ]; then echo plurx-pi:local; echo plurx-pi:local;
    else echo "$PLURX_IMAGE"; echo "$PLURX_IMAGE"; fi ;;
  *"compose config --images plurxd"*) echo plurx/plurxd:latest ;;
  *"{{.Id}}"*) echo "$STUB_IMAGE_ID" ;;
  *org.opencontainers.image.revision*) echo "$STUB_REVISION" ;;
  *tv.plurx.plurxd-variant*) echo "${STUB_VARIANT-standalone}" ;;
  *"{{.Os}}/{{.Architecture}}"*) echo "$STUB_PLATFORM" ;;
  tag*) ;;
  push*) [ "$STUB_PUSH_EXIT" = 0 ] || { echo "denied: requested access" >&2; exit 1; } ;;
  *) exit 98 ;;
esac
"""


TURN_DOCKER_STUB = """#!/bin/sh
for ref; do :; done
file="$STUB_TAG"
case "$ref" in *:deploy-turn-cleared) file="$STUB_TAG.cleared" ;; esac
case "$1" in
  pull) [ -f "$file" ] || { echo "manifest unknown" >&2; exit 1; } ;;
  import) cat >/dev/null; printf '%s\\n' "$5" | sed 's/^LABEL tv.plurx.deploy-turn="//; s/"$//' > "$file.local" ;;
  push) cp "$file.local" "$file"; cat "$file" >> "$file.log" ;;
  image) case "$2 $4" in *tv.plurx.deploy-turn*) cat "$file" ;; "rm "*) ;; *) exit 97 ;; esac ;;
  *) exit 98 ;;
esac
"""


class SharedImageCase(unittest.TestCase):
    def run_script(
        self, action: str, *extra: str, env_file: str | None = None,
        unset: tuple[str, ...] = (), **overrides: str,
    ) -> tuple[subprocess.CompletedProcess[str], list[str]]:
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            # A private tree, so the host's own deploy/.env is never read.
            tree = directory / "tree"
            (tree / "scripts").mkdir(parents=True)
            (tree / "deploy").mkdir()
            script = tree / "scripts" / "shared-image"
            shutil.copy2(SCRIPT, script)
            if env_file is not None:
                (tree / "deploy" / ".env").write_text(env_file, encoding="utf-8")
            for name, body in (("git", GIT_STUB), ("docker", DOCKER_STUB)):
                stub = directory / name
                stub.write_text(body, encoding="utf-8")
                stub.chmod(0o755)
            log = directory / "docker.log"
            environment = dict(
                os.environ,
                PATH=f"{directory}:{os.environ['PATH']}",
                PLURX_IMAGE_REPOSITORY=REPOSITORY,
                DOCKER_DEFAULT_PLATFORM="linux/amd64",
                STUB_LOG=str(log),
                STUB_HEAD=SHA,
                STUB_DIRTY="0",
                STUB_PULL_EXIT="0",
                STUB_PULL_ERROR="",
                STUB_IMAGE_ID=IMAGE_ID,
                STUB_REVISION=SHA,
                STUB_PLATFORM="linux/amd64",
                STUB_PUSH_EXIT="0",
                STUB_PINNED="0",
            )
            environment.update(overrides)
            for name in unset:
                environment.pop(name, None)
            result = subprocess.run(
                ["python3", str(script), action, *extra],
                cwd=tree,
                env=environment,
                text=True,
                capture_output=True,
                check=False,
            )
            calls = log.read_text(encoding="utf-8").splitlines() if log.exists() else []
        return result, calls

    def test_pull_returns_the_verified_shared_image(self):
        result, calls = self.run_script("pull")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.strip(), f"use {IMAGE_ID}")
        self.assertIn(f"pull --platform linux/amd64 {REF}", calls)
        # The tag Compose resolves moves too, so later commands run this image.
        self.assertIn(f"tag {IMAGE_ID} plurx/plurxd:latest", calls)

    def test_each_daemon_variant_is_shared_under_its_own_name(self):
        result, calls = self.run_script("pull", PLURXD_VARIANT="cluster", STUB_VARIANT="cluster")
        self.assertEqual(result.stdout.strip(), f"use {IMAGE_ID}")
        self.assertIn(f"pull --platform linux/amd64 {REPOSITORY}:build-{SHA}-amd64-cluster", calls)
        # A host that would build standalone never runs a cluster image, or the reverse.
        result, _ = self.run_script("pull", PLURXD_VARIANT="standalone", STUB_VARIANT="cluster")
        self.assertEqual(result.stdout.strip(), f"share {SHA}")
        self.assertIn("variant cluster, not standalone", result.stderr)

    def test_pull_declines_an_image_that_is_not_this_commit_or_architecture(self):
        for overrides in ({"STUB_REVISION": "b" * 40}, {"STUB_PLATFORM": "linux/arm64"}):
            with self.subTest(**overrides):
                result, _ = self.run_script("pull", **overrides)
                self.assertEqual(result.returncode, 0)
                self.assertEqual(result.stdout.strip(), f"share {SHA}")

    def test_pull_shares_a_missing_commit_and_skips_an_unreachable_registry(self):
        result, _ = self.run_script("pull", STUB_PULL_EXIT="1", STUB_PULL_ERROR="manifest unknown")
        self.assertEqual(result.returncode, 0)
        self.assertEqual(result.stdout.strip(), f"share {SHA}")
        self.assertEqual(len(result.stderr.splitlines()), 1)
        # Down or not logged in: one line, build locally, and no doomed push.
        for error in ("dial tcp: connection refused", "unauthorized: authentication required"):
            with self.subTest(error=error):
                result, _ = self.run_script("pull", STUB_PULL_EXIT="1", STUB_PULL_ERROR=error)
                self.assertEqual(result.returncode, 0)
                self.assertEqual(result.stdout, "")
                self.assertEqual(len(result.stderr.splitlines()), 1)

    def test_the_setting_comes_from_deploy_env_unless_the_shell_sets_it(self):
        line = f"PLURX_IMAGE_REPOSITORY={REPOSITORY}  # shared builds\n"
        result, _ = self.run_script("pull", env_file=line, unset=("PLURX_IMAGE_REPOSITORY",))
        self.assertEqual(result.stdout.strip(), f"use {IMAGE_ID}", result.stderr)
        # Set but empty in the shell opts out, as it would for Compose.
        result, calls = self.run_script("pull", env_file=line, PLURX_IMAGE_REPOSITORY="")
        self.assertEqual((result.stdout, result.stderr, calls), ("", "", []))

    def test_a_variant_platform_still_names_the_architecture(self):
        result, calls = self.run_script(
            "pull", DOCKER_DEFAULT_PLATFORM="linux/arm64/v8", STUB_PLATFORM="linux/arm64")
        self.assertEqual(result.stdout.strip(), f"use {IMAGE_ID}", result.stderr)
        self.assertIn(f"pull --platform linux/arm64 {REPOSITORY}:build-{SHA}-arm64-standalone", calls)

    def test_unconfigured_or_dirty_checkouts_never_touch_the_registry(self):
        for overrides in ({"PLURX_IMAGE_REPOSITORY": ""}, {"STUB_DIRTY": "1"}):
            with self.subTest(**overrides):
                for action in (("pull",), ("push", "--expect", SHA)):
                    result, calls = self.run_script(*action, **overrides)
                    self.assertEqual(result.returncode, 0)
                    self.assertEqual(result.stdout, "")
                    self.assertEqual(calls, [])
                    if "PLURX_IMAGE_REPOSITORY" in overrides:
                        # Operators who never set it see nothing at all.
                        self.assertEqual(result.stderr, "")

    def test_unconfigured_hosts_take_no_turn_and_wait_for_nothing(self):
        for action in (("turn", "--pid", "1"), ("settle",)):
            with self.subTest(action=action):
                result, calls = self.run_script(*action, unset=("PLURX_IMAGE_REPOSITORY",))
                self.assertEqual((result.returncode, result.stdout, result.stderr), (0, "", ""))
                self.assertEqual(calls, [])

    def test_a_malformed_turn_delay_never_fails_the_deploy(self):
        result, calls = self.run_script("turn", "--pid", "1", PLURX_DEPLOY_TURN_DELAY="soon")
        self.assertEqual(result.returncode, 0)
        self.assertIn("without taking turns", result.stderr)
        self.assertEqual(calls, [])

    def test_push_shares_the_built_image_under_its_commit(self):
        result, calls = self.run_script("push", "--expect", SHA)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"tag {IMAGE_ID} {REF}", calls)
        self.assertIn(f"push {REF}", calls)

    def test_push_never_fails_the_deploy(self):
        result, calls = self.run_script("push", "--expect", SHA, STUB_PUSH_EXIT="1")
        self.assertEqual(result.returncode, 0)
        self.assertIn("other hosts will build it themselves", result.stderr)
        for extra, overrides in (
            (("--expect", SHA), {"STUB_REVISION": ""}),
            # The checkout moved during the build: not the commit pull vouched for.
            (("--expect", "c" * 40), {}),
            (("--expect", "nonsense"), {}),
        ):
            with self.subTest(extra=extra, **overrides):
                result, calls = self.run_script("push", *extra, **overrides)
                self.assertEqual(result.returncode, 0)
                self.assertFalse(any(call.startswith("push") for call in calls))

    def test_a_host_that_pins_its_own_image_neither_pulls_nor_publishes(self):
        # The Pi runtime overlay replaces both services' image with a Pi-only
        # build; it must not be replaced by, or published as, the shared image.
        result, calls = self.run_script("pull", STUB_PINNED="1")
        self.assertEqual(result.returncode, 0)
        self.assertEqual(result.stdout, "")
        self.assertFalse(any(call.startswith("pull") for call in calls))
        result, calls = self.run_script("push", "--expect", SHA, STUB_PINNED="1")
        self.assertEqual(result.returncode, 0)
        self.assertFalse(any(call.startswith(("tag", "push")) for call in calls))

    def test_a_malformed_repository_builds_locally_with_one_line(self):
        for name in ("registry.example:5000/you/plurxd:latest", "registry.example:5000"):
            with self.subTest(name=name):
                result, calls = self.run_script("pull", PLURX_IMAGE_REPOSITORY=name)
                self.assertEqual(result.returncode, 0)
                self.assertEqual(result.stdout, "")
                self.assertEqual(calls, [])
                self.assertEqual(len(result.stderr.splitlines()), 1)

    def test_registry_is_read_from_the_host_env_file(self):
        loader = importlib.machinery.SourceFileLoader("shared_image", str(SCRIPT))
        spec = importlib.util.spec_from_loader("shared_image", loader)
        module = importlib.util.module_from_spec(spec)
        loader.exec_module(module)
        with tempfile.TemporaryDirectory() as temporary:
            env_file = Path(temporary) / ".env"
            env_file.write_text(
                "# hosts\nPLURX_IMAGE=x\nexport PLURX_IMAGE_REPOSITORY='registry.example:5000/you/plurxd'\n",
                encoding="utf-8",
            )
            self.assertEqual(module.env_file_value("PLURX_IMAGE_REPOSITORY", env_file), REPOSITORY)
            self.assertEqual(module.env_file_value("MISSING", env_file), "")


def load_script():
    loader = importlib.machinery.SourceFileLoader("shared_image_script", str(SCRIPT))
    spec = importlib.util.spec_from_loader(loader.name, loader)
    module = importlib.util.module_from_spec(spec)
    with mock.patch.object(sys, "dont_write_bytecode", True):
        loader.exec_module(module)
    return module


class Hosts:
    """Hosts as threads on one virtual clock: one runs at a time, sleeping costs nothing."""

    def __init__(self) -> None:
        self.now = 0.0
        self.wakes: dict[str, float] = {}
        self.running: str | None = None
        self.condition = threading.Condition()
        self.errors: list[BaseException] = []

    def clock(self) -> float:
        return self.now

    def _next(self) -> None:
        self.running = min(self.wakes, key=lambda name: (self.wakes[name], name), default=None)
        if self.running is not None:
            self.now = max(self.now, self.wakes[self.running])
        self.condition.notify_all()

    def sleep(self, seconds: float) -> None:
        name = threading.current_thread().name
        with self.condition:
            self.wakes[name] = self.now + seconds
            self._next()
            self.condition.wait_for(lambda: self.running == name)

    def run(self, **hosts) -> None:
        def body(name, work):
            with self.condition:
                self.condition.wait_for(lambda: self.running == name)
            try:
                work()
            except BaseException as error:  # noqa: BLE001 - reported by the test
                self.errors.append(error)
            finally:
                with self.condition:
                    del self.wakes[name]
                    self._next()
        self.wakes = {name: 0.0 for name in hosts}
        threads = [threading.Thread(target=body, args=item, name=item[0], daemon=True)
                   for item in hosts.items()]
        for thread in threads:
            thread.start()
        with self.condition:
            self._next()
        for thread in threads:
            thread.join(20)
        if self.errors:
            raise self.errors[0]
        if any(thread.is_alive() for thread in threads):
            raise AssertionError("a host never finished")


class FakeRegistry:
    """A tag that takes a moment to write and read, as a real registry does."""

    def __init__(self, hosts: Hosts, value: str = "") -> None:
        self.hosts, self.value, self.down, self.writes = hosts, value, None, 0
        self.slow: dict[str, float] = {}  # a host's first write takes this long
        self.slow_reads: dict[str, list[float]] = {}  # and its first reads these
        self.unreported: dict[str, float] = {}  # a first write that lands, then reports a timeout
        self.void: list[str] = []  # the claims an operator reset

    def _check(self) -> None:
        if self.down is not None:
            raise self.down

    def read(self) -> str:
        value = self.value
        times = self.slow_reads.get(threading.current_thread().name)
        self.hosts.sleep(times.pop(0) if times else 0.5)
        self._check()
        return value

    def cleared(self) -> list[str]:
        self.hosts.sleep(0.5)
        self._check()
        return list(self.void)

    def clear(self, owner: str) -> None:
        self.hosts.sleep(2)
        self._check()
        self.void.append(owner)

    def write(self, value: str) -> None:
        host = value.split()[0]
        lands = self.unreported.pop(host, None)
        self.hosts.sleep(self.slow.pop(host, 2) if lands is None else lands)
        self._check()
        self.value = value
        self.writes += 1
        if lands is not None:
            self.hosts.sleep(30 - lands)
            raise subprocess.TimeoutExpired("docker push", 30)


class DeployTurnCase(unittest.TestCase):
    def setUp(self) -> None:
        self.script = load_script()
        self.hosts = Hosts()
        self.registry = FakeRegistry(self.hosts)
        self.notes: list[str] = []
        patcher = mock.patch.object(self.script, "note", self.notes.append)
        patcher.start()
        self.addCleanup(patcher.stop)
        self.image = False
        self.events: list[tuple[str, str, float]] = []

    def deploy(self, name: str, *, build: float = 1200, delay: float = 0, dies: bool = False):
        """One host's docker-up: turn, then build and share or pull, then healthy."""
        def work() -> None:
            age = self.script.take_turn(self.registry, name, name, delay,
                                  self.hosts.sleep, self.hosts.clock)
            self.events.append((name, "start", self.hosts.now))
            found = self.image
            seconds = 60 if found else build
            self.events.append((name, "pull" if found else "build", self.hosts.now))
            if dies:
                return  # the host lost power: nothing refreshes or frees the turn
            end = self.hosts.now + seconds
            def running(_pid: int) -> bool:
                if self.hosts.now >= end and not self.image:
                    self.image = True
                return self.hosts.now < end
            self.script.hold_turn(self.registry, name, name, 1,
                                  self.hosts.sleep, self.hosts.clock, running, age)
            self.events.append((name, "end", self.hosts.now))
        return work

    def kinds(self, kind: str) -> list[str]:
        return [name for name, what, _ in self.events if what == kind]

    def assertSerial(self, names) -> None:
        spans = sorted(
            (next(at for n, w, at in self.events if (n, w) == (name, "start")),
             next(at for n, w, at in self.events if (n, w) == (name, "end")))
            for name in names)
        for (_, ended), (started, _) in zip(spans, spans[1:]):
            self.assertGreaterEqual(started, ended - 5)

    def test_a_slow_claim_does_not_make_a_second_holder(self):
        for write, reads in ((6, []), (14, []), (29, []), (80, []), (2, [0.5, 15]), (2, [0.5, 40]),
                             (17, [0.5, 17])):
            with self.subTest(write=write, reads=reads):
                self.setUp()
                self.registry.slow = {"b": write}
                self.registry.slow_reads = {"b": list(reads)}
                self.hosts.run(a=self.deploy("a"), b=self.deploy("b"))
                self.assertEqual(len(self.kinds("build")), 1)
                self.assertSerial("ab")

    def test_a_claim_that_landed_but_reported_a_timeout_does_not_make_a_second_holder(self):
        for lands in (0.5, 10, 24, 26, 27.5, 28.5, 29.5, 29.9):
            with self.subTest(lands=lands):
                self.setUp()
                self.registry.unreported = {"b": lands}
                self.hosts.run(a=self.deploy("a"), b=self.deploy("b"))
                self.assertEqual(len(self.kinds("build")), 1)
                self.assertSerial("ab")

    def test_an_abandoned_claim_that_lands_much_later_does_not_make_a_second_holder(self):
        script, registry, hosts, write = self.script, self.registry, self.hosts, self.registry.write
        claims: list[str] = []
        def abandoned(value: str) -> None:
            if value.split()[0] != "b" or claims:
                return write(value)
            claims.append(value)
            hosts.sleep(30)
            raise subprocess.TimeoutExpired("docker push", 30)
        def lands() -> None:
            hosts.sleep(150)
            registry.value = claims[0]
        for delay in (46, 47, 48, 49, 50):
            with self.subTest(delay=delay), mock.patch.object(script.random, "uniform", return_value=0):
                self.events.clear()
                claims.clear()
                registry.value, registry.write, self.image = "", abandoned, False
                hosts.now = 0.0
                hosts.run(a=self.deploy("a", delay=delay), b=self.deploy("b"), late=lands)
                self.assertEqual(len(self.kinds("build")), 1)
                self.assertSerial("ab")

    def test_a_blip_after_the_long_wait_does_not_send_a_host_off_alone(self):
        script, registry, hosts, read = self.script, self.registry, self.hosts, self.registry.read
        registry.unreported = {"a": 29}
        failures = []
        def blip() -> str:
            if hosts.now > script.TURN_SLOW_SETTLE and len(failures) < 2:
                failures.append(hosts.now)
                raise script.Skip("refused")
            return read()
        registry.read = blip
        hosts.run(a=self.deploy("a"))
        self.assertEqual((len(failures), self.kinds("build")), (2, ["a"]))

    def test_a_holder_with_an_old_claim_refreshes_it_at_once(self):
        script, registry, hosts = self.script, self.registry, self.hosts
        registry.value = "a 0 a"
        seen: list[str] = []
        def running(_pid: int) -> bool:
            seen.append(registry.value)
            return hosts.now < 10
        hosts.run(a=lambda: script.hold_turn(registry, "a", "a", 1, hosts.sleep, hosts.clock,
                                             running, script.TURN_SLOW_SETTLE))
        self.assertIn("a 1 a", seen)

    def test_one_failed_read_back_does_not_cost_a_settled_claim_another_wait(self):
        registry, read, reads = self.registry, self.registry.read, []
        def flaky() -> str:
            reads.append(self.hosts.now)
            value = read()
            if len(reads) == 3:  # two looks, then the read back
                raise self.script.Skip("refused")
            return value
        registry.read = flaky
        self.hosts.run(a=self.deploy("a"))
        self.assertLess(self.events[0][2], 60)

    def test_a_slow_local_cleanup_does_not_hide_what_the_registry_said(self):
        script = self.script
        def docker(*args, **_kwargs):
            if args[:3] == ("docker", "image", "rm"):
                raise subprocess.TimeoutExpired("docker image rm", 30)
            return subprocess.CompletedProcess(args, 0, "", "")
        made = subprocess.CompletedProcess([], 0, b"", b"")
        with mock.patch.object(script, "run", docker), \
             mock.patch.object(script, "inspect", return_value="a 0 a"), \
             mock.patch.object(script.subprocess, "run", return_value=made):
            registry = script.Registry("registry.invalid/plurxd")
            self.assertEqual(registry.read(), "a 0 a")
            registry.write("a 1 a")

    def test_an_ordinary_slow_registry_costs_a_lone_host_under_a_minute(self):
        self.registry.slow = {"a": 12}
        self.hosts.run(a=self.deploy("a"))
        self.assertLess(self.events[0][2], 60)
        self.assertGreater(self.script.TURN_SETTLE, self.script.TURN_SLOW)

    def test_a_claim_counts_as_old_as_it_is_when_the_holder_starts(self):
        script, registry, hosts = self.script, self.registry, self.hosts
        registry.value = "b 0 b"  # passed over a, whose claim is already stale
        hosts.run(a=lambda: script.hold_turn(
            registry, "a", "a", 1, hosts.sleep, hosts.clock, lambda _pid: hosts.now < 200,
            script.TURN_STALE))
        self.assertEqual(registry.value, "b 0 b")
        self.registry.slow = {"c": 100}
        registry.value = "free"
        ages: list[float] = []
        hosts.run(c=lambda: ages.append(script.take_turn(
            registry, "c", "c", 0, hosts.sleep, hosts.clock)))
        self.assertGreater(ages[0], 100 + script.TURN_SLOW_SETTLE)

    def test_a_holder_that_was_passed_over_leaves_its_successor_alone(self):
        script, registry, hosts = self.script, self.registry, self.hosts
        registry.value = "a 0 a"
        def holder() -> None:
            script.hold_turn(registry, "a", "a", 1, hosts.sleep, hosts.clock,
                             lambda _pid: hosts.now < 3000)
            self.events.append(("a", "end", hosts.now))
        def outage() -> None:
            hosts.sleep(70)
            registry.down = script.Skip("refused")
            hosts.sleep(script.TURN_STALE + 60)
            registry.down, registry.value = None, "b 0 b"
        hosts.run(a=holder, outage=outage)
        self.assertEqual(registry.value, "b 0 b")

    def test_hosts_started_together_build_once_and_never_overlap(self):
        self.hosts.run(a=self.deploy("a"), b=self.deploy("b"), c=self.deploy("c"))
        self.assertEqual(len(self.kinds("build")), 1)
        self.assertEqual(len(self.kinds("pull")), 2)
        self.assertLess(self.hosts.now, 1200 + 2 * 60 + 300)
        self.assertSerial("abc")
        self.assertEqual(self.registry.value, "free")

    def test_a_preferred_builder_goes_first(self):
        self.hosts.run(slow=self.deploy("slow", build=4800, delay=30), fast=self.deploy("fast"))
        self.assertEqual(self.kinds("build"), ["fast"])

    def test_a_host_deploying_alone_starts_within_seconds(self):
        self.hosts.run(a=self.deploy("a"))
        self.assertLess(self.events[0][2], 40)

    def early(self, answer: str = "share " + SHA):
        """An EarlyBuild whose compile is a recorded stand-in for Docker."""
        process = mock.Mock()
        process.poll.return_value = None
        process.wait.return_value = 0
        started: list[float] = []

        def popen(command, **_kwargs):
            self.assertEqual(command, ["docker", "compose", "build"])
            started.append(self.hosts.now)
            return process
        for target, name, value in ((self.script, "pull", lambda: answer),
                                    (self.script.subprocess, "Popen", popen)):
            patcher = mock.patch.object(target, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)
        early = self.script.EarlyBuild()
        early._signal = mock.Mock(side_effect=lambda _n: setattr(process.poll, "return_value", -15))
        return early, process, started

    def claim(self, name: str, early, delay: float = 0):
        def work() -> None:
            self.script.take_turn(self.registry, name, name, delay,
                                  self.hosts.sleep, self.hosts.clock, early)
            self.events.append((name, "start", self.hosts.now))
        return work

    def test_the_preferred_builder_compiles_while_its_claim_settles(self):
        early, process, started = self.early()
        self.hosts.run(a=self.claim("a", early))
        self.assertEqual(len(started), 1)
        self.assertGreaterEqual(self.events[0][2] - started[0], self.script.TURN_SETTLE)
        early._signal.assert_not_called()

    def test_an_early_compile_stops_when_another_host_wins_the_turn(self):
        early, process, started = self.early()
        self.registry.slow["b"] = 6  # b's claim lands after a's, so b wins
        with mock.patch.object(self.script.random, "uniform", return_value=0):
            self.hosts.run(a=self.claim("a", early), b=self.deploy("b", build=60))
        self.assertEqual([name for name, what, _ in self.events if what == "start"], ["b", "a"])
        self.assertEqual(len(started), 1)  # and never again: b shared its image
        early._signal.assert_any_call(signal.SIGTERM)

    def test_stopping_a_compile_stops_what_docker_started(self):
        """The wrapper is not the build; the build below it must still end."""
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            stub = directory / "docker"
            stub.write_text("#!/bin/sh\nsh -c 'echo up; exec sleep 60' > \"$STUB_PIPE\" &\nwait\n",
                            encoding="utf-8")
            stub.chmod(0o755)
            # The pipe closes when the build ends. Its PID would not say so: in
            # a container nothing may reap it.
            pipe = directory / "pipe"
            os.mkfifo(pipe)
            reader = os.open(pipe, os.O_RDONLY | os.O_NONBLOCK)
            self.addCleanup(os.close, reader)

            def wait_for(expected: bytes) -> None:
                deadline = time.monotonic() + 10
                while True:
                    try:
                        if os.read(reader, 16) == expected:
                            return
                    except BlockingIOError:
                        pass  # open, nothing written
                    self.assertLess(time.monotonic(), deadline, "the build is still running")
                    time.sleep(0.02)
            with mock.patch.dict(os.environ, {"PATH": f"{directory}:{os.environ['PATH']}",
                                              "STUB_PIPE": str(pipe)}), \
                    mock.patch.object(self.script, "DEPLOY", directory), \
                    mock.patch.object(self.script, "pull", lambda: "share " + SHA):
                early = self.script.EarlyBuild()
                early.check()
                early.start()
                self.addCleanup(early.cancel)
                wait_for(b"up\n")
                early.cancel()
                wait_for(b"")

    def test_an_unexpected_error_in_the_early_check_keeps_the_turn(self):
        early, _, started = self.early()
        with mock.patch.object(self.script, "pull", side_effect=ValueError):
            self.hosts.run(a=self.claim("a", early))
        self.assertEqual((started, self.registry.value.split()[0]), ([], "a"))

    def test_a_commit_already_shared_is_not_compiled_early(self):
        early, _, started = self.early(answer="use " + IMAGE_ID)
        self.hosts.run(a=self.claim("a", early))
        self.assertEqual(started, [])

    def test_only_an_explicit_zero_delay_compiles_early(self):
        for value, expected in (("0", True), ("", False), ("30", False)):
            with self.subTest(value=value), mock.patch.dict(os.environ, {
                    "PLURX_IMAGE_REPOSITORY": REPOSITORY, "PLURXD_VARIANT": "cluster",
                    "PLURX_DEPLOY_TURN_DELAY": value}), \
                    mock.patch.object(self.script, "identity", return_value="a"), \
                    mock.patch.object(self.script, "take_turn", return_value=0) as take, \
                    mock.patch.object(self.script.subprocess, "Popen"):
                self.script.turn(1)
                self.assertIs(take.call_args.kwargs["early"] is not None, expected)

    def test_a_failed_or_interrupted_early_compile_leaves_the_recipe_to_decide(self):
        early, process, _ = self.early()
        early.check()
        early.start()
        process.wait.return_value = 1
        early.finish()
        self.assertIn("building again", self.notes[-1])
        process.wait.return_value = 0
        with mock.patch.dict(os.environ, {
                "PLURX_IMAGE_REPOSITORY": REPOSITORY, "PLURXD_VARIANT": "cluster",
                "PLURX_DEPLOY_TURN_DELAY": "0"}), \
                mock.patch.object(self.script, "identity", return_value="a"), \
                mock.patch.object(self.script, "EarlyBuild", return_value=early), \
                mock.patch.object(self.script, "take_turn", side_effect=KeyboardInterrupt):
            self.assertRaises(KeyboardInterrupt, self.script.turn, 1)
        early._signal.assert_any_call(signal.SIGTERM)

    def test_a_dead_holder_is_passed_over(self):
        self.hosts.run(a=self.deploy("a", dies=True), b=self.deploy("b", delay=30))
        start = next(at for name, what, at in self.events if (name, what) == ("b", "start"))
        self.assertLess(start, self.script.TURN_STALE + 180)
        self.assertEqual(self.kinds("build"), ["a", "b"])

    def test_a_registry_that_cannot_carry_turns_leaves_hosts_on_their_own(self):
        self.registry.down = self.script.Skip("refused")
        with self.assertRaisesRegex(self.script.Skip, "refused"):
            self.hosts.run(a=self.deploy("a"))
        self.assertLess(self.hosts.now, 60)

    def test_a_registry_lost_while_waiting_ends_the_wait(self):
        self.registry.value = "other 0 other"
        def outage() -> None:
            self.hosts.sleep(40)
            self.registry.down = subprocess.TimeoutExpired("docker", 60)
        with self.assertRaises(self.script.Skip):
            self.hosts.run(a=self.deploy("a"), outage=outage)
        self.assertLess(self.hosts.now, 180)

    def test_a_holder_that_never_finishes_is_not_waited_for_forever(self):
        def stuck() -> None:
            for beat in range(500):
                self.registry.value = f"other {beat} other"
                self.hosts.sleep(30)
        with self.assertRaisesRegex(self.script.Skip, "not waiting"):
            self.hosts.run(a=self.deploy("a"), other=stuck)

    def test_a_turn_taken_over_by_another_host_is_left_alone(self):
        self.registry.value = "other 4 other"
        self.hosts.run(a=lambda: self.script.hold_turn(
            self.registry, "a", "a", 1, self.hosts.sleep, self.hosts.clock, lambda _pid: False))
        self.assertEqual(self.registry.value, "other 4 other")

    def test_the_holder_outlives_nothing_but_the_deploy_shell(self):
        shell = subprocess.Popen(["sleep", "60"])
        self.assertTrue(self.script.alive(shell.pid))
        shell.kill()
        shell.wait()
        self.assertFalse(self.script.alive(shell.pid))

    def test_settle_waits_for_a_cluster_member_only(self):
        minutes = 43
        states = iter(["starting", "busy", "healthy"])
        def docker(*args, **_kwargs):
            out = "container" if "ps" in args else next(states)
            if out == "busy":
                raise subprocess.TimeoutExpired("docker", 60)
            if out != "container":
                out += f" {minutes * 60 * 10 ** 9}"
            return subprocess.CompletedProcess(args, 0, out + "\n", "")
        naps: list[float] = []
        with mock.patch.dict(os.environ, PLURX_IMAGE_REPOSITORY=REPOSITORY, PLURXD_VARIANT="cluster"), \
                mock.patch.object(self.script, "run", docker):
            self.script.settle(naps.append)
            self.assertEqual(len(naps), 2)
            states = iter(["unhealthy"])
            with self.assertRaisesRegex(self.script.Skip, "unhealthy"):
                self.script.settle(naps.append)
            # A voter still starting inside its own start period keeps the turn.
            now = [0.0]
            states = iter(["starting"] * 100000)
            with self.assertRaisesRegex(self.script.Skip, "not healthy after"):
                self.script.settle(lambda seconds: now.__setitem__(0, now[0] + seconds), lambda: now[0])
            self.assertGreater(now[0], minutes * 60)
            os.environ["PLURXD_VARIANT"] = "standalone"
            self.script.settle(naps.append)
        self.assertEqual(len(naps), 2)

    def test_turn_refreshes_through_docker_until_the_deploy_shell_ends(self):
        """The real script, its holder process and Docker's commands, on a file registry."""
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            (directory / "scripts").mkdir()
            (directory / "deploy").mkdir()
            source = SCRIPT.read_text(encoding="utf-8")
            for name, value in (("TURN_SETTLE", 0), ("TURN_JITTER", 0), ("TURN_REFRESH", 1)):
                source, count = re.subn(rf"(?m)^{name} = [0-9]+", f"{name} = {value}", source)
                self.assertEqual(count, 1)
            script = directory / "scripts" / "shared-image"
            script.write_text(source, encoding="utf-8")
            stub = directory / "docker"
            stub.write_text(TURN_DOCKER_STUB, encoding="utf-8")
            stub.chmod(0o755)
            tag = directory / "tag"
            environment = dict(
                os.environ, PATH=f"{directory}:{os.environ['PATH']}", STUB_TAG=str(tag),
                PLURX_IMAGE_REPOSITORY=REPOSITORY, PLURXD_VARIANT="cluster")
            environment.pop("PLURX_DEPLOY_TURN_DELAY", None)
            shell = subprocess.Popen(["sleep", "60"])
            try:
                result = subprocess.run(
                    [sys.executable, str(script), "turn", "--pid", str(shell.pid)],
                    env=environment, capture_output=True, text=True, timeout=30)
                self.assertEqual((result.returncode, result.stderr), (0, ""))
                self.assertEqual(len(tag.read_text().split()), 3)
                log = directory / "tag.log"
                def wait_for(ready) -> None:
                    deadline = time.monotonic() + 20
                    while not ready():
                        self.assertLess(time.monotonic(), deadline, log.read_text())
                        time.sleep(0.05)
                wait_for(lambda: any(line.split()[1:2] == ["1"] for line in log.read_text().splitlines()))
                self.assertNotIn("free", log.read_text())
            finally:
                shell.kill()
                shell.wait()
            wait_for(lambda: tag.read_text().strip() == "free")

    def ended_claim(self) -> str:
        shell = subprocess.Popen(["sleep", "60"])
        claim = self.script.identity(shell.pid)
        self.assertFalse(self.script.ended(claim))
        shell.kill()
        shell.wait()
        self.assertTrue(self.script.ended(claim))
        return claim

    def test_a_host_takes_over_from_its_own_ended_deploy_at_once(self):
        self.registry.value = f"{self.ended_claim()} 3 a"
        early, _, started = self.early()
        self.hosts.run(a=self.claim("a", early))
        self.assertLess(self.events[0][2], 60)
        self.assertEqual(len(started), 1)  # its own ghost does not cost the head start
        self.assertEqual(len([note for note in self.notes if "taking over" in note]), 1)

    def test_the_ended_deploys_holder_can_free_the_turn_meanwhile(self):
        ghost = self.ended_claim()
        self.registry.value = f"{ghost} 3 a"
        self.hosts.run(a=self.deploy("a", build=60), holder=lambda: self.script.hold_turn(
            self.registry, ghost, "a", 1, self.hosts.sleep, self.hosts.clock, lambda _pid: False))
        self.assertLess(self.events[0][2], 60)
        self.assertEqual(self.registry.value, "free")

    def test_only_this_machines_ended_deploy_is_passed_over(self):
        ghost = self.ended_claim()
        name, _, pid, began = ghost.split("_")
        self.assertFalse(self.script.ended("_".join((name, "0" * 12, pid, began))))
        self.assertFalse(self.script.ended("0" * 32))  # a claim by an older checkout
        mine = self.script.identity(os.getpid())
        self.assertFalse(self.script.ended(mine))
        # The same number, but a process that started at another time.
        with mock.patch.object(self.script, "started", return_value="2"):
            self.assertTrue(self.script.ended(mine.rpartition("_")[0] + "_1"))
        with mock.patch.object(self.script, "started", return_value=""):
            self.assertFalse(self.script.ended(mine))  # unknown is not ended

    def test_waiting_for_a_live_deploy_on_this_host_says_so(self):
        mine = self.script.identity(os.getpid())
        self.registry.value = f"{mine} 0 a"
        def finish() -> None:
            self.hosts.sleep(40)
            self.registry.value = "free"
        self.hosts.run(a=self.claim("a", None), other=finish)
        self.assertGreater(self.events[0][2], 40)
        self.assertIn(f"another deploy on this host (process {os.getpid()})", self.notes[0])
        self.assertIn("docker-turn-reset", self.notes[0])

    def test_a_reset_turn_is_not_taken_back_by_the_deploy_that_lost_it(self):
        script, registry, hosts = self.script, self.registry, self.hosts
        def operator() -> None:
            hosts.sleep(200)
            self.assertEqual(script.reset(registry).split()[0], "a")
            self.events.append(("operator", "reset", hosts.now))
        # b's claim is on the tag well before a's holder looks again.
        hosts.run(a=self.deploy("a", build=5000), b=self.deploy("b", build=3000, delay=30),
                  operator=operator)
        at = {(name, what): when for name, what, when in self.events}
        self.assertLess(at["b", "start"], at["operator", "reset"] + 150)
        self.assertLess(at["a", "end"], at["b", "end"])
        self.assertEqual(registry.value, "free")
        # The next deploys take turns as before.
        self.events.clear()
        self.image = False
        hosts.now = 0.0
        hosts.run(c=self.deploy("c"), d=self.deploy("d"))
        self.assertSerial("cd")
        self.assertEqual(len(self.kinds("build")), 1)
        self.assertEqual(registry.value, "free")

    def test_a_refresh_that_lands_long_after_a_reset_does_not_undo_it(self):
        # While b claims, it costs b one more claim; before or after, nothing.
        for lands, jitter in ((lands, jitter) for lands in (1, 8, 20, 60, 200) for jitter in (0, 3)):
            with self.subTest(lands=lands, jitter=jitter):
                self.setUp()
                patcher = mock.patch.object(self.script.random, "uniform", return_value=jitter)
                patcher.start()
                self.addCleanup(patcher.stop)
                script, registry, hosts = self.script, self.registry, self.hosts
                registry.value = "a 4 a"
                def operator() -> None:
                    script.reset(registry)
                    self.assertEqual(script.holder(registry), "")
                def refresh() -> None:
                    hosts.sleep(lands)
                    registry.value = "a 5 a"
                hosts.run(operator=operator, refresh=refresh, b=self.deploy("b", build=600))
                self.assertLess(self.events[0][2], 100)
                self.assertEqual(registry.value, "free")
                self.assertEqual(script.describe("a 5 a"), "held by a")

    def test_an_interrupted_claim_that_lands_late_is_still_freed(self):
        registry, hosts = self.registry, self.hosts
        def lands() -> None:
            hosts.sleep(12)
            registry.value = "a 0 a"
        hosts.run(late=lands, holder=lambda: self.script.hold_turn(
            registry, "a", "a", 1, hosts.sleep, hosts.clock, lambda _pid: False, linger=30))
        self.assertEqual(registry.value, "free")

    def test_a_second_ctrl_c_still_stops_the_early_compile(self):
        early = mock.Mock()
        early.cancel.side_effect = lambda: os.kill(os.getpid(), signal.SIGTERM)
        before = signal.getsignal(signal.SIGTERM)
        with mock.patch.dict(os.environ, {
                "PLURX_IMAGE_REPOSITORY": REPOSITORY, "PLURXD_VARIANT": "cluster",
                "PLURX_DEPLOY_TURN_DELAY": "0"}), \
                mock.patch.object(self.script, "identity", return_value="a"), \
                mock.patch.object(self.script, "EarlyBuild", return_value=early), \
                mock.patch.object(self.script, "take_turn", side_effect=KeyboardInterrupt):
            self.assertRaises(KeyboardInterrupt, self.script.turn, 1)
        early.cancel.assert_called_once()
        self.assertIs(signal.getsignal(signal.SIGTERM), before)

    def test_ctrl_c_ends_the_recipe_and_not_only_the_step_it_reached(self):
        lines = [line for line in (ROOT / "Makefile").read_text(encoding="utf-8").splitlines()
                 if "trap" in line and "$$hardware" in line]
        self.assertEqual(len(lines), 3)
        for line in lines:
            with tempfile.TemporaryDirectory() as temporary:
                overlay = Path(temporary) / "overlay"
                overlay.touch()
                traps = line.strip().removeprefix("&& ").removesuffix("\\").replace("$$", "$")
                result = subprocess.run(
                    ["sh", "-c", f'hardware="{overlay}"; {traps} && {{ kill -INT $$ || true; }} && echo replaced'],
                    capture_output=True, text=True,
                    # A test run in the background may itself ignore the signal.
                    preexec_fn=lambda: signal.signal(signal.SIGINT, signal.SIG_DFL))
                self.assertEqual((result.returncode, result.stdout), (130, ""))
                self.assertFalse(overlay.exists())

    def test_status_and_reset_through_docker(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            stub, tag = directory / "docker", directory / "tag"
            stub.write_text(TURN_DOCKER_STUB, encoding="utf-8")
            stub.chmod(0o755)
            tag.write_text(f"{self.ended_claim()} 0 a\n", encoding="utf-8")
            environment = dict(os.environ, PATH=f"{directory}:{os.environ['PATH']}", STUB_TAG=str(tag),
                               PLURX_IMAGE_REPOSITORY=REPOSITORY)

            def ask(action: str, **changes: str) -> tuple[int, str]:
                result = subprocess.run([sys.executable, str(SCRIPT), action], text=True, timeout=60,
                                        env=dict(environment, **changes), capture_output=True)
                return result.returncode, result.stdout
            self.assertIn("left behind by an interrupted deploy on this host", ask("status")[1])
            self.assertIn("cleared", ask("reset")[1])
            self.assertEqual(tag.read_text().strip(), "free")
            # Its last refresh lands now, and changes nothing.
            tag.write_text((directory / "tag.cleared").read_text().strip() + " 1 a\n", encoding="utf-8")
            self.assertEqual(ask("status"), (0, "deploy turn: free\n"))
            self.assertEqual(ask("reset"), (0, "deploy turn: already free\n"))
            self.assertIn("not used", ask("status", PLURX_IMAGE_REPOSITORY="")[1])
            stub.write_text("#!/bin/sh\necho refused >&2\nexit 1\n", encoding="utf-8")
            self.assertEqual(ask("reset"), (1, ""))
            stub.unlink()
            self.assertEqual(ask("status", PATH=str(directory)), (1, ""))

    def test_a_deploy_interrupted_while_its_claim_settles_frees_the_turn(self):
        """No holder runs yet, so nothing else would free the claim for eight minutes."""
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            (directory / "scripts").mkdir()
            (directory / "deploy").mkdir()
            source, count = re.subn(r"(?m)^TURN_JITTER = [0-9]+", "TURN_JITTER = 0",
                                    SCRIPT.read_text(encoding="utf-8"))
            self.assertEqual(count, 1)
            script = directory / "scripts" / "shared-image"
            script.write_text(source, encoding="utf-8")
            stub = directory / "docker"
            stub.write_text(TURN_DOCKER_STUB, encoding="utf-8")
            stub.chmod(0o755)

            def wait_for(ready, what: str) -> None:
                deadline = time.monotonic() + 20
                while not ready():
                    self.assertLess(time.monotonic(), deadline, what)
                    time.sleep(0.05)

            def written(tag: Path) -> str:
                return tag.read_text().strip() if tag.exists() else ""
            for number in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
                with self.subTest(signal=number.name):
                    tag = directory / f"tag-{number.name}"
                    environment = dict(
                        os.environ, PATH=f"{directory}:{os.environ['PATH']}", STUB_TAG=str(tag),
                        PLURX_IMAGE_REPOSITORY=REPOSITORY, PLURXD_VARIANT="cluster")
                    environment.pop("PLURX_DEPLOY_TURN_DELAY", None)
                    # A test run in the background may itself ignore the signal.
                    process = subprocess.Popen(
                        [sys.executable, str(script), "turn", "--pid", str(os.getpid())],
                        env=environment, stderr=subprocess.DEVNULL,
                        preexec_fn=lambda: signal.signal(number, signal.SIG_DFL))
                    try:
                        wait_for(lambda: len(written(tag).split()) == 3, "never claimed")
                        process.send_signal(number)
                        self.assertEqual(process.wait(10), 128 + number)
                    finally:
                        process.kill()
                        process.wait()
                    wait_for(lambda: written(tag) == "free", "the claim was left behind")


def build_tag(commit: str, repository: str = REPOSITORY, kind: str = "standalone") -> str:
    return f"{repository}:build-{(commit * 40)[:40]}-amd64-{kind}"


class FakeDaemon:
    """This host's images and containers, answering the commands cleanup sends."""

    def __init__(self) -> None:
        self.images: dict[str, dict] = {}
        self.containers: dict[str, str] = {}  # name -> image ID
        self.health = "healthy"
        self.calls: list[tuple[str, ...]] = []
        self.refused: set[str] = set()
        self.slow: set[str] = set()
        self.broken = ""  # this command fails
        self.after_listing = lambda: None

    def add(self, commit: str, day: int, *tags: str, kind: str = "standalone", **labels: str) -> str:
        image_id = "sha256:" + (commit * 64)[:64]
        self.images[image_id] = {
            "Id": image_id, "RepoTags": list(tags) or [build_tag(commit, kind=kind)],
            # Reproducible builds carry the commit's time, so order here is by tag time.
            "Created": "2020-01-01T00:00:00Z",
            "Metadata": {"LastTagTime": f"2026-12-{day:02d}T10:00:00.123456789+01:00"},
            "Config": {"Labels": {"org.opencontainers.image.revision": (commit * 40)[:40],
                                  "tv.plurx.plurxd-variant": kind, **labels}},
        }
        return image_id

    def tags(self) -> set[str]:
        return {tag for image in self.images.values() for tag in image["RepoTags"]}

    def removed(self) -> list[str]:
        return [call[-1] for call in self.calls if call[1:3] == ("image", "rm")]

    def find(self, ref: str) -> dict | None:
        return next((image for key, image in self.images.items()
                     if ref == key or ref in image["RepoTags"]), None)

    def __call__(self, *args: str, **kwargs) -> subprocess.CompletedProcess[str]:
        self.calls.append(args)
        def done(out: str = "", code: int = 0, err: str = "") -> subprocess.CompletedProcess[str]:
            return subprocess.CompletedProcess(args, code, out, err)
        command = " ".join(args[1:3])
        if command == self.broken:
            return done(code=1, err="Cannot connect to the\nDocker daemon")
        if command == "compose ps":
            return done("server\n")
        if args[1] == "inspect":
            return done(f"{self.health} {25 * 60 * 10 ** 9}\n")
        if command == "image ls":
            rows = [f"{tag} {key}" for key, image in self.images.items() for tag in image["RepoTags"]]
            self.after_listing()
            return done("\n".join(rows + ["<none>:<none> sha256:" + "0" * 64]) + "\n")
        if command == "container ls":
            return done("".join(name + "\n" for name in self.containers))
        if command == "container inspect":
            return done("".join(self.containers[name] + "\n" for name in args[5:]))
        if command == "image inspect" and "--format" in args:
            image = self.find(args[-1])
            return done(image["Id"] + "\n") if image else done(code=1, err="No such image")
        if command == "image inspect":
            return done(json.dumps([self.images[key] for key in args[3:]]))
        if command == "image rm":
            ref = args[3]
            assert len(args) == 4, f"forced or batched removal: {args}"
            if ref in self.slow:
                raise subprocess.TimeoutExpired(args, kwargs["timeout"])
            if ref in self.refused:
                return done(code=1, err="Error response from daemon:\nconflict")
            image = self.find(ref)
            image["RepoTags"].remove(ref)
            if not image["RepoTags"]:
                del self.images[image["Id"]]
            return done(f"Untagged: {ref}\n")
        raise AssertionError(f"unexpected {args}")


class OldBuildCase(unittest.TestCase):
    def setUp(self) -> None:
        self.script = load_script()
        self.daemon = FakeDaemon()
        self.notes: list[str] = []
        for patch in (
            mock.patch.object(self.script, "run", self.daemon),
            mock.patch.object(self.script, "note", self.notes.append),
            mock.patch.dict(os.environ, PLURX_IMAGE_REPOSITORY=REPOSITORY, PLURXD_VARIANT="standalone"),
        ):
            patch.start()
            self.addCleanup(patch.stop)

    def settle(self, variant: str = "standalone", clock=lambda: 0.0) -> None:
        with mock.patch.dict(os.environ, PLURXD_VARIANT=variant):
            self.script.settle(lambda _seconds: None, clock)

    def history(self, count: int = 9) -> list[str]:
        """Builds a, b, c... oldest first; the newest one is deployed."""
        ids = [self.daemon.add("abcdef123"[n], n + 1) for n in range(count)]
        self.daemon.containers["plurxd"] = ids[-1]
        return ids

    def test_old_builds_go_oldest_first_and_what_containers_use_stays(self):
        ids = self.history()
        self.daemon.containers["plurx-discovery"] = ids[-1]
        self.daemon.containers["stopped"] = ids[0]
        self.settle()
        # Deployed (i) and the stopped container's (a), then five newest others (d-h).
        self.assertEqual(self.daemon.removed(), [build_tag("b"), build_tag("c")])
        self.assertEqual(set(self.daemon.images), {ids[0], *ids[3:]})
        self.assertEqual(len(self.notes), 1, self.notes)
        self.assertIn("removed 2 old build tags", self.notes[0])

    def test_few_builds_are_left_alone(self):
        self.history(6)
        self.settle()
        self.assertEqual((self.daemon.removed(), self.notes), ([], []))

    def test_a_rollback_is_new_again_because_it_was_just_tagged(self):
        ids = self.history()
        self.daemon.images[ids[0]]["Metadata"]["LastTagTime"] = "2026-12-30T00:00:00Z"
        self.daemon.containers.clear()
        self.settle()
        self.assertEqual(self.daemon.removed(), [build_tag(c) for c in "bcde"])

    def test_an_unset_tag_time_falls_back_to_the_creation_time(self):
        ids = self.history(8)
        self.daemon.images[ids[5]]["Metadata"]["LastTagTime"] = "0001-01-01T00:00:00Z"
        self.settle()
        self.assertEqual(self.daemon.removed(), [build_tag("f"), build_tag("a")])

    def test_an_old_registry_address_is_the_same_repository(self):
        old = "192.0.2.6:3000/you/plurxd"
        self.history()
        self.daemon.add("a", 1, build_tag("a", old), build_tag("a"))
        self.daemon.add("b", 2, build_tag("b", old))
        self.settle()
        # One image under two addresses counts once and is untagged one at a time.
        self.assertEqual(self.daemon.removed(), [build_tag("a", old), build_tag("a"), build_tag("b", old), build_tag("c")])
        self.assertNotIn("sha256:" + "a" * 64, self.daemon.images)

    def test_the_repository_path_ignores_only_the_registry_address(self):
        for name, path in (
            ("192.0.2.6:3000/noirr/plurxd", "noirr/plurxd"), ("localhost/noirr/plurxd", "noirr/plurxd"),
            ("[fd00::1]:5000/noirr/plurxd", "noirr/plurxd"), ("ghcr.io/noirr/plurxd", "noirr/plurxd"),
            ("noirr/plurxd", "noirr/plurxd"), ("plurxd", "plurxd"),
        ):
            self.assertEqual(self.script.repository_path(name), path, name)

    def test_only_this_helpers_build_tags_are_ever_touched(self):
        self.history()
        kept = [
            self.daemon.add("4", 1, build_tag("4", "registry.example:5000/you/other")),
            self.daemon.add("5", 1, build_tag("5", "registry.example:5000/plurxd")),
            # Any other name on an image keeps the whole image.
            *(self.daemon.add(commit, 1, build_tag(commit), other) for commit, other in (
                ("6", f"{REPOSITORY}:main"), ("7", f"{REPOSITORY}:sha-{'7' * 12}"),
                ("8", "plurx/plurxd:latest"), ("9", f"{REPOSITORY}:deploy-turn"))),
            self.daemon.add("0", 1, f"{REPOSITORY}:build-{'0' * 39}-amd64-standalone"),
        ]
        # The shape alone proves nothing: the image must agree with its tag.
        for commit, label in (("d0", "org.opencontainers.image.revision"), ("e0", "tv.plurx.plurxd-variant")):
            image_id = self.daemon.add(commit, 1, build_tag(commit, "other.example:1/you/plurxd"))
            self.daemon.images[image_id]["Config"]["Labels"][label] = ""
            kept.append(image_id)
        unlabelled = self.daemon.add("10", 1, build_tag("10", "other.example:2/you/plurxd"))
        self.daemon.images[unlabelled]["Config"]["Labels"] = None
        before = {key: list(self.daemon.images[key]["RepoTags"]) for key in [*kept, unlabelled]}
        self.settle()
        self.assertEqual({key: self.daemon.images[key]["RepoTags"] for key in before}, before)
        self.assertEqual(self.daemon.removed(), [build_tag(c) for c in "abc"])

    def test_a_tag_that_moved_since_it_was_listed_is_not_removed(self):
        ids = self.history()

        def rebuild() -> None:
            self.daemon.after_listing = lambda: None
            original = self.daemon.find

            def moved(ref):
                if ref == build_tag("a"):
                    return {"Id": "sha256:" + "f" * 64}
                return original(ref)
            self.daemon.find = moved
        self.daemon.after_listing = rebuild
        self.settle()
        self.assertEqual(self.daemon.removed(), [build_tag("b"), build_tag("c")])
        self.assertIn(ids[0], self.daemon.images)

    def test_a_refused_removal_is_one_line_and_the_rest_still_go(self):
        self.history()
        self.daemon.refused.add(build_tag("a"))
        self.settle()
        self.assertEqual(self.daemon.removed(), [build_tag(c) for c in "abc"])
        self.assertEqual(self.notes[0], f"cannot remove {build_tag('a')}: Error response from daemon: conflict")
        self.assertIn("removed 2", self.notes[1])

    def test_a_slow_removal_ends_the_cleanup(self):
        self.history()
        self.daemon.slow.add(build_tag("a"))
        self.settle()
        self.assertEqual(self.daemon.removed(), [build_tag("a")])
        self.assertEqual(len(self.notes), 1)

    def test_cleanup_stops_at_its_time_budget(self):
        self.history()
        # The start, four looks at Docker, then one image removed in time.
        ticks = iter([0.0] * 7 + [self.script.CLEANUP_BUDGET + 1.0])
        self.settle(clock=lambda: next(ticks))
        self.assertEqual(self.daemon.removed(), [build_tag("a")])
        self.assertIn("2 old build tags are left", self.notes[0])

    def test_a_slow_docker_uses_up_the_budget_before_anything_is_removed(self):
        for variant in ("standalone", "cluster"):
            with self.subTest(variant=variant):
                self.daemon.images.clear()
                self.history()
                self.daemon.calls, self.notes[:] = [], []
                now, seconds, answer = [0.0], [], self.script.run

                def slow(*args, timeout=60, **kwargs):
                    if args[:2] in (("docker", "image"), ("docker", "container")):
                        seconds.append(timeout)
                        now[0] += timeout
                    return answer(*args, timeout=timeout, **kwargs)

                with mock.patch.object(self.script, "run", slow):
                    self.settle(variant, clock=lambda: now[0])
                self.assertEqual(seconds, [30, 30])
                self.assertLessEqual(now[0], self.script.CLEANUP_BUDGET)
                self.assertEqual(self.daemon.removed(), [])

    def test_a_docker_that_cannot_answer_removes_nothing(self):
        for command in ("image ls", "container ls", "container inspect", "image inspect"):
            with self.subTest(command=command):
                self.daemon.images.clear()
                self.history()
                self.daemon.broken, self.daemon.calls, self.notes[:] = command, [], []
                self.settle()
                self.assertEqual(self.daemon.removed(), [])
                self.assertEqual(len(self.notes), 1)
                self.assertNotIn("\n", self.notes[0])

    def test_nothing_is_removed_until_the_server_is_healthy(self):
        self.history()
        for variant, health in (("standalone", "starting"), ("standalone", "unhealthy"),
                                ("standalone", ""), ("cluster", "unhealthy"), ("cluster", "")):
            with self.subTest(variant=variant, health=health):
                self.daemon.health, self.daemon.calls = health, []
                if variant == "cluster":
                    with self.assertRaises(self.script.Skip):
                        self.settle(variant)
                else:
                    self.settle(variant)
                self.assertFalse([call for call in self.daemon.calls if call[1] == "image"])
        self.daemon.health = "healthy"
        self.settle("cluster")
        self.assertEqual(self.daemon.removed(), [build_tag(c) for c in "abc"])

    def test_docker_times_are_read_with_nanoseconds_and_offsets(self):
        read = self.script.timestamp
        self.assertEqual(read("2026-12-01T11:00:00.5+01:00"), read("2026-12-01T10:00:00.500000000Z"))
        self.assertLess(read("2026-12-01T10:00:00Z"), read("2026-12-01T10:00:00.000001999Z"))
        for unset in (None, "", "0001-01-01T00:00:00Z", "soon"):
            self.assertEqual(read(unset), 0.0, unset)


class HostSettingsCase(unittest.TestCase):
    """An operator's copies of a host's settings are neither source nor image inputs."""

    COPIES = (
        "deploy/.env", "deploy/.env.bak", "deploy/.env.before-change",
        "deploy/docker-compose.override.yml", "deploy/docker-compose.override.yml.bak",
    )
    SOURCE = (
        "deploy/.env.example", "deploy/docker-compose.yml",
        "deploy/docker-compose.override.example.yml",
    )

    def test_copies_of_host_settings_leave_the_checkout_clean(self):
        with tempfile.TemporaryDirectory() as temporary:
            tree = Path(temporary)
            (tree / "deploy").mkdir()
            shutil.copy2(ROOT / ".gitignore", tree / ".gitignore")
            for name in self.COPIES + self.SOURCE:
                (tree / name).write_text("x\n", encoding="utf-8")
            subprocess.run(["git", "init", "-q"], cwd=tree, check=True)
            status = subprocess.run(
                ["git", "status", "--porcelain=v1", "--untracked-files=all"],
                cwd=tree, check=True, capture_output=True, text=True).stdout
        self.assertEqual(
            sorted(line[3:] for line in status.splitlines()),
            sorted((".gitignore",) + self.SOURCE))

    def test_host_settings_stay_out_of_the_build_context(self):
        rules = (ROOT / ".dockerignore").read_text(encoding="utf-8").splitlines()
        for rule in ("deploy/.env", "deploy/.env.*", "deploy/docker-compose.override.yml",
                     "deploy/docker-compose.override.yml.*"):
            self.assertIn(rule, rules)
        self.assertGreater(rules.index("!deploy/.env.example"), rules.index("deploy/.env.*"))


if __name__ == "__main__":
    unittest.main()
