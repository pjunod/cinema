"""Run one native ordered prefix and retain only descriptor observations."""

from collections import Counter
from functools import lru_cache
import hashlib
import json
import os
from pathlib import Path
import re
import resource
import selectors
import shlex
import shutil
import signal
import stat
import subprocess
import sys
import tempfile
import time

# Cargo invokes the runner from the workspace member.
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from validation import rust_units
from validation import workspace_rust_execute as workspace


ROOT = workspace.ROOT
DAEMON = ROOT / "crates/plurxd/src/main.rs"
OUTPUT = ROOT / "target/official-daemon-ordered-fd"
WORKFLOW = ".github/workflows/official-daemon-ordered-fd-witness.yml"
MONITOR = "validation/official_daemon_ordered_fd.py"
MONITOR_TEST = "tests/validation/test_official_daemon_ordered_fd.py"
REFERENCE = "fdfd1e6994538bddc80a50ee9b3a7fc8efbef842"
PUBLISHED_DIAGNOSTIC = "222761fa2566f406365962904fcb3d8f6255ec53"
DISCOVERY = "bbdf8512e30674c19caa263b2f874dafc2e588c389754ed8455554a6ba379d25"
PREFIX = "fdd9e691aef9a9ad60e8cff217c7554052147446aba5f1ada034a7871fd6ee3e"
PREFIX_SIZE = 1896
POST_EXIT_DRAIN = 2
GROUP_TERM_GRACE = 5
GROUP_KILL_GRACE = 5
GROUP_POLL_INTERVAL = 0.05
CARGO = ["cargo", "test", *workspace.WORKSPACE, "--no-fail-fast", "--no-run"]
NARROW = [*CARGO, "--bin", "plurxd"]
RESULT = re.compile(rb"test ([a-zA-Z_0-9:]+)(?: - should panic)? \.\.\. (ok|FAILED|ignored)\b")
KERNEL_TYPES = {
    "eventpoll", "eventfd", "inotify", "pidfd", "signalfd", "timerfd", "io_uring",
}


def is_daemon_target(target):
    return (
        target["name"] == "plurxd"
        and target["kind"] == ["bin"]
        and Path(target["src_path"]) == DAEMON
    )


def daemon_graph_fingerprint(graph):
    units = graph["units"]
    roots = [
        i for i in graph["roots"]
        if units[i]["mode"] == "test" and is_daemon_target(units[i]["target"])
    ]
    workspace.require(len(roots) == 1, "Cargo did not plan exactly one official daemon test target")

    @lru_cache(maxsize=None)
    def fingerprint(index):
        unit = units[index]
        # The two invocations number the same dependency units differently.
        edges = [
            {**edge, "index": fingerprint(edge["index"])}
            for edge in unit["dependencies"]
        ]
        record = {**unit, "dependencies": edges}
        return hashlib.sha256(json.dumps(record, sort_keys=True).encode()).hexdigest()

    return fingerprint(roots[0])


def prove_build_plan():
    plans = []
    for command in (CARGO, [*CARGO, "--lib", "--bins", "--tests"], NARROW):
        # The unstable query only prints Cargo's plan and invokes no builds.
        # The compiled artifact below always uses the normal stable environment.
        output = subprocess.check_output(
            [*command, "-Z", "unstable-options", "--unit-graph"],
            cwd=ROOT, env={**os.environ, "RUSTC_BOOTSTRAP": "1"}, timeout=120,
        )
        plans.append(json.loads(output))
    inventory, official, narrow = plans
    workspace.require(len(narrow["roots"]) == 1, "Diagnostic Cargo plan builds extra targets")
    digest = daemon_graph_fingerprint(official)
    workspace.require(digest == daemon_graph_fingerprint(inventory) == daemon_graph_fingerprint(narrow),
                      "Narrow daemon build differs from official dependency, feature or profile plan")
    return digest



