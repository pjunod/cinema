"""Union line-level profiles from the contributing jobs in one qualification."""
from __future__ import annotations

from datetime import datetime, timezone
import hashlib
import os
from pathlib import Path
import posixpath
import subprocess
import sys

from validation import python_unit_receipts as receipts
from validation import workspace_rust_partitions as partitions


# One job cannot measure the whole workspace corpus inside the runners' three-hour
# limit, so each part is its own job. The default suite splits exactly like the
# uninstrumented one; the parts below carry the rest of the corpus.
AUGMENTED_PART = "augmented"
SHARING_PART = "store"
RESTART_PART = partitions.MEDIA_CORE_PARTITION
PART_CORPUS = {
    AUGMENTED_PART: ["augmented-core", "augmented-remaining-integrations"],
    **{name: [f"default-workspace-{name}"] for name in partitions.PARTITIONS},
}
PART_CORPUS[SHARING_PART].append("ignored-cgnat-sharing")
PART_CORPUS[RESTART_PART].append("vodencode-restart-check")
COMPLETE_CORPUS = [
    "default-workspace", "ignored-cgnat-sharing", "augmented-core",
    "augmented-full-integrations", "vodencode-restart-check",
]
# A sanity bound on one line profile, not a quality gate. The parser streams,
# so this caps disk and transfer only; 64 MiB was calibrated on one plurxd crate
# and the split workspace's daemon profile now spans ~22 crates.
MAX_PROFILE_SIZE = 256 * 1024 * 1024


def read_profile(path, allowed_files, roots, files):
    """Union executed and executable line identities, never shard percentages."""
    receipts.require(path.is_file() and not path.is_symlink() and
                     0 < path.stat().st_size <= MAX_PROFILE_SIZE, f"Missing or oversized profile: {path}")
    filename = None
    lines = {}
    totals = {}
    records = 0
    with path.open(encoding="utf-8") as stream:
        for raw in stream:
            line = raw.rstrip("\n")
            name, separator, value = line.partition(":")
            if name == "TN":
                continue
            if name == "SF":
                receipts.require(filename is None and value, f"Unterminated source record in {path}")
                filename = posixpath.normpath(value)
                if filename.startswith("/"):
                    root = next((item for item in roots if filename.startswith(item + "/")), None)
                    receipts.require(root is not None, f"Coverage source is outside the checkout: {value}")
                    filename = filename[len(root) + 1:]
                receipts.require(filename in allowed_files, f"Coverage source is absent from the Git tree: {value}")
            elif line == "end_of_record":
                receipts.require(filename is not None and totals == {"LF": len(lines), "LH": sum(lines.values())},
                                 f"Bad line totals or truncated coverage for {filename} in {path}")
                result = files.setdefault(filename, {})
                for number, covered in lines.items():
                    result[number] = covered or result.get(number, False)
                records += bool(lines)
                filename, lines, totals = None, {}, {}
            elif name in ("DA", "LF", "LH"):
                receipts.require(filename is not None and separator, f"Line data has no source in {path}")
                if name == "DA":
                    number, count, *_ = value.split(",")
                    number, count = int(number), int(count)
                    receipts.require(number > 0 and count >= 0 and number not in lines,
                                     f"Invalid or repeated line in {filename}")
                    lines[number] = count > 0
                else:
                    receipts.require(name not in totals, f"Repeated summary in {filename}")
                    totals[name] = int(value)
    receipts.require(filename is None and records, f"Empty or truncated line profile: {path}")


def profile_size(path):
    return path.stat().st_size if path.is_file() and not path.is_symlink() else None


def profile_digest(path):
    size = profile_size(path)
    receipts.require(size is not None and 0 < size <= MAX_PROFILE_SIZE,
                     f"Missing or oversized profile ({size} bytes, bound {MAX_PROFILE_SIZE}): {path}")
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def stamp(profile, part, head, run, attempt):
    receipts.atomic_json(profile.with_name("profile.json"), {
        "part": part, "source_commit": head, "run": run, "attempt": attempt,
        "sha256": profile_digest(profile),
    })


