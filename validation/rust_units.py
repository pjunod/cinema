"""Run the Rust unit tests a pull request can affect, once, across the fleet.

Four steps, one module (docs/ci/RUST-UNIT-FANOUT.md is the operating guide):

* ``select`` gives every unit crate a content key — a SHA-256 over the exact
  inputs its tests can observe (validation/rust-unit-inputs.toml defines
  them) — at the PR head and at the merge-base. A crate is due when the two
  keys differ. A change to a crate re-keys it and every crate that depends on
  it; a workspace-level input re-keys them all; anything else re-keys nothing.
* ``adopt`` looks up authenticated receipts for each due crate's head key.
  A test that already passed under that exact key — in any earlier run, on any
  branch — is not run again. A crate whose whole test listing passed is
  dropped. While only declared run-time reads differ from an earlier commit
  of the branch, its authenticated passes outside the reader set count too.
  Anything that cannot be authenticated runs again.
* ``plan`` / ``shard`` build one cargo-nextest archive of the due crates and
  run it in ``slice:i/N`` partitions on idle runners. A shard checkpoints each
  pass in its job log as it happens, so one that is killed keeps them.
* ``verdict`` / ``gate`` require a positive pass for every due case, either
  authenticated under the same key or executed in this run. Missing and
  skipped cases are incomplete; failures block promotion. ``baseline`` runs
  failures on the merge-base to diagnose their origin, never to waive them.

``devcheck-*`` run named crates' tests the same way in a development check
(plurx's compile.yml, dispatched by ``ci-fleet compile submit --units``) and
publish receipts under the same names, so ``adopt`` reuses those passes too.
"""

from __future__ import annotations

import argparse
import hashlib
from dataclasses import dataclass, field
import io
import json
import math
import os
from pathlib import Path, PurePosixPath
import posixpath
import re
import shutil
import subprocess
import sys
import tempfile
import time
import tomllib
import urllib.error
import urllib.parse
import urllib.request
import zipfile

from validation import crash_evidence, evidence
from validation.runner import matches


SCHEMA = 1
KEY_VERSION = "rust-units-key-v1"
WORKSPACE_KEY_VERSION = "rust-units-workspace-key-v1"
CONFIG = Path("validation/rust-unit-inputs.toml")
STATE = Path("target/rust-units")
JUNIT_REPORT = Path("target/nextest/ci/rust-units.xml")
# A shard's log is its evidence (validation/evidence.py): a checkpoint per test
# the moment nextest reports it passed, which a shard that dies before its
# report still leaves behind (RUST-UNIT-FANOUT.md §5a), then its report's frame.
FRAMES = evidence.Frames("rust-units")
EVIDENCE_CASE = FRAMES.case
EVIDENCE_END = FRAMES.end
EVIDENCE_PASS = FRAMES.passed
STREAM_ARGUMENTS = evidence.STREAM_ARGUMENTS
NEXTEST_VERSION = "0.9.151"
# Partitioning: one shard until a selection is worth splitting, then about this
# many tests per shard. A shard is the unit a timeout, a lost runner or a spot
# reclaim costs, so it stays small: a full run (about 10,500 tests) is about
# 15 shards of 10 to 16 minutes of tests on a 3-CPU runner. More shards than idle
# x64 `general` runners queue; short shards make that wait short. The cap only
# bounds the matrix and leaves the suite room to grow to 14,000 tests before
# shards do (docs/ci/RUST-UNIT-FANOUT.md §8 has the measurements).
TESTS_PER_SHARD = 700
MAX_SHARDS = 20
# One argument may not exceed Linux's MAX_ARG_STRLEN (128 KiB).
MAX_FILTER_BYTES = 96 * 1024
MAX_RECEIPT_BYTES = 8 * 1024 * 1024
# A run's own selection, pending, plan and workspace receipt: in workspace
# scope they name every test of the workspace, with each adopted pass's run.
MAX_STATE_BYTES = 64 * 1024 * 1024
MAX_CANDIDATES = 6
# First parents whose passes `adopt` may credit; each costs about a second of key hashing.
MAX_ANCESTORS = 8
# CI API requests one selection may spend on history. Authenticating a
# candidate run reads its verdict log and every shard log, so the cost of a
# run grows with the shard count: this covers a listing and MAX_CANDIDATES
# receipts for each of ten crates, from twenty distinct runs of MAX_SHARDS.
FORGE_BUDGET = 600
# Workspace scope looks up every unit crate, not the ten or so a change makes due.
WORKSPACE_FORGE_BUDGET = 3 * FORGE_BUDGET
JOB_SELECT = "Rust units: select"
JOB_ARCHIVE = "Rust units: build archive"
JOB_SHARD = "Rust units shard {index}"
JOB_VERDICT = "Rust units: verdict"
JOB_GATE = "Rust unit verdict"
SHARD_JOB = re.compile(r"Rust units shard [1-9][0-9]?")
JOB_RECHECK = "Rust units: second run of failures"
JOB_BASELINE = "Rust units: merge-base check of failures"
ARTIFACT_RECEIPT = "rust-units-{crate}-{key}"
ARTIFACT_SHARD = "rust-units-shard-{run}-{index}"
ARTIFACT_ARCHIVE = "rust-units-archive-{run}"
# Every unit crate's proof at one commit, from one workspace-scope run (§4b).
ARTIFACT_WORKSPACE = "rust-units-workspace-{run}"
SCOPES = ("selected", "workspace")
# Runs whose jobs may carry receipts, and the job ids (as the runner names them
# in a log's first line) that may publish or evidence one.
RECEIPT_WORKFLOWS = ("rust-units.yml", "main-fast-lane.yml", "ci.yml")
# A development check: one job of plurx's compile workflow, dispatched on main
# by `ci-fleet compile submit --units` (docs/ci/RUST-UNIT-FANOUT.md §4a).
COMPILE_WORKFLOW = "compile.yml"
# The features the lane's archive builds the unit workspace with (rust-units.yml,
# `make unit`). A development check builds the same features (devcheck-features).
LANE_FEATURES = ("plurxd/cluster",)
COMPILE_PATH = ".forgejo/workflows/compile.yml"
JOB_COMPILE = "compile"
# Workflows whose own jobs are the stage's, started only by dispatch, so those
# jobs log that event. The main lane and ci.yml call the stage instead, and a
# called job logs `workflow_call` even when its caller was dispatched (ci.yml
# runs 20732 and 20735). A job of ci.yml itself logs the dispatch, so one that
# only borrows a stage job's name is refused.
DISPATCHED_WORKFLOWS = ("rust-units.yml", COMPILE_WORKFLOW)
# ci.yml is not a key input (it changes far more often than the stage, and
# would re-key every crate), and any branch may dispatch it. A ci.yml run's
# evidence therefore counts only when the ci.yml that ran is byte-identical to
# the head's under test, as a development check's compile.yml must be.
CI_WORKFLOW = "ci.yml"
CI_PATH = ".forgejo/workflows/ci.yml"
COMPILE_ID = re.compile(r"[0-9]{8}T[0-9]{6}Z-[0-9a-f]{7}-[0-9a-f]{6}")
TASK_LINE = re.compile(r"received task \d+ of job (?:rust_units\.)?([A-Za-z0-9_-]+), "
                       r"triggered by event: (workflow_dispatch|workflow_call|pull_request)\b")
CRATE_NAME = re.compile(r"[a-z0-9][a-z0-9_-]{0,63}")
HEX64 = re.compile(r"[0-9a-f]{64}")
COMMIT = re.compile(r"[0-9a-f]{40}")
# Human-readable nextest output for merge-base diagnostics only. Newer
# releases may insert a "(done/total)" counter after the duration.
STATUS_LINE = re.compile(
    r"^\s*(PASS|LEAK|FAIL|SIGSEGV|SIGABRT|SIGKILL|SIGBUS|TIMEOUT|LEAK-FAIL|ABORT)"
    r" \[\s*[0-9.]+s\](?: \(\s*[0-9]+/\s*[0-9]+\))? (\S+) (\S.*?)\s*$")


# The current run cannot proceed; this fails the job. Malformed or
# self-contradicting evidence is one such case, so the two are one class.
UnitsError = evidence.EvidenceError


class NotAdopted(RuntimeError):
    """A historical receipt does not authenticate; its tests run again."""


def require(condition, message, error=UnitsError):
    if not condition:
        raise error(message)


def emit(name, value):
    """Write a step output (also printed, so a log shows every decision)."""
    text = value if isinstance(value, str) else json.dumps(value, sort_keys=True, separators=(",", ":"))
    require("\n" not in text, f"output {name} spans lines")
    print(f"{name}={text}")
    target = os.environ.get("GITHUB_OUTPUT")
    if target:
        with open(target, "a", encoding="utf-8") as stream:
            stream.write(f"{name}={text}\n")