def digest_names(names):
    return hashlib.sha256(("\n".join(names) + "\n").encode()).hexdigest()


def native_binary(file):
    binary = Path(file).resolve(strict=True)
    target = Path(os.environ["CARGO_TARGET_DIR"]).resolve(strict=True)
    workspace.require(binary.is_relative_to(target), "Unexpected runner executable location")
    with binary.open("rb") as stream:
        elf = stream.read(20)
    workspace.require(elf[:6] == b"\x7fELF\x02\x01" and elf[18:20] == b"\x3e\x00",
                      "Expected native Linux AMD64 daemon test executable")
    return binary


def ordered_prefix(binary, env):
    listed = subprocess.check_output([binary, "--list", "--format", "terse"], text=True,
                                     env=env, timeout=45)
    inventory = workspace.tree_inventory(listed.splitlines())
    names = sorted(inventory)
    workspace.require(len(names) == 6045 and digest_names(names) == DISCOVERY,
                      "Daemon libtest inventory differs from retained task50197")
    prefix = names[:PREFIX_SIZE]
    workspace.require(digest_names(prefix) == PREFIX, "Ordered prefix differs from retained task50197")
    return prefix


def descriptor_type(path, scratch):
    if path.startswith("socket:["):
        return "socket"
    if path.startswith("pipe:["):
        return "pipe"
    if path.startswith("anon_inode:"):
        name = path.removeprefix("anon_inode:").strip("[]")
        return name if name in KERNEL_TYPES else "other_anon_inode"
    if path.endswith(" (deleted)"):
        return "deleted_path"
    if path.startswith(scratch + "/"):
        if path.endswith((".db", ".sqlite", ".sqlite3", "-wal", "-shm", ".wal")):
            return "fixture_database"
        return "fixture_path"
    if path.startswith("/dev/"):
        return "device"
    return "other_path" if path.startswith("/") else "other"


def sample(pid, scratch):
    try:
        limits = resource.prlimit(pid, resource.RLIMIT_NOFILE)
        entries = list(Path(f"/proc/{pid}/fd").iterdir())
    except (FileNotFoundError, ProcessLookupError):
        return None
    counts = Counter()
    highest = -1
    for fd in entries:
        try:
            kind = descriptor_type(os.readlink(fd), scratch)
        except FileNotFoundError:
            continue
        counts[kind] += 1
        highest = max(highest, int(fd.name))
    return {"soft": limits[0], "hard": limits[1], "counts": dict(counts),
            "total": sum(counts.values()), "highest": highest}


def leader_exited(child):
    # Leave the leader unreaped to keep its PID/PGID reserved while cleaning
    # up descendants. Popen.poll() and Popen.wait() would reap it.
    outcome = os.waitid(os.P_PID, child.pid, os.WEXITED | os.WNOHANG | os.WNOWAIT)
    return outcome is not None and outcome.si_pid == child.pid


def owned_group_members(pgid):
    members = set()
    group = str(pgid).encode()
    for entry in Path("/proc").iterdir():
        if not entry.name.isdecimal():
            continue
        try:
            fields = (entry / "stat").read_bytes().rsplit(b") ", 1)[1].split()
        except (FileNotFoundError, ProcessLookupError, PermissionError, IndexError):
            continue
        if len(fields) >= 4 and fields[2:4] == [group, group] and fields[0] not in {b"Z", b"X", b"x"}:
            members.add(int(entry.name))
    return members


def stop_probe(child):
    descendants = len(owned_group_members(child.pid) - {child.pid})
    for sig, grace in ((signal.SIGTERM, GROUP_TERM_GRACE), (signal.SIGKILL, GROUP_KILL_GRACE)):
        # The unreaped leader anchors the exact group, even after it exits.
        # Escalate independent of the leader and settle possible procfs races
        # before releasing its PID and the fixtures' scratch.
        try:
            os.killpg(child.pid, sig)
        except ProcessLookupError:
            pass
        cutoff = time.monotonic() + grace
        while (remaining := owned_group_members(child.pid)) and time.monotonic() < cutoff:
            descendants = max(descendants, len(remaining - {child.pid}))
            time.sleep(GROUP_POLL_INTERVAL)
        descendants = max(descendants, len(remaining - {child.pid}))
    workspace.require(not remaining, "Owned probe process group did not drain")
    return child.wait(timeout=1), descendants


