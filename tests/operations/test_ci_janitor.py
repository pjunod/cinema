"""The fleet janitor bounds what a CI job cannot, and never costs a slot.

A Forgejo runner's cache server evicts nothing (forgejo-runner 13.1.0 has no
size cap, TTL or GC for `cache.dir`), and a job cannot delete from it: index
rows and blobs have to go together, which means stopping the runner, which a
job running on that runner cannot do. So the janitor does it from outside, and
the three things that must hold are that it never resets a runner that is
working, that it always brings a runner it stopped back, and that it does
nothing at all while the cache is inside its budget.

"Working" has to include a job the unit's cgroup cannot see. Lanes that
declare `container:` run under Docker's cgroup rather than the runner's, so a
runner in the middle of one looks exactly like an idle one from systemd; on
2026-09-21 four jobs across two unrelated pull requests were stopped in the
same second, twice, an hour apart. Idleness is therefore the cgroup *and* the
absence of a Forgejo job container on the host.

A fourth was added on 2026-09-08, after `gha-lab4-general-01` refused two jobs
in a row while this janitor reported it healthy: **the reserve it keeps has to
be at least the free space a job is refused for not having.** The preflight
demanded 25 G and the reserve was 20 % of the filesystem, 15.6 G on a 78 GB
guest, so at 18 G free both were satisfied at once -- one by refusing work, the
other by doing nothing about it. That band is what `test_the_reserve_is_never`
`_below_what_a_job_is_refused_for` and the parity test below exist to close.
"""

import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
import time
import unittest

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "deploy/runner-janitor/plurx-ci-janitor"
UNIT = "forgejo-runner-gha-test-01.service"
UNIT2 = "forgejo-runner-gha-test-02.service"

SYSTEMCTL = """#!/bin/sh
log() { printf '%s\\n' "$*" >> "$FIXTURE_LOG"; }
case "$1 $2" in
  "list-units --type=service")
    printf '%s loaded active running Forgejo runner\\n' "$FIXTURE_UNIT"
    # A second runner on the same host, when a test asks for one. Four is the
    # number `docs/ci/RUNNER-DISK.md` shows in its sample receipt, so one is
    # the unrepresentative case and anything asserted "once per pass" has to
    # be asserted against more than one.
    [ -n "$FIXTURE_UNIT2" ] &&
      printf '%s loaded active running Forgejo runner\\n' "$FIXTURE_UNIT2"
    exit 0 ;;
esac
if [ "$1" = show ]; then
  if [ "$3" = --timestamp=unix ]; then
    printf '%s\\n' "ExecMainStartTimestamp=@${FIXTURE_STARTED:-2147483647}" "KillMode=${FIXTURE_KILL_MODE:-mixed}" \
      "KillSignal=15" "ExecStop=" "TimeoutStopUSec=${FIXTURE_SYSTEMD_STOP:-infinity}"
    exit 0
  fi
  config=$FIXTURE_CONFIG
  [ "$5" = "$FIXTURE_UNIT2" ] && config=$FIXTURE_CONFIG2
  case "$3" in
    ExecStart) printf '{ path=/usr/local/bin/forgejo-runner ; argv[]=/usr/local/bin/forgejo-runner daemon -c %s ; }\\n' "$config" ;;
    MainPID) printf '%s\\n' "$FIXTURE_MAIN_PID" ;;
    ControlGroup) printf '/system.slice/%s\\n' "$5" ;;
  esac
  exit 0
fi
case "$1" in
  stop) log "stop $2"; exit "$FIXTURE_STOP_STATUS" ;;
  start) log "start $2"; exit 0 ;;
esac
exit 0
"""

# Path-aware, because Docker is usually on its own filesystem and a single
# static answer cannot express the shape where a demand is met on the runner
# volume and dropped on the Docker one.
DF = """#!/bin/sh
if [ "${FIXTURE_DF_REQUIRES_PATH:-false}" = true ]; then
  for path do :; done
  [ -e "$path" ] || exit 1
fi
fs=$FIXTURE_FS_KB
avail=$FIXTURE_AVAIL_KB
case "$*" in
  *docker*)
    [ -n "$FIXTURE_DOCKER_FS_KB" ] && fs=$FIXTURE_DOCKER_FS_KB
    [ -n "$FIXTURE_DOCKER_AVAIL_KB" ] && avail=$FIXTURE_DOCKER_AVAIL_KB ;;
esac
# A full build-cache prune frees space on whichever volume holds Docker's root.
if [ -n "${FIXTURE_FULL_PRUNE_MARK:-}" ] && [ -f "$FIXTURE_FULL_PRUNE_MARK" ]; then
  case "$*" in *"$FIXTURE_DOCKER_ROOT"*) avail=$FIXTURE_AVAIL_AFTER_FULL_PRUNE_KB ;; esac
fi
# Each idle BuildKit state removed frees FIXTURE_BUILDER_STATE_KB on that volume.
if [ -n "${FIXTURE_BUILDER_RM_LOG:-}" ] && [ -f "$FIXTURE_BUILDER_RM_LOG" ]; then
  case "$*" in *"$FIXTURE_DOCKER_ROOT"*)
    avail=$((avail + $(wc -l < "$FIXTURE_BUILDER_RM_LOG") * FIXTURE_BUILDER_STATE_KB)) ;;
  esac
fi
printf '%s\\n' 'Filesystem 1024-blocks Used Available Capacity Mounted'
printf 'fixture %s 0 %s 50%% /fixture\\n' "$fs" "$avail"
"""

DU = """#!/bin/sh
shift $(($# - 1))
printf '%s\\t%s\\n' "$FIXTURE_USED_KB" "$1"
"""

# Absent by default: `docker info` fails, so the Docker block is skipped
# entirely. A test that wants it sets FIXTURE_DOCKER_ROOT.
#
# `ps` is answered before that gate, because it is asked by the idle check
# rather than by the Docker block: a fake that answered "docker is not here"
# to it would turn every reset test into a test of the unavailable branch.
# It applies the `name=` filter itself against FIXTURE_DOCKER_PS, so a test
# can put a container on the host that is not a job container and the filter
# has to be the thing that tells them apart.
DOCKER = """#!/bin/sh
if [ "$1" = ps ]; then
  [ -z "${FIXTURE_DOCKER_PS_HANG:-}" ] || sleep "$FIXTURE_DOCKER_PS_HANG"
  [ "${FIXTURE_DOCKER_PS_STATUS:-0}" = 0 ] || exit "$FIXTURE_DOCKER_PS_STATUS"
  case "$*" in *"status=created"*) printf '%s\\n' "$FIXTURE_CREATED_CONTAINER" ;; esac
  pattern=.
  for argument do
    case "$argument" in name=*) pattern=${argument#name=} ;; esac
  done
  printf '%s\\n' "$FIXTURE_DOCKER_PS" | grep -e "$pattern" || true
  if [ -n "${FIXTURE_JOB_AFTER_PRUNE:-}" ] && [ -f "$FIXTURE_DOCKER_LOG" ]; then
    printf '%s\\n' "$FIXTURE_JOB_AFTER_PRUNE" | grep -e "$pattern" || true
  fi
  exit 0
fi
[ -n "$FIXTURE_DOCKER_ROOT" ] || exit 1
# FIXTURE_IMAGES: one `id tags users` per line, all untagged when listed.
# `tags` is what `inspect` says now, which may be later than the list.
case "$1 $2" in
  "images --no-trunc")
    printf '%s\\n' "${FIXTURE_IMAGES:-}" | awk 'NF == 3 { print $1 }'
    exit 0 ;;
  "image inspect")
    for id do :; done
    printf '%s\\n' "${FIXTURE_IMAGES:-}" | awk -v i="$id" '$1 == i { print $2 }'
    exit 0 ;;
esac
if [ "$1" = rmi ]; then
  printf '%s\\n' "$*" >> "$FIXTURE_DOCKER_LOG"
  # Docker's own refusal, without -f, for an image a container uses.
  printf '%s\\n' "${FIXTURE_IMAGES:-}" | awk -v i="$2" '$1 == i && $3 > 0 { bad = 1 } END { exit bad }'
  exit $?
fi
case "$1 $2" in
  "info --format") printf '%s\\n' "$FIXTURE_DOCKER_ROOT"; exit 0 ;;
  # FIXTURE_VOLUMES: one `name created-at users` per line. `dangling=true`
  # is applied here, from `users`, so the janitor's own filter is not the
  # only thing standing between a mounted volume and `volume rm`.
  "volume ls")
    printf '%s\\n' "$FIXTURE_VOLUMES" | awk 'NF == 3 && $3 == 0 { print $1 }'
    exit 0 ;;
  "volume inspect")
    for name do :; done
    # Answered in the order the format asks for.
    case "$*" in
      *"{{.CreatedAt}} {{.Name}}"*)
        printf '%s\\n' "$FIXTURE_VOLUMES" | awk -v n="$name" '$1 == n { print $2, $1 }' ;;
      *)
        printf '%s\\n' "$FIXTURE_VOLUMES" | awk -v n="$name" '$1 == n { print $1, ($2 == "EMPTY" ? "" : $2) }' ;;
    esac
    exit 0 ;;
  "volume rm")
    printf '%s\\n' "$*" >> "$FIXTURE_DOCKER_LOG"
    # Docker's own refusal: a volume a container uses is never removed.
    printf '%s\\n' "$FIXTURE_VOLUMES" | awk -v n="$3" '$1 == n && $3 > 0 { bad = 1 } END { exit bad }' || exit 1
    case "$3" in buildx_buildkit_*) printf '%s\\n' "$3" >> "$FIXTURE_BUILDER_RM_LOG" ;; esac
    exit 0 ;;
esac
[ "$1" = info ] && exit 0
printf '%s\\n' "$*" >> "$FIXTURE_DOCKER_LOG"
[ "$*" = "builder prune -af" ] && [ -n "${FIXTURE_FULL_PRUNE_MARK:-}" ] && : > "$FIXTURE_FULL_PRUNE_MARK"
exit 0
"""


# The unprivileged identity a root-run suite drops to (`nobody` on Linux).
NOBODY = 65534