def write_json(path, value):
    path = Path(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    temporary = path.with_name(path.name + ".tmp")
    temporary.write_text(json.dumps(value, sort_keys=True, indent=1) + "\n", encoding="utf-8")
    os.replace(temporary, path)


def read_json(path, limit=MAX_RECEIPT_BYTES):
    data = Path(path).read_bytes()
    require(len(data) <= limit, f"{path} exceeds {limit} bytes")
    return json.loads(data)


digest_lines = evidence.digest_lines


def archive_identity(path):
    """The archive's size and SHA-256, as the plan records them and a shard checks them."""
    digest, size = hashlib.sha256(), 0
    with open(path, "rb") as stream:
        for block in iter(lambda: stream.read(1 << 20), b""):
            digest.update(block)
            size += len(block)
    return {"bytes": size, "sha256": digest.hexdigest()}


def require_archive(plan, archive):
    """Refuse an archive that is not the one the plan was made from.

    The plan is the archive job's statement of what it built. A shard runs nothing from bytes
    that statement does not name: a cut-off download, or an archive from another build.
    """
    stated = plan.get("archive")
    require(isinstance(stated, dict) and set(stated) == {"bytes", "sha256"}
            and type(stated["bytes"]) is int and isinstance(stated["sha256"], str)
            and HEX64.fullmatch(stated["sha256"]),
            "the plan does not state its archive's size and SHA-256")
    size = Path(archive).stat().st_size
    require(size == stated["bytes"], f"the archive is {size} bytes; the plan states {stated['bytes']}")
    found = archive_identity(archive)["sha256"]
    require(found == stated["sha256"], f"the archive's SHA-256 is {found}; the plan states {stated['sha256']}")
    return found


# --------------------------------------------------------------------------
# A git tree, read without a checkout


class Tree:
    """Every tracked file of one commit: path -> (mode, blob id).

    Keys are computed from git objects, so the merge-base, the head and a
    historical receipt's commit are all read the same way, without checking
    anything out.
    """

    def __init__(self, revision, repository="."):
        self.repository = str(repository)
        self.commit = self._git("rev-parse", "--verify", f"{revision}^{{commit}}").decode().strip()
        listing = self._git("ls-tree", "-r", "-z", "--full-tree", self.commit)
        self.entries = {}
        for record in listing.split(b"\0"):
            if not record:
                continue
            meta, path = record.split(b"\t", 1)
            mode, kind, oid = meta.decode().split(" ")
            if kind == "blob":
                self.entries[path.decode("utf-8", "surrogateescape")] = (mode, oid)
        self.directories = set()
        for path in self.entries:
            parts = path.split("/")
            for end in range(1, len(parts)):
                self.directories.add("/".join(parts[:end]))
        self._blobs = {}

    def _git(self, *arguments, data=None):
        try:
            return subprocess.run(["git", "-C", self.repository, *arguments], input=data,
                                  stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                  check=True, timeout=120).stdout
        except subprocess.CalledProcessError as error:
            raise UnitsError(f"git {' '.join(arguments[:2])} failed: "
                             f"{error.stderr.decode(errors='replace').strip()[:300]}") from None

    def under(self, directory):
        prefix = directory.rstrip("/") + "/"
        return [path for path in self.entries if path.startswith(prefix)]

    def read(self, paths):
        """Blob contents for many paths in one `git cat-file --batch`."""
        wanted = [path for path in paths if path not in self._blobs]
        if wanted:
            request = "".join(self.entries[path][1] + "\n" for path in wanted).encode()
            output = self._git("cat-file", "--batch", data=request)
            offset = 0
            for path in wanted:
                header_end = output.index(b"\n", offset)
                _oid, _kind, size = output[offset:header_end].split(b" ")
                start = header_end + 1
                self._blobs[path] = output[start:start + int(size)]
                offset = start + int(size) + 1
        return {path: self._blobs[path] for path in paths}

    def text(self, path):
        return self.read([path])[path].decode("utf-8", "replace")


# --------------------------------------------------------------------------
# The workspace graph, from the manifests in the tree


@dataclass
class Crate:
    name: str
    directory: str
    # Workspace or external path dependencies by kind: normal, build, dev.
    deps: dict = field(default_factory=lambda: {"normal": set(), "build": set(), "dev": set()})
    external: set = field(default_factory=set)
    # The manifest's [features] table, its dependency keys that name members, and
    # the (member, feature) pairs its dependency specs turn on (any kind).
    features: dict = field(default_factory=dict)
    aliases: dict = field(default_factory=dict)
    requests: set = field(default_factory=set)


def _dependency_tables(manifest):
    for kind, table in (("normal", "dependencies"), ("build", "build-dependencies"),
                        ("dev", "dev-dependencies")):
        yield kind, manifest.get(table, {})
        for target in manifest.get("target", {}).values():
            yield kind, target.get(table, {})


def workspace(tree):
    """Workspace members with their path dependencies, from the tree's manifests.

    Only path dependencies matter: registry crates are pinned by Cargo.lock,
    which is an input of every crate.
    """
    root = tomllib.loads(tree.text("Cargo.toml"))
    section = root.get("workspace")
    require(isinstance(section, dict) and isinstance(section.get("members"), list),
            "Cargo.toml has no [workspace] members")
    member_dirs = []
    for pattern in section["members"]:
        if any(marker in pattern for marker in "*?["):
            member_dirs.extend(sorted(d for d in tree.directories
                                      if PurePosixPath(d).match(pattern)
                                      and f"{d}/Cargo.toml" in tree.entries))
        else:
            member_dirs.append(pattern.rstrip("/"))
    shared = section.get("dependencies", {})
    crates, by_dir = {}, {}
    manifests = {}
    for directory in member_dirs:
        path = f"{directory}/Cargo.toml"
        require(path in tree.entries, f"workspace member {directory} has no Cargo.toml")
        manifest = tomllib.loads(tree.text(path))
        name = manifest.get("package", {}).get("name")
        require(isinstance(name, str) and CRATE_NAME.fullmatch(name), f"{path}: invalid package name")
        require(name not in crates, f"duplicate workspace member {name}")
        crates[name] = Crate(name, directory)
        by_dir[directory] = name
        manifests[name] = manifest
        features = manifest.get("features", {})
        require(isinstance(features, dict), f"{path}: [features] must be a table")
        crates[name].features = features
    for name, manifest in manifests.items():
        crate = crates[name]
        path = f"{crate.directory}/Cargo.toml"
        for kind, table in _dependency_tables(manifest):
            for key, spec in table.items():
                if not isinstance(spec, dict):
                    continue
                inherited = {}
                if spec.get("workspace") is True:
                    inherited = shared.get(key, {})
                    inherited = inherited if isinstance(inherited, dict) else {}
                    relative, base = inherited.get("path"), ""
                else:
                    relative, base = spec.get("path"), crate.directory
                if not relative:
                    continue
                target = posixpath.normpath(posixpath.join(base, relative))
                if target in by_dir:
                    if by_dir[target] != name:
                        member = by_dir[target]
                        crate.deps[kind].add(member)
                        crate.aliases[key] = member
                        # activated_features follows weak `dep?/f` entries unconditionally.
                        require(not spec.get("optional") and not inherited.get("optional"),
                                f"{path}: member dependency {key} must not be optional")
                        wanted = [*inherited.get("features", ()), *spec.get("features", ())]
                        if spec.get("default-features", inherited.get("default-features", True)):
                            wanted.append("default")
                        crate.requests.update((member, f) for f in wanted)
                else:
                    crate.external.add(target)
    return crates


def closure(crates, name):
    """C, its normal/build/dev dependencies, and their normal/build closure.

    A dependency's own dev-dependencies are not compiled into C's tests.
    """
    first = crates[name]
    seen = {name}
    stack = sorted(first.deps["normal"] | first.deps["build"] | first.deps["dev"])
    while stack:
        current = stack.pop()
        if current in seen:
            continue
        seen.add(current)
        stack.extend(sorted(crates[current].deps["normal"] | crates[current].deps["build"]))
    return seen


def activated_features(crates, roots=LANE_FEATURES, excluded=()):
    """Each member's own features a lane build turns on: `--workspace --exclude
    <excluded> --features <roots>` with its tests, so every other member's
    dependency specs (dev-dependencies included) unify in their features too.

    Follows the manifests' [features] tables: `f` names another feature of the
    same crate, `dep/f` and `dep?/f` a member dependency's feature (a weak
    entry is followed too: workspace() refuses an optional member dependency),
    and `dep:x` or a non-member's feature activates nothing a member defines.
    """
    on = {}
    stack = []
    for root in roots:
        crate, _, feature = root.partition("/")
        require(crate in crates and feature in crates[crate].features,
                f"{root!r} is not a feature a workspace member defines")
        stack.append((crate, feature))
    for name in sorted(set(crates) - set(excluded)):
        stack.extend(sorted((m, f) for m, f in crates[name].requests if f in crates[m].features))
    while stack:
        crate, feature = stack.pop()
        if feature in on.setdefault(crate, set()):
            continue
        on[crate].add(feature)
        for entry in crates[crate].features.get(feature, ()):
            if entry.startswith("dep:"):
                continue
            if "/" not in entry:
                stack.append((crate, entry))
                continue
            key, _, theirs = entry.partition("/")
            member = crates[crate].aliases.get(key.removesuffix("?"))
            if member is not None and theirs in crates[member].features:
                stack.append((member, theirs))
    return on


def devcheck_features(crates, named, excluded=()):
    """`--features` values that give each named package the lane's features.

    `--features plurxd/cluster` is refused unless plurxd is selected, so a
    targeted check names, for each crate it selects, the crate's own features
    the lane's build turns on (plurxd-media-core/cluster, plurx-core/hiqlite-store,
    plurx-core/fixtures, ...), and those of each member it depends on directly
    (`dep/feature`, by its dependency key). A crate's own features reach only the
    dependencies they forward to: plurxd-media, plurx-support and plurx-compat-plex
    have no cluster feature, and without `plurx-core/hiqlite-store` their tests
    would build plurx-core without the lane's store. Members further down get what
    those forward, as in the lane. Build-dependencies are left alone: a
    command-line `dep/feature` does not reach a host-built copy alone.
    """
    on = activated_features(crates, excluded=excluded)
    values = set()
    for crate in named:
        values.update(f"{crate}/{feature}" for feature in on.get(crate, ()))
        direct = crates[crate].deps["normal"] | crates[crate].deps["dev"]
        for key, member in crates[crate].aliases.items():
            if member in direct:
                values.update(f"{key}/{feature}" for feature in on.get(member, ()))
    return sorted(values)


def reverse_dependents(crates, name):
    return {other for other in crates if name in closure(crates, other)}


# --------------------------------------------------------------------------
# Inputs and keys


@dataclass
class Config:
    excluded: tuple
    harness: tuple
    exempt: tuple
    dynamic: tuple
    serial_ignored: dict

    @classmethod
    def load(cls, text):
        data = tomllib.loads(text)
        require(data.get("version") == 1, "rust-unit-inputs.toml must have version = 1")
        dynamic = []
        for index, site in enumerate(data.get("dynamic", [])):
            require(set(site) == {"crate", "file", "function", "reads", "tests", "reason"},
                    f"dynamic[{index}] must have exactly crate, file, function, reads, tests, reason")
            require(isinstance(site["reads"], list) and all(isinstance(r, str) for r in site["reads"])
                    and isinstance(site["tests"], list) and all(isinstance(r, str) for r in site["tests"])
                    and (site["tests"] or not site["reads"])
                    and isinstance(site["reason"], str) and site["reason"].strip(),
                    f"dynamic[{index}] needs reads, the tests that perform them, and a reason")
            dynamic.append(site)
        serial = {}
        for index, entry in enumerate(data.get("serial_ignored", [])):
            require(set(entry) == {"crate", "tests"} and isinstance(entry["tests"], list),
                    f"serial_ignored[{index}] must have exactly crate and tests")
            serial.setdefault(entry["crate"], []).extend(entry["tests"])
        return cls(tuple(data.get("excluded_crates", [])), tuple(data.get("harness", [])),
                   tuple(data.get("exempt", [])), tuple(dynamic), serial)


LITERAL = re.compile(r'"((?:[^"\\\n]|\\.)*)"')
DYNAMIC_ROOT = re.compile(r"\.parent\(\)|\.ancestors\(\)|\.pop\(\)")
FUNCTION = re.compile(r"\bfn\s+([A-Za-z_][A-Za-z0-9_]*)")


def rust_sources(tree, crate):
    return sorted(p for p in tree.under(crate.directory) if p.endswith(".rs"))


def literal_references(tree, crate):
    """Tracked paths outside the crate named through `../` in a string literal.

    Each literal is resolved against both the file's directory (include_str!)
    and the manifest directory (concat!(env!("CARGO_MANIFEST_DIR"), ..) and
    run-time joins, since tests run with the package as working directory).
    A false match only adds an input; it can never remove one.
    """
    found = set()
    sources = rust_sources(tree, crate)
    for path, data in tree.read(sources).items():
        text = data.decode("utf-8", "replace")
        if "../" not in text:
            continue
        for match in LITERAL.finditer(text):
            value = match.group(1)
            if "../" not in value:
                continue
            for base in (posixpath.dirname(path), crate.directory):
                target = posixpath.normpath(posixpath.join(base, value.lstrip("/")))
                if target.startswith("..") or target == crate.directory \
                        or target.startswith(crate.directory + "/"):
                    continue
                if target in tree.entries or target in tree.directories:
                    found.add(target)
    return found


def dynamic_sites(tree, crate):
    """(file, function) of each run-time workspace walk the scanner cannot follow."""
    sites = set()
    for path, data in tree.read(rust_sources(tree, crate)).items():
        lines = data.decode("utf-8", "replace").split("\n")
        for number, line in enumerate(lines):
            if "CARGO_MANIFEST_DIR" not in line or "include" in line:
                continue
            if not DYNAMIC_ROOT.search("\n".join(lines[number:number + 5])):
                continue
            function = "?"
            for back in range(number, -1, -1):
                found = FUNCTION.search(lines[back])
                if found:
                    function = found.group(1)
                    break
            sites.add((path, function))
    return sites


def shared_manifest_keys(tree, crates, config):
    """Remove redundant feature forwarding only from the workspace-wide contribution.

    The archive builds every included member's test targets together. For a
    direct dependency used normally and in tests, its unconditional dev feature
    is already enabled. A new forwarding edge to that feature cannot enable
    anything else. This proof does not apply to host builds under resolver 2.
    """
    if tomllib.loads(tree.text("Cargo.toml"))["workspace"].get("resolver") != "2":
        return {}
    manifests = {n: tomllib.loads(tree.text(c.directory + "/Cargo.toml"))
                 for n, c in crates.items()}
    host = {n for n, m in manifests.items()
            if m.get("lib", {}).get("proc-macro") or m.get("lib", {}).get("proc_macro")
            or any("proc-macro" in m.get("lib", {}).get(field, [])
                   for field in ("crate-type", "crate_type"))}
    for crate in crates.values():
        host.update(crate.deps["build"])
    host = {member for root in host for member in closure(crates, root)}
    result = {}
    for name, manifest in manifests.items():
        crate = crates[name]
        path = crate.directory + "/Cargo.toml"
        lib = manifest.get("lib", {})
        features = manifest.get("features", {})
        if (name in config.excluded or name in host or not features
                or matches(path, config.harness) or not crate.directory.startswith("crates/")
                or manifest["package"].get("autolib") is False
                or not lib.get("test", True) or "path" in lib or "required-features" in lib
                or crate.directory + "/src/lib.rs" not in tree.entries):
            continue
        redundant = set()
        for dep in crate.deps["normal"] & crate.deps["dev"]:
            normal = manifest.get("dependencies", {}).get(dep)
            dev = manifest.get("dev-dependencies", {}).get(dep)
            if not all(isinstance(d, dict) and set(d) <= {"path", "features"}
                       and d.get("path") == "../" + dep for d in (normal, dev)):
                continue
            if (dep in config.excluded or dep in host or crates[dep].directory != "crates/" + dep
                    or posixpath.dirname(crate.directory) != "crates"
                    or dep in manifest.get("build-dependencies", {})
                    or any(dep in deps for t in manifest.get("target", {}).values()
                           for _, deps in _dependency_tables(t))
                    or not isinstance(dev.get("features"), list)):
                continue
            redundant.update(f"{dep}/{feature}" for feature in dev["features"])
        if not redundant:
            continue
        # Keep all bytes outside simple feature arrays. Verify the edit
        # against parsed TOML to reject lookalikes in strings or other tables.
        source = tree.text(path)
        canonical = source
        for feature, edges in features.items():
            if not isinstance(edges, list) or not all(isinstance(e, str) for e in edges):
                continue
            pattern = rf"(?m)^{re.escape(feature)}[ \t]*=[ \t]*(\[[^\]\r\n]*\])"
            arrays = list(re.finditer(pattern, canonical))
            if len(arrays) != 1:
                continue
            start, end = arrays[0].span(1)
            kept = [edge for edge in edges if edge not in redundant]
            canonical = canonical[:start] + json.dumps(kept) + canonical[end:]
            features[feature] = kept
        try:
            if tomllib.loads(canonical) != manifest:
                continue
        except tomllib.TOMLDecodeError:
            continue
        result[path] = "unified-" + hashlib.sha256(canonical.encode()).hexdigest()
    return result


class Keys:
    """Content keys for every unit crate of one tree."""

    def __init__(self, tree, config):
        self.tree, self.config = tree, config
        self.crates = workspace(tree)
        self.units = sorted(name for name in self.crates if name not in config.excluded)
        shared = []
        for path in self.tree.entries:
            if matches(path, config.harness):
                shared.append(path)
            elif not path.startswith("crates/") and not matches(path, config.exempt):
                shared.append(path)
        # Archive compilation uses --workspace, so Cargo unifies dependency
        # features from every member. A dependent's manifest can change the
        # features compiled into a dependency even when that dependency's own
        # source closure did not change. Keep all member manifests shared.
        self.shared = set(shared) | {
            crate.directory + "/Cargo.toml" for crate in self.crates.values()
        }
        self._own = {}
        self.unified = shared_manifest_keys(tree, self.crates, config)

    def own_inputs(self, name):
        """Inputs a crate contributes to every crate whose closure holds it."""
        if name not in self._own:
            crate = self.crates[name]
            paths = set(self.tree.under(crate.directory))
            references = literal_references(self.tree, crate)
            for directory in crate.external:
                references.add(directory)
            for target in references:
                if target in self.tree.entries:
                    paths.add(target)
                else:
                    paths.update(self.tree.under(target))
            self._own[name] = paths
        return self._own[name]

    def dynamic_inputs(self, name):
        """What the crate's own declared test-time workspace walks read.

        These are reads made by named tests of this crate, so they belong to
        this crate's key only (no other crate links its tests) and, when they
        are all that changed, only those tests are due.
        """
        paths = set()
        for site in self.config.dynamic:
            if site["crate"] == name:
                for pattern in site["reads"]:
                    paths.update(p for p in self.tree.entries if matches(p, (pattern,)))
        return paths

    def dynamic_tests(self, name):
        return sorted({test for site in self.config.dynamic if site["crate"] == name and site["reads"]
                       for test in site["tests"]})

    def direct_inputs(self, name, dynamic=True):
        paths = set()
        for member in closure(self.crates, name):
            paths |= self.own_inputs(member)
        if dynamic:
            paths |= self.dynamic_inputs(name)
        return paths

    def inputs(self, name, dynamic=True):
        return self.shared | self.direct_inputs(name, dynamic)

    def contributions(self, name, dynamic=True):
        # Direct inputs win even if the same path also contributes globally.
        direct = self.direct_inputs(name, dynamic)
        entries = {path: self.tree.entries[path] for path in self.shared | direct}
        for path, key in self.unified.items():
            if path not in direct:
                entries[path] = (entries[path][0], key)
        return entries

    def key(self, name, dynamic=True):
        lines = [KEY_VERSION, f"crate {name}"]
        for path, (mode, oid) in sorted(self.contributions(name, dynamic).items()):
            lines.append(f"{mode} {oid} {path}")
        return digest_lines(lines)

    def workspace_key(self):
        """One key over every workspace member's inputs: all the code a workspace build can run.

        A crate's key covers what its tests can observe. A job that builds the
        workspace also runs every other member's build scripts and proc macros,
        so evidence produced in that job is only as trustworthy as all of them.
        """
        paths = set()
        for name in self.crates:
            paths |= self.inputs(name)
        lines = [WORKSPACE_KEY_VERSION]
        for path in sorted(paths):
            mode, oid = self.tree.entries[path]
            lines.append(f"{mode} {oid} {path}")
        return digest_lines(lines)

    def all_keys(self):
        return {name: self.key(name) for name in self.units}


def dynamic_site_drift(keys):
    """(undeclared, stale) run-time workspace walks versus the declarations."""
    found = set()
    for name, crate in keys.crates.items():
        if name in keys.config.excluded:
            continue
        found |= {(name, path, function) for path, function in dynamic_sites(keys.tree, crate)}
    declared = {(site["crate"], site["file"], site["function"]) for site in keys.config.dynamic}
    return sorted(found - declared), sorted(declared - found)


def changed_inputs(head, base, name, limit=5):
    """A few input paths that differ, to say why a crate is due."""
    if name not in base.crates:
        return ["(crate is new)"]
    now, before = head.contributions(name), base.contributions(name)
    changed = sorted(p for p in now.keys() | before.keys() if now.get(p) != before.get(p))
    return changed[:limit] + ([f"... {len(changed) - limit} more"] if len(changed) > limit else [])


def selection(head_rev, base_rev, repository=".", config=None, scope="selected"):
    """Each unit crate's key at head and merge-base, and whether its tests are due.

    In ``workspace`` scope every unit crate is due, whole: a workspace receipt
    (§4b) proves every test at the head, so nothing is narrowed to the change.
    The merge-base comparison still runs, as the diagnosis of what changed.
    """
    require(scope in SCOPES, f"unknown scope {scope!r}")
    head_tree = Tree(head_rev, repository)
    config = config or Config.load(head_tree.text(str(CONFIG)))
    head = Keys(head_tree, config)
    base_tree = Tree(base_rev, repository)
    try:
        base = Keys(base_tree, config)
        base_error = None
    except (UnitsError, tomllib.TOMLDecodeError, KeyError) as error:
        base, base_error = None, str(error)
    crates = {}
    for name in head.units:
        key = head.key(name)
        base_key = base.key(name) if base and name in base.crates else None
        changed = key != base_key
        reason = (changed_inputs(head, base, name) if base and changed
                  else [f"merge-base workspace unreadable: {base_error}"] if changed else [])
        # When only declared test-time reads changed, only those tests are due.
        only = None
        if scope == "selected" and changed and base_key is not None \
                and head.key(name, False) == base.key(name, False):
            only = head.dynamic_tests(name)
        if scope == "workspace" and not changed:
            reason = ["unchanged since the merge-base; due in workspace scope"]
        crates[name] = {"key": key, "base_key": base_key, "due": changed or scope == "workspace",
                        "only": only, "reason": reason}
    doc = {"schema": SCHEMA, "head": head_tree.commit, "base": base_tree.commit,
           "workspace": head.workspace_key(), "crates": crates}
    if scope == "workspace":
        doc["scope"] = scope
    return doc


# --------------------------------------------------------------------------
# Receipts: authenticated per-test outcomes under a crate key


def receipt_name(crate, key):
    require(CRATE_NAME.fullmatch(crate) and HEX64.fullmatch(key), "invalid receipt identity")
    return ARTIFACT_RECEIPT.format(crate=crate, key=key)


def validate_receipt(receipt, crate, key):
    require(isinstance(receipt, dict) and receipt.get("schema") == SCHEMA
            and receipt.get("producer") == "validation.rust_units", "not a rust_units receipt", NotAdopted)
    require(receipt.get("crate") == crate and receipt.get("key") == key, "receipt names another crate or key",
            NotAdopted)
    for field_name in ("passed", "failed"):
        values = receipt.get(field_name)
        require(isinstance(values, list) and all(isinstance(v, str) and " " in v for v in values)
                and len(values) == len(set(values)), f"receipt {field_name} is malformed", NotAdopted)
    require(not set(receipt["passed"]) & set(receipt["failed"]), "a test both passed and failed", NotAdopted)
    jobs = receipt.get("evidence_jobs")
    require(isinstance(jobs, list) and jobs and all(isinstance(j, str) for j in jobs),
            "receipt names no evidence jobs", NotAdopted)
    listing = receipt.get("listing")
    require(listing is None or (isinstance(listing, dict) and isinstance(listing.get("count"), int)
                                and HEX64.fullmatch(str(listing.get("sha256")))),
            "receipt listing is malformed", NotAdopted)
    require(COMMIT.fullmatch(str(receipt.get("commit"))) and isinstance(receipt.get("run"), int),
            "receipt has no run identity", NotAdopted)


def baseline_outcomes(log):
    """Read nextest console statuses for diagnostic merge-base classification."""
    outcomes = {}
    for line in log.splitlines():
        # Forgejo prefixes each line with an RFC 3339 timestamp.
        line = re.sub(r"^\d{4}-\d\d-\d\dT[0-9:.]+Z ", "", line)
        found = STATUS_LINE.match(line)
        if found:
            status, binary, test = found.groups()
            # LEAK is a pass whose test left handles open (nextest's default).
            outcomes[f"{binary} {test}"] = "PASS" if status in ("PASS", "LEAK") else "FAIL"
    return outcomes


def logged_seconds(log):
    """How long each test took, from the same nextest status lines."""
    line = re.compile(r"(?m)^(?:\d{4}-\d\d-\d\dT[0-9:.]+Z )? *[A-Z]+ \[ *([0-9.]+)s\] (?:\( *\d+/\d+\) )?(\S+ \S+)$")
    return {test: seconds for seconds, test in line.findall(log)}


merge_outcomes = evidence.merge_outcomes
verify_exit = evidence.verify_exit
evidence_digest = evidence.digest


def logged_outcomes(log, standalone=True):
    """Outcomes a shard job's log proves (`evidence.Frames.outcomes`)."""
    return FRAMES.outcomes(log, standalone)


class Forge:
    """The CI API, read with the job token. Only GETs; bounded responses."""

    def __init__(self, root, repository, token, budget=FORGE_BUDGET):
        parsed = urllib.parse.urlsplit(root)
        require(parsed.scheme in ("http", "https") and parsed.hostname and not parsed.username
                and not parsed.query, "invalid CI API origin")
        require(re.fullmatch(r"[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+", repository), "invalid repository slug")
        require(token, "no CI token: receipts cannot be read")
        self.root = root.rstrip("/") + "/repos/" + repository
        self.token = token
        self.budget = budget

    def bytes(self, path, query=None, limit=MAX_RECEIPT_BYTES):
        require(self.budget > 0, "CI API request budget exhausted", NotAdopted)
        self.budget -= 1
        require(path.startswith("/") and ".." not in path and re.fullmatch(r"[A-Za-z0-9_./-]+", path),
                "unsafe API path")
        url = self.root + path + ("?" + urllib.parse.urlencode(query) if query else "")
        request = urllib.request.Request(url, headers={"Authorization": "token " + self.token})
        opener = urllib.request.build_opener(_NoCredentialRedirect())
        try:
            with opener.open(request, timeout=30) as response:
                data = response.read(limit + 1)
        except urllib.error.HTTPError as error:
            raise NotAdopted(f"HTTP {error.code} at {path}") from None
        except OSError as error:
            raise NotAdopted(f"{type(error).__name__} at {path}") from None
        require(len(data) <= limit, f"response from {path} exceeds its bound", NotAdopted)
        return data

    def get(self, path, query=None):
        return json.loads(self.bytes(path, query))


class _NoCredentialRedirect(urllib.request.HTTPRedirectHandler):
    """Artifact downloads may redirect to signed storage; the token stays home."""

    def redirect_request(self, request, fp, code, msg, headers, newurl):
        parsed = urllib.parse.urlsplit(newurl)
        require(parsed.scheme in ("http", "https") and not parsed.username, "unsafe redirect", NotAdopted)
        return urllib.request.Request(newurl)


def forge_from_environment(budget=FORGE_BUDGET):
    return Forge(os.environ["GITHUB_API_URL"], os.environ["GITHUB_REPOSITORY"],
                 os.environ.get("GITHUB_TOKEN", ""), budget)


def ensure_commit(commit, repository="."):
    """Make a historical receipt's commit readable, or say it cannot be."""
    def present():
        return subprocess.run(["git", "-C", repository, "cat-file", "-e", commit + "^{commit}"],
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL).returncode == 0
    if present():
        return True
    token = os.environ.get("GITHUB_TOKEN")
    if token:
        import base64
        auth = base64.b64encode(f"x-access-token:{token}".encode()).decode()
        try:
            subprocess.run(["git", "-C", repository, "-c", f"http.extraheader=AUTHORIZATION: basic {auth}",
                            "fetch", "--quiet", "--no-tags", "origin", commit],
                           stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=120)
        except subprocess.TimeoutExpired:
            # Historical evidence is optional. A timed-out fetch cannot
            # authenticate its commit, so the current tests must run instead.
            return False
    return present()


def unzip_receipt(data):
    with zipfile.ZipFile(io.BytesIO(data)) as archive:
        members = archive.infolist()
        require(len(members) == 1 and members[0].filename == "receipt.json"
                and members[0].file_size <= MAX_RECEIPT_BYTES, "unexpected receipt archive", NotAdopted)
        return json.loads(archive.read(members[0]))


class Authenticator:
    """Checks one historical receipt against what the forge itself recorded.

    A receipt is the producer's claim. It is adopted only when the forge
    confirms the run belongs to this repository and was for the receipt's
    commit, the publishing job uploaded exactly that artifact, every adopted
    pass appears in a completed JUnit evidence frame in a named shard's log,
    and the key — recomputed by *this* code from the receipt's commit —
    equals the key being looked up. Because the key covers this module, the
    workflow and the CI image, a run whose harness differs can never match.
    """

    def __init__(self, forge, current_run, config, repository=".", workspace_key=None, head=None):
        self.forge, self.current_run, self.config = forge, current_run, config
        self.repository = repository
        # The commit under test: a ci.yml run counts only if it ran this commit's ci.yml.
        self.head = head
        # The workspace key of the head being tested: a development check's
        # receipt is adopted only when everything its job built is this code.
        self.workspace_key = workspace_key
        self._keys = {}
        self._jobs = {}
        self._logs = {}
        self._outcomes = {}
        self._workflows = {}

    def keys_at(self, commit):
        if commit not in self._keys:
            require(ensure_commit(commit, self.repository), f"commit {commit[:12]} is not fetchable", NotAdopted)
            tree = Tree(commit, self.repository)
            self._keys[commit] = Keys(tree, self.config)
        return self._keys[commit]

    def key_at(self, commit, crate):
        keys = self.keys_at(commit)
        require(crate in keys.units, f"{crate} is not a unit crate at {commit[:12]}", NotAdopted)
        return keys.key(crate)

    def blob_at(self, commit, path):
        require(ensure_commit(commit, self.repository), f"commit {commit[:12]} is not fetchable", NotAdopted)
        found = subprocess.run(["git", "-C", self.repository, "rev-parse", "--verify", "-q", f"{commit}:{path}"],
                               stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
        require(found.returncode == 0, f"{path} is absent at {commit[:12]}", NotAdopted)
        return found.stdout.strip()

    def dispatched_inputs(self, meta):
        """A development check's request, as the forge itself recorded the dispatch."""
        require(meta.get("trigger_event") == "workflow_dispatch" and meta.get("prettyref") == "main",
                "a development check is a dispatch of main's compile workflow", NotAdopted)
        try:
            payload = json.loads(meta.get("event_payload") or "")
        except (TypeError, ValueError):
            payload = None
        require(isinstance(payload, dict) and payload.get("ref") == "refs/heads/main"
                and isinstance(payload.get("inputs"), dict), "the dispatch payload is unreadable", NotAdopted)
        inputs = payload["inputs"]
        require(COMPILE_ID.fullmatch(str(inputs.get("id"))) and inputs.get("source") == "refs/compile/" + inputs["id"]
                and COMMIT.fullmatch(str(inputs.get("commit"))), "the dispatch names no snapshot", NotAdopted)
        require(not str(inputs.get("command") or "").strip(),
                "a compile request that ran a command is not a development check", NotAdopted)
        units = str(inputs.get("units") or "").split()
        require(units and all(CRATE_NAME.fullmatch(u) for u in units), "the dispatch named no unit crates",
                NotAdopted)
        return inputs, units

    def development_check(self, meta, receipt, run, name, crate):
        """The compile job published this receipt for the snapshot the forge dispatched it on."""
        inputs, units = self.dispatched_inputs(meta)
        require(inputs.get("units_scope") == "workspace",
                "the development check did not use the lane's workspace feature selection", NotAdopted)
        require(receipt["commit"] == inputs["commit"], "receipt commit is not the dispatched snapshot", NotAdopted)
        require(crate in units, f"the development check did not name {crate}", NotAdopted)
        # The check built the whole workspace and ran every named crate's tests
        # in the job that wrote this evidence, so all of that code must be the
        # code under test, not only this crate's closure.
        require(self.workspace_key is not None
                and self.keys_at(receipt["commit"]).workspace_key() == self.workspace_key,
                "the checked workspace differs from the head's (only an identical workspace adopts a check)",
                NotAdopted)
        require(receipt.get("publisher") == JOB_COMPILE and receipt["evidence_jobs"] == [JOB_COMPILE],
                "receipt names jobs that cannot publish or evidence one", NotAdopted)
        # The workflow that ran is main's at dispatch; the key covers the
        # snapshot's copy. Only when they are the same file does the key
        # describe the harness that produced the evidence.
        require(COMMIT.fullmatch(str(meta.get("commit_sha"))) and
                self.blob_at(meta["commit_sha"], COMPILE_PATH) == self.blob_at(receipt["commit"], COMPILE_PATH),
                "the compile workflow that ran is not the snapshot's", NotAdopted)
        job = self.job(run, JOB_COMPILE, {"success", "failure"}, JOB_COMPILE)
        require(self.log(job["id"]).count(f"Artifact {name} has been successfully uploaded!") >= 1,
                "the publishing job's log does not show this upload", NotAdopted)
        return [(job, False)]

    def same_ci_workflow(self, meta, run):
        """A ci.yml run ran the head's own ci.yml (CI_WORKFLOW above)."""
        if self._workflows[run] != CI_WORKFLOW:
            return
        require(self.head is not None and COMMIT.fullmatch(str(meta.get("commit_sha")))
                and self.blob_at(meta["commit_sha"], CI_PATH) == self.blob_at(self.head, CI_PATH),
                "the ci.yml that ran is not the head's", NotAdopted)

    def lane_run(self, meta, receipt, run, name):
        require(receipt["commit"] == meta.get("commit_sha"), "receipt run/commit disagree with the forge", NotAdopted)
        self.same_ci_workflow(meta, run)
        require(receipt.get("publisher") == JOB_VERDICT and all(
            re.fullmatch(r"Rust units shard [1-9][0-9]?", job) for job in receipt["evidence_jobs"]),
            "receipt names jobs that cannot publish or evidence one", NotAdopted)
        publisher = self.job(run, JOB_VERDICT, {"success", "failure"}, "verdict")
        require(self.log(publisher["id"]).count(f"Artifact {name} has been successfully uploaded!") >= 1,
                "the publishing job's log does not show this upload", NotAdopted)
        return [(self.job(run, job_name, {"success", "failure"}, "shard"), True)
                for job_name in receipt["evidence_jobs"]]

    def jobs(self, run):
        if run not in self._jobs:
            jobs = self.forge.get(f"/actions/runs/{run}/jobs", {"page": 1, "limit": 50})
            require(isinstance(jobs, list), "job listing is not a list", NotAdopted)
            self._jobs[run] = jobs
        return self._jobs[run]

    def log(self, job_id):
        if job_id not in self._logs:
            self._logs[job_id] = self.forge.bytes(f"/actions/jobs/{job_id}/logs", limit=32 * 1024 * 1024
                                                  ).decode("utf-8", "replace")
        return self._logs[job_id]

    def job(self, run, name, statuses, job_id):
        """The one job of that name, terminal, and run as the stage's own job id."""
        # Forgejo appends the matrix values to a dispatched matrix job's name.
        found = [job for job in self.jobs(run) if isinstance(job.get("name"), str)
                 and re.fullmatch(re.escape(name) + r"(?: \([^()]*\))?", job["name"])]
        require(len(found) == 1, f"run {run} has {len(found)} jobs named {name!r}", NotAdopted)
        require(found[0].get("status") in statuses, f"{name!r} in run {run} is {found[0].get('status')}",
                NotAdopted)
        head = self.log(found[0]["id"])[:4096]
        task = TASK_LINE.search(head)
        require(task is not None and task.group(1) == job_id and (task.group(2) == "workflow_dispatch") ==
                (self._workflows[run] in DISPATCHED_WORKFLOWS),
                f"{name!r} in run {run} was not the stage's {job_id} job", NotAdopted)
        return found[0]

    def authenticate(self, artifact, crate, key):
        name = receipt_name(crate, key)
        run = artifact.get("run_id")
        require(artifact.get("name") == name and isinstance(run, int) and 0 < run
                and artifact.get("expired") is False, "artifact identity mismatch", NotAdopted)
        require(run != self.current_run, "the current run is not history", NotAdopted)
        meta = self.forge.get(f"/actions/runs/{run}")
        require(meta.get("id") == run, "run identity mismatch", NotAdopted)
        workflow = meta.get("workflow_id")
        require(workflow in RECEIPT_WORKFLOWS + (COMPILE_WORKFLOW,), "run is not of the stage's workflows",
                NotAdopted)
        self._workflows[run] = workflow
        size = artifact.get("size_in_bytes")
        require(isinstance(size, int) and 0 < size <= MAX_RECEIPT_BYTES, "artifact size out of bounds", NotAdopted)
        receipt = unzip_receipt(self.forge.bytes(f"/actions/artifacts/{artifact['id']}/zip"))
        validate_receipt(receipt, crate, key)
        require(receipt["run"] == run, "receipt run disagrees with the forge", NotAdopted)
        if workflow == COMPILE_WORKFLOW:
            evidence = self.development_check(meta, receipt, run, name, crate)
        else:
            evidence = self.lane_run(meta, receipt, run, name)
        require(self.key_at(receipt["commit"], crate) == key,
                "key recomputed from the receipt's commit differs", NotAdopted)
        logged = {}
        for job, standalone in evidence:
            job_id = job["id"]
            if job_id not in self._outcomes:
                self._outcomes[job_id] = logged_outcomes(self.log(job_id), standalone)
            merge_outcomes(logged, self._outcomes[job_id])
        passed = {test for test in receipt["passed"] if logged.get(test) == "PASS"}
        failed = {test for test in receipt["failed"] if logged.get(test) == "FAIL"}
        return {"run": run, "workflow": workflow, "commit": receipt["commit"], "listing": receipt.get("listing"),
                "passed": passed, "failed": failed, "unproven": len(receipt["passed"]) - len(passed)}


def history(forge, authenticator, crate, key):
    """Union of authenticated outcomes for one crate key across earlier runs."""
    name = receipt_name(crate, key)
    try:
        artifacts = forge.get("/actions/artifacts", {"name": name, "page": 1, "limit": 50})
        if isinstance(artifacts, dict):
            artifacts = artifacts.get("artifacts")
        require(isinstance(artifacts, list), "artifact listing is not a list", NotAdopted)
        # Malformed metadata is never evidence, and must not turn mixed
        # run-id types into a sorting error before authentication starts.
        artifacts = sorted((a for a in artifacts if isinstance(a, dict) and a.get("name") == name
                            and type(a.get("run_id")) is int and a["run_id"] > 0),
                           key=lambda a: a["run_id"], reverse=True)
    except (NotAdopted, ValueError, TypeError) as error:
        print(f"{crate}: receipt lookup unavailable ({type(error).__name__}); its tests run")
        return {"passed": set(), "failed": set(), "listings": [], "runs": [], "sources": {}, "listed": [],
                "complete": False}
    passed, failed, listings, runs, sources, listed = set(), set(), [], [], {}, []
    complete = len(artifacts) <= MAX_CANDIDATES
    for artifact in artifacts[:MAX_CANDIDATES]:
        try:
            outcome = authenticator.authenticate(artifact, crate, key)
        except (NotAdopted, UnitsError, KeyError, TypeError, ValueError, zipfile.BadZipFile) as error:
            print(f"{crate}: receipt from run {artifact.get('run_id')} not adopted — "
                  f"{type(error).__name__}: {error}; its tests run")
            complete = False
            continue
        passed |= outcome["passed"]
        failed |= outcome["failed"]
        runs.append(outcome["run"])
        # Newest run first: each pass is attributed to the latest run proving it.
        for test in outcome["passed"]:
            sources.setdefault(test, outcome["run"])
        if outcome["listing"]:
            listings.append(outcome["listing"])
            listed.append((outcome["run"], outcome["listing"]))
        note = f", {outcome['unproven']} claimed passes not in its logs" if outcome["unproven"] else ""
        source = ("development check (compile) run" if outcome.get("workflow") == COMPILE_WORKFLOW
                  else "run")
        print(f"{crate}: adopted {len(outcome['passed'])} passes from {source} {outcome['run']} "
              f"at {outcome['commit'][:12]}{note}")
    # A pass recorded anywhere under this key outranks a failure elsewhere:
    # every test only has to pass once on these exact inputs.
    # ``complete`` is false when a receipt could not be read: a failure under
    # this key may then be unknown.
    return {"passed": passed, "failed": failed - passed, "listings": listings, "runs": runs,
            "sources": sources, "listed": listed, "complete": complete}


class Ancestors:
    """Keys of a head's nearest first parents, read only as far as a crate needs."""

    def __init__(self, tree, config):
        self.tree, self.config, self.keys, self.commits = tree, config, [], None

    def __iter__(self):
        if self.commits is None:
            self.commits = self.tree._git("rev-list", "--first-parent", f"--max-count={MAX_ANCESTORS + 1}",
                                          self.tree.commit).decode().split()[1:]
        for index, commit in enumerate(self.commits):
            if index == len(self.keys):
                try:
                    self.keys.append(Keys(Tree(commit, self.tree.repository), self.config))
                except (UnitsError, KeyError, tomllib.TOMLDecodeError):
                    print(f"No usable unit keys at {commit[:12]}; earlier passes stop there")
                    del self.commits[index:]
                    return
            yield self.keys[index]


def previous_passes(forge, authenticator, crate, current_keys, ancestors):
    """(passes, runs) of non-readers from commits that differ solely in run-time reads.

    A run publishes only what it ran itself, so the passes a commit reused are
    still found under the older key that produced them. A failure on a nearer
    commit outranks an older pass. The walk ends at the first commit whose
    static inputs differ or whose receipts cannot all be read.
    """
    readers = set(current_keys.dynamic_tests(crate))
    passed, failed, runs = set(), set(), []
    if not readers:
        return passed, runs
    static = current_keys.key(crate, dynamic=False)
    seen = {current_keys.key(crate)}
    for keys in ancestors:
        if crate not in keys.units or keys.key(crate, dynamic=False) != static:
            break
        key = keys.key(crate)
        if key in seen:
            continue
        seen.add(key)
        # The old full key authenticates the original evidence. Never credit a
        # previous listing or a test that could have observed the modified files.
        found = history(forge, authenticator, crate, key)
        passed |= {case for case in found["passed"] - failed if case.split(" ", 1)[1] not in readers}
        failed |= found["failed"]
        runs += found["runs"]
        if not found["complete"]:
            break
    return passed, runs


def matching_listing(listing_options, passed):
    """The listing `passed` covers exactly, or None."""
    for listing in listing_options:
        if listing["count"] == len(passed) and listing["sha256"] == digest_lines(sorted(passed)):
            return listing
    return None


def fully_passed(listing_options, passed):
    return matching_listing(listing_options, passed) is not None


# --------------------------------------------------------------------------
# Plan: which tests each shard runs


def nextest_suites(listing):
    """{binary id: {test name: ignored}} from `cargo nextest list --message-format json`.

    Tests the profile's `default-filter` excludes are left out entirely:
    nextest never runs them, so they are not part of any crate's listing.
    """
    require(isinstance(listing, dict) and isinstance(listing.get("rust-suites"), dict),
            "nextest listing must contain a rust-suites object")
    suites = {}
    for binary_id, suite in listing["rust-suites"].items():
        require(isinstance(binary_id, str) and binary_id and isinstance(suite, dict),
                "nextest listing contains an invalid suite")
        require(isinstance(suite.get("testcases"), dict),
                f"{binary_id}: nextest suite must contain a testcases object")
        suites[binary_id] = {}
        for name, case in suite["testcases"].items():
            require(isinstance(name, str) and name and isinstance(case, dict)
                    and type(case.get("ignored")) is bool,
                    f"{binary_id}: malformed nextest testcase")
            match = case.get("filter-match")
            require(match is None or isinstance(match, dict),
                    f"{binary_id} {name}: malformed nextest filter result")
            if match and match.get("reason") == "default-filter":
                require(match.get("status") == "mismatch",
                        f"{binary_id} {name}: invalid default-filter exclusion")
                continue
            suites[binary_id][name] = case["ignored"]

    return suites


def crate_of(binary_id):
    return binary_id.split("::", 1)[0]


def crate_tests(suites, crate, serial):
    """Every test `make unit` runs for a crate: non-ignored ones plus its serial ignored ones."""
    tests, serial_found = [], []
    for binary_id, cases in suites.items():
        if crate_of(binary_id) != crate:
            continue
        for name, ignored in cases.items():
            if not ignored:
                tests.append(f"{binary_id} {name}")
            elif name in serial:
                serial_found.append(f"{binary_id} {name}")
    return sorted(tests), sorted(serial_found)


# Test binaries a target move renamed. The merge-base check runs a head
# failure where the merge-base builds it: plurxd crate split S0 turned the
# daemon's unit harness from the binary `plurxd::bin/plurxd` into the lib
# `plurxd`, so a merge-base before S0 has only the old id and one after it
# only the new one. nextest rejects a binary_id that matches nothing.
RENAMED_BINARIES = {"plurxd": "plurxd::bin/plurxd"}
HTTP_BINARY = "plurxd-http"


def exact_binary(binary_id):
    return f"binary_id(={binary_id})"


def either_binary(binary_id):
    """At the merge-base: the binary under its current id or its pre-move id."""
    old = RENAMED_BINARIES.get(binary_id)
    if old is None:
        return exact_binary(binary_id)
    names = "|".join(re.escape(name).replace("/", "\\/") for name in (binary_id, old))
    return f"binary_id(/^(?:{names})$/)"


def filter_expressions(test_ids, suites, binary=exact_binary):
    """nextest filtersets selecting exactly `test_ids`, each argument bounded.

    Exactness is load-bearing twice: the verdict's exactly-once check, and
    `stream_pass`, which maps an event to a planned test on the grounds that
    nextest was asked to run nothing else.
    """
    by_binary = {}
    for test in test_ids:
        binary_id, name = test.split(" ", 1)
        by_binary.setdefault(binary_id, []).append(name)
    terms = []
    for binary_id in sorted(by_binary):
        names = sorted(by_binary[binary_id])
        runnable = sorted(n for n, ignored in suites.get(binary_id, {}).items() if not ignored)
        if names == runnable:
            terms.append(binary(binary_id))
        else:
            for start in range(0, len(names), 200):
                chunk = " | ".join(f"test(={n})" for n in names[start:start + 200])
                terms.append(f"{binary(binary_id)} & ({chunk})")
    expressions, current = [], []
    for term in terms:
        if current and len(" | ".join(current + [term])) > MAX_FILTER_BYTES:
            expressions.append(" | ".join(current))
            current = []
        current.append(term)
    if current:
        expressions.append(" | ".join(current))
    return expressions


def shard_count(remaining):
    return max(1, min(MAX_SHARDS, math.ceil(remaining / TESTS_PER_SHARD)))


def make_plan(selection_doc, pending, listing, config, run, fanout=False):
    suites = nextest_suites(listing)
    crates, partitioned, serial_all = {}, [], []
    for crate, entry in sorted(pending["crates"].items()):
        require(any(crate_of(binary_id) == crate for binary_id in suites),
                f"{crate}: pending crate is absent from the nextest listing")
        tests, serial = crate_tests(suites, crate, set(config.serial_ignored.get(crate, ())))
        missing = set(config.serial_ignored.get(crate, ())) - {t.split(" ", 1)[1] for t in serial}
        require(not missing, f"{crate}: declared serial ignored tests not found: {sorted(missing)}")
        everything = tests + serial
        # A declaration naming a test that does not exist would silently
        # narrow a run, so every declared reader must be in the listing.
        declared = {test for site in config.dynamic if site["crate"] == crate for test in site["tests"]}
        names = {name for binary_id, cases in suites.items() if crate_of(binary_id) == crate for name in cases}
        require(declared <= names, f"{crate}: declared dynamic-read tests not found: {sorted(declared - names)}")
        only = entry.get("only")
        if only is not None:
            tests = [t for t in tests if t.split(" ", 1)[1] in only]
            serial = [t for t in serial if t.split(" ", 1)[1] in only]
        adopted = sorted(set(entry["passed"]) & set(everything))
        remaining = sorted(set(tests) - set(adopted))
        remaining_serial = sorted(set(serial) - set(adopted))
        crates[crate] = {"key": entry["key"], "only": only,
                         "listing": {"count": len(everything), "sha256": digest_lines(sorted(everything))},
                         "adopted": adopted, "remaining": remaining, "serial": remaining_serial}
        if "sources" in entry:
            crates[crate]["adopted_from"] = {test: entry["sources"][test] for test in adopted}
        partitioned += remaining
        serial_all += remaining_serial
    count = shard_count(len(partitioned))
    # A plan that would need two or more shards runs as one shard job that fans its tests out to
    # spot VMs (validation/fanout/ci.py); a smaller one stays on this path unchanged.
    # Never in workspace scope: there "a pass anywhere is a pass" would hide a failure from the
    # workspace receipt, and a controller's log does not authenticate its executors.
    executor = "fanout" if fanout and count > 1 and pending.get("scope") != "workspace" else "shards"
    if executor == "fanout":
        count = 1
    plan = {"schema": SCHEMA, "run": run, "head": selection_doc["head"], "base": selection_doc["base"],
            "workspace": selection_doc.get("workspace"), "shards": count, "executor": executor, "crates": crates,
            "filters": filter_expressions(partitioned, suites) if partitioned else [],
            "serial_filters": filter_expressions(serial_all, {}) if serial_all else []}
    if pending.get("scope") == "workspace":
        # What the workspace receipt needs besides this plan's crates.
        plan.update(scope="workspace", adopt=pending["adopt"], units=pending["units"],
                    adopted_crates=pending["adopted"])
    return plan


# --------------------------------------------------------------------------
# Running a shard


junit_outcomes = evidence.junit_outcomes
stream_index = evidence.stream_index
stream_pass = evidence.stream_pass


def run_nextest(command, planned=()):
    """Run a shard's nextest, printing its checkpoints and frame (`evidence.run_nextest`)."""
    return evidence.run_nextest(command, FRAMES, JUNIT_REPORT, planned)


EXTRACT = STATE / "extract"


def nextest_command(archive, filters, extra):
    # Extract into the workspace and remap it so `CARGO_MANIFEST_DIR` and fixtures resolve here.
    command = ["cargo-nextest", "nextest", "run", "--archive-file", str(archive),
               "--workspace-remap", str(Path.cwd()), "--extract-to", str(EXTRACT.resolve()),
               "--extract-overwrite",
               "--profile", "ci", "--no-fail-fast", "--no-tests=fail", "--retries", "0", "--color", "never", *extra]
    for expression in filters:
        command += ["-E", expression]
    return command


# The fleet's general-job budget (docs/ci/RUNNER-DISK.md). Not every general
# runner applies a container's --cpus (a 2026-11-12 probe on media1 saw
# memory.max but no cpu.max), so the shard enforces it itself.
SHARD_CPUS = 3


def bound_cpus(limit=SHARD_CPUS):
    """Pin this process (and so nextest and every test) to at most `limit` CPUs.

    A cgroup cpu.max quota, when the runner applies one, already bounds the
    job; CPU affinity is the bound a container cannot escape when it does not.
    """
    allowed = sorted(os.sched_getaffinity(0))
    quota = None
    try:
        text = Path("/sys/fs/cgroup/cpu.max").read_text().split()
        if text and text[0] != "max":
            quota = int(text[0]) / int(text[1])
    except (OSError, ValueError, IndexError):
        pass
    if len(allowed) > limit:
        os.sched_setaffinity(0, allowed[:limit])
    print(f"shard CPUs: affinity {len(allowed)} -> {len(os.sched_getaffinity(0))}, "
          f"cgroup quota {quota if quota is not None else 'none'}")


# plurxd's playback cache keeps max(1 GiB, 2% of the filesystem) free and
# refuses every write below that (crates/plurxd-media/src/playback_cache.rs
# `DiskSpace::floor`; tests/validation/test_rust_units.py holds these two
# numbers to that source). The tests that play real media build that cache in
# the temp directory, so on a runner whose disk is under the floor they fail
# as playback faults ("filesystem reserve exhausted", `Capacity`, 429, 502)
# that name neither the disk nor the runner: run 7724 lost 24 tests that way
# on one full host. The headroom is room for the fixtures themselves.
CACHE_FLOOR_MIN_BYTES = 1 << 30
CACHE_FLOOR_FRACTION = 50
TEST_DISK_HEADROOM_BYTES = 1 << 30


def cache_floor(total):
    return max(CACHE_FLOOR_MIN_BYTES, total // CACHE_FLOOR_FRACTION)


def require_test_disk(directory=None, statvfs=os.statvfs):
    """Refuse to run tests where the playback cache's own reserve is not free.

    A shard that cannot run its tests must say so; one that runs them on a
    full disk reports product failures that are not the product's.
    """
    directory = directory or tempfile.gettempdir()
    stat = statvfs(directory)
    total = stat.f_blocks * stat.f_frsize
    free = stat.f_bavail * stat.f_frsize
    needed = cache_floor(total) + TEST_DISK_HEADROOM_BYTES
    runner = os.environ.get("RUNNER_NAME") or os.uname().nodename
    require(free >= needed,
            f"{runner} cannot run unit tests: {free / 2**30:.1f} GiB free at {directory}, "
            f"under the {needed / 2**30:.1f} GiB the playback cache floor and the fixtures need "
            f"(filesystem of {total / 2**30:.1f} GiB); free the runner's disk and rerun")
    print(f"test disk: {free / 2**30:.1f} GiB free at {directory} (need {needed / 2**30:.1f} GiB)")


def make_test_tmp(parent):
    """Create private test scratch under `parent` and name it through a symlink.

    Returns `(scratch, alias)`. `scratch` is a real directory holding the
    `real/` directory the tests write to and `tmp`, a relative symlink to
    it; `alias` is that symlink, the path TMPDIR names. Removing `scratch`
    removes both.

    Darwin reaches its per-user temporary directory through `/var`, a
    system symlink to `/private/var`, and the capability-style walker in
    `plurx_core::fs_secure` refuses every symlink component by design. A
    fixture that hands it a path under the uncanonicalised temporary root
    (bare `tempfile::tempdir()` instead of the crate's `test_tempdir()`)
    therefore fails on a developer Mac. Linux temporary directories have
    no symlink, so without this alias the same fixture passes CI and the
    breakage is found only on macOS.
    """
    parent = Path(parent).resolve()
    parent.mkdir(parents=True, exist_ok=True)
    scratch = Path(tempfile.mkdtemp(prefix="shard-tmp-", dir=parent))
    (scratch / "real").mkdir()
    alias = scratch / "tmp"
    alias.symlink_to("real", target_is_directory=True)
    require(os.path.realpath(alias) != str(alias),
            f"test scratch alias {alias} does not go through a symlink")
    return scratch, alias


def use_checkout_test_tmp():
    """Create this shard's private scratch on the checkout filesystem.

    The runner's /tmp is an overlay. Custody fixtures need the local
    disk behind the checkout. TMPDIR names the scratch through a symlink
    on that same disk (`make_test_tmp`), so the shard sees the temporary
    root the way a Mac does. Returns the real scratch directory, which the
    caller removes.
    """
    scratch, alias = make_test_tmp(STATE)
    os.environ["TMPDIR"] = str(alias)
    tempfile.tempdir = None
    return scratch


def command_test_tmp(args):
    _scratch, alias = make_test_tmp(args.under)
    print(alias)
    return 0


def run_shard(plan_path, archive, index, threads):
    plan = read_json(plan_path, limit=MAX_STATE_BYTES)
    count = plan["shards"]
    require(1 <= index <= count, f"shard {index} is outside 1..{count}")
    checked = require_archive(plan, archive)
    test_tmp = use_checkout_test_tmp()
    try:
        return run_shard_tests(plan, archive, index, count, threads, test_tmp, checked=checked)
    finally:
        shutil.rmtree(test_tmp, ignore_errors=True)


def run_shard_tests(plan, archive, index, count, threads, test_tmp, *, checked):
    require_test_disk(test_tmp)
    bound_cpus()
    outcomes = {}
    runs = []
    if plan["filters"]:
        # Sliced, not hashed: nextest deals the filtered tests out in turn, so a
        # retry's remainder splits evenly whatever shards it came from.
        runs.append(("partition", plan["filters"],
                     ["--partition", f"slice:{index}/{count}", "--test-threads", str(threads)]))
    if plan["serial_filters"] and index == 1:
        runs.append(("serial ignored", plan["serial_filters"],
                     ["--run-ignored", "only", "--test-threads", "1"]))
    EXTRACT.mkdir(parents=True, exist_ok=True)
    planned = {t for crate in plan["crates"].values() for t in crate["remaining"] + crate["serial"]}
    crashes = crash_evidence.CrashEvidence()
    for label, filters, extra in runs:
        command = nextest_command(archive, filters, extra)
        print(f"::group::nextest {label}: shard {index}/{count}")
        started = time.monotonic()
        try:
            returncode, seen = run_nextest(command, planned)
        finally:
            aborted = crash_evidence.aborted_tests(JUNIT_REPORT)
            crashes.finish(aborted.values(), ", ".join(list(aborted)[:3]))
        print(f"::endgroup::\nnextest {label} exited {returncode} after "
              f"{time.monotonic() - started:.0f}s")
        merge_outcomes(outcomes, seen)
    unexpected = sorted(set(outcomes) - planned)
    require(not unexpected, f"shard ran tests outside the plan: {unexpected[:5]}")
    results = {}
    for crate in plan["crates"]:
        mine = {t: o for t, o in outcomes.items() if crate_of(t.split(" ", 1)[0]) == crate}
        results[crate] = {"passed": sorted(t for t, o in mine.items() if o == "PASS"),
                          "failed": sorted(t for t, o in mine.items() if o == "FAIL"),
                          "skipped": sorted(t for t, o in mine.items() if o == "SKIP")}
    # `checked` is the digest run_shard measured and matched to the plan before any test ran; the
    # receipt names it so the verdict can hold it to the plan it reads itself.
    receipt = {"schema": SCHEMA, "producer": "validation.rust_units", "run": plan["run"],
               "index": index, "shards": count, "head": plan["head"],
               "archive": checked,
               "job": JOB_SHARD.format(index=index), "results": results}
    write_json(STATE / "shard" / "receipt.json", receipt)
    failed = sum(len(r["failed"]) for r in results.values())
    passed = sum(len(r["passed"]) for r in results.values())
    print(f"shard {index}/{count}: {passed} passed, {failed} failed "
          "(every required case needs a positive pass)")
    return receipt


# --------------------------------------------------------------------------
# Verdict, merge-base check and gate


def collect(plan, receipts):
    """Outcomes of every planned test, and what keeps the run from being complete.

    Complete means one receipt per shard and every planned test exactly once
    with a non-skipped outcome. Failed outcomes remain visible to the gate.
    Integrity problems (a receipt from another plan or archive, a test in two
    shards) raise; a missing shard or test is returned so the passes that did
    run can still be published.
    """
    stated = plan.get("archive")
    require(isinstance(stated, dict) and isinstance(stated.get("sha256"), str)
            and HEX64.fullmatch(stated["sha256"]), "the plan does not state its archive's size and SHA-256")
    by_index = {}
    for receipt in receipts:
        require(receipt.get("schema") == SCHEMA and receipt.get("run") == plan["run"]
                and receipt.get("shards") == plan["shards"] and receipt.get("head") == plan["head"],
                "a shard receipt belongs to another plan")
        require(receipt.get("archive") == stated["sha256"],
                f"shard {receipt.get('index')} ran from archive {receipt.get('archive')}; "
                f"the plan states {stated['sha256']}")
        index = receipt.get("index")
        require(index not in by_index, f"two receipts for shard {index}")
        by_index[index] = receipt
    problems = []
    if sorted(by_index) != list(range(1, plan["shards"] + 1)):
        problems.append(f"shard receipts {sorted(by_index)} do not cover 1..{plan['shards']}")
    outcome, seen = {}, {}
    for index, receipt in sorted(by_index.items()):
        for crate, result in receipt["results"].items():
            for status in ("passed", "failed", "skipped"):
                for test in result[status]:
                    require(test not in seen, f"{test} ran in shards {seen.get(test)} and {index}")
                    seen[test] = index
                    outcome[test] = status
    planned = {t for entry in plan["crates"].values() for t in entry["remaining"] + entry["serial"]}
    require(not set(outcome) - planned, "a shard receipt holds tests outside the plan")
    missing = sorted(planned - set(outcome))
    if missing:
        problems.append(f"{len(missing)} planned tests did not run, e.g. {missing[:5]}")
    skipped = sorted(test for test, status in outcome.items() if status == "skipped")
    if skipped:
        problems.append(f"{len(skipped)} planned tests were skipped without a positive pass, e.g. {skipped[:5]}")
    return outcome, problems


LOG_CLAIM_SECONDS = 300


def checkpointed_passes(forge, plan, indexes, known, config, clock=time.monotonic):
    """{shard index: {test: "passed" | "failed"}} from the logs of shards that left no receipt.

    A killed shard cannot hand over a receipt, but its log holds a checkpoint
    for every test that had passed (and a complete frame, if only its upload
    was lost). The verdict claims those in the crate receipts; a later run
    adopts them only after reading the same log itself. They never count
    toward this run's completeness. Any failure to read a log leaves that
    shard out: it must not cost the outcomes that did report.
    """
    deadline = clock() + LOG_CLAIM_SECONDS
    planned = {t for entry in plan["crates"].values() for t in entry["remaining"] + entry["serial"]}
    found = {}
    try:
        run = plan["run"]
        authenticator = Authenticator(forge, 0, config)
        authenticator._workflows[run] = forge.get(f"/actions/runs/{run}").get("workflow_id")
    except (NotAdopted, UnitsError, KeyError, TypeError, ValueError, AttributeError) as error:
        print(f"shard logs unavailable ({type(error).__name__}: {error}); no checkpoint is claimed")
        return found
    for index in indexes:
        name = JOB_SHARD.format(index=index)
        if clock() > deadline:
            print(f"{name}: no checkpoint claimed — out of time reading shard logs")
            continue
        try:
            job = authenticator.job(run, name, {"success", "failure"}, "shard")
            logged = logged_outcomes(authenticator.log(job["id"]))
        except (NotAdopted, UnitsError, KeyError, TypeError, ValueError, AttributeError) as error:
            print(f"{name}: no checkpoint claimed — {type(error).__name__}: {error}")
            continue
        claims = {test: {"PASS": "passed", "FAIL": "failed"}[status] for test, status in logged.items()
                  if status in ("PASS", "FAIL") and test in planned and test not in known}
        known = known | set(claims)
        found[index] = claims
        print(f"{name}: left no receipt; its log holds {len(claims)} outcomes")
    return found


def crate_receipt(plan, crate, outcome, run, publisher, evidence_jobs, key=None, commit=None,
                  listing=True):
    entry = plan["crates"].get(crate, {})
    ran = [t for t in outcome if crate_of(t.split(" ", 1)[0]) == crate]
    return {"schema": SCHEMA, "producer": "validation.rust_units", "crate": crate,
            "key": key or entry["key"], "workspace": plan.get("workspace"),
            "commit": commit or plan["head"], "run": run,
            "publisher": publisher, "evidence_jobs": evidence_jobs,
            "listing": entry.get("listing") if listing else None,
            "passed": sorted(t for t in ran if outcome[t] == "passed"),
            "failed": sorted(t for t in ran if outcome[t] == "failed")}


def write_crate_receipts(directory, receipts):
    names = []
    for receipt in receipts:
        name = receipt_name(receipt["crate"], receipt["key"])
        write_json(Path(directory) / receipt["crate"] / "receipt.json", receipt)
        names.append(name)
    return names


def summarize(lines):
    summary = os.environ.get("GITHUB_STEP_SUMMARY")
    text = "\n".join(lines) + "\n"
    print(text)
    if summary:
        with open(summary, "a", encoding="utf-8") as stream:
            stream.write(text)


# --------------------------------------------------------------------------
# Command line


def command_select(args):
    base = subprocess.run(["git", "merge-base", args.base, args.head], stdout=subprocess.PIPE,
                          text=True, check=True).stdout.strip()
    scope = getattr(args, "scope", "selected")
    doc = selection(args.head, base, scope=scope)
    write_json(args.output, doc)
    due = sorted(name for name, entry in doc["crates"].items() if entry["due"])
    changed = [name for name in due if doc["crates"][name]["key"] != doc["crates"][name]["base_key"]]
    if scope == "workspace":
        lines = [f"Rust units (workspace scope): all {len(due)} unit crates are due at {doc['head'][:12]}; "
                 f"{len(changed)} have different content keys than at merge-base {doc['base'][:12]}."]
    else:
        lines = [f"Rust units: {len(due)} of {len(doc['crates'])} unit crates have different content "
                 f"keys at {doc['head'][:12]} than at merge-base {doc['base'][:12]}."]
    for name in due:
        lines.append(f"- `{name}` key {doc['crates'][name]['key'][:16]} — " +
                     ", ".join(doc["crates"][name]["reason"]))
    summarize(lines)
    emit("due", due)
    emit("any", "true" if due else "false")
    return 0


def command_adopt(args):
    doc = read_json(args.selection, limit=MAX_STATE_BYTES)
    tree = Tree(doc["head"])
    config = Config.load(tree.text(str(CONFIG)))
    current = Keys(tree, config)
    pending = {"schema": SCHEMA, "head": doc["head"], "base": doc["base"], "crates": {}, "adopted": {}}
    adopt = getattr(args, "adopt", "true") == "true"
    workspace_scope = doc.get("scope") == "workspace"
    if workspace_scope:
        pending.update(scope="workspace", adopt=adopt, units=sorted(doc["crates"]))
    if not adopt:
        print("Adoption is off: every due test runs in this run.")
    forge = (forge_from_environment(WORKSPACE_FORGE_BUDGET if workspace_scope else FORGE_BUDGET)
             if adopt and os.environ.get("GITHUB_TOKEN") else None)
    workspace_key = doc.get("workspace") or current.workspace_key()
    authenticator = (Authenticator(forge, int(os.environ.get("GITHUB_RUN_ID", "0")), config,
                                   workspace_key=workspace_key, head=doc["head"]) if forge else None)
    ancestors = Ancestors(tree, config)
    for crate, entry in sorted(doc["crates"].items()):
        if not entry["due"]:
            continue
        found = (history(forge, authenticator, crate, entry["key"]) if forge
                 else {"passed": set(), "failed": set(), "listings": [], "runs": [], "sources": {}, "listed": [],
                       "complete": False})
        # Without every current receipt, a failure at these exact inputs may be
        # unknown, and an earlier commit's pass could hide it. A workspace
        # receipt proves its passes under the head's own keys, so a
        # workspace-scope run never reuses a pass from an earlier key.
        if (not workspace_scope and found["complete"] and entry.get("only") is None
                and current.key(crate) == entry["key"] and not fully_passed(found["listings"], found["passed"])):
            reusable, runs = previous_passes(forge, authenticator, crate, current, ancestors)
            additional = reusable - found["failed"] - found["passed"]
            if additional:
                print(f"{crate}: reused {len(additional)} non-reader passes from earlier commits")
                found["passed"].update(additional)
                found["runs"] += runs
        listing = matching_listing(found["listings"], found["passed"])
        if listing is not None:
            pending["adopted"][crate] = {"key": entry["key"], "runs": found["runs"],
                                         "passed": len(found["passed"])}
            if workspace_scope:
                # The newest run whose receipt holds that listing vouches for it.
                listing_run = next(run for run, listed in found["listed"] if listed == listing)
                pending["adopted"][crate].update(listing=listing, listing_run=listing_run,
                                                 sources=found["sources"])
            print(f"{crate}: every test already passed with matching inputs (key {entry['key'][:16]}); not run")
            continue
        pending["crates"][crate] = {"key": entry["key"], "passed": sorted(found["passed"]),
                                    "only": entry.get("only")}
        if workspace_scope:
            pending["crates"][crate]["sources"] = {test: found["sources"][test] for test in found["passed"]}
    write_json(args.output, pending)
    emit("build", "true" if pending["crates"] else "false")
    emit("crates", sorted(pending["crates"]))
    return 0


def command_plan(args):
    selection_doc = read_json(args.selection, limit=MAX_STATE_BYTES)
    pending = read_json(args.pending, limit=MAX_STATE_BYTES)
    config = Config.load(Path(CONFIG).read_text(encoding="utf-8"))
    listing = read_json(args.listing, limit=256 * 1024 * 1024)
    plan = make_plan(selection_doc, pending, listing, config, int(os.environ.get("GITHUB_RUN_ID", "0")),
                     fanout=getattr(args, "fanout", False))
    plan["archive"] = archive_identity(args.archive)
    write_json(args.output, plan)
    total = sum(len(c["remaining"]) + len(c["serial"]) for c in plan["crates"].values())
    adopted = sum(len(c["adopted"]) for c in plan["crates"].values())
    where = "on spot VMs (AWS fan-out)" if plan["executor"] == "fanout" else f"in {plan['shards']} shard(s)"
    summarize([f"Rust units plan: {total} tests to run {where}; "
               f"{adopted} already passed with matching test inputs."] +
              [f"- `{name}`: {len(c['remaining']) + len(c['serial'])} to run of {c['listing']['count']}"
               for name, c in sorted(plan["crates"].items())])
    emit("shards", list(range(1, plan["shards"] + 1)) if total else [])
    emit("tests", str(total))
    return 0


def command_package_filter(args):
    """The archive filterset: binaries of the crates the plan may run."""
    pending = read_json(args.pending, limit=MAX_STATE_BYTES)
    crates = sorted(pending["crates"])
    require(crates and all(CRATE_NAME.fullmatch(c) for c in crates), "no crates to archive")
    print(" | ".join(f"package(={c})" for c in crates))
    return 0


def command_shard(args):
    run_shard(args.plan, args.archive, args.index, args.threads)
    return 0


def command_verdict(args):
    plan = read_json(args.plan, limit=MAX_STATE_BYTES)
    receipts = [read_json(p) for p in sorted(Path(args.receipts).rglob("receipt.json"))]
    outcome, problems = collect(plan, receipts)
    run = plan["run"]
    reported = {receipt["index"] for receipt in receipts}
    missing = [i for i in range(1, plan["shards"] + 1) if i not in reported]
    claimed = dict(outcome)
    checkpoints = {}
    if missing and os.environ.get("GITHUB_TOKEN"):
        try:
            config = Config.load(Path(CONFIG).read_text(encoding="utf-8"))
            checkpoints = checkpointed_passes(forge_from_environment(), plan, missing, set(outcome), config)
        except Exception as error:  # noqa: BLE001 - reading logs is optional; the receipts below are not
            print(f"shard logs not read ({type(error).__name__}: {error}); only shard receipts are published")
            checkpoints = {}
        for claims in checkpoints.values():
            claimed.update(claims)
    # Only the jobs whose logs hold this evidence: a shard that never ran has
    # no log to authenticate, and naming it would void every other pass.
    shards = [JOB_SHARD.format(index=i) for i in sorted(reported | set(checkpoints))]
    out = []
    for crate in sorted(plan["crates"]):
        # Publish only this run's own outcomes. Reused passes remain tied to
        # the original receipts and logs, including non-readers from a parent.
        out.append(crate_receipt(plan, crate, claimed, run, JOB_VERDICT, shards))
    write_crate_receipts(args.output, out)
    failures = {crate: r["failed"] for crate, r in zip(sorted(plan["crates"]), out) if r["failed"]}
    if plan.get("scope") == "workspace" and not failures:
        # A run with a failed test proves nothing, so it gets no receipt; its
        # failures take the job's one spare upload step instead.
        # Only what the shards themselves reported: a killed shard's
        # checkpoints are for later runs, never this run's proof.
        publish_workspace_receipt(STATE / "workspace" / "receipt.json", workspace_receipt(plan, run, outcome))
    passed = sum(len(r["passed"]) for r in out)
    lines = [f"Rust units verdict: {passed} passed, {sum(map(len, failures.values()))} failed, "
             f"{sum(len(c['adopted']) for c in plan['crates'].values())} adopted."]
    for crate, tests in sorted(failures.items()):
        lines.append(f"- `{crate}` failed: " + ", ".join(f"`{t}`" for t in tests[:20])
                     + (f" … {len(tests) - 20} more" if len(tests) > 20 else ""))
    lines += [f"- incomplete: {problem}" for problem in problems]
    kept = sum(status == "passed" for claims in checkpoints.values() for status in claims.values())
    if kept:
        lines.append(f"- {kept} of the passed tests ran in shards that left no receipt (shards "
                     f"{sorted(checkpoints)}); their checkpoints are published for the next run")
    summarize(lines)
    write_json(STATE / "failures.json", {"head": plan["head"], "base": plan["base"], "failures": failures})
    emit("failures", "true" if failures else "false")
    emit("complete", "false" if problems else "true")
    emit("receipts", [receipt_name(r["crate"], r["key"]) for r in out])
    for receipt in out:
        emit(f"key_{receipt['crate'].replace('-', '_')}", receipt["key"])
    return 0


# --------------------------------------------------------------------------
# Workspace receipts: every unit crate's proof at one commit (§4b)


def workspace_receipt(doc, run, outcome=None, publisher=JOB_VERDICT):
    """Every unit crate's key, listing and passes at `doc`'s head, from one run.

    `doc` is the plan, or the pending selection when the run built nothing
    (every crate already passed under its key). A crate's passes are split
    into those this run executed and those adopted, each with the run whose
    authenticated receipt proved it, so a verifier can re-authenticate them.
    """
    require(doc.get("scope") == "workspace", "a workspace receipt needs a workspace-scope run")
    outcome = outcome or {}
    if "shards" in doc:
        planned, adopted_crates = doc["crates"], doc["adopted_crates"]
    else:
        require(not doc["crates"], "crates were pending but no plan was made")
        planned, adopted_crates = {}, doc["adopted"]
    crates = {}
    for crate in doc["units"]:
        if crate in adopted_crates:
            entry = adopted_crates[crate]
            listing, listing_run, sources = entry["listing"], entry["listing_run"], entry["sources"]
            passed, failed = [], []
        else:
            require(crate in planned, f"{crate} is neither planned nor adopted")
            entry = planned[crate]
            # This run's archive listed the crate's tests.
            listing, listing_run, sources = entry["listing"], None, entry.get("adopted_from", {})
            ran = [t for t in outcome if crate_of(t.split(" ", 1)[0]) == crate]
            passed = sorted(t for t in ran if outcome[t] == "passed")
            failed = sorted(t for t in ran if outcome[t] == "failed")
        by_run = {}
        for test, source in sources.items():
            by_run.setdefault(source, []).append(test)
        crates[crate] = {"key": entry["key"], "listing": listing, "listing_run": listing_run,
                         "passed": passed, "failed": failed,
                         "adopted": [{"run": source, "passed": sorted(tests)}
                                     for source, tests in sorted(by_run.items())]}
    return {"schema": SCHEMA, "producer": "validation.rust_units", "kind": "rust-units-workspace",
            "commit": doc["head"], "run": run, "scope": "workspace", "adopt": doc["adopt"],
            "publisher": publisher, "crates": crates}


def workspace_statement(receipt):
    """The log line that binds a workspace receipt's content to the job that wrote it.

    An artifact can be replaced after its upload; the job's log cannot. No
    test runs in either publishing job, so only the stage prints this there.
    """
    content = json.dumps(receipt, sort_keys=True, separators=(",", ":"))
    return f"Workspace receipt of run {receipt['run']}: sha256 {hashlib.sha256(content.encode()).hexdigest()}"


def publish_workspace_receipt(path, receipt):
    write_json(path, receipt)
    print(workspace_statement(receipt))
    emit("workspace_receipt", ARTIFACT_WORKSPACE.format(run=receipt["run"]))


def _test_ids(values, what):
    require(isinstance(values, list) and all(isinstance(v, str) and " " in v for v in values)
            and len(values) == len(set(values)), f"{what} is malformed")
    return set(values)


def adopted_sources(forge, authenticator, crate, key, runs):
    """{run: authenticated outcome} for the named earlier runs' receipts of one crate key."""
    name = receipt_name(crate, key)
    artifacts = forge.get("/actions/artifacts", {"name": name, "page": 1, "limit": 50})
    if isinstance(artifacts, dict):
        artifacts = artifacts.get("artifacts")
    require(isinstance(artifacts, list), "artifact listing is not a list")
    found, refused = {}, {}
    for artifact in artifacts:
        if isinstance(artifact, dict) and artifact.get("name") == name and type(artifact.get("run_id")) is int \
                and artifact["run_id"] in runs and artifact["run_id"] not in found:
            try:
                found[artifact["run_id"]] = authenticator.authenticate(artifact, crate, key)
            except (NotAdopted, UnitsError, KeyError, TypeError, ValueError, zipfile.BadZipFile) as error:
                # As in `history`: a run may hold an expired or unreadable copy beside the good one.
                refused[artifact["run_id"]] = f"{type(error).__name__}: {error}"
    missing = {source: refused.get(source, "absent") for source in sorted(set(runs) - set(found))}
    require(not missing, f"{crate}: no receipt of run(s) {missing} under key {key[:16]}")
    return found


def run_passes(authenticator, run, head, receipt, first_attempt=False):
    """The passes run `run`'s own shard logs prove, once the forge confirms the run published this receipt.

    The run is this repository's, of a receipt workflow, for `head`. Its
    publishing job is the stage's, and its log shows the upload and states
    this receipt's digest, so the listings are the ones the run made. Every
    shard that ran is read, whichever job published: one test reported as
    anything but a pass refuses the run, even if the receipt leaves it out.
    With `first_attempt` no job read here may be a rerun.
    """
    meta = authenticator.forge.get(f"/actions/runs/{run}")
    require(isinstance(meta, dict) and meta.get("id") == run and meta.get("commit_sha") == head,
            f"the forge does not record run {run} at {head[:12]}", NotAdopted)
    workflow = meta.get("workflow_id")
    require(workflow in RECEIPT_WORKFLOWS, "run is not of the stage's workflows", NotAdopted)
    authenticator._workflows[run] = workflow
    authenticator.same_ci_workflow(meta, run)
    publisher = receipt.get("publisher")
    require(publisher in (JOB_VERDICT, JOB_GATE), "the receipt names no publishing job", NotAdopted)
    # The gate publishes only when nothing was left to execute, which needs adoption.
    require(publisher == JOB_VERDICT or receipt["adopt"], "a run that adopted nothing has no verdict", NotAdopted)
    job = authenticator.job(run, publisher, {"success", "failure"}, "verdict" if publisher == JOB_VERDICT else "gate")
    log = authenticator.log(job["id"])
    require(log.count(f"Artifact {ARTIFACT_WORKSPACE.format(run=run)} has been successfully uploaded!") >= 1,
            "the publishing job's log does not show this upload", NotAdopted)
    require(re.search(rf"(?m)(?:^|Z ){re.escape(workspace_statement(receipt))}$", log) is not None,
            "the publishing job's log does not state this receipt's digest", NotAdopted)
    read, logged = [job], {}
    for listed in authenticator.jobs(run):
        name = re.sub(r" \([^()]*\)$", "", str(listed.get("name") if isinstance(listed, dict) else ""))
        # A shard that never ran left no log, and no pass.
        if SHARD_JOB.fullmatch(name) and listed.get("status") in ("success", "failure"):
            shard = authenticator.job(run, name, {"success", "failure"}, "shard")
            read.append(shard)
            merge_outcomes(logged, logged_outcomes(authenticator.log(shard["id"])))
    unpassed = sorted(test for test, status in logged.items() if status != "PASS")
    require(not unpassed, f"the shard logs report {len(unpassed)} tests that did not pass, e.g. {unpassed[:3]}",
            NotAdopted)
    reruns = sorted(entry["name"] for entry in read if entry.get("attempt") != 1)
    require(not first_attempt or not reruns, f"jobs ran more than once: {reruns[:3]}", NotAdopted)
    return set(logged)


def verify_workspace(receipt, head, run, repository=".", require_no_adoption=False, forge=None):
    """Check a workspace receipt against the tree at `head`; raise UnitsError if it does not prove it.

    Every unit crate at `head` must be present under the key this code
    computes, with no unresolved failure, and the union of its passes must be
    exactly its listing. The run itself and its passes are authenticated
    against the forge, and so are adopted passes (refused outright with
    `require_no_adoption`, or when the run itself did not adopt).
    """
    require(isinstance(receipt, dict) and receipt.get("schema") == SCHEMA
            and receipt.get("producer") == "validation.rust_units"
            and receipt.get("kind") == "rust-units-workspace" and receipt.get("scope") == "workspace",
            "not a rust_units workspace receipt")
    tree = Tree(head, repository)
    require(receipt.get("commit") == tree.commit, f"the receipt is for {str(receipt.get('commit'))[:12]}, "
                                                  f"not {tree.commit[:12]}")
    require(type(receipt.get("run")) is int and receipt["run"] == run, f"the receipt is not run {run}'s")
    require(type(receipt.get("adopt")) is bool, "the receipt does not say whether its run adopted")
    # A run that adopted nothing cannot carry adopted passes, whatever the caller asked.
    require_no_adoption = require_no_adoption or not receipt["adopt"]
    config = Config.load(tree.text(str(CONFIG)))
    keys = Keys(tree, config)
    crates = receipt.get("crates")
    require(isinstance(crates, dict), "the receipt names no crates")
    require(set(crates) == set(keys.units), "the receipt's crates are not the unit crates at the head: "
            f"missing {sorted(set(keys.units) - set(crates))}, extra {sorted(set(crates) - set(keys.units))}")
    to_authenticate, ran_here = {}, set()
    for crate in keys.units:
        entry = crates[crate]
        require(isinstance(entry, dict) and entry.get("key") == keys.key(crate),
                f"{crate}: the key differs from the head's")
        listing = entry.get("listing")
        require(isinstance(listing, dict) and type(listing.get("count")) is int
                and HEX64.fullmatch(str(listing.get("sha256"))), f"{crate}: the listing is malformed")
        passed = _test_ids(entry.get("passed"), f"{crate} passes")
        failed = _test_ids(entry.get("failed"), f"{crate} failures")
        require(not failed, f"{crate}: {len(failed)} tests failed, e.g. {sorted(failed)[:3]}")
        adopted, runs = set(), {}
        require(isinstance(entry.get("adopted"), list), f"{crate}: adopted passes are malformed")
        for source in entry["adopted"]:
            require(isinstance(source, dict) and type(source.get("run")) is int and 0 < source["run"] != run
                    and source["run"] not in runs, f"{crate}: an adopted source run is malformed")
            tests = _test_ids(source.get("passed"), f"{crate} passes adopted from run {source['run']}")
            require(not tests & adopted, f"{crate}: a test is adopted from two runs")
            runs[source["run"]] = tests
            adopted |= tests
        require(not passed & adopted, f"{crate}: a test both ran here and was adopted")
        ran_here |= passed
        union = passed | adopted
        require(all(crate_of(test.split(" ", 1)[0]) == crate for test in union),
                f"{crate}: a pass belongs to another crate")
        require(listing["count"] == len(union) and listing["sha256"] == digest_lines(sorted(union)),
                f"{crate}: the passes ({len(union)}) are not exactly its listing ({listing['count']})")
        listing_run = entry.get("listing_run")
        require(listing_run is None or (type(listing_run) is int and 0 < listing_run != run),
                f"{crate}: the listing's source run is malformed")
        if require_no_adoption:
            require(not adopted and listing_run is None,
                    f"{crate}: {len(adopted)} passes or its listing were adopted from runs "
                    f"{sorted(set(runs) | ({listing_run} - {None}))}; every test must pass in this run")
        elif runs or listing_run is not None:
            to_authenticate[crate] = (entry["key"], runs, listing, listing_run)
    require(forge is not None, "verifying a workspace receipt needs the CI API (GITHUB_TOKEN)")
    authenticator = Authenticator(forge, run, config, repository, workspace_key=keys.workspace_key(),
                                  head=tree.commit)
    try:
        proven = run_passes(authenticator, run, tree.commit, receipt, first_attempt=require_no_adoption)
    except (NotAdopted, KeyError, TypeError, ValueError, AttributeError) as error:
        raise UnitsError(f"run {run} does not authenticate — {type(error).__name__}: {error}") from None
    unproven = ran_here - proven
    require(not unproven, f"run {run}'s shard logs do not prove {len(unproven)} of its passes, "
                          f"e.g. {sorted(unproven)[:3]}")
    omitted = proven - ran_here
    require(not omitted, f"the receipt omits {len(omitted)} tests run {run}'s shard logs report, "
                         f"e.g. {sorted(omitted)[:3]}")
    if to_authenticate:
        for crate, (key, runs, listing, listing_run) in sorted(to_authenticate.items()):
            try:
                found = adopted_sources(forge, authenticator, crate, key, set(runs) | ({listing_run} - {None}))
            except (NotAdopted, KeyError, TypeError, ValueError, zipfile.BadZipFile) as error:
                raise UnitsError(f"{crate}: adopted passes do not authenticate — "
                                 f"{type(error).__name__}: {error}") from None
            for source, tests in sorted(runs.items()):
                unproven = tests - found[source]["passed"]
                require(not unproven, f"{crate}: run {source} does not prove {len(unproven)} adopted passes, "
                                      f"e.g. {sorted(unproven)[:3]}")
            # A crate this run did not list takes its listing from the receipt it adopted.
            require(listing_run is None or found[listing_run]["listing"] == listing,
                    f"{crate}: run {listing_run}'s receipt does not hold the listing the receipt claims")
    return {crate: len(entry["passed"]) for crate, entry in crates.items()}


def base_suites(path):
    """Test binary and qualified case inventory from merge-base nextest discovery."""
    try:
        listing = read_json(path, limit=256 * 1024 * 1024)
    except (OSError, ValueError) as error:
        raise UnitsError(f"merge-base nextest listing is unreadable: {error}") from error
    require(isinstance(listing, dict) and isinstance(listing.get("rust-suites"), dict),
            "merge-base nextest listing must contain a rust-suites object")
    # An empty listing would label every failure "new at head".
    require(listing["rust-suites"], "merge-base nextest listing names no test binaries")
    return nextest_suites(listing)


def merge_base_binary(test, suites):
    """The id `test`'s binary has at the merge-base, or None when the merge-base does not build it.

    A binary new at head (a crate or target added since the merge-base) has
    no merge-base id. nextest rejects a binary_id matching nothing for the
    whole invocation (exit 94), so such tests are left out of the filter.
    """
    binary, name = test.split(" ", 1)
    if binary == HTTP_BINARY:
        # The daemon keeps its own library and tests after this extraction.
        # Resolve the requested name within each actual base binary.
        for candidate in (HTTP_BINARY, "plurxd", RENAMED_BINARIES["plurxd"]):
            if name in suites.get(candidate, {}):
                return candidate
        return None
    for candidate in (binary, RENAMED_BINARIES.get(binary)):
        if candidate is not None and candidate in suites:
            return candidate
    return None


def command_workspace_receipt(args):
    """The workspace receipt of a run whose verdict did not run: nothing was left to execute."""
    plan = Path(args.plan)
    doc = read_json(plan if plan.exists() else args.pending, limit=MAX_STATE_BYTES)
    run = int(os.environ.get("GITHUB_RUN_ID", "0"))
    receipt = workspace_receipt(doc, run, publisher=JOB_GATE)
    require(not any(entry["passed"] or entry["failed"] for entry in receipt["crates"].values()),
            "a run that executed tests writes its workspace receipt in the verdict")
    publish_workspace_receipt(args.output, receipt)
    return 0


def command_verify_workspace(args):
    receipt = read_json(args.receipt, limit=MAX_STATE_BYTES)
    forge = forge_from_environment(WORKSPACE_FORGE_BUDGET) if os.environ.get("GITHUB_TOKEN") else None
    counts = verify_workspace(receipt, args.head, args.run, require_no_adoption=args.require_no_adoption,
                              forge=forge)
    adopted = sum(len(s["passed"]) for e in receipt["crates"].values() for s in e["adopted"])
    print(f"Workspace receipt of run {args.run} proves all {len(counts)} unit crates at "
          f"{receipt['commit'][:12]}: {sum(counts.values())} passes in the run, {adopted} adopted.")
    return 0


def command_baseline_filter(args):
    """Filtersets for the failing tests, to run at the merge-base."""
    failures = read_json(args.failures)["failures"]
    tests = sorted(t for tests in failures.values() for t in tests)
    require(tests, "no failures to check")
    if args.base_listing is None:
        require(not any(crate_of(test.split(" ", 1)[0]) == HTTP_BINARY for test in tests),
                "HTTP failures require exact merge-base nextest discovery")
        expressions = filter_expressions(tests, {}, binary=either_binary)
    else:
        # Exact merge-base ids, and only for binaries the merge-base builds;
        # no output means there is nothing to run there.
        suites = base_suites(args.base_listing)
        runnable = []
        for test in tests:
            binary = merge_base_binary(test, suites)
            if binary is not None:
                runnable.append(binary + " " + test.split(" ", 1)[1])
        expressions = filter_expressions(runnable, {}) if runnable else []
    for expression in expressions:
        print(expression)
    return 0


def baseline_packages(tests, crates, excluded=()):
    """The merge-base's workspace members that can hold `tests`, each a head test id.

    The packages `merge_base_binary` would look in: the test's own, the one a
    target move took it from, and the daemon for an HTTP test. One that is not
    a member there is left out, since cargo refuses to select it.
    """
    wanted = set()
    for test in tests:
        binary = test.split(" ", 1)[0]
        ids = {binary, RENAMED_BINARIES.get(binary, binary)}
        if crate_of(binary) == HTTP_BINARY:
            ids.add("plurxd")
        wanted.update(crate_of(name) for name in ids)
    return sorted((wanted & set(crates)) - set(excluded))


def command_baseline_packages(args):
    """Cargo arguments, one per line, that build only the failing tests' packages at the merge-base.

    With the features the lane's workspace build gives them, as a targeted
    development check has. No output means no package holds one of them.
    """
    failures = read_json(args.failures)["failures"]
    tests = sorted(t for tests in failures.values() for t in tests)
    require(tests, "no failures to check")
    excluded = Config.load(Path(CONFIG).read_text(encoding="utf-8")).excluded
    crates = workspace(Tree("HEAD", args.tree))
    packages = baseline_packages(tests, crates, excluded)
    features = devcheck_features(crates, packages, excluded) if packages else []
    for option, values in (("--package", packages), ("--features", features)):
        for value in values:
            print(option)
            print(value)
    return 0


# Long enough for every failing test of an ordinary red run at two threads; a
# head that breaks more than this is not a machine question.
HEAD_RERUN_SECONDS = 30 * 60


def run_logged(command, log, seconds):
    """Run `command` with its output in `log`; its exit status, or None when it was stopped."""
    with open(log, "wb") as output:
        process = subprocess.Popen(command, stdout=output, stderr=subprocess.STDOUT)
        try:
            return process.wait(timeout=seconds)
        except subprocess.TimeoutExpired:
            # nextest stops its tests on SIGTERM; killed outright it would
            # leave them running beside the merge-base's.
            process.terminate()
            try:
                process.wait(timeout=60)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
            return None


def command_head_rerun(args):
    """Run the shards' failing tests again at the head, on the calling job's machine.

    From the run's own archive, so these are the binaries the shards ran. The
    result only tells `classify` whether the machine explains a failure: it
    is plain nextest output, never the framed evidence a receipt is read
    from, and the shard's failure stands whatever happens here.
    """
    failures = read_json(args.failures)["failures"]
    tests = sorted(t for tests in failures.values() for t in tests)
    require(tests, "no failures to rerun")
    require_archive(read_json(args.plan), args.archive)
    # As the merge-base run: the same threads, and ignored tests admitted.
    command = nextest_command(args.archive, filter_expressions(tests, {}),
                              ["--run-ignored", "all", "--test-threads", str(args.threads)])
    scratch = use_checkout_test_tmp()
    try:
        EXTRACT.mkdir(parents=True, exist_ok=True)
        status = run_logged(command, args.log, HEAD_RERUN_SECONDS)
    finally:
        shutil.rmtree(scratch, ignore_errors=True)
        shutil.rmtree(EXTRACT, ignore_errors=True)
    print(Path(args.log).read_text(encoding="utf-8", errors="replace"))
    # 100 is nextest's "tests failed": an answer, like 0. After anything else
    # only the tests that finished have one, and `classify` says so.
    print("head rerun " + (f"stopped after {HEAD_RERUN_SECONDS}s" if status is None else f"nextest exited {status}"))
    return 0 if status in (0, 100) else 1


def command_classify(args):
    """Classify failure provenance for diagnostics, never promotion authority.

    A shard and this check are different machines with different CPU budgets,
    so a pass at the merge-base alone does not blame the change. With the
    head rerun beside it, the two commits are compared on one machine: a test
    that passes here at both is environment-sensitive: this machine does not
    reproduce the failure. The change may still have made the test slower or
    racier, so it is neither cleared nor passed: this command still fails on
    it and the shard's failure stands.
    """
    failures = read_json(args.failures)
    head_failures = failures["failures"]
    suites = base_suites(args.base_listing) if args.base_listing else None
    relocated = {}
    if suites is not None:
        requested = {test for tests in head_failures.values() for test in tests}
        for test in sorted(requested):
            binary, name = test.split(" ", 1)
            if binary != HTTP_BINARY:
                continue
            owner = merge_base_binary(test, suites)
            if owner is not None and owner != binary:
                base_key = f"{owner} {name}"
                previous = RENAMED_BINARIES["plurxd"]
                if owner == previous:
                    require(f"plurxd {name}" not in requested,
                            f"Merge-base case has multiple requested owners: {base_key}")
                require(base_key not in requested,
                        f"Merge-base case has multiple requested owners: {base_key}")
                relocated[base_key] = test
    base_outcomes = {}
    if Path(args.log).exists():
        logged = baseline_outcomes(Path(args.log).read_text(encoding="utf-8", errors="replace"))
        # A merge-base before a rename reports the test under its old binary id.
        renamed = {old: new for new, old in RENAMED_BINARIES.items()}
        for key, status in logged.items():
            binary, name = key.split(" ", 1)
            head_key = relocated.get(key, renamed.get(binary, binary) + " " + name)
            require(head_key not in base_outcomes,
                    f"merge-base log reports {head_key} under both its old and new binary id")
            base_outcomes[head_key] = status
    head_outcomes, head_seconds = {}, {}
    if args.head_log and Path(args.head_log).exists():
        head_text = Path(args.head_log).read_text(encoding="utf-8", errors="replace")
        head_outcomes, head_seconds = baseline_outcomes(head_text), logged_seconds(head_text)
    pre_existing, environment, new = {}, {}, {}
    for crate, tests in sorted(head_failures.items()):
        for test in tests:
            outcomes = (head_outcomes.get(test), base_outcomes.get(test))
            kind = (pre_existing if outcomes[1] == "FAIL" else
                    environment if outcomes == ("PASS", "PASS") else new)
            kind.setdefault(crate, []).append(test)
    lines = ["Rust units: failures checked at merge-base " + failures["base"][:12] + "."]
    for crate, tests in sorted(pre_existing.items()):
        lines += [f"- pre-existing on main (`{crate}`, diagnostic only): `{t}`" for t in tests]
    for crate, tests in sorted(environment.items()):
        lines += [f"- ENVIRONMENT-SENSITIVE failure (`{crate}`, failed on its shard, passes on this machine at both "
                  f"the head and the merge-base; {head_seconds.get(t, '?')} s at the head): `{t}`" for t in tests]
    if environment:
        lines.append("- An environment-sensitive failure was not reproduced here at either commit. The shard's load or "
                     "size may explain it, or the change may have made the test slower or racier. It is not a pass: "
                     "the test still needs one on a shard.")
    for crate, tests in sorted(new.items()):
        for test in tests:
            if base_outcomes.get(test) == "PASS":
                state = "passes at the merge-base"
            elif suites is not None and merge_base_binary(test, suites) is None:
                subject = "test case" if test.startswith(HTTP_BINARY + " ") else "test binary"
                state = f"new at head: its {subject} is absent at the merge-base"
            else:
                state = "not run at the merge-base (absent there, or it did not build)"
            if args.head_log:
                state += {"PASS": "; the head passes on this machine", "FAIL": "; the head fails again on this machine",
                          None: "; the head was not rerun on this machine"}[head_outcomes.get(test)]
            lines.append(f"- NEW failure (`{crate}`, {state}): `{test}`")
    summarize(lines)
    write_json(STATE / "classification.json", {"pre_existing": pre_existing, "environment_sensitive": environment,
                                               "new": new})
    return 1 if new or environment else 0


def command_recheck(args):
    """Say which of the shards' failures fail again at the head, on a second machine of a shard's size.

    Diagnostics, like `classify`: the shard's failure stands whatever the
    second run says, because the gate reads the verdict's `failures`, never
    this. Only when every failing test passed does it emit `reproduced=false`,
    and then the merge-base is not built: a test that passes at the head on a
    second try needs no other commit to show that the machine, the load or a
    race decides it. That answer must exit 0, because the Forgejo runner sends
    a job's outputs only when the job succeeds. Every other answer exits 1, so
    without a clear "no" the merge-base check runs.
    """
    failures = read_json(args.failures)
    outcomes, seconds = {}, {}
    if Path(args.log).exists():
        text = Path(args.log).read_text(encoding="utf-8", errors="replace")
        outcomes, seconds = baseline_outcomes(text), logged_seconds(text)
    tests = [(crate, test) for crate, names in sorted(failures["failures"].items()) for test in names]
    require(tests, "no failures to check")
    lines = [f"Rust units: failures run again at the head {failures['head'][:12]}."]
    for crate, test in tests:
        if outcomes.get(test) == "PASS":
            lines.append(f"- ENVIRONMENT-SENSITIVE failure (`{crate}`, failed on its shard, passes when run again at the "
                         f"head; {seconds.get(test, '?')} s): `{test}`")
        else:
            state = "fails again at the head" if test in outcomes else "was not run again"
            lines.append(f"- `{crate}`, {state}; the merge-base check classifies it: `{test}`")
    reproduced = any(outcomes.get(test) != "PASS" for _crate, test in tests)
    if not reproduced:
        lines.append("- Every failure passed on a second run, so the merge-base was not built. The shard's load may "
                     "explain it, or the change may have added a flaky test or made one slower or racier. It is not a "
                     "pass: each test still needs one on a shard.")
    summarize(lines)
    emit("reproduced", "true" if reproduced else "false")
    return 1 if reproduced else 0


def command_check_graph(args):
    """Fail when this module's manifest reading disagrees with cargo's own graph."""
    metadata = read_json(args.metadata, limit=256 * 1024 * 1024)
    ours = workspace(Tree("HEAD"))
    members = {p["name"]: p for p in metadata["packages"] if p["id"] in set(metadata["workspace_members"])}
    require(set(members) == set(ours), f"workspace members differ: cargo {sorted(members)} vs {sorted(ours)}")
    kinds = {None: "normal", "build": "build", "dev": "dev"}
    for name, package in members.items():
        theirs = {"normal": set(), "build": set(), "dev": set()}
        for dep in package["dependencies"]:
            if dep.get("path") and dep["name"] in members and dep["name"] != name:
                theirs[kinds[dep.get("kind")]].add(dep["name"])
        require(theirs == ours[name].deps, f"{name}: dependency graph differs from cargo metadata: "
                                           f"cargo {theirs} vs ours {ours[name].deps}")
    print(f"Workspace graph agrees with cargo metadata for {len(members)} members.")
    return 0


# --------------------------------------------------------------------------
# Development checks: named crates' tests, run by plurx's compile workflow
# (`ci-fleet compile submit --units`), published as ordinary crate receipts.


def devcheck_crates(text, keys):
    """The unit crates a development check names, each once, in order."""
    crates = text.split()
    require(crates, "a development check names at least one unit crate")
    require(len(crates) == len(set(crates)), "a development check names a crate twice")
    for crate in crates:
        require(CRATE_NAME.fullmatch(crate) and crate in keys.units,
                f"{crate!r} is not a unit crate at HEAD (unit crates: {', '.join(keys.units)})")
    return crates


def filter_matches(listing):
    """Tests a `nextest list -E <filterset>` listing reports as matching."""
    require(isinstance(listing, dict) and isinstance(listing.get("rust-suites"), dict),
            "nextest listing must contain a rust-suites object")
    found = set()
    for binary_id, suite in listing["rust-suites"].items():
        for name, case in (suite.get("testcases") or {}).items():
            match = case.get("filter-match") if isinstance(case, dict) else None
            if isinstance(match, dict) and match.get("status") == "matches":
                found.add(f"{binary_id} {name}")
    return found


def devcheck_plan(head, crates, keys, listing, config, run, matching=None):
    """A one-shard plan of exactly the named tests, keyed as the lane keys them.

    It is the lane's own plan (`make_plan`) of those crates with nothing
    adopted, narrowed to the tests the filterset matched. Its listing digest
    is the whole crate's, so a check that ran every test lets a later lane
    skip the crate outright.
    """
    pending = {"crates": {crate: {"key": keys.key(crate), "passed": [], "only": None} for crate in crates}}
    plan = make_plan({"head": head, "base": head}, pending, listing, config, run)
    partitioned, serial_all = [], []
    for entry in plan["crates"].values():
        if matching is not None:
            entry["remaining"] = [t for t in entry["remaining"] if t in matching]
            entry["serial"] = [t for t in entry["serial"] if t in matching]
        partitioned += entry["remaining"]
        serial_all += entry["serial"]
    require(partitioned or serial_all, "the development check selects no test of the named crates")
    suites = nextest_suites(listing)
    plan.update(shards=1, executor="shards", workspace=keys.workspace_key(),
                filters=filter_expressions(partitioned, suites) if partitioned else [],
                serial_filters=filter_expressions(serial_all, {}) if serial_all else [])
    return plan


def command_devcheck_filter(args):
    """The archive filterset: binaries of the crates the development check names."""
    config = Config.load(Path(CONFIG).read_text(encoding="utf-8"))
    crates = devcheck_crates(args.crates, Keys(Tree("HEAD"), config))
    print(" | ".join(f"package(={c})" for c in crates))
    return 0


def command_devcheck_features(args):
    """One `--features` value per line: the lane's, for a targeted check's crates."""
    config = Config.load(Path(CONFIG).read_text(encoding="utf-8"))
    tree = Tree("HEAD")
    named = devcheck_crates(args.crates, Keys(tree, config))
    for value in devcheck_features(workspace(tree), named, config.excluded):
        print(value)
    return 0


def command_devcheck_plan(args):
    config = Config.load(Path(CONFIG).read_text(encoding="utf-8"))
    tree = Tree("HEAD")
    keys = Keys(tree, config)
    crates = devcheck_crates(args.crates, keys)
    listing = read_json(args.listing, limit=256 * 1024 * 1024)
    matching = filter_matches(read_json(args.matching, limit=256 * 1024 * 1024)) if args.matching else None
    plan = devcheck_plan(tree.commit, crates, keys, listing, config,
                         int(os.environ.get("GITHUB_RUN_ID", "0")), matching)
    plan["archive"] = archive_identity(args.archive)
    write_json(args.output, plan)
    summarize([f"Rust units development check at {tree.commit[:12]}: "
               f"{sum(len(c['remaining']) + len(c['serial']) for c in plan['crates'].values())} tests."] +
              [f"- `{name}` key {c['key'][:16]}: {len(c['remaining']) + len(c['serial'])} of {c['listing']['count']}"
               for name, c in sorted(plan["crates"].items())])
    return 0


def command_devcheck_receipts(args):
    """Crate receipts from the check's one shard; this job is publisher and evidence."""
    plan = read_json(args.plan)
    outcome, problems = collect(plan, [read_json(args.receipt)])
    out = [crate_receipt(plan, crate, outcome, plan["run"], JOB_COMPILE, [JOB_COMPILE])
           for crate in sorted(plan["crates"])]
    write_crate_receipts(args.output, out)
    failures = {r["crate"]: r["failed"] for r in out if r["failed"]}
    lines = [f"Rust units development check: {sum(len(r['passed']) for r in out)} passed, "
             f"{sum(map(len, failures.values()))} failed."]
    if os.environ.get("UNITS_SCOPE") == "workspace":
        lines.append("A lane on the same crate keys adopts the passes.")
    lines += [f"- `{crate}` failed: " + ", ".join(f"`{t}`" for t in tests[:20]) for crate, tests in failures.items()]
    lines += [f"- incomplete: {problem}" for problem in problems]
    summarize(lines)
    emit("failures", "true" if failures else "false")
    emit("complete", "false" if problems else "true")
    for receipt in out:
        emit(f"key_{receipt['crate'].replace('-', '_')}", receipt["key"])
    return 0


def command_local(args):
    base = subprocess.run(["git", "merge-base", args.base, "HEAD"], stdout=subprocess.PIPE,
                          text=True, check=True).stdout.strip()
    doc = selection("HEAD", base)
    due = sorted(name for name, entry in doc["crates"].items() if entry["due"])
    for name in due:
        print(f"due: {name} — " + ", ".join(doc["crates"][name]["reason"]))
    if not due:
        print("No unit crate's inputs changed; nothing to run.")
        return 0
    config = Config.load(Path(CONFIG).read_text(encoding="utf-8"))
    expression = " | ".join(f"package(={name})" for name in due)
    commands = [["cargo", "nextest", "run", "--locked", "--workspace", "--exclude",
                 *[x for c in config.excluded for x in (c,)],
                 *[x for f in LANE_FEATURES for x in ("--features", f)], "--no-fail-fast", "-E", expression]]
    serial = [t for name in due for t in config.serial_ignored.get(name, ())]
    if serial:
        commands.append(commands[0][:-2] + ["--run-ignored", "only", "--test-threads", "1", "-E",
                                            " | ".join(f"test(={t})" for t in serial)])
    for command in commands:
        print("+ " + " ".join(f"'{part}'" if " " in part or "|" in part else part for part in command))
        if args.run:
            result = subprocess.run(command)
            if result.returncode:
                return result.returncode
    return 0


def main(argv=None):
    parser = argparse.ArgumentParser(prog="python3 -m validation.rust_units", description=__doc__.split("\n")[0])
    sub = parser.add_subparsers(dest="command", required=True)
    p = sub.add_parser("select", help="content keys at head and merge-base; which crates are due")
    p.add_argument("--base", required=True)
    p.add_argument("--head", default="HEAD")
    p.add_argument("--output", default=str(STATE / "selection.json"))
    p.add_argument("--scope", type=str.lower, choices=SCOPES, default="selected",
                   help="selected: crates whose keys changed; workspace: every unit crate, whole")
    p.set_defaults(func=command_select)
    p = sub.add_parser("adopt", help="drop tests already passed under the same key")
    p.add_argument("--selection", default=str(STATE / "selection.json"))
    # The forge may render a boolean input as "True".
    p.add_argument("--adopt", type=str.lower, choices=("true", "false"), default="true",
                   help="false: adopt nothing; every due test must pass in this run")
    p.add_argument("--output", default=str(STATE / "pending.json"))
    p.set_defaults(func=command_adopt)
    p = sub.add_parser("archive-filter", help="nextest archive filterset for the pending crates")
    p.add_argument("--pending", default=str(STATE / "pending.json"))
    p.set_defaults(func=command_package_filter)
    p = sub.add_parser("check-graph", help="compare the manifest graph with cargo metadata")
    p.add_argument("--metadata", required=True)
    p.set_defaults(func=command_check_graph)
    p = sub.add_parser("plan", help="split the pending tests into shards")
    p.add_argument("--selection", default=str(STATE / "selection.json"))
    p.add_argument("--pending", default=str(STATE / "pending.json"))
    p.add_argument("--listing", required=True)
    p.add_argument("--archive", required=True, help="the archive the listing was read from")
    p.add_argument("--output", default=str(STATE / "plan.json"))
    p.add_argument("--fanout", action="store_true",
                   help="run a plan of two or more shards as one job on AWS spot VMs (validation/fanout/ci.py)")
    p.set_defaults(func=command_plan)
    p = sub.add_parser("shard", help="run one partition of the plan from the archive")
    p.add_argument("--plan", default=str(STATE / "plan.json"))
    p.add_argument("--archive", required=True)
    p.add_argument("--index", type=int, required=True)
    p.add_argument("--threads", type=int, default=2)
    p.set_defaults(func=command_shard)
    p = sub.add_parser("test-tmp", help="make test scratch named through a symlink; print the TMPDIR path")
    p.add_argument("--under", required=True, help="the directory to create the scratch in")
    p.set_defaults(func=command_test_tmp)
    p = sub.add_parser("verdict", help="prove coverage, write per-crate receipts")
    p.add_argument("--plan", default=str(STATE / "plan.json"))
    p.add_argument("--receipts", required=True)
    p.add_argument("--output", default=str(STATE / "receipts"))
    p.set_defaults(func=command_verdict)
    p = sub.add_parser("workspace-receipt", help="the workspace receipt of a run that executed nothing")
    p.add_argument("--plan", default=str(STATE / "plan.json"), help="used when present")
    p.add_argument("--pending", default=str(STATE / "pending.json"))
    p.add_argument("--output", default=str(STATE / "workspace" / "receipt.json"))
    p.set_defaults(func=command_workspace_receipt)
    p = sub.add_parser("verify-workspace", help="check a workspace receipt proves every unit crate at a head")
    p.add_argument("--receipt", required=True)
    p.add_argument("--head", required=True)
    p.add_argument("--run", type=int, required=True)
    p.add_argument("--require-no-adoption", action="store_true",
                   help="refuse any pass adopted from another run, or from a rerun job of this one")
    p.set_defaults(func=command_verify_workspace)
    p = sub.add_parser("baseline-filter", help="filtersets for the failures, for the merge-base run")
    p.add_argument("--failures", default=str(STATE / "failures.json"))
    p.add_argument("--base-listing", help="the merge-base's `cargo nextest list --message-format json`")
    p.set_defaults(func=command_baseline_filter)
    p = sub.add_parser("baseline-packages", help="cargo arguments for the failing tests' packages at the merge-base")
    p.add_argument("--failures", default=str(STATE / "failures.json"))
    p.add_argument("--tree", required=True, help="the checkout whose HEAD is the merge-base")
    p.set_defaults(func=command_baseline_packages)
    p = sub.add_parser("recheck", help="which failures a second run at the head reproduces")
    p.add_argument("--failures", default=str(STATE / "failures.json"))
    p.add_argument("--log", required=True, help="the head-rerun output from the same job")
    p.set_defaults(func=command_recheck)
    p = sub.add_parser("head-rerun", help="run the failures again at the head")
    p.add_argument("--failures", default=str(STATE / "failures.json"))
    p.add_argument("--plan", default=str(STATE / "plan.json"))
    p.add_argument("--archive", required=True)
    p.add_argument("--log", required=True, help="where to write the nextest output")
    p.add_argument("--threads", type=int, default=2)
    p.set_defaults(func=command_head_rerun)
    p = sub.add_parser("classify", help="pre-existing, environment-sensitive and new failures")
    p.add_argument("--failures", default=str(STATE / "failures.json"))
    p.add_argument("--log", required=True, help="the merge-base nextest output")
    p.add_argument("--head-log", help="the head-rerun output from the same job")
    p.add_argument("--base-listing", help="the merge-base's `cargo nextest list --message-format json`")
    p.set_defaults(func=command_classify)
    p = sub.add_parser("devcheck-filter", help="nextest archive filterset for a development check's crates")
    p.add_argument("--crates", required=True)
    p.set_defaults(func=command_devcheck_filter)
    p = sub.add_parser("devcheck-features", help="the lane's features for a targeted check's crates, as --features values")
    p.add_argument("--crates", required=True)
    p.set_defaults(func=command_devcheck_features)
    p = sub.add_parser("devcheck-plan", help="a one-shard plan of a development check's tests")
    p.add_argument("--crates", required=True)
    p.add_argument("--listing", required=True)
    p.add_argument("--archive", required=True, help="the archive the listing was read from")
    p.add_argument("--matching", help="the same listing filtered by the check's filterset")
    p.add_argument("--output", default=str(STATE / "plan.json"))
    p.set_defaults(func=command_devcheck_plan)
    p = sub.add_parser("devcheck-receipts", help="crate receipts from a development check's shard")
    p.add_argument("--plan", default=str(STATE / "plan.json"))
    p.add_argument("--receipt", default=str(STATE / "shard" / "receipt.json"))
    p.add_argument("--output", default=str(STATE / "receipts"))
    p.set_defaults(func=command_devcheck_receipts)
    p = sub.add_parser("local", help="print (or --run) the same selection with cargo nextest")
    p.add_argument("--base", default="origin/main")
    p.add_argument("--run", action="store_true")
    p.set_defaults(func=command_local)
    args = parser.parse_args(argv)
    try:
        return args.func(args)
    except UnitsError as error:
        print(f"rust_units: {error}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