def merge(parts, output, store_aggregate, repository, head, run, attempt):
    tracked = subprocess.check_output(
        ["git", "ls-tree", "-rz", "--name-only", head], cwd=repository,
    ).decode("utf-8").split("\0")
    head_tree = subprocess.check_output(
        ["git", "rev-parse", "HEAD^{tree}"], cwd=repository, text=True,
    ).strip()
    current = subprocess.check_output(
        ["git", "rev-parse", "HEAD"], cwd=repository, text=True,
    ).strip()
    receipts.require(current == head, "Coverage report checkout differs from the qualification")
    store = receipts.bounded_json(store_aggregate.read_bytes())
    count = receipts.positive(store["shard_count"])
    receipts.require(store["kind"] == "store-shard-aggregate" and store["result"] == "success"
                     and store["tested_sha"] == head and store["tested_tree"] == head_tree
                     and 2 <= count <= 16, "Store aggregate does not match this qualification")
    workspace = {f"workspace-{name}": name for name in PART_CORPUS}
    expected = {*workspace, "lineage", "daemon", *(f"store-{index}" for index in range(count))}
    actual = {entry.name.removeprefix("rust-coverage-") for entry in parts.iterdir()
              if entry.is_dir() and entry.name.startswith("rust-coverage-")}
    receipts.require(actual == expected, f"Missing or unexpected coverage jobs: {sorted(actual ^ expected)}")
    sources = {part: receipts.bounded_json((parts / f"rust-coverage-{part}" / "receipt.json").read_bytes())
               for part in workspace}
    source = sources[f"workspace-{AUGMENTED_PART}"]
    for part, name in workspace.items():
        measured = sources[part]
        receipts.require(measured["status"] == "passed" and measured["source_commit"] == head
                         and measured["part"] == name and measured["corpus"] == PART_CORPUS[name]
                         # Not the archive's digest: hosts may compress one commit differently.
                         and measured["source_epoch"] == source["source_epoch"],
                         f"Workspace coverage receipt does not match the qualification: {name}")
    try:
        partitions.verify_receipts([sources[f"workspace-{name}"]["default_outcomes"]
                                    for name in partitions.PARTITIONS])
    except (KeyError, TypeError, RuntimeError) as error:
        raise receipts.ReceiptError(f"Default suite parts are incomplete: {error}") from error
    files = {}
    inputs = []
    allowed_files = set(tracked) - {""}
    for part in sorted(expected):
        fragment = parts / f"rust-coverage-{part}"
        profile = fragment / "coverage.lcov"
        fragment_receipt = receipts.bounded_json((fragment / "profile.json").read_bytes())
        digest = profile_digest(profile)
        fragment_attempt = receipts.positive(fragment_receipt["attempt"])
        receipts.require(fragment_receipt == {
            "part": part, "source_commit": head, "run": run, "attempt": fragment_attempt,
            "sha256": digest,
        } and fragment_attempt <= attempt, f"Wrong profile or qualification identity for {part}")
        if part in workspace:
            receipts.require(sources[part]["profile_sha256"] == digest, "Workspace coverage profile changed")
        roots = ("/src",) if part.startswith("store-") else (str(repository), "/workspace/noirr/plurx")
        read_profile(profile, allowed_files, roots, files)
        inputs.append(fragment_receipt)
    by_file = [
        {"filename": filename, "summary": {"lines": {"count": len(lines), "covered": sum(lines.values())}}}
        for filename, lines in sorted(files.items()) if lines
    ]
    count = sum(file["summary"]["lines"]["count"] for file in by_file)
    covered = sum(file["summary"]["lines"]["covered"] for file in by_file)
    receipts.require(count > 0, "Coverage report counts no source lines")
    lines = {"count": count, "covered": covered, "percent": 100 * covered / count}
    report = {"data": [{"totals": {"lines": lines}, "files": by_file}]}
    output.mkdir(parents=True, exist_ok=False)
    report_path = output / "cov.json"
    receipts.atomic_json(report_path, report)
    receipts.atomic_json(output / "receipt.json", {
        "schema": 1, "status": "passed", "source_commit": head,
        "source_sha256": source["source_sha256"], "source_epoch": source["source_epoch"],
        "report_sha256": hashlib.sha256(report_path.read_bytes()).hexdigest(),
        "measured_at_utc": datetime.now(timezone.utc).isoformat(), "corpus": COMPLETE_CORPUS,
        "line_coverage": lines, "profile_inputs": inputs,
    })
    print(f"Rust coverage: {covered} / {count} lines ({lines['percent']:.1f}%)")


if __name__ == "__main__":
    sha = receipts.sha(os.environ["GITHUB_SHA"])
    run = receipts.positive(int(os.environ["GITHUB_RUN_ID"]))
    attempt = receipts.positive(int(os.environ["GITHUB_RUN_ATTEMPT"]))
    if sys.argv[1] == "stamp":
        _, _, profile, part = sys.argv
        stamp(Path(profile), part, sha, run, attempt)
    else:
        parts, output, store = map(Path, sys.argv[1:])
        merge(parts, output, store, Path.cwd(), sha, run, attempt)