class JanitorContractCase(unittest.TestCase):
    def setUp(self):
        subprocess.run(["bash", "-n", str(SCRIPT)], check=True)
        self._directory = tempfile.TemporaryDirectory()
        fixture = Path(self._directory.name)
        self.addCleanup(self._directory.cleanup)

        self.bin = fixture / "bin"
        self.bin.mkdir()
        for name, body in (
            ("systemctl", SYSTEMCTL),
            ("df", DF),
            ("du", DU),
            ("docker", DOCKER),
        ):
            path = self.bin / name
            path.write_text(body, encoding="utf-8")
            path.chmod(0o755)

        self.runner_root = fixture / "opt/forgejo-runner"
        self.cache = self.runner_root / "cache"
        (self.cache / "cache/0a").mkdir(parents=True)
        (self.cache / "bolt.db").write_bytes(b"index")
        (self.cache / "cache/0a/11").write_bytes(b"blob")
        self.work = self.runner_root / "_work/plurx"
        self.work.mkdir(parents=True)
        (self.work / "checkout").write_bytes(b"someone else's job")

        self.config = self.runner_root / "config.yml"
        self.config.write_text(
            "runner:\n  capacity: 1\n  timeout: 1s\n  shutdown_timeout: 2s\ncache:\n  enabled: true\n"
            f"  dir: {self.cache}\ncontainer:\n  network: host\n",
            encoding="utf-8",
        )

        self.log = fixture / "systemctl.log"
        self.state = fixture / "state"
        self.cgroup = fixture / "cgroup"
        (self.cgroup / "system.slice" / UNIT).mkdir(parents=True)
        self.procs = self.cgroup / "system.slice" / UNIT / "cgroup.procs"
        self.procs.write_text("4242\n", encoding="utf-8")

        self.environment = os.environ.copy()
        self.environment.update(
            {
                "PATH": f"{self.bin}{os.pathsep}{self.environment['PATH']}",
                "PLURX_JANITOR_STATE_DIR": str(self.state),
                "PLURX_JANITOR_CGROUP_ROOT": str(self.cgroup),
                "PLURX_JANITOR_STOP_TIMEOUT": "5",
                "PLURX_JANITOR_DOCKER": str(self.bin / "docker"),
                "FIXTURE_UNIT": UNIT,
                "FIXTURE_UNIT2": "",
                "FIXTURE_CONFIG": str(self.config),
                "FIXTURE_CONFIG2": "",
                "FIXTURE_LOG": str(self.log),
                "FIXTURE_MAIN_PID": "4242",
                "FIXTURE_STOP_STATUS": "0",
                "FIXTURE_DOCKER_ROOT": "",
                "FIXTURE_DOCKER_LOG": str(fixture / "docker.log"),
                "FIXTURE_DOCKER_PS": "",
                "FIXTURE_DOCKER_PS_STATUS": "0",
                "FIXTURE_DOCKER_PS_HANG": "",
                "FIXTURE_DOCKER_FS_KB": "",
                "FIXTURE_DOCKER_AVAIL_KB": "",
                "FIXTURE_FULL_PRUNE_MARK": str(fixture / "full-prune"),
                "FIXTURE_AVAIL_AFTER_FULL_PRUNE_KB": "",
                "FIXTURE_JOB_AFTER_PRUNE": "",
                "FIXTURE_VOLUMES": "",
                "FIXTURE_BUILDER_RM_LOG": str(fixture / "builder-rm.log"),
                "FIXTURE_BUILDER_STATE_KB": "0",
                "FIXTURE_FS_KB": str(78 * 1024 * 1024),
                "FIXTURE_AVAIL_KB": str(40 * 1024 * 1024),
                "FIXTURE_USED_KB": str(4 * 1024 * 1024),
                "FIXTURE_DF_REQUIRES_PATH": "false",
            }
        )

    def add_second_runner(self):
        """A second runner unit on the same host, with its own cache server.

        `docs/ci/RUNNER-DISK.md`'s own sample receipt says `"instances":4`, so
        a fixture with exactly one runner is the unrepresentative case, and
        anything claimed "once per pass" is unfalsifiable against it.
        """
        root = self.runner_root.parent / "forgejo-runner-2"
        cache = root / "cache"
        (cache / "cache/0a").mkdir(parents=True)
        (cache / "bolt.db").write_bytes(b"index")
        config = root / "config.yml"
        config.write_text(
            f"runner:\n  capacity: 1\n  timeout: 1s\n  shutdown_timeout: 2s\ncache:\n  enabled: true\n  dir: {cache}\n",
            encoding="utf-8",
        )
        (self.cgroup / "system.slice" / UNIT2).mkdir(parents=True)
        (self.cgroup / "system.slice" / UNIT2 / "cgroup.procs").write_text(
            "4242\n", encoding="utf-8"
        )
        self.environment["FIXTURE_UNIT2"] = UNIT2
        self.environment["FIXTURE_CONFIG2"] = str(config)
        return cache

    def run_janitor(self, *arguments, preexec_fn=None):
        return subprocess.run(
            [str(SCRIPT), *arguments],
            env=self.environment,
            capture_output=True,
            text=True,
            preexec_fn=preexec_fn,
        )

    def systemctl_calls(self):
        if not self.log.exists():
            return []
        return self.log.read_text(encoding="utf-8").split()

    def last_run(self):
        return json.loads((self.state / "last-run.json").read_text(encoding="utf-8"))

    def test_a_cache_inside_its_budget_is_left_completely_alone(self):
        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("within budget", result.stdout)
        self.assertEqual(self.systemctl_calls(), [])
        self.assertTrue((self.cache / "bolt.db").is_file())
        self.assertEqual(self.last_run()["over_budget"], 0)
        self.assertEqual(self.last_run()["reset"], 0)
        self.assertEqual(self.last_run()["instances"], 1)

    def test_an_over_budget_cache_is_reset_whole_and_the_runner_comes_back(self):
        self.environment["FIXTURE_USED_KB"] = str(41 * 1024 * 1024)

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        # Stopped before the delete and started after it, in that order: the
        # index and the blobs only stay consistent if nothing is serving them.
        self.assertEqual(self.systemctl_calls(), ["stop", UNIT, "start", UNIT])
        self.assertFalse(self.cache.exists())
        # `_work` is not the janitor's business: it holds other jobs' trees.
        self.assertTrue((self.work / "checkout").is_file())
        self.assertEqual(self.last_run()["reset"], 1)
        self.assertEqual(self.last_run()["reclaimed_gb"], 41)

    def test_post_reset_disk_probe_survives_until_runner_recreates_cache_dir(self):
        """A real `df` rejects cache.dir during the restart creation race."""
        self.environment["FIXTURE_USED_KB"] = str(41 * 1024 * 1024)
        self.environment["FIXTURE_DF_REQUIRES_PATH"] = "true"

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertFalse(self.cache.exists())
        self.assertEqual(self.systemctl_calls(), ["stop", UNIT, "start", UNIT])
        self.assertEqual(self.last_run()["reset"], 1)

    def test_a_stop_timeout_systemd_prints_in_parts_proves_a_drain(self):
        # The installed TimeoutStopSec=181min reads back as `3h 1min`.
        self.environment["FIXTURE_USED_KB"] = str(41 * 1024 * 1024)
        self.environment["FIXTURE_SYSTEMD_STOP"] = "3h 1min"

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.systemctl_calls(), ["stop", UNIT, "start", UNIT])
        self.assertEqual(self.last_run()["reset"], 1)

    def test_new_assignment_requires_a_loaded_full_job_drain(self):
        self.environment["FIXTURE_USED_KB"] = str(41 * 1024 * 1024)
        original = self.config.read_text()
        for name, config, overrides in (
            ("immediate cancellation", original.replace("  shutdown_timeout: 2s\n", ""), {}),
            ("ambiguous config", original.replace("  shutdown_timeout: 2s", '  shutdown_timeout: 2s\n  "shutdown_timeout": 0s'), {}),
            ("short runner drain", original.replace("timeout: 1s", "timeout: 3s"), {}),
            ("group-wide TERM", original, {"FIXTURE_KILL_MODE": "control-group"}),
            ("short systemd grace", original, {"FIXTURE_SYSTEMD_STOP": "1s"}),
            ("unloaded config", original, {"FIXTURE_STARTED": "1"}),
        ):
            with self.subTest(name=name):
                self.config.write_text(config)
                self.environment.update(overrides)
                result = self.run_janitor()
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertIn("cannot prove a safe drain", result.stdout)
                self.assertEqual(self.systemctl_calls(), [])
                self.assertTrue((self.cache / "bolt.db").is_file())
                for key in overrides:
                    self.environment.pop(key)

    def test_created_job_holds_the_cache_before_its_first_process_starts(self):
        self.environment["FIXTURE_USED_KB"] = str(41 * 1024 * 1024)
        self.environment["FIXTURE_CREATED_CONTAINER"] = "FORGEJO-ACTIONS-TASK-17"
        result = self.run_janitor()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.systemctl_calls(), [])
        self.assertIn("containerised job", result.stdout)

    def test_index_only_cache_cannot_recover_the_reserve(self):
        self.environment["FIXTURE_USED_KB"] = "24"
        self.environment["FIXTURE_AVAIL_KB"] = str(8 * 1024 * 1024)
        result = self.run_janitor()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.systemctl_calls(), [])
        self.assertIn("no useful reset", result.stdout)

    def test_small_cache_that_closes_the_reserve_gap_can_still_reset(self):
        self.environment["FIXTURE_USED_KB"] = "1024"
        self.environment["FIXTURE_AVAIL_KB"] = str(25 * 1024 * 1024 - 512)
        result = self.run_janitor()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.systemctl_calls(), ["stop", UNIT, "start", UNIT])

    def test_a_runner_that_is_working_keeps_its_cache(self):
        self.environment["FIXTURE_USED_KB"] = str(41 * 1024 * 1024)
        # A job is a tree of processes under the unit's cgroup beside the
        # daemon. This is the whole idleness signal, so it has to discriminate.
        self.procs.write_text("4242\n5150\n", encoding="utf-8")

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("running a job", result.stdout)
        self.assertEqual(self.systemctl_calls(), [])
        self.assertTrue((self.cache / "bolt.db").is_file())
        # Over budget and deliberately not acted on: the state file says both,
        # so a runner that is never idle enough to reset is visible rather than
        # silently skipped forever.
        self.assertEqual(self.last_run()["over_budget"], 1)
        self.assertEqual(self.last_run()["reset"], 0)
        self.assertEqual(self.last_run()["reclaimed_gb"], 0)

    def test_a_runner_with_a_job_container_keeps_its_cache(self):
        """The cgroup says idle and the job is running anyway.

        Lanes declaring `container:` run under Docker's cgroup, not the unit's,
        so on 2026-09-21 this fixture -- one daemon pid, nothing else -- was
        the live state of a runner twenty minutes into a `cargo test`, and it
        was stopped. Four jobs across two pull requests died in the same second
        at 22:05:47Z and again at 23:05:57Z.
        """
        self.environment["FIXTURE_USED_KB"] = str(41 * 1024 * 1024)
        self.environment["FIXTURE_DOCKER_PS"] = (
            "FORGEJO-ACTIONS-TASK-8821_WORKFLOW-0f3a_JOB-rust_test"
        )

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("containerised job is running on this host", result.stdout)
        self.assertEqual(self.systemctl_calls(), [])
        self.assertTrue((self.cache / "bolt.db").is_file())
        # Over budget and deliberately not acted on, same as the cgroup case.
        self.assertEqual(self.last_run()["over_budget"], 1)
        self.assertEqual(self.last_run()["reset"], 0)

    def test_a_docker_that_will_not_answer_is_read_as_busy(self):
        """A daemon that is down or a socket that is refused says nothing.

        And the safe reading of nothing is that something is running: a
        skipped reset costs disk, a wrong one costs whoever pushed the branch.
        """
        self.environment["FIXTURE_USED_KB"] = str(41 * 1024 * 1024)
        self.environment["FIXTURE_DOCKER_PS_STATUS"] = "1"

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("containerised job is running on this host", result.stdout)
        self.assertEqual(self.systemctl_calls(), [])
        self.assertTrue((self.cache / "bolt.db").is_file())
        self.assertEqual(self.last_run()["reset"], 0)

    def test_a_container_that_is_no_job_does_not_hold_the_cache(self):
        """Otherwise the runner hosts that also serve something never reset.

        media1 carries a hundred and thirty-one images and runs containers of
        its own, so "any container at all" would have read as permanently busy
        on the fullest host in the fleet. The task-name filter is what tells
        a job container from a neighbour.
        """
        self.environment["FIXTURE_USED_KB"] = str(41 * 1024 * 1024)
        self.environment["FIXTURE_DOCKER_PS"] = "plurxd-media1"

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.systemctl_calls(), ["stop", UNIT, "start", UNIT])
        self.assertFalse(self.cache.exists())
        self.assertEqual(self.last_run()["reset"], 1)

    def test_a_host_with_no_docker_is_not_a_host_that_cannot_answer(self):
        """No Docker means no containers, which is an answer, not a gap.

        Reading it as "cannot tell, assume busy" would retire the janitor on
        every host that runs its jobs on the host executor -- the shape it was
        written for, and the one the cgroup check already covers exactly.

        The absent Docker is named rather than unlinked from the fixture bin.
        That bin is *prepended* to the inherited PATH, so deleting the fake
        would find a real `docker` on any machine that has one and this case
        would silently exercise the live daemon instead of the branch it
        claims -- passing or failing on a property of the machine.
        """
        self.environment["FIXTURE_USED_KB"] = str(41 * 1024 * 1024)
        self.environment["PLURX_JANITOR_DOCKER"] = str(self.bin / "no-such-docker")

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.systemctl_calls(), ["stop", UNIT, "start", UNIT])
        self.assertFalse(self.cache.exists())
        self.assertEqual(self.last_run()["reset"], 1)

    def test_a_docker_that_never_answers_costs_one_pass_and_not_the_janitor(self):
        """A hung `docker ps` must not hang the janitor.

        The unit is `Type=oneshot` with `TimeoutStartUSec=infinity`, so systemd
        would neither kill a wedged run nor start the next one: the disk this
        exists to protect fills while the janitor still looks installed. The
        query is bounded, and a timeout reads as busy exactly like an error.
        """
        self.environment["FIXTURE_USED_KB"] = str(41 * 1024 * 1024)
        self.environment["FIXTURE_DOCKER_PS_HANG"] = "30"
        self.environment["PLURX_JANITOR_DOCKER_QUERY_TIMEOUT"] = "1"

        started = time.monotonic()
        result = self.run_janitor()
        elapsed = time.monotonic() - started

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertLess(elapsed, 20, "the janitor waited on a hung docker ps")
        self.assertEqual(self.systemctl_calls(), [])
        self.assertTrue((self.cache / "bolt.db").is_file())
        self.assertEqual(self.last_run()["reset"], 0)

    def test_a_containerised_job_also_holds_the_docker_prune(self):
        """The prune deletes host-wide, so it needs the guard too.

        `docker container prune -f` removes containers in `Created` state, and
        `act` goes create -> start, so a prune landing in that window destroys
        the container the guard exists to protect -- one `docker ps` without
        `-a` cannot even see.
        """
        self.environment["FIXTURE_USED_KB"] = str(41 * 1024 * 1024)
        self.environment["FIXTURE_DOCKER_ROOT"] = str(self.runner_root)
        self.environment["FIXTURE_DOCKER_PS"] = (
            "FORGEJO-ACTIONS-TASK-10846_WORKFLOW-x_JOB-fast-Rust-gate"
        )

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("leaving Docker for the next pass", result.stdout)
        self.assertFalse(self.last_run()["docker_pruned"])

    def test_prune_preserves_a_container_created_after_the_idle_check(self):
        self.environment["FIXTURE_DOCKER_ROOT"] = str(self.runner_root)
        self.environment["FIXTURE_AVAIL_KB"] = str(9 * 1024 * 1024)
        result = self.run_janitor()
        self.assertEqual(result.returncode, 0, result.stderr)
        commands = Path(self.environment["FIXTURE_DOCKER_LOG"]).read_text().splitlines()
        self.assertIn("container prune -f --filter until=168h", commands)

    def _orphan_volume_host(self):
        """The 2026-11-25 `gha-lab6-general-02` shape: a busy host, inside its
        reserve, carrying a dead job's workspace volume pair beside the live
        job's own, the named BuildKit state, and a fresh pair being set up."""
        old = "2026-11-20T18:22:01Z"
        fresh = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
        self.environment["FIXTURE_DOCKER_ROOT"] = str(self.runner_root)
        self.environment["FIXTURE_DOCKER_PS"] = (
            "FORGEJO-ACTIONS-TASK-41039_WORKFLOW-ci_JOB-Rust-units"
        )
        self.environment["FIXTURE_VOLUMES"] = "\n".join(
            (
                f"15c2dfdc6b28c102718c7ac623a9d65a {old} 0",
                f"15c2dfdc6b28c102718c7ac623a9d65a-env {old} 0",
                f"a866cb0bf14a7e5a4738d90f482b0326 {old} 1",
                f"a866cb0bf14a7e5a4738d90f482b0326-env {old} 1",
                f"33bf885db66455efdc5308f989a4e1e1 {fresh} 0",
                f"buildx_buildkit_plurx-gha-lab6-general-02-forgejo-runner0_state {old} 0",
                f"{'e' * 64} {old} 0",
                # A CreatedAt that never arrived is not "midnight today".
                f"{'d' * 32} EMPTY 0",
            )
        )

    OLD_IMAGE = "sha256:" + "a" * 64
    NEW_IMAGE = "sha256:" + "b" * 64
    USED_IMAGE = "sha256:" + "c" * 64
    TAGGED_SINCE = "sha256:" + "d" * 64

    def _dangling_image_host(self, busy=True):
        """Four untagged images; all but the new one first seen 5 hours ago."""
        self.environment["FIXTURE_DOCKER_ROOT"] = str(self.runner_root)
        if busy:
            self.environment["FIXTURE_DOCKER_PS"] = (
                "FORGEJO-ACTIONS-TASK-41039_WORKFLOW-ci_JOB-package"
            )
        self.environment["FIXTURE_IMAGES"] = "\n".join(
            (
                f"{self.OLD_IMAGE} 0 0",
                f"{self.NEW_IMAGE} 0 0",
                f"{self.USED_IMAGE} 0 1",
                f"{self.TAGGED_SINCE} 1 0",
            )
        )
        self.state.mkdir(parents=True, exist_ok=True)
        seen = int(time.time()) - 5 * 3600
        ledger = self.state / "dangling-images"
        ledger.write_text(
            "".join(
                f"{image} {seen}\n"
                for image in (self.OLD_IMAGE, self.USED_IMAGE, self.TAGGED_SINCE)
            )
            + f"sha256:{'e' * 64} {seen}\n"
        )
        return ledger

    def _docker_commands(self):
        log = Path(self.environment["FIXTURE_DOCKER_LOG"])
        return log.read_text().splitlines() if log.exists() else []

    def _ledger_ids(self, ledger):
        return [line.split()[0] for line in ledger.read_text().splitlines()]

    def test_a_busy_host_removes_only_long_untagged_images_no_container_uses(self):
        ledger = self._dangling_image_host()

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        # Never the young one, never the one tagged since, nothing but `rmi`
        # without -f: no prune of containers, images, build cache or volumes.
        self.assertEqual(
            self._docker_commands(),
            [f"rmi {self.OLD_IMAGE}", f"rmi {self.USED_IMAGE}"],
        )
        self.assertEqual(self.last_run()["dangling_images"], 1)
        self.assertFalse(self.last_run()["docker_pruned"])
        # The refused one is tried again; the removed and vanished are forgotten.
        self.assertEqual(
            self._ledger_ids(ledger),
            [self.NEW_IMAGE, self.USED_IMAGE, self.TAGGED_SINCE],
        )

    def test_an_image_first_seen_now_is_noted_and_kept(self):
        ledger = self._dangling_image_host()
        ledger.unlink()

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self._docker_commands(), [])
        self.assertEqual(len(self._ledger_ids(ledger)), 4)
        self.assertEqual(self.last_run()["dangling_images"], 0)

    def test_dry_run_names_old_untagged_images_and_changes_nothing(self):
        ledger = self._dangling_image_host()
        before = ledger.read_text()

        result = self.run_janitor("--dry-run")

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(f"would remove untagged image {self.OLD_IMAGE}", result.stdout)
        self.assertNotIn(self.NEW_IMAGE, result.stdout)
        self.assertEqual(self._docker_commands(), [])
        self.assertEqual(ledger.read_text(), before)

    def test_an_idle_host_only_notes_untagged_images(self):
        ledger = self._dangling_image_host(busy=False)

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self._docker_commands(), [])
        self.assertIn(self.NEW_IMAGE, self._ledger_ids(ledger))

    def test_orphaned_job_volumes_are_reclaimed_while_another_job_runs(self):
        """A dead job's workspace volumes are garbage under a name no job will
        reuse; nothing else on this host ever deletes them."""
        self._orphan_volume_host()

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        removed = [
            line.split()[-1]
            for line in Path(self.environment["FIXTURE_DOCKER_LOG"]).read_text().splitlines()
            if line.startswith("volume rm ")
        ]
        self.assertEqual(
            sorted(removed),
            ["15c2dfdc6b28c102718c7ac623a9d65a", "15c2dfdc6b28c102718c7ac623a9d65a-env"],
        )
        self.assertIn("removed 2 orphaned job volumes", result.stdout)
        self.assertEqual(self.last_run()["orphan_volumes"], 2)
        # The busy-host guard still holds the age-bounded prune.
        self.assertIn("leaving Docker for the next pass", result.stdout)

    def test_dry_run_names_orphaned_job_volumes_and_removes_none(self):
        self._orphan_volume_host()

        result = self.run_janitor("--dry-run")

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn(
            "would remove orphaned job volume 15c2dfdc6b28c102718c7ac623a9d65a-env", result.stdout
        )
        self.assertFalse(Path(self.environment["FIXTURE_DOCKER_LOG"]).exists())

    def _short_docker_host(self, avail_after_full_gb):
        # The 2026-11-22 shape: runner cache healthy, Docker on the runner
        # volume, 24G free against the 25G reserve, and nothing a week old.
        self.environment["FIXTURE_DOCKER_ROOT"] = str(self.runner_root)
        self.environment["FIXTURE_FS_KB"] = str(117 * 1024 * 1024)
        self.environment["FIXTURE_AVAIL_KB"] = str(24 * 1024 * 1024)
        self.environment["FIXTURE_AVAIL_AFTER_FULL_PRUNE_KB"] = str(avail_after_full_gb * 1024 * 1024)
        # Busy, as it was: the cache server is over budget but its runner is
        # mid-job, so the cache reset declines and Docker is the only lever.
        self.procs.write_text("4242\n4300\n", encoding="utf-8")

    def test_an_age_bounded_prune_that_leaves_the_host_short_finishes_the_operators_pass(self):
        """A busy runner has no week-old build cache, so the bounded prune frees
        nothing; below the reserve the warm cache is worthless, so take it."""
        self._short_docker_host(avail_after_full_gb=33)

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        commands = Path(self.environment["FIXTURE_DOCKER_LOG"]).read_text().splitlines()
        self.assertIn("builder prune -f --filter until=168h", commands)
        self.assertLess(commands.index("builder prune -f --filter until=168h"), commands.index("builder prune -af"))
        self.assertIn("image prune -f", commands)
        self.assertIn("pruning all build cache and dangling images", result.stdout)
        self.assertIn("Docker pruned, 33G free", result.stdout)
        receipt = self.last_run()
        self.assertTrue(receipt["docker_pruned"])
        self.assertEqual(receipt["short_after"], 0)
        self.assertEqual(receipt["reclaimed_gb"], 9)

    def test_a_docker_volume_still_short_after_everything_is_counted_short(self):
        """It used to say `0 still short` beside a free figure under the reserve."""
        self._short_docker_host(avail_after_full_gb=24)

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("cannot reach it by pruning", result.stderr)
        self.assertEqual(self.last_run()["short_after"], 1)
        self.assertIn("1 still short", result.stdout)

    def _idle_builder_host(self):
        """lab1 on 2026-12-19: 22G free on a 117G guest against the 25G
        reserve, the daemon's own cache and images already gone, and a 34G
        `plurx-<runner>` BuildKit state no container holds."""
        self._short_docker_host(avail_after_full_gb=22)
        self.environment["FIXTURE_BUILDER_STATE_KB"] = str(34 * 1024 * 1024)
        self.environment["FIXTURE_VOLUMES"] = "\n".join(
            (
                # Newest first in the listing; removal must still go oldest first.
                "buildx_buildkit_plurx-gha-lab1-plurx-heavy-010_state 2026-12-14T05:40:33Z 0",
                "buildx_buildkit_plurx-gha-lab1-old-010_state 2026-11-01T00:00:00Z 0",
                # A builder in use: Docker refuses, and the fixture models it.
                "buildx_buildkit_plurx-gha-lab1-busy-010_state 2026-10-01T00:00:00Z 1",
                # Not a plurx builder: never this script's to take.
                "buildx_buildkit_someone-else0_state 2026-09-01T00:00:00Z 0",
            )
        )

    def builder_removals(self):
        log = Path(self.environment["FIXTURE_DOCKER_LOG"])
        if not log.exists():
            return []
        return [
            line.split()[-1]
            for line in log.read_text().splitlines()
            if line.startswith("volume rm buildx_buildkit_")
        ]

    def test_idle_buildkit_state_is_taken_oldest_first_only_until_the_reserve(self):
        self._idle_builder_host()

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        # The oldest idle plurx state alone closes a 3G gap: one removal, then
        # the reserve check stops the loop before the warmer one.
        self.assertEqual(self.builder_removals(), ["buildx_buildkit_plurx-gha-lab1-old-010_state"])
        self.assertIn("its builder starts cold", result.stdout)
        receipt = self.last_run()
        self.assertEqual(receipt["builder_states"], 1)
        self.assertEqual(receipt["short_after"], 0)
        self.assertNotIn("cannot reach it by pruning", result.stderr)

    def test_a_builder_in_use_and_a_foreign_builder_are_never_removed(self):
        self._idle_builder_host()
        # Nothing frees space, so every candidate is tried.
        self.environment["FIXTURE_BUILDER_STATE_KB"] = "0"

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        removed = self.builder_removals()
        self.assertNotIn("buildx_buildkit_someone-else0_state", removed)
        self.assertNotIn("buildx_buildkit_plurx-gha-lab1-busy-010_state", removed)
        self.assertEqual(self.last_run()["builder_states"], 2)
        self.assertEqual(self.last_run()["short_after"], 1)

    def test_buildkit_state_is_left_warm_when_the_host_meets_its_reserve(self):
        self._idle_builder_host()
        self.environment["FIXTURE_AVAIL_AFTER_FULL_PRUNE_KB"] = str(26 * 1024 * 1024)

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.builder_removals(), [])
        self.assertEqual(self.last_run()["builder_states"], 0)

    def test_dry_run_never_takes_buildkit_state(self):
        self._idle_builder_host()

        result = self.run_janitor("--dry-run")

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.builder_removals(), [])

    def test_a_job_that_starts_during_the_prune_stops_the_wholesale_pass(self):
        self._short_docker_host(avail_after_full_gb=33)
        self.environment["FIXTURE_JOB_AFTER_PRUNE"] = "FORGEJO-ACTIONS-TASK-37600_WORKFLOW-x_JOB-Rust-units"

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        commands = Path(self.environment["FIXTURE_DOCKER_LOG"]).read_text().splitlines()
        self.assertNotIn("builder prune -af", commands)
        self.assertNotIn("image prune -f", commands)
        self.assertIn("until the next pass", result.stdout)
        # Deferred is not exhausted: a pass cut short by a job is not a host
        # pruning cannot fix, so it must not read as one.
        self.assertEqual(self.last_run()["short_after"], 0)
        self.assertNotIn("cannot reach it by pruning", result.stderr)

    def test_dry_run_never_escalates_the_docker_pass(self):
        self._short_docker_host(avail_after_full_gb=33)

        result = self.run_janitor("--dry-run")

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("would prune Docker", result.stdout)
        self.assertFalse(Path(self.environment["FIXTURE_DOCKER_LOG"]).exists())

    def test_a_shared_volume_a_reset_left_short_and_docker_rescued_is_not_short(self):
        """Short is measured at the end, once per filesystem: the runner reset
        ran first and left the volume short, then the Docker pass freed it."""
        self._short_docker_host(avail_after_full_gb=33)
        self.procs.write_text("4242\n", encoding="utf-8")       # idle: the reset happens
        self.environment["FIXTURE_USED_KB"] = str(2 * 1024 * 1024)

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        receipt = self.last_run()
        self.assertEqual(receipt["reset"], 1)
        self.assertEqual(receipt["short_after"], 0)
        self.assertNotIn("cannot reach it by pruning", result.stderr)

    def test_a_shared_volume_short_after_both_passes_counts_once(self):
        self._short_docker_host(avail_after_full_gb=24)
        self.procs.write_text("4242\n", encoding="utf-8")
        self.environment["FIXTURE_USED_KB"] = str(2 * 1024 * 1024)

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.last_run()["reset"], 1)
        self.assertEqual(self.last_run()["short_after"], 1)
        self.assertEqual(result.stderr.count("cannot reach it by pruning"), 1)

    def test_a_runner_that_will_not_stop_is_never_left_stopped(self):
        self.environment["FIXTURE_USED_KB"] = str(41 * 1024 * 1024)
        self.environment["FIXTURE_STOP_STATUS"] = "1"

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("did not stop", result.stdout)
        self.assertEqual(self.systemctl_calls(), ["stop", UNIT, "start", UNIT])
        self.assertTrue((self.cache / "bolt.db").is_file())

    def test_dry_run_decides_out_loud_and_deletes_nothing(self):
        self.environment["FIXTURE_USED_KB"] = str(41 * 1024 * 1024)

        result = self.run_janitor("--dry-run")

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("would reset", result.stdout)
        self.assertEqual(self.systemctl_calls(), [])
        self.assertTrue((self.cache / "bolt.db").is_file())
        self.assertFalse((self.state / "last-run.json").exists())

    def test_the_blob_tree_alone_is_enough_to_recognize_a_cache_server(self):
        """`gha-lab4-general-01` had 13G of blobs and no `bolt.db` beside them.

        Requiring both markers made the janitor walk past the fullest runner in
        the fleet and report nothing, which is the failure mode this whole
        thing exists to end.
        """
        (self.cache / "bolt.db").unlink()
        self.environment["FIXTURE_USED_KB"] = str(41 * 1024 * 1024)

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.systemctl_calls(), ["stop", UNIT, "start", UNIT])
        self.assertFalse(self.cache.exists())

    def test_a_directory_that_is_neither_index_nor_blobs_is_not_a_cache(self):
        (self.cache / "bolt.db").unlink()
        (self.cache / "cache/0a/11").unlink()
        (self.cache / "cache/0a").rmdir()
        (self.cache / "cache").rmdir()
        self.environment["FIXTURE_USED_KB"] = str(41 * 1024 * 1024)

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.systemctl_calls(), [])
        self.assertEqual(self.last_run()["instances"], 0)

    def test_pressure_alone_resets_a_cache_that_is_under_budget(self):
        # 4 G cached is well inside the 20 G budget, but 9 G free on a 78 G
        # volume is below the 20 % reserve, and the reserve is what keeps the
        # next job from dying as a linker bus error.
        self.environment["FIXTURE_AVAIL_KB"] = str(9 * 1024 * 1024)

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.systemctl_calls(), ["stop", UNIT, "start", UNIT])
        self.assertFalse(self.cache.exists())

    def test_the_reserve_is_never_below_what_a_job_is_refused_for(self):
        """`gha-lab4-general-01`, 2026-09-08, the exact numbers.

        A 78 GB guest with 18 G free and a 4 G cache. The preflight refused two
        jobs in a row for wanting 25 G; 20 % of 78 GB is 15.6 G, so the janitor
        called the same runner healthy and reclaimed nothing, and every re-push
        landed on the same guest -- not because anything pinned it there
        (eight runners carry the `general` label), but because a runner that
        refuses in fifteen seconds is idle again immediately and takes the next
        job. Both
        rules were satisfied at once and the fleet was stuck between them.
        """
        self.environment["FIXTURE_AVAIL_KB"] = str(18 * 1024 * 1024)

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("within budget", result.stdout)
        self.assertEqual(self.systemctl_calls(), ["stop", UNIT, "start", UNIT])
        self.assertFalse(self.cache.exists())
        self.assertEqual(self.last_run()["reset"], 1)

    def test_the_janitor_reserve_and_the_preflight_default_are_one_number(self):
        """Two files, one figure, and nothing but this test holding them level.

        The janitor is installed standalone on each host -- it cannot read the
        workflow at run time -- so the shared constant has to be a contract
        rather than an import. If `disk-gb`'s default is ever raised without
        raising `REQUIRED_GB`, the band that refused `gha-lab4-general-01`
        reopens silently and every runner reports healthy while jobs are turned
        away.

        The number read here is the INPUT DEFAULT, not the shell fallback.
        `action.yml` sets `DISK_GB: ${{ inputs.disk-gb }}` unconditionally, so
        `"${DISK_GB:-25}"` in the step body can never fire -- an earlier
        version of this test read that dead literal and stayed green while the
        governing default moved.
        """
        janitor_gb = self.janitor_required_gb()
        self.assertEqual(janitor_gb, self.preflight_default_gb())

    def test_no_lane_asks_for_more_disk_than_the_janitor_reserves(self):
        """`disk-gb` is per lane, and the janitor has one number for the host.

        A lane that asks for more than the janitor reserves has its own band:
        the fleet refuses that lane while the janitor calls the runner healthy,
        which is the whole defect, narrowed to one workflow. Such a lane is
        allowed, because raising `REQUIRED_GB` to meet it would put the reserve
        over half the disk on a 78 GB guest -- but it has to be named here, so
        that adding another one is a decision rather than an accident.

        `vod_web` asks for 45 G because it carries Playwright browsers and an
        ffmpeg build on top of the workspace. Nothing reclaims the gap between
        25 G and 45 G on its behalf; that lane needs a runner with the room,
        which is placement rather than pruning. Nightly deep validation and
        mutation use the same 45 G bar for the audited SDK export and the
        shipping runtime CI images.

        The exception is counted, not just named. Keying on the value alone
        let a *second*, unrelated lane copy `disk-gb: "45"` and pass in
        silence -- and copying the heavy lane that already exists is the
        likeliest way another one appears.
        """
        known_larger = {
            "45": (
                "vod_web: Playwright browsers plus an ffmpeg build; "
                "nightly-deep, nightly-mutation: audited SDK export and shipping runtime CI images",
                3,
            ),
        }

        reserved = int(self.janitor_required_gb())
        asked = re.findall(
            # A trailing comment must not hide a value. Requiring end-of-line
            # straight after it meant `disk-gb: "70"  # heavy lane` was never
            # even collected, which is worse than allowing it: the number never
            # reached the comparison at all.
            r"^\s*disk-gb:\s*[\"']?(\d+)[\"']?\s*(?:#.*)?$",
            self.every_workflow_source(),
            re.M,
        )
        larger = [value for value in asked if int(value) > reserved]

        unexplained = sorted(set(value for value in larger if value not in known_larger))
        self.assertEqual(
            unexplained,
            [],
            "a lane asks for more free space than the janitor reserves, and is "
            "not named as a known exception: " + ", ".join(unexplained),
        )
        for value, (reason, expected) in known_larger.items():
            self.assertTrue(reason, "a known exception needs a reason, not a key")
            self.assertEqual(
                larger.count(value),
                expected,
                f"{larger.count(value)} lanes ask for {value}G; {expected} is "
                f"documented ({reason}). Name the new one or lower it.",
            )

    def janitor_required_gb(self):
        found = re.search(
            r"^REQUIRED_GB=\$\{PLURX_JANITOR_REQUIRED_GB:-(\d+)\}",
            SCRIPT.read_text(encoding="utf-8"),
            re.M,
        )
        self.assertIsNotNone(found, "the janitor must name its required GB")
        return found.group(1)

    def preflight_default_gb(self):
        action = (
            ROOT / ".github/actions/cargo-cache/action.yml"
        ).read_text(encoding="utf-8")
        block = re.search(
            r"^  disk-gb:\n(?:.*\n)*?^    default:\s*[\"']?(\d+)[\"']?\s*$",
            action,
            re.M,
        )
        self.assertIsNotNone(block, "the action must declare a disk-gb default")
        return block.group(1)

    def every_workflow_source(self):
        # `.yaml` as well as `.yml`: none exists under `.github/` today, and a
        # guard that silently stops covering a file the day someone spells the
        # extension differently is not a guard.
        return "\n".join(
            path.read_text(encoding="utf-8")
            for extension in ("*.yml", "*.yaml")
            for directory in (".forgejo", ".github")
            for path in sorted((ROOT / directory).rglob(extension))
        )

    def test_a_requirement_larger_than_the_disk_is_said_out_loud_not_chased(self):
        """The original bug was a fixed reserve that could never be satisfied.

        100 GiB on a 78 GB guest meant the pruner deleted everything it was
        allowed to and failed anyway. Raising the reserve to meet a job's
        demand must not reintroduce that, so a demand above half the filesystem
        is capped -- and reported, because a bound that silently cannot be met
        is exactly how this went wrong the first time.
        """
        self.environment["PLURX_JANITOR_REQUIRED_GB"] = "60"
        # 25 G free on a 78 GB guest. Capping the demand to half the disk would
        # make the reserve 39 G and reset this cache; ignoring it leaves the
        # 20 % rule, 15.6 G, and 25 G is comfortably inside that. The
        # difference between "capped" and "ignored" is exactly this assertion.
        self.environment["FIXTURE_AVAIL_KB"] = str(25 * 1024 * 1024)

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("no amount of pruning reaches that", result.stderr)
        self.assertIn("cannot run that lane", result.stderr)
        self.assertEqual(self.systemctl_calls(), [])
        self.assertTrue((self.cache / "bolt.db").is_file())

    def test_an_unreachable_demand_is_said_once_a_pass_across_every_runner(self):
        """The assertion that could not fail, made able to.

        A "have I said this already" flag set inside `floor_kb_for` never
        reaches the parent, because that function is only ever called as
        `$(floor_kb_for ...)` and a command substitution is a subshell. With
        one runner and a `docker` fake that exits 1 the floor is computed once
        a pass, so the message appeared once whether the flag worked or not and
        a `count == 1` assertion passed either way. Two runners is what makes
        it a test.
        """
        self.add_second_runner()
        self.environment["PLURX_JANITOR_REQUIRED_GB"] = "60"
        self.environment["FIXTURE_AVAIL_KB"] = str(25 * 1024 * 1024)

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.last_run()["instances"], 2)
        self.assertEqual(result.stderr.count("no amount of pruning"), 1)
        # Said once, counted every check. Both runners share one `df` answer
        # here, so 2 is two checks against one filesystem -- which is what the
        # field measures and what the doc now says it measures. It is a flag
        # ("something here is on the percentage rule"), not a census.
        self.assertEqual(self.last_run()["demand_dropped"], 2)

    def test_the_reported_reserve_is_the_one_the_script_actually_kept(self):
        """Two copies of the reserve rule is one too many.

        The message used to recompute the floor and skip the 10 GiB minimum
        `floor_kb_for` applies, so on a 40 GiB volume it announced 8 G while
        the script kept 10 G -- on exactly the small hosts the message exists
        for, and with nothing to catch a future change made in one place and
        not the other.
        """
        self.environment["FIXTURE_FS_KB"] = str(40 * 1024 * 1024)
        self.environment["FIXTURE_AVAIL_KB"] = str(19 * 1024 * 1024)

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        # 20 % of 40 GiB is 8 G, floored at the 10 GiB minimum: 19 G free is
        # inside it, so nothing is taken and the message must say 10, not 8.
        self.assertIn("keeps its 10G reserve", result.stderr)
        self.assertEqual(self.systemctl_calls(), [])
        self.assertEqual(self.last_run()["demand_dropped"], 1)

    def test_a_runner_that_was_not_reset_is_never_reported_as_still_short(self):
        """`reset: 0, short_after: 1` is a state the script must not write.

        `reset_cache` returns 0 whether it deleted anything or declined, so
        checking free space unconditionally after it reported "still short
        after resetting what it may" about a cache nothing had touched. A
        runner merely busy at the top of every hour -- the normal state of a
        working CI host -- would have carried that forever, and the doc tells
        an operator to read it as a host needing more disk. That is the
        opposite conclusion.
        """
        self.environment["FIXTURE_AVAIL_KB"] = str(18 * 1024 * 1024)
        self.environment["FIXTURE_USED_KB"] = str(3 * 1024 * 1024)
        self.procs.write_text("4242\n5150\n", encoding="utf-8")

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("running a job", result.stdout)
        self.assertEqual(self.last_run()["over_budget"], 1)
        self.assertEqual(self.last_run()["reset"], 0)
        self.assertEqual(self.last_run()["short_after"], 0)
        self.assertNotIn("cannot reach it by pruning", result.stderr)

    def test_a_demand_of_exactly_half_the_disk_is_kept_not_dropped(self):
        """`-gt`, not `-ge`, now that the branch drops instead of capping.

        25 G on a 50 GiB volume is entirely attainable -- the host need only
        hold under 25 G -- so dropping the demand at exactly half would
        silently return that host to the 20 % rule this change exists to
        replace, while printing "cannot run that lane", which would be false.
        """
        self.environment["FIXTURE_FS_KB"] = str(50 * 1024 * 1024)
        self.environment["FIXTURE_AVAIL_KB"] = str(20 * 1024 * 1024)

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("no amount of pruning", result.stderr)
        # 20 G free against a 25 G reserve: short, so it acts.
        self.assertEqual(self.systemctl_calls(), ["stop", UNIT, "start", UNIT])
        self.assertEqual(self.last_run()["required_gb"], 25)
        self.assertEqual(self.last_run()["demand_dropped"], 0)

    def test_a_reset_that_cannot_reach_the_floor_says_so_every_time(self):
        """The invisible hourly loop, made visible.

        The janitor can free the cache and Docker. The OS, the toolchains and
        the 30 G Cargo cache are not its to take, so a host whose freeable
        bytes are smaller than the gap gets stopped, wiped cold and left short
        -- every hour, with `done:` reporting a successful reset each time. The
        heuristic cannot predict that; the receipt can report it.
        """
        # 18 G free against a 25 G reserve, and a 3 G cache. The fixture's
        # `df` is static, so the reset cannot move it -- which is exactly the
        # host that can never reach the floor.
        self.environment["FIXTURE_AVAIL_KB"] = str(18 * 1024 * 1024)
        self.environment["FIXTURE_USED_KB"] = str(3 * 1024 * 1024)

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.last_run()["reset"], 1)
        self.assertIn("cannot reach it by pruning", result.stderr)
        self.assertEqual(self.last_run()["short_after"], 1)
        self.assertIn("1 still short", result.stdout)

    def test_a_small_host_does_not_get_the_most_aggressive_reserve(self):
        """The pathology a half-the-disk cap would have created.

        `min(REQUIRED_GB, half)` IS `half` for every filesystem under 50 GiB,
        so the smallest hosts in the fleet would have carried a 50 % reserve --
        the most aggressive this script has ever kept -- and pruned hourly,
        forever, chasing a figure the same message calls unreachable. A host
        that cannot free enough for a lane is a placement problem.
        """
        # A 40 GiB guest with 19 G free and a 4 G cache. Half is 20 G, so a cap
        # would reset here; the 20 % rule is 8 G, floored at 10 G, so nothing
        # should happen.
        self.environment["FIXTURE_FS_KB"] = str(40 * 1024 * 1024)
        self.environment["FIXTURE_AVAIL_KB"] = str(19 * 1024 * 1024)

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("no amount of pruning reaches that", result.stderr)
        self.assertEqual(self.systemctl_calls(), [])
        self.assertTrue((self.cache / "bolt.db").is_file())

    def test_a_required_size_that_is_not_whole_gigabytes_is_refused(self):
        """An empty or negative value must not degrade the reserve in silence.

        `BUDGET_GB` has always been validated; `REQUIRED_GB` was not, and an
        unusable value there does not fail -- it drops the floor back to the
        20 % rule that let `gha-lab4-general-01` sit refused at 18 G while this
        reported healthy.
        """
        # An empty value is NOT in this list and must not be: `${VAR:-25}`
        # treats empty as unset, so it falls back to the default rather than
        # degrading anything. The dangerous shapes are the ones bash accepts as
        # arithmetic or as a word.
        for value in ("-5", "0", "25G", "abc"):
            with self.subTest(value=value):
                self.environment["PLURX_JANITOR_REQUIRED_GB"] = value
                result = self.run_janitor()
                self.assertEqual(result.returncode, 2, result.stdout)
                self.assertIn("whole gigabytes", result.stderr)

    def test_a_delete_that_fails_still_brings_the_runner_back(self):
        """The one invariant this script promises unconditionally.

        `set -e` aborts the shell on a failed `rm -rf`, and a RETURN trap does
        not run on shell exit -- so before this, an EBUSY on a leftover mount
        or an EACCES on another uid's file took the runner out of the fleet
        with nothing left to start it again. The hourly timer would not
        recover it either: nothing here ever starts a runner it did not itself
        stop.
        """
        self.environment["FIXTURE_USED_KB"] = str(41 * 1024 * 1024)
        undeletable = self.cache / "cache/0a"
        unprivileged = None
        if os.geteuid() == 0:
            # Root deletes through any mode (CI containers run the suite as
            # root), so the janitor runs as an unprivileged owner of the
            # fixture instead: the 0500 directory below is then as
            # undeletable as it is for a runner's own user.
            fixture = Path(self._directory.name)
            for path in [fixture, *fixture.rglob("*")]:
                os.lchown(path, NOBODY, NOBODY)

            def unprivileged():
                os.setgroups([])
                os.setgid(NOBODY)
                os.setuid(NOBODY)
        undeletable.chmod(0o500)
        self.addCleanup(undeletable.chmod, 0o700)

        result = self.run_janitor(preexec_fn=unprivileged)

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("could not fully delete", result.stdout)
        self.assertEqual(self.systemctl_calls(), ["stop", UNIT, "start", UNIT])
        # And the pass still finishes: the receipt and the summary are how a
        # host nobody is watching stays attributable.
        self.assertIn("done:", result.stdout)
        self.assertTrue((self.state / "last-run.json").is_file())

    def test_a_demand_dropped_on_the_docker_filesystem_is_not_silent(self):
        """The same defect this branch is named for, on the widest deleter.

        Docker usually sits on its own filesystem. A 45 GiB Docker volume
        drops a 25 G demand -- 25 is more than half of 45 -- and falls back to
        the 10 GiB minimum, so 12 G free reports "within reserve" and
        `docker image prune -af` never runs, while the reserve configured for
        this host says it should have. None of that reached stderr or the
        receipt, on the one path in this script that deletes images.
        """
        docker_root = Path(self._directory.name) / "var/lib/docker"
        docker_root.mkdir(parents=True)
        self.environment["FIXTURE_DOCKER_ROOT"] = str(docker_root)
        # The runner volume is large and healthy; only Docker's is short.
        self.environment["FIXTURE_FS_KB"] = str(200 * 1024 * 1024)
        self.environment["FIXTURE_AVAIL_KB"] = str(120 * 1024 * 1024)
        self.environment["FIXTURE_DOCKER_FS_KB"] = str(45 * 1024 * 1024)
        self.environment["FIXTURE_DOCKER_AVAIL_KB"] = str(12 * 1024 * 1024)

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("no amount of pruning reaches that", result.stderr)
        self.assertIn(str(docker_root), result.stderr)
        self.assertEqual(self.last_run()["demand_dropped"], 1)
        # And it is still the runner cache's turn first: the runner volume is
        # healthy, so nothing there is touched.
        self.assertEqual(self.systemctl_calls(), [])
        # Reporting the dropped demand must not change the decision. 12 G free
        # clears the 10 G reserve the drop leaves behind, so nothing is pruned
        # — saying so out loud is the entire change on this path.
        self.assertFalse(self.last_run()["docker_pruned"])
        self.assertIn("Docker within reserve", result.stdout)
        docker_log = Path(self.environment["FIXTURE_DOCKER_LOG"])
        self.assertFalse(docker_log.exists(), docker_log.read_text() if docker_log.exists() else "")

    def test_a_cache_dir_the_config_points_somewhere_else_is_refused(self):
        """The delete is a whole directory, so the path check is the safety."""
        elsewhere = Path(self._directory.name) / "var/lib/plurxd"
        elsewhere.mkdir(parents=True)
        (elsewhere / "bolt.db").write_bytes(b"not a runner cache")
        (elsewhere / "media.db").write_bytes(b"precious")
        self.config.write_text(
            f"cache:\n  enabled: true\n  dir: {elsewhere}\n", encoding="utf-8"
        )
        self.environment["FIXTURE_USED_KB"] = str(41 * 1024 * 1024)

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.systemctl_calls(), [])
        self.assertTrue((elsewhere / "media.db").is_file())
        self.assertEqual(self.last_run()["instances"], 0)

    def test_the_installed_timer_and_unit_agree_with_the_script(self):
        service = (
            ROOT / "deploy/runner-janitor/plurx-ci-janitor.service"
        ).read_text(encoding="utf-8")
        timer = (ROOT / "deploy/runner-janitor/plurx-ci-janitor.timer").read_text(
            encoding="utf-8"
        )
        installer = (ROOT / "deploy/runner-janitor/install").read_text(
            encoding="utf-8"
        )

        self.assertIn("ExecStart=/usr/local/bin/plurx-ci-janitor", service)
        self.assertIn("OnCalendar=hourly", timer)
        self.assertIn("Persistent=true", timer)
        self.assertIn("systemctl enable --now plurx-ci-janitor.timer", installer)
        # Without this drop-in systemd kills a running job 90 seconds into a
        # graceful stop, and the janitor becomes the thing that breaks CI.
        # `mixed` signals the runner alone, and 181min outlasts the 3h job limit.
        self.assertIn("\\nKillMode=mixed\\nTimeoutStopSec=181min\\n", installer)
        self.assertIn("--dry-run", installer)

        # A host with no checkout still installs in one command, because a
        # fleet fix that takes four gets applied to two hosts.
        bootstrap = (ROOT / "deploy/runner-janitor/bootstrap").read_text(
            encoding="utf-8"
        )
        for name in (
            "plurx-ci-janitor",
            "plurx-ci-janitor.service",
            "plurx-ci-janitor.timer",
            "install",
        ):
            self.assertIn(name, bootstrap)
        self.assertIn("raw/branch/$REF/deploy/runner-janitor", bootstrap)
        self.assertIn('exec "$work/install"', bootstrap)

    def fake_forge(self, fixture):
        """A forge that answers 404 unless an `Authorization: token` header is

        present, plus the environment the bootstrap needs to reach it. Shared
        by the two bootstrap tests so neither can drift from the other's idea
        of what the forge does.

        Returns (forge dir, environment, installed-marker path, curl log).
        """
        fixture.mkdir(parents=True, exist_ok=True)
        forge = fixture / "forge/noirr/plurx/raw/branch/main/deploy/runner-janitor"
        forge.mkdir(parents=True)
        for name in (
            "plurx-ci-janitor",
            "plurx-ci-janitor.service",
            "plurx-ci-janitor.timer",
        ):
            (forge / name).write_text(f"# {name}\n", encoding="utf-8")
        # The installer the bootstrap execs, replaced by something that only
        # records that it ran with the four files beside it.
        (forge / "install").write_text(
            '#!/bin/sh\nls "$(dirname -- "$0")" | sort > "$FIXTURE_INSTALLED"\n',
            encoding="utf-8",
        )

        bin_dir = fixture / "bin"
        bin_dir.mkdir()
        # A forge that answers 404 unless the token header is present, which is
        # the only property of the real one this test depends on.
        (bin_dir / "curl").write_text(
            "#!/bin/sh\n"
            "auth=no; url=; out=; fail=no\n"
            "while [ $# -gt 0 ]; do\n"
            '  case "$1" in\n'
            # Both spellings of every flag. An earlier version matched only
            # `-H`/`-o`, so renaming them to `--header`/`--output` -- a change
            # real curl cannot tell apart -- failed this test against a
            # perfectly correct bootstrap. A guard that fails on correct code
            # teaches people to edit the guard.
            '    -H|--header) case "$2" in "Authorization: token "?*) auth=yes ;; esac; shift 2 ;;\n'
            '    -o|--output) out=$2; shift 2 ;;\n'
            '    --fail|-*f*) fail=yes; shift ;;\n'
            '    -*) shift ;;\n'
            '    *) url=$1; shift ;;\n'
            "  esac\n"
            "done\n"
            # An unauthenticated request is a 404 like any other, so it
            # obeys `--fail` like any other. Modelling it as an unconditional
            # exit 22 hid the combined regression -- header dropped AND
            # `--fail` dropped -- which is the case where `install` is
            # chmod +x'd and exec'd as root over the forge's error body.
            'if [ "$auth" != yes ]; then\n'
            '  if [ "$fail" = yes ]; then\n'
            '    echo "curl: (22) The requested URL returned error: 404" >&2\n'
            "    exit 22\n"
            "  fi\n"
            '  printf \'Not found.\\n\' > "$out"\n'
            "  exit 0\n"
            "fi\n"
            # A missing file models the other half of the real failure: without
            # `--fail`, curl writes the 404 body to the destination and exits
            # 0, so `install` would be chmod +x'd and exec'd as root over
            # whatever the forge said. This one answers `Not found.`, so the
            # exec fails — but the install silently did nothing either way.
            'printf \'%s\\n\' "$url" >> "$FIXTURE_CURL_LOG"\n'
            'src=${url#file://}\n'
            'if [ ! -f "$src" ]; then\n'
            '  if [ "$fail" = yes ]; then\n'
            '    echo "curl: (22) The requested URL returned error: 404" >&2\n'
            "    exit 22\n"
            "  fi\n"
            '  printf \'404 page not found\\n\' > "$out"\n'
            "  exit 0\n"
            "fi\n"
            'cp "$src" "$out"\n',
            encoding="utf-8",
        )
        (bin_dir / "curl").chmod(0o755)
        # `id -u` must answer 0 without this test running as root.
        (bin_dir / "id").write_text("#!/bin/sh\necho 0\n", encoding="utf-8")
        (bin_dir / "id").chmod(0o755)

        installed = fixture / "installed.txt"
        environment = os.environ.copy()
        environment.update(
            {
                "PATH": f"{bin_dir}{os.pathsep}{environment['PATH']}",
                "PLURX_FORGE": f"file://{fixture / 'forge'}",
                "FIXTURE_INSTALLED": str(installed),
                "FIXTURE_CURL_LOG": str(fixture / "curl.log"),
                # The bootstrap's own `mktemp -d` lands here rather than in
                # whatever the ambient TMPDIR is, so the test is hermetic and
                # does not fail on a host whose /tmp is full.
                "TMPDIR": str(fixture),
            }
        )
        bootstrap_path = str(ROOT / "deploy/runner-janitor/bootstrap")

        return forge, environment, installed, Path(environment["FIXTURE_CURL_LOG"])

    def test_the_documented_bootstrap_command_works(self):
        """The command in the doc is the one an operator copies, so run THAT.

        The previous version of this file published
        `sudo PLURX_TOKEN=… bash -c "$(curl …)"`. It is not a syntax error and
        `bash -n` passes it, but `$( )` is expanded by the CALLING shell, where
        `PLURX_TOKEN` is not set — a `sudo VAR=x` assignment applies only to
        the command sudo runs. The header goes out empty, the forge answers
        404, `--fail` makes curl exit 22, the substitution yields nothing, and
        `bash -c ""` exits 0. A silent no-op reporting success, holding a valid
        token, which is worse than the failure it replaced. It was written,
        reviewed and published, in the file whose entire subject is a published
        command that could not work.

        Reading the block out of the document rather than restating it is the
        point: a copy here would drift from the thing operators paste, which is
        the same defect one level up.
        """
        document = (ROOT / "docs/ci/RUNNER-DISK.md").read_text(encoding="utf-8")
        blocks = re.findall(r"```bash\n(.*?)```", document, re.S)
        command = next(
            (block for block in blocks if "PLURX_TOKEN" in block), None
        )
        self.assertIsNotNone(command, "RUNNER-DISK.md must document the bootstrap")

        fixture = Path(self._directory.name) / "documented"
        forge, environment, installed, curl_log = self.fake_forge(fixture)
        # `sudo` is what carries the assignment into the child shell, and this
        # test is not root: `env` has the same semantics for the one property
        # under test, so the placeholder becomes a real assignment on it.
        # Both substitutions are asserted, because a byte-exact `str.replace`
        # that silently no-ops is how a unit test becomes something else. If
        # the placeholder changed, this would run REAL `sudo` — on a
        # passwordless runner, installing the janitor on the CI host from a
        # test. If the URL changed, it would fetch the REAL forge over the
        # network with a fixture token. Neither is a thing to discover later.
        command, substituted = re.subn(
            "sudo PLURX_TOKEN=<forgejo token>", "env PLURX_TOKEN=fixture-token", command
        )
        self.assertEqual(substituted, 1, "the documented command no longer uses sudo")
        command, substituted = re.subn(
            re.escape(
                "http://forge.lan:3000/noirr/plurx/raw/branch/main"
                "/deploy/runner-janitor/bootstrap"
            ),
            f"file://{forge}/bootstrap",
            command,
        )
        self.assertEqual(substituted, 1, "the documented forge URL changed")
        (forge / "bootstrap").write_bytes(
            (ROOT / "deploy/runner-janitor/bootstrap").read_bytes()
        )

        result = subprocess.run(
            ["bash", "-c", command], env=environment, capture_output=True, text=True
        )

        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertTrue(
            installed.exists(),
            "the documented command exited without running the installer: "
            + result.stdout
            + result.stderr,
        )
        # The fake `curl` is the whole guarantee here too, and this test needs
        # it more than its sibling does. Real curl ignores `-H` on a `file://`
        # URL, so with the shim missed, even the broken `$( )` form passes:
        # curl succeeds anonymously, prints the bootstrap, `$( )` captures it,
        # and the child shell runs it with the token already in its
        # environment. Five fetches: this command's own, then the four the
        # bootstrap makes.
        self.assertTrue(curl_log.exists(), "the fake curl never ran")
        self.assertEqual(len(curl_log.read_text(encoding="utf-8").split()), 5)

    def test_the_bootstrap_can_actually_fetch(self):
        """A string in a file is not a fetch, and that distinction cost a day.

        `noirr/plurx` is private: every raw URL answers 404 to an anonymous
        request and 200 with an `Authorization: token` header. The bootstrap
        used a bare `curl`, so the one-command install documented at the top of
        that file could never have worked on any host. It was published, handed
        to an operator, and failed on first use with `curl: (22) ... 404` and
        `bash: /dev/fd/63: Bad file descriptor`, which names neither the private
        repository nor the missing credential.

        The check that was supposed to catch this asserted the URL *string*
        appeared in the file — which it did, correctly, the whole time. This one
        runs the bootstrap against a fake forge that refuses unauthenticated
        requests, so it fails if the header is ever dropped again.
        """
        forge, environment, installed, curl_log = self.fake_forge(
            Path(self._directory.name) / "bootstrap"
        )
        bootstrap_path = str(ROOT / "deploy/runner-janitor/bootstrap")

        # No token: refused before anything is fetched, and it says why.
        without = subprocess.run(
            ["bash", bootstrap_path], env=environment, capture_output=True, text=True
        )
        self.assertEqual(without.returncode, 2, without.stdout)
        self.assertIn("PLURX_TOKEN is required", without.stderr)
        self.assertIn("private", without.stderr)
        self.assertFalse(installed.exists())

        # With one: all four files land and the installer runs beside them.
        environment["PLURX_TOKEN"] = "fixture-token"
        with_token = subprocess.run(
            ["bash", bootstrap_path], env=environment, capture_output=True, text=True
        )
        self.assertEqual(with_token.returncode, 0, with_token.stderr)
        # The fake `curl` is the entire guarantee of this test, so prove it is
        # the curl that ran. `PLURX_FORGE` is a `file://` URL and REAL curl
        # ignores `-H` for that scheme — so if the PATH shim ever misses, this
        # test passes with the header dropped, which is the vacuous-guard
        # failure it exists to prevent.
        self.assertTrue(curl_log.exists(), "the fake curl never ran")
        self.assertEqual(len(curl_log.read_text(encoding="utf-8").split()), 4)
        self.assertEqual(
            installed.read_text(encoding="utf-8").split(),
            [
                "install",
                "plurx-ci-janitor",
                "plurx-ci-janitor.service",
                "plurx-ci-janitor.timer",
            ],
        )

        # And the other half of the same failure: a file that is not there.
        # Without `--fail`, curl writes the 404 body to the destination and
        # exits 0, so the bootstrap would hand `install` the forge's error
        # body and exec it as root. It must abort instead.
        installed.unlink()
        (forge / "plurx-ci-janitor.timer").unlink()
        missing = subprocess.run(
            ["bash", bootstrap_path], env=environment, capture_output=True, text=True
        )
        self.assertEqual(missing.returncode, 1, missing.stdout)
        self.assertIn("could not fetch plurx-ci-janitor.timer", missing.stderr)
        self.assertFalse(installed.exists())


