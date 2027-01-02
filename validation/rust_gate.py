"""Reuse a pass of the fast Rust gate for a tree whose Rust inputs are the same.

`make fast-rust-gate` is a function of files: the workspace, the vendored
forks, the toolchain image and the recipe. This module gives that whole set
one content key and keeps one receipt per key
(docs/ci/RUST-GATE-IMAGE.md, "Reusing a pass").

* ``lookup`` runs in a light one-job VM before a compile VM is asked for. It
  computes the head's key and says ``reused=true`` only when an earlier gate
  job that passed under exactly that key authenticates against the forge.
* ``record`` runs in the gate job after the gate passed and writes the receipt
  the job then uploads.
* ``staged`` runs in the local pre-commit hook and exits 0 only when the staged
  change leaves the key as HEAD has it, so there is nothing for Cargo to check.

The key, the forge client and the receipt checks are validation/rust_units.py's;
only what a gate receipt has to prove differs. Anything missing, unreadable or
different is not a pass: ``lookup`` then says ``reused=false`` and the gate runs.
"""

from __future__ import annotations

import argparse
import os
import subprocess
import sys
import zipfile

from validation import rust_units as units
from validation.runner import matches
from validation.rust_units import NotAdopted, UnitsError, require


SCHEMA = 1
PRODUCER = "validation.rust_gate"
KEY_VERSION = "rust-gate-key-v1"
WORKFLOW = "main-fast-lane.yml"
JOB_ID = "rust_compile"
JOB_NAME = "fast Rust gate"
ARTIFACT = "rust-gate-{key}"
RECEIPT = units.Path("target/rust-gate/receipt.json")

# What the gate reads beyond the unit stage's workspace key. That key already
# holds every crate, every file Rust names outside its crate, Cargo.toml,
# Cargo.lock, clippy.toml, rust-toolchain.toml, .cargo/config.toml, the Cargo
# cache action and main-fast-lane.yml (so the image digest and the job's steps).
GATE_INPUTS = (
    # The recipe: which cargo commands run, with which features and lints.
    "Makefile",
    "scripts/check-standalone-graph",
    # The job's macOS type-check, whose packages and features live in the script.
    "scripts/check-macos-cross",
    # Runs that check beside the standalone Clippy pass and gives their verdict.
    "scripts/run-together",
    # The job refuses an image that was built from another recipe.
    "docker/Dockerfile.rust-gate",
    # spike-lock-check resolves these separate workspaces' lockfiles.
    "tests/workspaces/**",
    # Shared test support that crates include by path. The unit key follows such
    # a path one level; a file that one includes in turn would be missed.
    "tests/support/**",
    # The hiqlite pass, and Markdown the forks compile in as documentation.
    "vendor/**",
    "validation/rust_gate.py",
)


def gate_key(tree, config):
    """One key over everything that can change the gate's verdict."""
    lines = [KEY_VERSION, f"workspace {units.Keys(tree, config).workspace_key()}"]
    for pattern in GATE_INPUTS:
        require(any(matches(path, (pattern,)) for path in tree.entries),
                f"gate input {pattern} matches no tracked file")
    for path in sorted(p for p in tree.entries if matches(p, GATE_INPUTS)):
        mode, oid = tree.entries[path]
        lines.append(f"{mode} {oid} {path}")
    return units.digest_lines(lines)


def key_of(revision, repository="."):
    tree = units.Tree(revision, repository)
    return tree.commit, gate_key(tree, units.Config.load(tree.text(str(units.CONFIG))))


def receipt_name(key):
    require(units.HEX64.fullmatch(str(key)), "invalid gate key")
    return ARTIFACT.format(key=key)


