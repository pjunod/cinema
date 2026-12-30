"""Run and verify every exact Cargo target in the official release matrix."""
from __future__ import annotations

import json
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile

# Cargo launches the runner from each member's directory.
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from validation import crash_evidence, rust_units, store_shard
from validation import workspace_rust_execute as workspace
from validation.custody_filesystem import require_custody_filesystem


# Keep the existing case shards with the library that now owns the server
# suite. The small entry-point library is covered by the ordinary core lane.
# Targets are keyed by Cargo's executable stem, which spells the crate name
# with underscores, so plurxd-http compiles to plurxd_http-<hash>.
DAEMON_TARGET = "plurxd_http@src/lib.rs"
DAEMON_ENTRY_TARGET = "plurxd@src/lib.rs"
# Core exceeded the runner deadline while running the media test binary.
# Keep that binary and its serial FFmpeg checks in the same daemon job.
MEDIA_CORE_TARGET = "plurxd_media_core@src/lib.rs"
MEDIA_CORE_PARTITION = "daemon-2"
DAEMON_PARTITIONS = ("daemon-0", "daemon-1", "daemon-2")
PARTITIONS = ("core", "store", *DAEMON_PARTITIONS)
PREREQUISITES = ("fmt-check", "spike-lock-check", "lint", "test-socket-permission-check")
RESTART_CHECK = "vodencode-restart-check"
OUTPUT = workspace.ROOT / "target/validation/official-rust"
PLAN = OUTPUT / "plan.json"


def partition(target: str) -> str:
    if target == DAEMON_TARGET:
        return "daemon"
    if target == MEDIA_CORE_TARGET:
        return MEDIA_CORE_PARTITION
    if target == "store_contract@tests/store_contract.rs":
        return "store"
    return "core"


def target_belongs_to(target: str, name: str) -> bool:
    assigned = partition(target)
    if assigned == "daemon":
        return name in DAEMON_PARTITIONS
    return assigned == name


def identity() -> dict[str, str]:
    sha = subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip()
    workspace.require(sha == os.environ["GITHUB_SHA"], "Rust partition checkout differs from release SHA")
    return {"sha": sha, "run": os.environ["GITHUB_RUN_ID"]}


def daemon_assignment(inventory: list[str], name: str) -> list[str]:
    return store_shard.assigned_tests(
        inventory, len(DAEMON_PARTITIONS), DAEMON_PARTITIONS.index(name),
    )


def daemon_outcomes(selected: list[str], ignored: set[str]) -> dict[str, str]:
    return {case: "ignored" if case in ignored else "ok" for case in selected}


def run_daemon_shard(executable: str, name: str, env: dict[str, str]) -> None:
    inventory = sorted(workspace.list_body([executable], env))
    ignored = workspace.list_body([executable, "--ignored"], env)
    workspace.require(ignored <= set(inventory), "Ignored daemon cases are outside the inventory")
    selected = daemon_assignment(inventory, name)
    workspace.require(selected, f"No daemon cases assigned to {name}")
    selected_names = set(selected)
    command = [executable, "--exact", *selected]
    workspace.require(workspace.list_body(command, env) == selected_names,
                      f"Compiled libtest selection differs for {name}")
    print(f"{name}: running {len(selected)} of {len(inventory)} daemon cases", flush=True)
    results = []
    with subprocess.Popen([*command, "--format=pretty"], env=env, stdout=subprocess.PIPE,
                          stderr=subprocess.STDOUT, text=True) as process:
        for line in process.stdout:
            print(line, end="", flush=True)
            match = store_shard.TEST_RESULT.fullmatch(line.rstrip("\n"))
            if match:
                case, result = match.groups()
                # Pretty libtest output decorates expected panics, while
                # discovery uses the undecorated test name.
                if case not in selected_names:
                    undecorated = case.removesuffix(" - should panic")
                    if undecorated in selected_names:
                        case = undecorated
                results.append((case, result.split(",", 1)[0]))
        return_code = process.wait()
    if return_code:
        raise subprocess.CalledProcessError(return_code, command)
    workspace.require(len(results) == len(selected) and dict(results) == daemon_outcomes(selected, ignored),
                      f"Missing, duplicate or unexpected libtest outcomes for {name}")
    with (OUTPUT / "daemon-cases.json").open("x") as record:
        json.dump({"inventory": inventory, "ignored": sorted(ignored), "outcomes": dict(results)}, record)


def run_target(binary: str) -> None:
    plan = json.loads(PLAN.read_text())
    executable = str(Path(binary).resolve(strict=True))
    target = plan["targets"][executable]
    name = plan["partition"]
    if not target_belongs_to(target, name):
        return

    env = dict(os.environ)
    env.pop(workspace.RUNNER_VARIABLE, None)
    if target in (DAEMON_TARGET, DAEMON_ENTRY_TARGET) and sys.platform == "linux":
        # The test binary bypasses the daemon's startup resource policy.
        import resource

        limit = resource.RLIMIT_NOFILE
        soft, hard = resource.getrlimit(limit)
        print(f"Daemon test open-file limit inherited: soft={soft}, hard={hard}", flush=True)
        if soft != hard:
            resource.setrlimit(limit, (hard, hard))
        soft, hard = resource.getrlimit(limit)
        print(f"Daemon test open-file limit effective: soft={soft}, hard={hard}", flush=True)
    crashes = crash_evidence.CrashEvidence(workspace.ROOT)
    status = 0
    try:
        if target == DAEMON_TARGET:
            run_daemon_shard(executable, name, env)
        else:
            subprocess.run([executable], env=env, check=True)
    except subprocess.CalledProcessError as error:
        status = error.returncode
        raise
    finally:
        crashes.finish({-status} if status < 0 else (), target)
    index = sorted(plan["targets"].values()).index(target)
    with (OUTPUT / f"passed-{index}").open("x") as marker:
        marker.write(target)