class MacosJanitorContractCase(unittest.TestCase):
    """The Apple runner has no systemd, and launchd will not wait for a job.

    `systemctl stop` drains -- the Linux installer raises TimeoutStopSec to
    181 minutes so it can -- and `launchctl bootout` does not: SIGTERM, then
    SIGKILL about twenty seconds later, which on this runner would be a killed
    Xcode build. So on macOS the idle check is the entire safety mechanism, and
    these tests are mostly about it.
    """

    SCRIPT = ROOT / "deploy/runner-janitor/macos/plurx-ci-janitor"
    LABEL = "org.forgejo.actions.runner.plurx.gha-maca-apple-01"

    def setUp(self):
        subprocess.run(["bash", "-n", str(self.SCRIPT)], check=True)
        self._directory = tempfile.TemporaryDirectory()
        self.addCleanup(self._directory.cleanup)
        fixture = Path(self._directory.name)

        self.runner_root = fixture / "Users/githubrunner/forgejo-runner"
        # A `_work` at all is what reaches `daemon_is_idle`'s quiet window --
        # the macOS janitor's stricter half, which nothing here executed until
        # this directory existed.
        self.work = self.runner_root / "_work/plurx"
        self.work.mkdir(parents=True)
        (self.work / "checkout").write_bytes(b"an Xcode build's tree")
        self.cache = self.runner_root / "cache"
        (self.cache / "cache/0a").mkdir(parents=True)
        (self.cache / "bolt.db").write_bytes(b"index")
        self.config = self.runner_root / "config.yml"
        self.config.write_text(
            f"runner:\n  capacity: 1\n  timeout: 1s\n  shutdown_timeout: 2s\ncache:\n  enabled: true\n  dir: {self.cache}\n",
            encoding="utf-8",
        )

        self.daemons = fixture / "LaunchDaemons"
        self.daemons.mkdir()
        self.plist = self.daemons / f"{self.LABEL}.plist"
        self.plist.write_text("<plist/>", encoding="utf-8")

        self.bin = fixture / "bin"
        self.bin.mkdir()
        self.log = fixture / "launchctl.log"
        tools = {
            # A plist file holding JSON speaks for itself; the others are the
            # fixture's one runner.
            "plutil": (
                "#!/bin/sh\nfor file do :; done\n"
                'case "$(head -c 1 "$file" 2>/dev/null)" in \'{\') cat "$file"; exit 0 ;; esac\n'
                "printf '%s\\n' \"$FIXTURE_PLIST_JSON\"\n"
            ),
            "launchctl": (
                "#!/bin/sh\n"
                'if [ "$1" = print-disabled ]; then echo "${FIXTURE_DISABLED:-}"; exit 0; fi\n'
                'if [ "$1" = print ]; then printf \'\\tpid = %s\\n\' '
                '"$FIXTURE_PID"; [ ! -f "$FIXTURE_UNLOADED" ]; exit $?; fi\n'
                'printf \'%s %s\\n\' "$1" "$2" >> "$FIXTURE_LOG"\n'
                'if [ "$1" = bootout ]; then touch "$FIXTURE_UNLOADED"; fi\n'
                'if [ "$1" = bootstrap ]; then\n'
                '  [ "${FIXTURE_BOOTSTRAP_FAIL:-0}" = 0 ] || exit 5\n'
                '  if [ -f "$FIXTURE_RETRY_ONCE" ]; then rm "$FIXTURE_RETRY_ONCE"; exit 5; fi\n'
                '  rm -f "$FIXTURE_UNLOADED"\n'
                'fi\n'
            ),
            "pgrep": "#!/bin/sh\nexit $FIXTURE_PGREP_STATUS\n",
            "ps": "#!/bin/sh\nprintf '%s\\n' \"$FIXTURE_PS\"\n",
            "lsof": "#!/bin/sh\nprintf '%s\\n' \"${FIXTURE_LSOF:-}\"\n",
            "df": (
                "#!/bin/sh\n"
                "printf '%s\\n' "
                "'Filesystem 1024-blocks Used Available Capacity Mounted'\n"
                "printf 'fixture %s 0 %s 50%% /fixture\\n' "
                '"$FIXTURE_FS_KB" "$FIXTURE_AVAIL_KB"\n'
            ),
            "du": (
                "#!/bin/sh\nshift $(($# - 1))\n"
                'printf \'%s\\t%s\\n\' "$FIXTURE_USED_KB" "$1"\n'
            ),
            # BSD `stat -f '%m'` prints an epoch second, which is correct for
            # the platform that script runs on. GNU `stat` spells that `-c` and
            # reads `-f` as --file-system, so on a Linux runner the real binary
            # answers a "File: ..." block that bash then evaluates
            # arithmetically. Faked so the quiet window can be tested at all.
            # A work root named by FIXTURE_BUSY_WORK, or every root once
            # FIXTURE_BUSY_MARK exists, was touched just now: a job is running.
            "stat": (
                "#!/bin/sh\nfor path do :; done\n"
                # A folder's birth time, as the fixture recorded it.
                'if [ "$2" = "%B" ]; then cat "$path/.born" 2>/dev/null || echo 0; exit 0; fi\n'
                'if [ -n "${FIXTURE_BUSY_MARK:-}" ] && [ -f "$FIXTURE_BUSY_MARK" ]; then date +%s; exit 0; fi\n'
                'case "$path" in *"${FIXTURE_BUSY_WORK:-/nonexistent/}"*) date +%s; exit 0 ;; esac\n'
                "printf '%s\\n' \"$FIXTURE_WORK_MTIME\"\n"
            ),
        }
        for name, body in tools.items():
            path = self.bin / name
            path.write_text(body, encoding="utf-8")
            path.chmod(0o755)

        self.state = fixture / "state"
        self.environment = os.environ.copy()
        self.environment.update(
            {
                "PATH": f"{self.bin}{os.pathsep}{self.environment['PATH']}",
                "PLURX_JANITOR_STATE_DIR": str(self.state),
                "PLURX_JANITOR_DAEMON_DIR": str(self.daemons),
                # plutil escapes every forward slash, and the real plist
                # on gha-maca-apple-01 does exactly that. A fixture that did not
                # would pass a script that reads a path naming nothing.
                "FIXTURE_PLIST_JSON": self.plist_json(),
                "FIXTURE_LOG": str(self.log),
                "FIXTURE_UNLOADED": str(fixture / "unloaded"),
                "FIXTURE_RETRY_ONCE": str(fixture / "retry-once"),
                "PLURX_JANITOR_RETRY_SECONDS": "0",
                "FIXTURE_PID": "4242",
                "FIXTURE_PGREP_STATUS": "1",
                # The daemon alone. Real `ps` would show this host's processes.
                "FIXTURE_PS": "4242 1 /usr/local/bin/forgejo-runner-13.1.0 daemon -c x",
                "FIXTURE_FS_KB": str(460 * 1024 * 1024),
                "FIXTURE_AVAIL_KB": str(119 * 1024 * 1024),
                "FIXTURE_USED_KB": str(4 * 1024 * 1024),
                # Long past the 120-second quiet window: idle by default, so
                # each test says for itself when it wants a busy runner.
                "FIXTURE_WORK_MTIME": "1",
            }
        )

    def plist_json(self):
        escaped = str(self.config).replace("/", "\\/")
        program = "\\/usr\\/local\\/bin\\/forgejo-runner-13.1.0"
        return (
            f'{{"Label":"{self.LABEL}","ProgramArguments":'
            f'["{program}","daemon","-c","{escaped}"]}}'
        )

    def run_janitor(self, *arguments):
        return subprocess.run(
            [str(self.SCRIPT), *arguments],
            env=self.environment,
            capture_output=True,
            text=True,
        )

    def launchctl_calls(self):
        if not self.log.exists():
            return []
        return self.log.read_text(encoding="utf-8").split()

    def last_run(self):
        return json.loads((self.state / "last-run.json").read_text(encoding="utf-8"))

    def test_a_cache_inside_its_budget_is_left_alone(self):
        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("within budget", result.stdout)
        self.assertEqual(self.launchctl_calls(), [])
        self.assertTrue((self.cache / "bolt.db").is_file())
        self.assertEqual(self.last_run()["reset"], 0)

    def test_an_over_budget_cache_is_reset_and_the_daemon_comes_back(self):
        self.environment["FIXTURE_USED_KB"] = str(41 * 1024 * 1024)

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(
            self.launchctl_calls(),
            ["bootout", f"system/{self.LABEL}", "bootstrap", "system"],
        )
        self.assertFalse(self.cache.exists())
        self.assertEqual(self.last_run()["reclaimed_gb"], 41)

    def test_a_daemon_with_child_processes_keeps_its_cache(self):
        # The whole safety mechanism: launchd will not wait for the job, so a
        # daemon with children must never be unloaded.
        self.environment["FIXTURE_USED_KB"] = str(41 * 1024 * 1024)
        self.environment["FIXTURE_PGREP_STATUS"] = "0"

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("running a job", result.stdout)
        self.assertEqual(self.launchctl_calls(), [])
        self.assertTrue((self.cache / "bolt.db").is_file())
        self.assertEqual(self.last_run()["over_budget"], 1)
        self.assertEqual(self.last_run()["reset"], 0)

    def test_a_recently_touched_work_tree_keeps_the_cache(self):
        """The quiet window, which nothing in this suite reached before.

        `pgrep -P` sees a job only once the daemon has spawned a child. Between
        being handed a job and that first child appearing there is a gap, and
        on this platform a wrong answer in that gap is a SIGKILLed Xcode build
        rather than a drained one. So the daemon must ALSO have left `_work`
        alone for QUIET_SECONDS, and a fresh mtime is a refusal.
        """
        self.environment["FIXTURE_USED_KB"] = str(41 * 1024 * 1024)
        self.environment["FIXTURE_WORK_MTIME"] = str(int(time.time()))

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("running a job", result.stdout)
        self.assertEqual(self.launchctl_calls(), [])
        self.assertTrue((self.cache / "bolt.db").is_file())
        self.assertEqual(self.last_run()["over_budget"], 1)
        self.assertEqual(self.last_run()["reset"], 0)

    def test_the_macos_janitor_leaves_the_work_tree_alone(self):
        """Both triggers at once, and the checkouts survive both.

        `_work`'s mtime is this janitor's quiet signal, so a janitor that
        emptied it would be destroying the evidence its own next pass reasons
        from -- and `launchctl bootout` has no graceful drain to fall back on
        if that reasoning is ever wrong.
        """
        self.environment["FIXTURE_USED_KB"] = str(41 * 1024 * 1024)
        self.environment["FIXTURE_AVAIL_KB"] = str(9 * 1024 * 1024)

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertTrue((self.work / "checkout").is_file())

    def test_a_daemon_with_no_pid_keeps_its_cache(self):
        self.environment["FIXTURE_USED_KB"] = str(41 * 1024 * 1024)
        self.environment["FIXTURE_PID"] = ""

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.launchctl_calls(), [])
        self.assertTrue((self.cache / "bolt.db").is_file())

    def test_a_cache_dir_the_plist_points_elsewhere_is_refused(self):
        elsewhere = Path(self._directory.name) / "Users/githubrunner/Library"
        elsewhere.mkdir(parents=True)
        (elsewhere / "bolt.db").write_bytes(b"not a runner cache")
        self.config.write_text(
            f"cache:\n  enabled: true\n  dir: {elsewhere}\n", encoding="utf-8"
        )
        self.environment["FIXTURE_USED_KB"] = str(41 * 1024 * 1024)

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.launchctl_calls(), [])
        self.assertTrue((elsewhere / "bolt.db").is_file())
        self.assertEqual(self.last_run()["instances"], 0)

    def test_dry_run_decides_out_loud_and_deletes_nothing(self):
        self.environment["FIXTURE_USED_KB"] = str(41 * 1024 * 1024)

        result = self.run_janitor("--dry-run")

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("would reset", result.stdout)
        self.assertEqual(self.launchctl_calls(), [])
        self.assertTrue((self.cache / "bolt.db").is_file())

    def test_the_daemon_plist_and_installer_agree_with_the_script(self):
        plist = (
            ROOT / "deploy/runner-janitor/macos/tv.plurx.ci-janitor.plist"
        ).read_text(encoding="utf-8")
        installer = (ROOT / "deploy/runner-janitor/macos/install").read_text(
            encoding="utf-8"
        )

        self.assertIn("<string>/usr/local/bin/plurx-ci-janitor</string>", plist)
        self.assertIn("<integer>300</integer>", plist)
        self.assertIn("bootstrap system /Library/LaunchDaemons", installer)
        self.assertIn("--dry-run", installer)
        # The Linux installer must not be run here and vice versa: the Linux one
        # writes systemd drop-ins that do not exist on a Mac.
        self.assertIn('[ "$(uname -s)" = Darwin ]', installer)

    def test_failed_bootstrap_is_retried_and_verified(self):
        self.environment["FIXTURE_USED_KB"] = str(41 * 1024 * 1024)
        Path(self.environment["FIXTURE_RETRY_ONCE"]).touch()
        result = self.run_janitor()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.launchctl_calls().count("bootstrap"), 2)
        self.assertFalse(Path(self.environment["FIXTURE_UNLOADED"]).exists())
        self.assertEqual(self.last_run()["failures"], 0)

    def test_unloaded_daemon_is_recovered_even_without_a_cache(self):
        import shutil

        shutil.rmtree(self.cache)
        Path(self.environment["FIXTURE_UNLOADED"]).touch()
        result = self.run_janitor()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.last_run()["recovered"], 1)
        self.assertEqual(self.last_run()["instances"], 1)
        self.assertEqual(self.launchctl_calls(), ["bootstrap", "system"])

    def test_permanent_bootstrap_failure_is_not_reported_healthy(self):
        Path(self.environment["FIXTURE_UNLOADED"]).touch()
        self.environment["FIXTURE_BOOTSTRAP_FAIL"] = "1"
        result = self.run_janitor()
        self.assertEqual(result.returncode, 1, result.stderr)
        self.assertEqual(self.last_run()["failures"], 1)
        self.assertIn("ERROR", result.stderr)

    def test_small_cache_on_short_disk_does_not_churn_the_daemon(self):
        self.environment["FIXTURE_AVAIL_KB"] = str(20 * 1024 * 1024)
        self.environment["FIXTURE_USED_KB"] = "64"
        result = self.run_janitor()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.launchctl_calls(), [])
        self.assertIn("no useful reset", result.stdout)

    def test_shared_mac_volume_uses_job_reserve_instead_of_percentage(self):
        self.environment["FIXTURE_AVAIL_KB"] = str(64 * 1024 * 1024)
        result = self.run_janitor()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.launchctl_calls(), [])
        self.assertEqual(self.last_run()["reserve_gb"], 25)

    def test_intentionally_disabled_daemon_is_not_recovered(self):
        Path(self.environment["FIXTURE_UNLOADED"]).touch()
        self.environment["FIXTURE_DISABLED"] = f'"{self.LABEL}" => true'
        result = self.run_janitor()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.launchctl_calls(), [])
        self.assertEqual(self.last_run()["recovered"], 0)

    # The 2026-11-25 gha-maca-apple-01 shape: run 9462 failed on a full disk
    # before its "Delete the run's simulators" step, and its three devices and
    # two navigation-test devices stayed booted beside the operator's own.
    LEFT_BEHIND = {
        "plurx CI iPhone 9462-1": "E7D64A32-75AA-4B14-B16E-0F73ABFD7F86",
        "plurx CI iPad 9462-1": "7FD2A3D0-4497-4DA8-80BF-7D8CB58014EE",
        "plurx CI Apple TV 9462-1": "CF0534D7-F340-42BE-B4BC-77AD843AD701",
        "Plurx navigation isolated": "0C205B25-0D80-429D-8008-10940DA817B4",
    }
    KEPT = {
        "iPhone 17 Pro": "11111111-2222-3333-4444-555555555555",
        "plurx CI iPhone draft": "66666666-7777-8888-9999-000000000000",
        # A CI name, but created moments ago: no dead job is that young.
        "plurx CI iPad 9500-1": "AAAAAAAA-BBBB-CCCC-DDDD-EEEEEEEEEEEE",
    }

    def with_simulators(self):
        fixture = Path(self._directory.name)
        self.simctl_log = fixture / "simctl.log"
        devices = []
        for name, udid in {**self.LEFT_BEHIND, **self.KEPT}.items():
            device = fixture / "Devices" / udid
            (device / "data").mkdir(parents=True)
            if udid != self.KEPT["plurx CI iPad 9500-1"]:
                old = time.time() - 6 * 3600
                os.utime(device, (old, old))
            devices.append(
                {"name": name, "udid": udid, "state": "Booted", "dataPath": str(device / "data")}
            )
        tools = {
            # Root runs the janitor and acts as the runner's user: the fake
            # drops the sudo options and runs the command, and records who.
            "sudo": (
                "#!/bin/sh\n"
                'while [ "$#" -gt 0 ]; do case "$1" in\n'
                '  -u) printf \'as %s\\n\' "$2" >> "$FIXTURE_SIMCTL_LOG"; shift 2 ;;\n'
                "  -*) shift ;; *) break ;; esac; done\n"
                'exec "$@"\n'
            ),
            "xcrun": (
                "#!/bin/sh\n"
                'case "$2" in\n'
                '  list) printf \'%s\\n\' "$FIXTURE_SIMCTL_JSON" ;;\n'
                # A job that arrives mid-pass: the first shutdown starts it.
                '  shutdown) [ -z "${FIXTURE_JOB_ON_SHUTDOWN:-}" ] || : > "$FIXTURE_BUSY_MARK"\n'
                '    printf \'%s %s\\n\' "$2" "$3" >> "$FIXTURE_SIMCTL_LOG" ;;\n'
                '  *) printf \'%s %s\\n\' "$2" "$3" >> "$FIXTURE_SIMCTL_LOG" ;;\n'
                "esac\n"
            ),
        }
        for name, body in tools.items():
            path = self.bin / name
            path.write_text(body, encoding="utf-8")
            path.chmod(0o755)
        self.environment["FIXTURE_SIMCTL_LOG"] = str(self.simctl_log)
        self.environment["FIXTURE_BUSY_MARK"] = str(fixture / "busy")
        self.environment["FIXTURE_SIMCTL_JSON"] = json.dumps(
            {"devices": {"com.apple.CoreSimulator.SimRuntime.iOS-27-2": devices}}
        )
        self.environment["FIXTURE_PLIST_JSON"] = self.plist_json().replace(
            "{", '{"UserName":"githubrunner",', 1
        )

    def simctl_calls(self):
        if not self.simctl_log.exists():
            return []
        return self.simctl_log.read_text(encoding="utf-8").splitlines()

    def test_an_idle_runner_users_orphaned_ci_simulators_are_deleted(self):
        self.with_simulators()

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        calls = self.simctl_calls()
        deleted = sorted(line.split()[1] for line in calls if line.startswith("delete "))
        self.assertEqual(deleted, sorted(self.LEFT_BEHIND.values()))
        self.assertIn("as githubrunner", calls)
        self.assertNotIn("as root", calls)
        self.assertEqual(self.last_run()["orphan_simulators"], 4)

    def test_a_busy_runner_users_simulators_are_kept(self):
        self.with_simulators()
        self.environment["FIXTURE_PGREP_STATUS"] = "0"

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual([c for c in self.simctl_calls() if not c.startswith("as ")], [])
        self.assertIn("leaving its CI simulators for the next pass", result.stdout)
        self.assertEqual(self.last_run()["orphan_simulators"], 0)

    def test_a_busy_daemon_the_cache_pass_skips_still_holds_its_users_simulators(self):
        """A second daemon of the same user with no cache server of its own is
        skipped by every cache filter, and is the one running the job."""
        self.with_simulators()
        other = Path(self._directory.name) / "Users/githubrunner/forgejo-runner-mobile"
        (other / "_work").mkdir(parents=True)
        (self.daemons / "org.forgejo.actions.runner.plurx.gha-maca-mobile-01.plist").write_text(
            json.dumps(
                {
                    "Label": "org.forgejo.actions.runner.plurx.gha-maca-mobile-01",
                    "UserName": "githubrunner",
                    "WorkingDirectory": str(other),
                    "ProgramArguments": ["forgejo-runner", "daemon", "-c", str(other / "missing.yml")],
                },
                # `plutil -convert json` writes no spaces.
                separators=(",", ":"),
            ),
            encoding="utf-8",
        )
        self.environment["FIXTURE_BUSY_WORK"] = str(other)

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual([c for c in self.simctl_calls() if not c.startswith("as ")], [])
        self.assertIn("leaving its CI simulators for the next pass", result.stdout)

    def test_a_job_that_starts_mid_pass_stops_the_deletes(self):
        self.with_simulators()
        self.environment["FIXTURE_JOB_ON_SHUTDOWN"] = "1"

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        deleted = [c for c in self.simctl_calls() if c.startswith("delete ")]
        self.assertEqual(len(deleted), 1)
        self.assertIn("picked up a job", result.stdout)

    # A busy runner: the 2026-12-31 shape. Run 23578 was cancelled and left
    # three devices; run 23614 is running, with three of its own.
    OWN = {
        "plurx CI iPhone 23614-1": "B0000000-0000-0000-0000-000000000001",
        "plurx CI iPad 23614-1": "B0000000-0000-0000-0000-000000000002",
        # Created by the running job and not used yet.
        "plurx CI Apple TV 23614-1": "B0000000-0000-0000-0000-000000000003",
    }

    def add_sim(self, name, udid, minutes_ago):
        device = Path(self._directory.name) / "Devices" / udid
        (device / "data").mkdir(parents=True, exist_ok=True)
        then = time.time() - minutes_ago * 60
        os.utime(device, (then, then))
        listed = json.loads(self.environment["FIXTURE_SIMCTL_JSON"])
        next(iter(listed["devices"].values())).append(
            {"name": name, "udid": udid, "dataPath": str(device / "data")}
        )
        self.environment["FIXTURE_SIMCTL_JSON"] = json.dumps(listed)

    def add_job(self, name, minutes_ago, parent=None):
        job = (parent or self.runner_root / "_work") / name
        (job / "act").mkdir(parents=True)
        (job / "hostexecutor").mkdir()
        (job / ".born").write_text(str(int(time.time()) - minutes_ago * 60))
        return job

    def run_step(self, job, pid=5000, parent=4242):
        self.environment["FIXTURE_PGREP_STATUS"] = "0"
        self.environment["FIXTURE_PS"] += (
            f"\n{pid} {parent} /bin/bash -e {job}/act/workflow/3.sh"
        )

    def busy_host(self):
        self.with_simulators()
        self.environment["FIXTURE_SIMCTL_JSON"] = json.dumps({"devices": {"iOS": []}})
        dead = {
            "plurx CI iPhone 23578-1": "A0000000-0000-0000-0000-000000000001",
            "plurx CI iPad 23578-1": "A0000000-0000-0000-0000-000000000002",
            "plurx CI Apple TV 23578-1": "A0000000-0000-0000-0000-000000000003",
        }
        for name, udid in dead.items():
            self.add_sim(name, udid, 60)
        for name, udid in self.OWN.items():
            self.add_sim(name, udid, 20)
        return sorted(dead.values())

    def deleted(self):
        return sorted(c.split()[1] for c in self.simctl_calls() if c.startswith("delete "))

    def assert_nothing_deleted(self, result, reason):
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual([c for c in self.simctl_calls() if not c.startswith("as ")], [])
        self.assertIn("leaving its CI simulators for the next pass", result.stdout)
        self.assertIn(reason, result.stdout)

    def test_a_busy_runner_loses_only_simulators_older_than_its_job(self):
        dead = self.busy_host()
        self.run_step(self.add_job("1111111111111111", 30))

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.deleted(), dead, result.stdout)
        self.assertEqual(self.last_run()["orphan_simulators"], 3)

    def test_the_navigation_simulator_is_kept_while_its_job_can_be_using_it(self):
        dead = self.busy_host()
        self.add_sim("Plurx navigation isolated", "C0000000-0000-0000-0000-000000000001", 5)
        self.run_step(self.add_job("1111111111111111", 30))

        self.run_janitor()

        self.assertEqual(self.deleted(), dead)

    def test_a_job_folder_is_linked_by_a_working_directory_too(self):
        dead = self.busy_host()
        job = self.add_job("1111111111111111", 30)
        self.environment["FIXTURE_PGREP_STATUS"] = "0"
        self.environment["FIXTURE_PS"] += "\n5000 4242 xcodebuild test"
        self.environment["FIXTURE_LSOF"] = f"p5000\nn{job}/hostexecutor/clients/apple"

        self.run_janitor()

        self.assertEqual(self.deleted(), dead)

    def test_another_jobs_folder_holds_its_simulators_between_its_steps(self):
        """Capacity two: the older job has no process just now."""
        self.busy_host()
        self.add_job("2222222222222222", 90)
        self.run_step(self.add_job("1111111111111111", 30))

        result = self.run_janitor()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.deleted(), [])

    def test_a_dead_jobs_old_folder_holds_nothing_back(self):
        dead = self.busy_host()
        self.add_job("2222222222222222", 300)
        self.run_step(self.add_job("1111111111111111", 30))

        self.run_janitor()

        self.assertEqual(self.deleted(), dead)

    def test_an_old_folder_with_a_process_in_it_is_a_live_job(self):
        self.busy_host()
        self.run_step(self.add_job("2222222222222222", 300))
        self.run_step(self.add_job("1111111111111111", 30), pid=5001)

        self.run_janitor()

        self.assertEqual(self.deleted(), [])

    def test_a_job_folder_is_found_under_the_configured_workdir_parent(self):
        dead = self.busy_host()
        parent = Path(self._directory.name) / "elsewhere"
        self.config.write_text(
            self.config.read_text() + f"host:\n  workdir_parent: {parent}  # jobs\n"
        )
        self.run_step(self.add_job("1111111111111111", 30, parent))

        self.run_janitor()

        self.assertEqual(self.deleted(), dead)

    def test_an_unlinked_job_deletes_nothing(self):
        self.busy_host()
        self.add_job("1111111111111111", 30)
        self.environment["FIXTURE_PGREP_STATUS"] = "0"
        self.environment["FIXTURE_PS"] += "\n5000 4242 sleep 5"

        self.assert_nothing_deleted(self.run_janitor(), "no job folder is linked")

    def test_a_second_busy_runner_with_no_linked_folder_deletes_nothing(self):
        self.busy_host()
        self.run_step(self.add_job("1111111111111111", 30))
        other = Path(self._directory.name) / "Users/githubrunner/forgejo-runner-mobile"
        (other / "_work").mkdir(parents=True)
        (self.daemons / "org.forgejo.actions.runner.plurx.gha-maca-mobile-01.plist").write_text(
            json.dumps(
                {
                    "Label": "org.forgejo.actions.runner.plurx.gha-maca-mobile-01",
                    "UserName": "githubrunner",
                    "WorkingDirectory": str(other),
                },
                separators=(",", ":"),
            )
        )
        # Both daemons answer with pid 4242 here, so it is the folder under the
        # second one's own root that says which job it is running: none does.
        self.environment["FIXTURE_BUSY_WORK"] = str(other)
        self.environment["FIXTURE_PS"] = (
            "4242 1 /usr/local/bin/forgejo-runner-13.1.0 daemon"
        )

        self.assert_nothing_deleted(self.run_janitor(), "no job folder is linked")

    def test_a_runner_process_no_daemon_accounts_for_deletes_nothing(self):
        self.busy_host()
        self.run_step(self.add_job("1111111111111111", 30))
        self.environment["FIXTURE_PS"] += (
            "\n6000 1 /opt/homebrew/bin/forgejo-runner daemon -c other.yml"
        )

        self.assert_nothing_deleted(self.run_janitor(), "belongs to no known daemon")

    def test_an_unreadable_job_folder_age_deletes_nothing(self):
        self.busy_host()
        job = self.add_job("1111111111111111", 30)
        self.run_step(job)
        (job / ".born").unlink()

        self.assert_nothing_deleted(self.run_janitor(), "cannot be read")

    def test_dry_run_while_busy_names_only_the_dead_jobs_simulators(self):
        dead = self.busy_host()
        self.run_step(self.add_job("1111111111111111", 30))

        result = self.run_janitor("--dry-run")

        self.assertEqual(result.returncode, 0, result.stderr)
        named = sorted(
            line.split()[-1]
            for line in result.stdout.splitlines()
            if "would delete" in line
        )
        self.assertEqual(named, dead)
        self.assertEqual(self.deleted(), [])

    def test_dry_run_names_orphaned_simulators_and_deletes_none(self):
        self.with_simulators()

        result = self.run_janitor("--dry-run")

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("would delete githubrunner's orphaned CI simulator", result.stdout)
        self.assertEqual([c for c in self.simctl_calls() if not c.startswith("as ")], [])


if __name__ == "__main__":
    unittest.main()