class Authenticator(units.Authenticator):
    """Believes a gate receipt only as far as the forge confirms it.

    The forge must show that the run is this repository's main fast lane, that
    it was for the receipt's commit, and that its one `fast Rust gate` job
    succeeded and uploaded this artifact. The key is then computed again, by
    this code, from the receipt's commit. The key covers the workflow, this
    module and every build script, so a pass produced any other way has
    another key.
    """

    def __init__(self, forge, current_run, repository="."):
        super().__init__(forge, current_run, None, repository)

    def authenticate_gate(self, artifact, key):
        name, run = receipt_name(key), artifact.get("run_id")
        require(artifact.get("name") == name and type(run) is int and run > 0
                and artifact.get("expired") is False, "artifact identity mismatch", NotAdopted)
        require(run != self.current_run, "the current run is not history", NotAdopted)
        size = artifact.get("size_in_bytes")
        require(type(size) is int and 0 < size <= units.MAX_RECEIPT_BYTES, "artifact size out of bounds",
                NotAdopted)
        meta = self.forge.get(f"/actions/runs/{run}")
        require(isinstance(meta, dict) and meta.get("id") == run, "run identity mismatch", NotAdopted)
        require(meta.get("workflow_id") == WORKFLOW, "run is not of the main fast lane", NotAdopted)
        self._workflows[run] = WORKFLOW
        receipt = units.unzip_receipt(self.forge.bytes(f"/actions/artifacts/{artifact['id']}/zip"))
        require(isinstance(receipt, dict) and receipt.get("schema") == SCHEMA
                and receipt.get("producer") == PRODUCER and receipt.get("result") == "pass",
                "not a gate receipt", NotAdopted)
        require(receipt.get("key") == key and receipt.get("run") == run, "receipt names another key or run",
                NotAdopted)
        commit = receipt.get("commit")
        require(units.COMMIT.fullmatch(str(commit)) and commit == meta.get("commit_sha"),
                "receipt commit is not the run's", NotAdopted)
        job = self.job(run, JOB_NAME, {"success"}, JOB_ID)
        require(f"Artifact {name} has been successfully uploaded!" in self.log(job["id"]),
                "the gate job's log does not show this upload", NotAdopted)
        require(units.ensure_commit(commit, self.repository), f"commit {commit[:12]} is not fetchable", NotAdopted)
        require(key_of(commit, self.repository)[1] == key, "key recomputed from the receipt's commit differs",
                NotAdopted)
        return {"run": run, "commit": commit, "url": str(meta.get("html_url") or "")}


def find_pass(forge, authenticator, key):
    """An authenticated earlier pass under this key, newest first, or None."""
    name = receipt_name(key)
    try:
        artifacts = forge.get("/actions/artifacts", {"name": name, "page": 1, "limit": 50})
        if isinstance(artifacts, dict):
            artifacts = artifacts.get("artifacts")
        require(isinstance(artifacts, list), "artifact listing is not a list", NotAdopted)
        found = sorted((a for a in artifacts if isinstance(a, dict) and a.get("name") == name
                        and type(a.get("run_id")) is int), key=lambda a: a["run_id"], reverse=True)
    except (UnitsError, NotAdopted, ValueError, TypeError) as error:
        print(f"gate receipt lookup unavailable: {type(error).__name__}: {error}")
        return None
    for artifact in found[:units.MAX_CANDIDATES]:
        try:
            return authenticator.authenticate_gate(artifact, key)
        except (UnitsError, NotAdopted, KeyError, TypeError, ValueError, AttributeError,
                OSError, subprocess.SubprocessError, zipfile.BadZipFile) as error:
            print(f"gate receipt from run {artifact['run_id']} not reused: {type(error).__name__}: {error}")
    return None


def command_lookup(args):
    try:
        commit, key = key_of(args.head)
    except (UnitsError, OSError, ValueError, subprocess.SubprocessError) as error:
        units.summarize([f"Fast Rust gate: no key for {args.head} ({type(error).__name__}: {error}); "
                         "the full gate runs."])
        units.emit("key", "")
        units.emit("reused", "false")
        return 0
    units.emit("key", key)
    found = None
    if os.environ.get("GITHUB_TOKEN"):
        # Whatever history holds, including an archive made to break a reader,
        # the answer to doubt is the full gate and never a failed lookup.
        try:
            forge = units.forge_from_environment()
            found = find_pass(forge, Authenticator(forge, int(os.environ.get("GITHUB_RUN_ID", "0"))), key)
        except Exception as error:
            print(f"gate receipt lookup failed: {type(error).__name__}: {error}")
    if found:
        where = f"[run {found['run']}]({found['url']})" if found["url"] else f"run {found['run']}"
        units.summarize([f"Fast Rust gate: reused. {where} passed Clippy at {found['commit'][:12]} on the same "
                         f"Rust inputs as {commit[:12]} (key {key[:16]}). Unless the format check below fails, "
                         "no compile VM is used."])
    else:
        units.summarize([f"Fast Rust gate: no earlier pass for {commit[:12]} (key {key[:16]}); the full gate runs."])
    units.emit("reused", "true" if found else "false")
    return 0