def observe(child, scratch, prefix):
    allowed = set(prefix)
    completed = set()
    last = first_failure = None
    pending = b""
    emfile = timed_out = False
    in_results = True
    started = next_sample = time.monotonic()
    deadline = started + 30 * 60
    drain_deadline = None
    output_held_after_exit = False
    count = 0
    with selectors.DefaultSelector() as selector, (OUTPUT / "observations.jsonl").open("x", buffering=1) as stream:
        selector.register(child.stdout, selectors.EVENT_READ)

        def record(phase):
            nonlocal count
            reading = sample(child.pid, scratch)
            if reading is not None:
                count += 1
                stream.write(json.dumps({"phase": phase, "seconds": round(time.monotonic() - started, 3),
                                         "completed": len(completed), "last": last, **reading}) + "\n")

        while True:
            now = time.monotonic()
            if now >= deadline:
                timed_out = True
                record("deadline")
                break
            if drain_deadline is None and leader_exited(child):
                drain_deadline = now + POST_EXIT_DRAIN
            if drain_deadline is not None and now >= drain_deadline:
                output_held_after_exit = True
                break
            if now >= next_sample:
                record("sample")
                next_sample = now + 2
            wake = min(next_sample, deadline, drain_deadline or deadline)
            if not selector.select(max(0, wake - time.monotonic())):
                continue
            data = os.read(child.stdout.fileno(), 64 * 1024)
            if not data:
                eof_grace = time.monotonic() + POST_EXIT_DRAIN
                while not leader_exited(child) and time.monotonic() < eof_grace:
                    time.sleep(GROUP_POLL_INTERVAL)
                break
            pending += data
            *lines, pending = pending.split(b"\n")
            workspace.require(len(pending) <= 1024 * 1024, "Libtest produced an oversized output row")
            for line in lines:
                if line.rstrip(b"\r") == b"failures:" or line.startswith(b"test result:"):
                    in_results = False
                measured = RESULT.match(line) if in_results else None
                if measured:
                    name, result = measured.groups()
                    name = name.decode()
                    workspace.require(name in allowed and name not in completed,
                                      "Libtest outcome escaped or duplicated ordered prefix")
                    completed.add(name)
                    last = name
                    if result == b"FAILED" and first_failure is None:
                        first_failure = name
                        record("first_failure")
                elif b"Too many open files" in line or b"EMFILE" in line:
                    if not emfile:
                        record("emfile_output")
                    emfile = True
    return {"completed": len(completed), "first_failure": first_failure,
            "emfile": emfile, "timed_out": timed_out,
            "output_held_after_exit": output_held_after_exit, "samples": count}


