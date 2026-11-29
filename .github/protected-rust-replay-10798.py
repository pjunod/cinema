"""One-test diagnostic replay of the authenticated Rust archive in run 10798."""

import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import zipfile

HEAD = "f3b764a386413c30f2f0db553a1d60a1a636baa4"
TREE = "6bfd6855f0c142c3ef4929979f798bcccb7cffdb"
BASE = "0629c5ee18f8e3ece24136abfbf940ac0d00b002"
ARCHIVE_RUN = 10798
ARCHIVE_ARTIFACT = 20137
ARCHIVE_ZIP_SHA = "daf11a036350b94c3ad05d7425d31bb144c37ef2e591d92679188875c739ca3d"
ARCHIVE_SHA = "3a1abea1c641cff5774a309e77720fb0f2c5b248545c18014053894e9166637b"
PLAN_SHA = "a99cca0fdb7dea893e95bca13f4ba50553799fb91491bed0b5201f31280fe815"
KEY = "1a0bc5dc8bbe1c37b624ace70a909a7c6d892449a7abfb3b954b72180ba69ea4"
NEXT = "0.9.151"
BINARY = "plurx-core::claim_verdict_property"
TEST = "the_verdict_and_the_admissible_listing_agree_with_the_claim_statement"
CASE = f"{BINARY} {TEST}"
FILTER = f"binary_id(={BINARY}) & test(={TEST})"


def require(condition, message):
    if not condition:
        raise SystemExit(message)


def checksum(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def verified_archive(zip_path, scratch):
    require(zip_path.stat().st_size == 518562262, "archive ZIP has unexpected size")
    require(checksum(zip_path) == ARCHIVE_ZIP_SHA, "archive ZIP checksum mismatch")
    with zipfile.ZipFile(zip_path) as archive:
        members = {member.filename: member.file_size for member in archive.infolist()}
        require(
            len(archive.infolist()) == 2
            and members == {"archive.tar.zst": 517564440, "plan.json": 997568},
            "archive contains unexpected members",
        )
        plan_data = archive.read("plan.json")
        require(hashlib.sha256(plan_data).hexdigest() == PLAN_SHA, "plan checksum mismatch")
        plan = json.loads(plan_data)
        crate = plan["crates"]["plurx-core"]
        require(
            plan["head"] == HEAD and plan["base"] == BASE and plan["run"] == ARCHIVE_RUN
            and crate["key"] == KEY and CASE in crate["remaining"],
            "original plan does not bind the case to the exact run, source and key",
        )
        target = scratch / "archive.tar.zst"
        with archive.open("archive.tar.zst") as source, target.open("xb") as destination:
            shutil.copyfileobj(source, destination, 1024 * 1024)
    require(checksum(target) == ARCHIVE_SHA, "nextest archive checksum mismatch")
    return target


def check_single_case():
    # Use nextest's evaluated filter matches, not a test-name grep.
    listing = json.load(sys.stdin)
    matches = []
    for binary, suite in listing["rust-suites"].items():
        for name, case in suite["testcases"].items():
            if case["filter-match"]["status"] == "matches":
                require(case["ignored"] is False, "filter resolved to an ignored test")
                matches.append((binary, name))
    require(matches == [(BINARY, TEST)], f"filter selected unexpected tests: {matches}")


def main():
    require(len(sys.argv) == 3, "usage: replay.py archive.zip empty-scratch-directory")
    zip_path = Path(sys.argv[1]).resolve()
    scratch = Path(sys.argv[2]).resolve()
    require(
        subprocess.check_output(["git", "rev-parse", "HEAD", "HEAD^{tree}"], text=True)
        .splitlines() == [HEAD, TREE],
        "checkout commit and tree must match the original candidate",
    )
    require(not subprocess.check_output(["git", "status", "--porcelain", "--untracked-files=no"]),
            "candidate tracked files differ from the original checkout")
    require(platform.system() == "Linux" and platform.machine() == "x86_64",
            "replay requires Linux x86_64")
    models = {line.partition(":")[2].strip() for line in Path("/proc/cpuinfo").read_text().splitlines()
              if line.startswith("model name")}
    require(models and not any(re.search(r"AMD A8|5557M", model, re.I) for model in models),
            f"replay requires a measured non-Brix CPU, got {sorted(models)}")
    require("PLURX_CLAIM_PROPERTY_CASES" not in os.environ,
            "the replay must use the original default 400 cases")
    require(os.environ.get("RUST_MIN_STACK") == "8388608", "original stack setting is required")
    version = subprocess.check_output(["cargo-nextest", "nextest", "--version"], text=True)
    require(version.split()[1] == NEXT, "unexpected nextest version")
    require(scratch.is_dir() and not any(scratch.iterdir()), "scratch must be an empty directory")
    archive = verified_archive(zip_path, scratch)

    sys.path.insert(0, str(Path.cwd()))
    from validation import rust_units

    rust_units.require_test_disk()
    rust_units.bound_cpus()
    # Retain the original command, JUnit schema, CI profile and evidence frames.
    command = rust_units.nextest_command(archive, [FILTER], ["--test-threads", "2"])
    listing = subprocess.check_output([
        "cargo-nextest", "nextest", "list", "--archive-file", str(archive),
        "--workspace-remap", str(Path.cwd()), "--profile", "ci",
        "--message-format", "json", "-E", FILTER,
    ], text=True)
    with (scratch / "listing.json").open("x") as output:
        output.write(listing)
    subprocess.run([sys.executable, __file__, "--verify-list"], input=listing, text=True, check=True)
    rust_units.EXTRACT.mkdir(parents=True, exist_ok=True)
    result, outcomes = rust_units.run_nextest(command)
    diagnostic = {
        "producer": "protected-rust-single-case-diagnostic",
        "candidate_head": HEAD, "candidate_tree": TREE, "original_run": ARCHIVE_RUN,
        "archive_artifact": ARCHIVE_ARTIFACT, "archive_zip_sha256": ARCHIVE_ZIP_SHA,
        "archive_sha256": ARCHIVE_SHA, "plan_sha256": PLAN_SHA, "original_core_key": KEY,
        "nextest": NEXT, "profile": "ci", "test_threads": 2, "default_case_count": 400,
        "workflow_run_id": os.environ.get("GITHUB_RUN_ID"),
        "workflow_job": os.environ.get("GITHUB_JOB"),
        "runner_name_if_reported": os.environ.get("RUNNER_NAME"),
        "cpu_models": sorted(models), "cpu_affinity": sorted(os.sched_getaffinity(0)),
        "nextest_exit": result, "outcomes": outcomes,
    }
    with (scratch / "diagnostic.json").open("x") as output:
        json.dump(diagnostic, output, indent=2, sort_keys=True)
        output.write("\n")
    if rust_units.JUNIT_REPORT.is_file():
        shutil.copyfile(rust_units.JUNIT_REPORT, scratch / "rust-units.xml")
    require(outcomes == {CASE: "PASS"} and result == 0,
            "the exact single test did not report an unambiguous positive pass")


if __name__ == "__main__":
    if sys.argv[1:] == ["--verify-list"]:
        check_single_case()
    else:
        main()