def command_record(args):
    """Write the receipt for the checkout the gate has just passed on."""
    commit, key = key_of("HEAD")
    require(args.key == key, "the lookup job computed another key for this checkout")
    # The gate read the checkout; the key describes the commit. They must be the
    # same files, with no extra source beside them. (Build output is ignored.)
    status = subprocess.run(["git", "status", "--porcelain", "--untracked-files=all"],
                            stdout=subprocess.PIPE, text=True, check=True).stdout.splitlines()
    changed = [line for line in status if not line.startswith("??")
               or line[3:].strip('"').startswith(("crates/", "vendor/", "tests/", ".cargo/"))]
    require(not changed, "the checkout differs from the commit the key describes: " + ", ".join(changed[:5]))
    units.write_json(RECEIPT, {"schema": SCHEMA, "producer": PRODUCER, "result": "pass", "key": key,
                               "commit": commit, "run": int(os.environ["GITHUB_RUN_ID"])})
    units.emit("name", receipt_name(key))
    return 0


def staged_key_unchanged(repository="."):
    """True only when something is staged and the index has HEAD's gate key.

    Comparing keys, not path names, means a deletion, a rename, or a file that
    Rust includes from outside its crate is judged the way the lane judges it.
    An index that equals HEAD is not a commit being made (the checks were run by
    hand), so it is never a reason to skip.
    """
    def git(*arguments, env=None):
        return subprocess.run(["git", "-C", str(repository), *arguments], check=True, env=env,
                              stdout=subprocess.PIPE, text=True).stdout.strip()

    tree = git("write-tree")
    if tree == git("rev-parse", "HEAD^{tree}"):
        return False
    # The key is read from a commit. This one is never referenced, and git
    # collects it; its identity is fixed so it needs no user configuration.
    identity = {f"GIT_{role}_{field}": value for role in ("AUTHOR", "COMMITTER")
                for field, value in (("NAME", "pre-commit"), ("EMAIL", "pre-commit@example.invalid"))}
    commit = git("commit-tree", "--no-gpg-sign", tree, "-m", "staged", env={**os.environ, **identity})
    return key_of(commit, repository)[1] == key_of("HEAD", repository)[1]


def command_staged(args):
    """Exit 0 to skip Cargo, 1 to run it. Doubt runs it."""
    try:
        unchanged = staged_key_unchanged()
    except (UnitsError, OSError, ValueError, subprocess.SubprocessError) as error:
        print(f"pre-commit: cannot compare Rust inputs ({type(error).__name__}: {error}); running Cargo.")
        return 1
    if not unchanged:
        return 1
    print("pre-commit: no staged change to a Rust input; skipping cargo fmt and Clippy.")
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n", 1)[0])
    commands = parser.add_subparsers(dest="command", required=True)
    lookup = commands.add_parser("lookup", help="look for an earlier pass on the same Rust inputs")
    lookup.add_argument("--head", default="HEAD")
    lookup.set_defaults(run=command_lookup)
    record = commands.add_parser("record", help="write this passed gate's receipt")
    record.add_argument("--key", required=True, help="the key the lookup job computed")
    record.set_defaults(run=command_record)
    staged = commands.add_parser("staged", help="exit 0 if the staged change leaves every Rust input alone")
    staged.set_defaults(run=command_staged)
    args = parser.parse_args(argv)
    try:
        return args.run(args)
    except UnitsError as error:
        print(f"::error::{error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
