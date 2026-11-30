"""Run the manual official daemon witness on a stock Linux checkout."""

from functools import lru_cache
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time

from validation import rust_units
from validation import workspace_rust_execute as workspace


ROOT = workspace.ROOT
DAEMON = ROOT / "crates/plurxd/src/main.rs"
OUTPUT = ROOT / "target/official-rust-fd-witness"
MODES = ("drop", "drain")
SCENARIOS = ("selector", "custody-refusal")
CARGO = ["cargo", "test", *workspace.WORKSPACE, "--no-fail-fast", "--no-run"]
NARROW = [*CARGO, "--bin", "plurxd"]
PROBE_LINE = re.compile(
    r"fd_probe (?:scenario=(?:selector|custody-refusal) drain=(?:true|false) "
    r"iterations=3 soft=\d+ hard=\d+|"
    r"phase=(?:before|running|refused|after_owner|after_runtime) iteration=[0-3] "
    r"total=\d+ fixture_files=\d+ fixture_sockets=\d+)$"
)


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


def compile_daemon():
    binaries = []
    env = {key: value for key, value in os.environ.items() if key != "RUSTC_BOOTSTRAP"}
    with subprocess.Popen(
        [*NARROW, "--message-format=json-render-diagnostics"],
        cwd=ROOT, stdout=subprocess.PIPE, text=True, env=env,
    ) as cargo:
        for line in cargo.stdout:
            event = json.loads(line)
            if (event.get("reason") == "compiler-message"
                    and event["message"]["level"] == "error"):
                print(event["message"].get("rendered") or event["message"]["message"],
                      file=sys.stderr)
            if (event.get("reason") == "compiler-artifact" and event.get("executable")
                    and event["profile"]["test"] and is_daemon_target(event["target"])):
                binaries.append(Path(event["executable"]).resolve(strict=True))
        workspace.require(cargo.wait() == 0, "Diagnostic daemon compilation failed")
    workspace.require(len(binaries) == 1, "Cargo did not produce exactly one native daemon test binary")
    binary = binaries[0]
    workspace.require(binary.is_relative_to(Path(os.environ["CARGO_TARGET_DIR"]).resolve(strict=True)),
                      "Daemon test executable escaped the runner Cargo target directory")
    with binary.open("rb") as readback:
        header = readback.read(20)
    workspace.require(header[:6] == b"\x7fELF\x02\x01" and header[18:20] == b"\x3e\x00",
                      "Daemon test executable must be Linux x86-64 ELF")
    return binary


def run_probes(binary):
    receipts = {}
    # Actions access tokens, production configuration and registry secrets
    # stay outside the local singleton fixture processes.
    env = {key: os.environ[key] for key in ("PATH", "LANG", "LC_ALL") if key in os.environ}
    env["RUST_MIN_STACK"] = "8388608"
    for mode in MODES:
        deadline = time.monotonic() + 90
        for scenario in SCENARIOS:
            with tempfile.TemporaryDirectory(prefix=f"{mode}-tmp-", dir=OUTPUT) as scratch:
                rust_units.require_test_disk(scratch)
                with (Path(scratch) / "raw.log").open("w+b") as raw:
                    case = f"test_runtime::fd_probe::selector_{mode}_fd_witness"
                    # Reserve five seconds for termination. Both child runs
                    # must fit in the original 90-second combined phase.
                    remaining = int(deadline - time.monotonic()) - 5
                    workspace.require(remaining > 0, "Fixture phase exhausted its shared deadline")
                    seconds = min(42, remaining)
                    result = subprocess.run(
                        ["timeout", "--signal=TERM", "--kill-after=5s", f"{seconds}s", str(binary),
                         "--exact", "--ignored", "--nocapture", "--test-threads=1", case],
                        cwd=ROOT, env={**env, "TMPDIR": scratch, "HOME": scratch,
                                       "PLURX_FD_SCENARIO": scenario},
                        stdout=raw, stderr=subprocess.STDOUT,
                    )
                    raw.seek(0)
                    aggregate = [
                        match.group() for line in raw.read(65536).decode(errors="replace").splitlines()
                        if (match := PROBE_LINE.search(line))
                    ]
            key = f"{mode}-{scenario}"
            # Only the selected aggregate records survive outside fixture scratch.
            (OUTPUT / f"{key}.log").write_text("\n".join(aggregate) + "\n")
            receipts[key] = {"exit": result.returncode, "observations": len(aggregate)}
    return receipts


def main():
    commit = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
    workspace.require(re.fullmatch(r"[a-f0-9]{40}", commit)
                      and commit == os.environ["GITHUB_SHA"] == os.environ["EXPECTED_SHA"],
                      "Diagnostic checkout must match the authorized dispatch SHA")
    rustc = subprocess.check_output(["rustc", "-Vv"], cwd=ROOT, text=True)
    workspace.require({"release: 1.97.1", "host: x86_64-unknown-linux-gnu"}.issubset(rustc.splitlines()),
                      "Diagnostic requires the native official Rust 1.97.1 toolchain")
    OUTPUT.mkdir(mode=0o700, parents=True, exist_ok=False)
    workspace.require(OUTPUT.resolve() == ROOT.resolve() / "target" / OUTPUT.name
                      and OUTPUT.stat().st_mode & 0o777 == 0o700,
                      "Diagnostic output must be private and on the exact checkout")
    filesystem = subprocess.check_output(["stat", "-f", "-c", "%T", str(OUTPUT)], text=True).strip()
    workspace.require(filesystem in {"ext2/ext3", "xfs", "btrfs", "f2fs"},
                      "Fixture scratch must use a supported durable Linux filesystem")
    with Path(os.environ["GITHUB_OUTPUT"]).open("a") as outputs:
        outputs.write("private_root=true\n")
    digest = prove_build_plan()
    identity = {"commit": commit, "filesystem": filesystem, "rustc": rustc,
                "daemon_build_graph_sha256": digest}
    receipt = OUTPUT / "identity.json"
    receipt.write_text(json.dumps(identity, indent=2) + "\n")
    binary = compile_daemon()
    with binary.open("rb") as stream:
        identity["daemon_binary_sha256"] = hashlib.file_digest(stream, "sha256").hexdigest()
    receipt.write_text(json.dumps(identity, indent=2) + "\n")
    results = run_probes(binary)
    identity["cases"] = results
    receipt.write_text(json.dumps(identity, indent=2) + "\n")
    expected = {
        f"{mode}-{scenario}": {"exit": 0, "observations": 11 if scenario == "selector" else 14}
        for mode in MODES for scenario in SCENARIOS
    }
    workspace.require(results == expected, "Incomplete fixture probes. See the private diagnostic results.")


if __name__ == "__main__":
    main()