def run_partition(name: str) -> None:
    workspace.require(name in PARTITIONS, "Unknown official Rust partition")
    provenance = identity()
    OUTPUT.mkdir(parents=True, exist_ok=False)
    # Custody fixtures need the checkout's local disk. The container's
    # default /tmp can be on the overlay for any partition.
    with tempfile.TemporaryDirectory(prefix=f"{name}-tmp-", dir=OUTPUT) as directory:
        require_custody_filesystem(directory)
        rust_units.require_test_disk(directory)
        env = {**os.environ, "TMPDIR": directory}
        env.pop(workspace.RUNNER_VARIABLE, None)
        if name == "core":
            subprocess.run(["make", *PREREQUISITES], cwd=workspace.ROOT, env=env, check=True)

        targets = workspace.compiled_targets()
        PLAN.write_text(json.dumps({"partition": name, "targets": targets}))
        runner = shlex.join([sys.executable, str(Path(__file__).resolve()), "--target"])
        subprocess.run(
            workspace.test_command(),
            cwd=workspace.ROOT,
            env={**env, workspace.RUNNER_VARIABLE: runner},
            check=True,
        )

        assigned = {key for key in targets.values() if target_belongs_to(key, name)}
        passed = {marker.read_text() for marker in OUTPUT.glob("passed-*")}
        workspace.require(assigned and passed == assigned, "Cargo did not run the complete Rust partition")
        if name == "core":
            subprocess.run(["cargo", "test", *workspace.WORKSPACE, "--no-fail-fast", "--doc"],
                           cwd=workspace.ROOT, env=env, check=True)
        if name == MEDIA_CORE_PARTITION:
            subprocess.run(["make", RESTART_CHECK], cwd=workspace.ROOT, env=env, check=True)

    receipt = {**provenance, "partition": name, "inventory": sorted(targets.values()), "passed": sorted(passed)}
    if name in DAEMON_PARTITIONS:
        receipt["daemon_cases"] = json.loads((OUTPUT / "daemon-cases.json").read_text())
    (OUTPUT / f"official-rust-{name}.json").write_text(json.dumps(receipt) + "\n")


def verify(directory: Path) -> None:
    provenance = identity()
    receipts = []
    for name in PARTITIONS:
        receipt = json.loads((directory / f"official-rust-{name}.json").read_text())
        workspace.require(receipt["partition"] == name and
                          all(receipt[field] == value for field, value in provenance.items()),
                          "Rust partition receipt belongs to another run, source or partition")
        receipts.append(receipt)
    verify_receipts(receipts)


def verify_receipts(receipts: list[dict]) -> None:
    """Prove that the receipts of every partition ran each compiled test exactly once."""
    workspace.require([receipt["partition"] for receipt in receipts] == list(PARTITIONS),
                      "Missing, repeated or unordered Rust partition receipts")
    inventory = receipts[0]["inventory"]
    workspace.require(inventory and inventory == sorted(set(inventory)), "Invalid Cargo target inventory")
    daemon_inventory = None
    daemon_ignored = None
    for receipt in receipts:
        name = receipt["partition"]
        expected = [target for target in inventory if target_belongs_to(target, name)]
        workspace.require(expected and receipt["inventory"] == inventory and receipt["passed"] == expected,
                          f"Missing or inconsistent Rust partition: {name}")
        if name in DAEMON_PARTITIONS:
            cases = receipt["daemon_cases"]
            names = cases["inventory"]
            ignored = cases["ignored"]
            workspace.require(isinstance(names, list) and names
                              and all(isinstance(case, str) and case and not case.startswith("-") for case in names)
                              and names == sorted(set(names)), "Invalid daemon case inventory")
            workspace.require(isinstance(ignored, list) and all(isinstance(case, str) for case in ignored)
                              and ignored == sorted(set(ignored)) and set(ignored) <= set(names),
                              "Invalid ignored daemon inventory")
            if daemon_inventory is None:
                daemon_inventory = names
                daemon_ignored = ignored
            selected = daemon_assignment(daemon_inventory, name)
            workspace.require(names == daemon_inventory and ignored == daemon_ignored and selected
                              and cases["outcomes"] == daemon_outcomes(selected, set(ignored)),
                              f"Missing or inconsistent daemon cases: {name}")
    print(f"Verified full official Rust coverage across {len(inventory)} compiled targets")


if __name__ == "__main__":
    action, value = sys.argv[1:]
    if action == "--target":
        run_target(value)
    elif action == "--run":
        run_partition(value)
    elif action == "--verify":
        verify(Path(value))
    else:
        raise SystemExit("Expected --run, --verify or --target")