def run_target(file):
    workspace.require(Path.cwd().resolve() == DAEMON.parent.parent,
                      "Cargo runner must start from its official daemon crate directory")
    binary = native_binary(file)
    env = dict(os.environ)
    env.pop(workspace.RUNNER_VARIABLE, None)
    prefix = ordered_prefix(binary, env)
    digest = OUTPUT / "binary.sha256"
    with binary.open("rb") as source:
        digest.write_text(hashlib.file_digest(source, "sha256").hexdigest() + "\n")
    scratch = tempfile.mkdtemp(prefix="daemon-tmp-", dir=OUTPUT)
    cleanable = True
    try:
        rust_units.require_test_disk(scratch)
        env["TMPDIR"] = scratch
        child = subprocess.Popen([binary, "--exact", "--test-threads", "2", *prefix],
                                 env=env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                                 start_new_session=True)
        cleanable = False
        verdict = None
        try:
            verdict = observe(child, scratch, prefix)
        finally:
            try:
                returncode, descendants = stop_probe(child)
                cleanable = verdict is not None and not verdict["output_held_after_exit"]
            finally:
                child.stdout.close()
        verdict["returncode"] = returncode
        verdict["lingering_descendants"] = descendants
    finally:
        if cleanable:
            shutil.rmtree(scratch)
    (OUTPUT / "verdict.json").write_text(json.dumps(verdict, indent=2) + "\n")
    workspace.require(verdict["samples"] > 0, "No native descriptor samples survived")
    workspace.require(not verdict["timed_out"] and not verdict["output_held_after_exit"]
                      and not verdict["lingering_descendants"] and verdict["completed"] == PREFIX_SIZE
                      and verdict["returncode"] in {0, 101},
                      "Ordered descriptor probe did not complete its bounded test selection")


def reviewed_commit():
    commit, parent, reference = subprocess.check_output(
        ["git", "rev-parse", "HEAD", "HEAD^", "HEAD^^"], cwd=ROOT, text=True,
    ).splitlines()
    workspace.require(commit == os.environ["EXPECTED_SHA"] == os.environ["GITHUB_SHA"]
                      and parent == PUBLISHED_DIAGNOSTIC and reference == REFERENCE,
                      "Diagnostic requires the exact reviewed lineage")
    allowed = {WORKFLOW, MONITOR, MONITOR_TEST}
    for base in (PUBLISHED_DIAGNOSTIC, REFERENCE):
        changes = subprocess.check_output(["git", "diff", "--name-only", base, commit],
                                          cwd=ROOT, text=True).splitlines()
        workspace.require(set(changes) == allowed, "Diagnostic changed files outside its exact scope")
    return commit


def main():
    commit = reviewed_commit()
    rustc = subprocess.check_output(["rustc", "-Vv"], cwd=ROOT, text=True)
    workspace.require({"release: 1.97.1", "host: x86_64-unknown-linux-gnu"}.issubset(rustc.splitlines()),
                      "Diagnostic requires exact stock Rust toolchain")
    OUTPUT.mkdir(mode=0o700, parents=True, exist_ok=False)
    workspace.require(OUTPUT.resolve() == ROOT.resolve() / "target" / OUTPUT.name
                      and stat.S_IMODE(OUTPUT.stat().st_mode) == 0o700,
                      "Diagnostic output must be fresh private checkout storage")
    filesystem = subprocess.check_output(["stat", "-f", "-c", "%T", str(OUTPUT)], text=True).strip()
    workspace.require(filesystem in {"ext2/ext3", "xfs", "btrfs", "f2fs"},
                      "Fixture scratch must use supported durable Linux filesystem")
    with Path(os.environ["GITHUB_OUTPUT"]).open("a") as outputs:
        outputs.write("private_root=true\n")
    digest = prove_build_plan()
    (OUTPUT / "identity.json").write_text(json.dumps({
        "commit": commit, "reference": REFERENCE, "rustc": rustc, "filesystem": filesystem,
        "stock_build_graph": digest, "full_inventory": DISCOVERY, "ordered_prefix": PREFIX,
        "test_threads": 2,
    }, indent=2) + "\n")
    runner = shlex.join([sys.executable, str(Path(__file__).resolve()), "--target"])
    env = {**os.environ, workspace.RUNNER_VARIABLE: runner}
    env.pop("RUSTC_BOOTSTRAP", None)
    subprocess.run([arg for arg in NARROW if arg != "--no-run"], cwd=ROOT, env=env, check=True)


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "--target":
        def interrupted(signum, _frame):
            # Unwind through run_target's ownership guard if Forgejo stops
            # the outer step before this test's independent deadline.
            raise SystemExit(128 + signum)
        signal.signal(signal.SIGTERM, interrupted)
        run_target(sys.argv[2])
    else:
        main()
