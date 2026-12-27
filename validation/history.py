"""Audit corrective commits against current validation evidence."""

from __future__ import annotations

import argparse
from collections import Counter
import contextlib
import dataclasses
import functools
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import tomllib
from typing import Callable

from validation.runner import (
    Catalog, CatalogError, REPO_ROOT, glob_regex, load_catalog, normalize_path,
)
from validation.test_markers import TEST_ADDITION_RE, defines_test


DEFAULT_COVERAGE = REPO_ROOT / "validation" / "regressions.d"
DEFAULT_CLIENT_FIXES = REPO_ROOT / "tests" / "client-fixes.toml"
DEFAULT_MERGE_LEDGER = REPO_ROOT / "validation" / "merge-errata.toml"
DEFAULT_MOVES = REPO_ROOT / "validation" / "moves.toml"
COVERAGE_FIELDS = frozenset({"commits", "points", "checks", "reason", "ignore"})
ISSUE_RE = re.compile(
    r"(^fix(?:\b|[(:])|^(?:perf(?:\([^)]*\))?:|address|hide|align|bind|delay|do not|fit|"
    r"harden|make .* (?:valid|playable)|map hls|normalize|put .* actually|"
    r"rebuild|refine|refresh|report (?:delivered|what)|reuse|right-align|route|"
    r"scope|signal|tighten|use latest)\b|"
    r"\b(?:bug|regression|crash|hang|freeze|broken|stale|race|wrong|failure|failed|"
    r"defect|bypass|lockout|clipped|clipping|fix(?:es|ed)?|stop(?:s|ped|ping)?|"
    r"avoid(?:s|ed|ing)?|correct(?:s|ed|ion)?|restore(?:s|d)?|prevent(?:s|ed|ing)?|"
    r"bound(?:s|ed|ing)?|keep(?:s|ing)?|remove(?:s|d|ing)?|withdraw(?:s|n)?|"
    r"omit(?:s|ted|ting)?|preserve(?:s|d|ing)?|repair(?:s|ed|ing)?|"
    r"refuse(?:s|d|ing)?|recover(?:y|ed|ing)?|survive(?:s|d|ing)?|fallback|"
    r"invalid|incompatible|compatible|truth|free each)\b|"
    r"^(?:roll back|revert unsupported|make .* fail|give .* back))",
    re.IGNORECASE,
)

# The narrow rule, from §3.2 of
# docs/ci/LEDGER-TEXT-CONTRACTS-AND-RELEASE-TAGS.md: Conventional Commit
# corrective prefixes and nothing else.
#
# READ THIS BEFORE WIDENING IT. The set above is what this replaces, and it
# is wide on purpose-turned-accident: it matches body words, so a `docs:`
# commit whose subject contains "keeps" is corrective, and that is what
# produced the self-referential ledger fragments (a ledger-only commit mapped
# to the validation framework so that the check which demanded it is
# satisfied by it). Narrowing is not free. Measured over this repository's
# whole history at `fad591a4`, `ISSUE_RE` matches 2,028 subjects and this
# matches 1,241; 809 subjects stop being audited, and some of them really are
# corrective — `feat(scan): add bounded identity repair` carries a repair and
# `ci: restore complete watch integration preflight` restores a gate. A
# behaviour fix mislabelled `chore(` or `refactor(` now passes with no
# evidence. That escape is accepted, and AGENTS.md carries the rule that
# answers it: if a change alters behaviour a user could observe, its subject
# is `fix(` or `perf(`.
#
# The two rules are **not** nested. 22 subjects match this and not `ISSUE_RE`
# — every `perf(<scope>):` commit in the repository, because `ISSUE_RE`'s
# `perf` alternative is followed by a `\b` that a `:` and a space cannot
# satisfy. Applying this rule to the whole history would therefore make 22
# already-landed commits newly corrective and newly unevidenced. That is why
# the rule is chosen per commit by `_corrective_rule_for`, at the boundary,
# rather than swapped wholesale.
CORRECTIVE_RE = re.compile(r"^(fix|perf)(\([^)]*\))?[:!]")
# `Regression-Test: <path>::<name>` — the PR-level field of §3.1, carried onto
# the landing commit. Not a SHA, so a rebase cannot invalidate it. One parser
# reads both carriers, the pull request description before merge and the
# landing commit's message after it, so "the same line" means the same thing
# in both places: a line anywhere in the text, not only in a final trailer
# paragraph that a merge tool is free to reflow.
REGRESSION_TRAILER = "Regression-Test"
REGRESSION_FIELD_RE = re.compile(
    rf"^[ \t]*{REGRESSION_TRAILER}:[ \t]*(?P<value>\S.*?)[ \t]*$", re.MULTILINE
)
# The shapes a landing commit takes. The first two are
# `tests/operations/test_status_pr_claims.py`'s, so a squashed PR is covered
# as well as a Forgejo merge commit. The third is how an integration branch
# carries a plan PR — `Merge plan/C-08 (#461) at <sha>` — before the
# integration PR itself lands; its trailers count for the commits it brings.
MERGE_SUBJECT_RE = re.compile(r"^Merge pull request '(?P<title>.*)' \(#(?P<pull>\d+)\)")
MANUAL_MERGE_SUBJECT_RE = re.compile(r"^Merge PR #(?P<pull>\d+): (?P<title>.+)$")
SQUASH_SUBJECT_RE = re.compile(r"^(?P<title>.*) \(#(?P<pull>\d+)\)$")
INTEGRATION_SUBJECT_RE = re.compile(
    r"^Merge (?P<title>[^\s']+) \(#(?P<pull>\d+)\)(?: at [0-9a-f]{7,64})?$"
)


def parse_regression_fields(text: str) -> tuple[str, ...]:
    """Every `Regression-Test:` value in a description or a commit message."""

    return tuple(match.group("value") for match in REGRESSION_FIELD_RE.finditer(text))


class HistoryError(ValueError):
    """The regression coverage ledger is malformed."""


@dataclasses.dataclass(frozen=True)
class IssueCommit:
    sha: str
    subject: str
    paths: tuple[str, ...]
    point_ids: tuple[str, ...]
    direct_test_evidence: bool


@dataclasses.dataclass(frozen=True)
class CoverageEntry:
    origin: str
    commits: tuple[str, ...]
    points: tuple[str, ...]
    checks: tuple[str, ...]
    reason: str
    ignore: bool


@dataclasses.dataclass(frozen=True)
class ClientFixEntry:
    id: str
    commits: tuple[str, ...]
    source: str
    source_anchor: str
    test: str
    test_anchor: str
    supplements: str | None = None
    # The tests/client-fixes.d/ fragment the row lives in; None for a ledger row.
    file: Path | None = None


@dataclasses.dataclass(frozen=True)
class ClientFixLedger:
    enforce_after: str | None
    fixes: tuple[ClientFixEntry, ...]


@dataclasses.dataclass(frozen=True)
class MergeErratum:
    """One landing commit whose trailer is wrong and can never be amended."""

    commit: str
    reason: str


@dataclasses.dataclass(frozen=True)
class VerifiedLanding:
    """Immutable API merge identity; recognition only, never a trailer waiver."""

    commit: str
    tree: str
    parents: tuple[str, str]
    title: str
    pull: str
    reason: str


@dataclasses.dataclass(frozen=True)
class MergeLedger:
    """The boundary the freeze is measured from, and the permanent errata.

    `enforce_after` is the boundary commit of §3.1's phase table. Unset means
    phase A: every commit keeps the legacy corrective rule, `regressions.d/`
    still accepts new fragments, and the merge-trailer audit reports nothing.
    Set means phase B for everything past it, and phase C for everything at or
    before it.
    """

    enforce_after: str | None
    errata: tuple[MergeErratum, ...]
    landings: tuple[VerifiedLanding, ...] = ()


@dataclasses.dataclass(frozen=True)
class MergeRegression:
    """A landing commit past the boundary, and what its trailers resolved to."""

    landing: str
    pull: str
    title: str
    corrective: bool
    tests: tuple[str, ...]
    resolved: bool


@dataclasses.dataclass(frozen=True)
class HistoryReport:
    issues: tuple[IssueCommit, ...]
    covered_by_entry: tuple[str, ...]
    covered_by_anchor: tuple[str, ...]
    ignored: tuple[str, ...]
    errors: tuple[str, ...]
    merges: tuple[MergeRegression, ...] = ()
    pending: tuple[str, ...] = ()
    covered_by_trailer: tuple[str, ...] = ()
    # With a merge target: the errors the target already has. Reported, never
    # failing the change (`audit_history`'s `merge_target`).
    inherited: tuple[str, ...] = ()
    merge_target: str | None = None
    # The state's catalog and move table, for the merge-target point-loss
    # guard (`_point_losses`); never written to the report file.
    catalog: Catalog | None = dataclasses.field(default=None, compare=False, repr=False)
    moves: MoveTable | None = dataclasses.field(default=None, compare=False, repr=False)

    @property
    def direct_count(self) -> int:
        return sum(issue.direct_test_evidence for issue in self.issues)

    @property
    def mapped_count(self) -> int:
        return len(self.covered_by_entry)

    @property
    def ignored_count(self) -> int:
        return len(self.ignored)

    @property
    def anchored_count(self) -> int:
        return len(self.covered_by_anchor)


class _Errors(list):
    """Error messages, each with the key it is compared by.

    A pull request is judged by the errors its merge candidate has beyond
    those its merge target already has (`_own_errors`), compared by key and
    by count. A message's key is the message itself, except that inside an
    `about(where, stable)` block a row's position (`fixes[115]`), which moves
    when rows are added above it, is replaced by its stable name.
    """

    def __init__(self) -> None:
        super().__init__()
        self.keys: list[str] = []
        self._rename: tuple[str, str] | None = None

    def append(self, message: str) -> None:  # type: ignore[override]
        super().append(message)
        rename = self._rename
        self.keys.append(message.replace(*rename) if rename else message)

    @contextlib.contextmanager
    def about(self, where: str, stable: str):
        previous = self._rename
        self._rename = (where, stable)
        try:
            yield
        finally:
            self._rename = previous


def _own_errors(candidate: _Errors, target: _Errors) -> tuple[tuple[str, ...], tuple[str, ...]]:
    """(the candidate's errors the target does not have, those it does).

    Compared by key and by count: a second duplicate anchor row added beside
    one already on the target is the change's own, though the message is the
    same. This is the whole of attribution. It replaces blaming an error on
    the files and commits it mentions, which made a pull request that edited
    tests/client-fixes.toml own every anchor gap already on main
    (2026-12-03..05: six lane runs failed for #2177's and #2239's gaps).
    """

    remaining = Counter(target.keys)
    own: list[str] = []
    inherited: list[str] = []
    for message, key in zip(candidate, candidate.keys):
        if remaining[key] > 0:
            remaining[key] -= 1
            inherited.append(message)
        else:
            own.append(message)
    return tuple(dict.fromkeys(own)), tuple(dict.fromkeys(inherited))


def _strings(value: object, field: str) -> tuple[str, ...]:
    if value is None:
        return ()
    if not isinstance(value, list) or not all(isinstance(item, str) for item in value):
        raise HistoryError(f"{field} must be an array of strings")
    return tuple(value)


def _commit_prefixes(value: object, field: str) -> tuple[str, ...]:
    prefixes = _strings(value, field)
    if not all(re.fullmatch(r"[0-9a-f]{7,40}", prefix) for prefix in prefixes):
        raise HistoryError(f"{field} must contain Git SHA prefixes")
    return prefixes


def _load_coverage_fragment(path: Path) -> CoverageEntry:
    name = path.name
    try:
        with path.open("rb") as handle:
            raw = tomllib.load(handle)
    except (OSError, tomllib.TOMLDecodeError) as exc:
        raise HistoryError(f"cannot read {path}: {exc}") from exc
    if raw.get("version") != 1:
        raise HistoryError(f"{name} regression coverage version must be 1")
    stray = set(raw) - {"version", "coverage"}
    if stray:
        raise HistoryError(f"{name} has unknown keys {', '.join(sorted(stray))}")

    items = raw.get("coverage")
    if not isinstance(items, list) or len(items) != 1:
        raise HistoryError(f"{name} must hold exactly one [[coverage]] entry")
    item = items[0]
    if not isinstance(item, dict):
        raise HistoryError(f"{name} coverage entry must be a table")
    unknown = set(item) - COVERAGE_FIELDS
    if unknown:
        raise HistoryError(
            f"{name} coverage entry has unknown keys {', '.join(sorted(unknown))}"
        )

    entry = CoverageEntry(
        origin=name,
        commits=_commit_prefixes(item.get("commits"), f"{name} commits"),
        points=_strings(item.get("points"), f"{name} points"),
        checks=_strings(item.get("checks"), f"{name} checks"),
        reason=str(item.get("reason", "")).strip(),
        ignore=bool(item.get("ignore", False)),
    )
    # The file name carries the first mapped commit, so two branches can never
    # choose the same path for two different entries. That binding is what
    # makes the directory conflict-free rather than merely conflict-prone.
    if entry.commits:
        lead = entry.commits[0]
        if path.stem != lead and not path.stem.startswith(f"{lead}-"):
            raise HistoryError(
                f"{name} must be named {lead}.toml or {lead}-<slug>.toml "
                f"after its first mapped commit"
            )
    return entry


def load_legacy_coverage(path: Path) -> tuple[CoverageEntry, ...]:
    """Load a pre-migration shared ledger for a one-time fidelity check."""

    try:
        with path.open("rb") as handle:
            raw = tomllib.load(handle)
    except (OSError, tomllib.TOMLDecodeError) as exc:
        raise HistoryError(f"cannot read {path}: {exc}") from exc
    if raw.get("version") != 1:
        raise HistoryError(f"{path.name} regression coverage version must be 1")
    stray = set(raw) - {"version", "coverage"}
    if stray:
        raise HistoryError(f"{path.name} has unknown keys {', '.join(sorted(stray))}")

    entries: list[CoverageEntry] = []
    for index, item in enumerate(raw.get("coverage", [])):
        where = f"{path.name} coverage[{index}]"
        if not isinstance(item, dict):
            raise HistoryError(f"{where} must be a table")
        unknown = set(item) - COVERAGE_FIELDS
        if unknown:
            raise HistoryError(f"{where} has unknown keys {', '.join(sorted(unknown))}")
        entries.append(
            CoverageEntry(
                origin=where,
                commits=_commit_prefixes(item.get("commits"), f"{where} commits"),
                points=_strings(item.get("points"), f"{where} points"),
                checks=_strings(item.get("checks"), f"{where} checks"),
                reason=str(item.get("reason", "")).strip(),
                ignore=bool(item.get("ignore", False)),
            )
        )
    return tuple(entries)


def verify_migration_fidelity(legacy_path: Path, fragments_path: Path) -> None:
    """Refuse a migration that drops or changes any shared-ledger entry."""

    def meaning(entry: CoverageEntry) -> tuple[object, ...]:
        return (entry.commits, entry.points, entry.checks, entry.reason, entry.ignore)

    legacy = Counter(meaning(entry) for entry in load_legacy_coverage(legacy_path))
    if not fragments_path.is_dir():
        raise HistoryError(f"cannot read {fragments_path}: not a directory")
    fragment_entries = tuple(
        _load_coverage_fragment(fragment)
        for fragment in sorted(fragments_path.glob("*.toml"))
    )
    fragments = Counter(meaning(entry) for entry in fragment_entries)
    if legacy != fragments:
        missing = sum((legacy - fragments).values())
        extra = sum((fragments - legacy).values())
        raise HistoryError(
            "regression-ledger migration changed entry meaning: "
            f"{missing} missing and {extra} extra"
        )


def load_coverage(path: Path = DEFAULT_COVERAGE) -> tuple[CoverageEntry, ...]:
    """Load every `[[coverage]]` fragment from a regression-mapping directory.

    One entry per file means an author appends a new file instead of editing a
    shared tail, so concurrent corrective changes never collide.
    """

    legacy = path.with_suffix(".toml")
    if legacy.exists():
        raise HistoryError(
            f"{legacy.name} is no longer the regression ledger: move each "
            f"[[coverage]] entry into {path.name}/<commit>-<slug>.toml"
        )
    if not path.is_dir():
        raise HistoryError(f"cannot read {path}: not a directory")
    return tuple(
        _load_coverage_fragment(fragment)
        for fragment in sorted(path.glob("*.toml"))
    )


def client_fix_fragments(path: Path) -> list[Path]:
    """The fragment files beside the ledger: `tests/client-fixes.d/*.toml`, in name order.

    A pull request adds its new rows as a file of its own there, so two pull
    requests adding fixes never edit the same lines; `scripts/fold` moves them
    into the ledger after merge once the folder passes its bound, and at every
    release cut.
    """

    folder = path.with_name(path.stem + ".d")
    return sorted(folder.glob("*.toml")) if folder.is_dir() else []


def _client_fix_rows(path: Path, raw: dict) -> list[tuple[str, object, Path | None]]:
    rows: list[tuple[str, object, Path | None]] = [
        (f"fixes[{index}]", item, None) for index, item in enumerate(raw.get("fixes", []))
    ]
    for fragment in client_fix_fragments(path):
        try:
            with fragment.open("rb") as handle:
                extra = tomllib.load(handle)
        except (OSError, tomllib.TOMLDecodeError) as exc:
            raise HistoryError(f"cannot read {fragment}: {exc}") from exc
        if set(extra) != {"fixes"} or not isinstance(extra["fixes"], list) or not extra["fixes"]:
            raise HistoryError(
                f"{fragment.name} must hold only one or more [[fixes]] rows "
                "(version and enforce_after live in the ledger)"
            )
        rows.extend(
            (f"{fragment.name} fixes[{index}]", item, fragment) for index, item in enumerate(extra["fixes"])
        )
    return rows


def load_client_fixes(path: Path) -> ClientFixLedger:
    if not path.exists():
        return ClientFixLedger(enforce_after=None, fixes=())
    try:
        with path.open("rb") as handle:
            raw = tomllib.load(handle)
    except (OSError, tomllib.TOMLDecodeError) as exc:
        raise HistoryError(f"cannot read {path}: {exc}") from exc
    if raw.get("version") != 1:
        raise HistoryError("client fix ledger version must be 1")
    enforce_after = raw.get("enforce_after")
    if enforce_after is not None and (
        not isinstance(enforce_after, str)
        or not re.fullmatch(r"[0-9a-f]{7,40}", enforce_after)
    ):
        raise HistoryError("client fix enforce_after must be a Git SHA prefix")

    entries: list[ClientFixEntry] = []
    for where, item, fragment in _client_fix_rows(path, raw):
        if not isinstance(item, dict):
            raise HistoryError(f"{where} must be a table")
        required = {
            "id",
            "commits",
            "source",
            "source_anchor",
            "test",
            "test_anchor",
        }
        if set(item) not in (required, required | {"supplements"}):
            raise HistoryError(
                f"{where} must contain exactly {', '.join(sorted(required))} "
                "and optionally supplements"
            )
        supplements = item.get("supplements")
        if "supplements" in item and (
            not isinstance(supplements, str) or not supplements.strip()
        ):
            raise HistoryError(f"{where}.supplements must be a nonempty primary fix id")
        entries.append(
            ClientFixEntry(
                id=str(item["id"]),
                commits=_commit_prefixes(item["commits"], f"{where}.commits"),
                source=str(item["source"]),
                source_anchor=str(item["source_anchor"]),
                test=str(item["test"]),
                test_anchor=str(item["test_anchor"]),
                supplements=supplements,
                file=fragment,
            )
        )
    # A supplementary row adds live obligations to exactly one primary; it
    # does not own a second copy of that primary's corrective commit.
    for index, entry in enumerate(entries):
        where = f"fixes[{index}]"
        if entry.supplements is None:
            if not entry.commits:
                raise HistoryError(f"{where} primary fix has no commits")
            continue
        if entry.commits:
            raise HistoryError(f"{where} supplementary fix cannot claim commits")
        if entry.supplements == entry.id:
            raise HistoryError(f"{where} supplementary fix cannot reference itself")
        parents = [parent for parent in entries if parent.id == entry.supplements]
        if len(parents) != 1:
            raise HistoryError(f"{where} supplements must identify one existing primary fix")
        if parents[0].supplements is not None:
            raise HistoryError(f"{where} supplements must reference a primary, not a supplement")
    return ClientFixLedger(enforce_after=enforce_after, fixes=tuple(entries))


def load_merge_ledger(path: Path = DEFAULT_MERGE_LEDGER) -> MergeLedger:
    """Read the boundary and the permanent errata.

    A missing file is phase A, not an error: the freeze is a policy someone
    turns on by writing a boundary down, and a checkout without the file is a
    checkout from before that happened.
    """

    if not path.exists():
        return MergeLedger(enforce_after=None, errata=())
    try:
        with path.open("rb") as handle:
            raw = tomllib.load(handle)
    except (OSError, tomllib.TOMLDecodeError) as exc:
        raise HistoryError(f"cannot read {path}: {exc}") from exc
    if raw.get("version") != 1:
        raise HistoryError(f"{path.name} version must be 1")
    stray = set(raw) - {"version", "enforce_after", "errata", "landings"}
    if stray:
        raise HistoryError(f"{path.name} has unknown keys {', '.join(sorted(stray))}")
    enforce_after = raw.get("enforce_after")
    if enforce_after is not None and (
        not isinstance(enforce_after, str)
        or not re.fullmatch(r"[0-9a-f]{7,40}", enforce_after)
    ):
        raise HistoryError(f"{path.name} enforce_after must be a Git SHA prefix")

    errata: list[MergeErratum] = []
    for index, item in enumerate(raw.get("errata", [])):
        where = f"{path.name} errata[{index}]"
        if not isinstance(item, dict):
            raise HistoryError(f"{where} must be a table")
        if set(item) != {"commit", "reason"}:
            raise HistoryError(f"{where} must contain exactly commit, reason")
        commit = str(item["commit"])
        if not re.fullmatch(r"[0-9a-f]{7,40}", commit):
            raise HistoryError(f"{where}.commit must be a Git SHA prefix")
        reason = str(item["reason"]).strip()
        if not reason:
            raise HistoryError(f"{where} has no reason")
        errata.append(MergeErratum(commit=commit, reason=reason))
    landings: list[VerifiedLanding] = []
    for index, item in enumerate(raw.get("landings", [])):
        where = f"{path.name} landings[{index}]"
        required = {"commit", "tree", "parents", "title", "pull", "reason"}
        if not isinstance(item, dict) or set(item) != required:
            raise HistoryError(f"{where} must contain exactly {', '.join(sorted(required))}")
        for field in ("commit", "tree"):
            if not isinstance(item[field], str) or not re.fullmatch(r"[0-9a-f]{40}", item[field]):
                raise HistoryError(f"{where}.{field} must be a full Git SHA")
        parents = item["parents"]
        if (not isinstance(parents, list) or len(parents) != 2
                or any(not isinstance(parent, str) or not re.fullmatch(r"[0-9a-f]{40}", parent) for parent in parents)
                or parents[0] == parents[1]):
            raise HistoryError(f"{where}.parents must be two distinct full ordered Git SHAs")
        if not isinstance(item["pull"], str) or not re.fullmatch(r"[1-9][0-9]*", item["pull"]):
            raise HistoryError(f"{where}.pull must be a positive PR number string")
        for field in ("title", "reason"):
            if not isinstance(item[field], str) or not item[field].strip() or "\n" in item[field]:
                raise HistoryError(f"{where}.{field} must be a nonempty single line")
        if any(row.commit == item["commit"] for row in landings):
            raise HistoryError(f"{where} duplicates landing {item['commit']}")
        landings.append(VerifiedLanding(item["commit"], item["tree"], tuple(parents),
                                        item["title"], item["pull"], item["reason"]))
    return MergeLedger(enforce_after=enforce_after, errata=tuple(errata), landings=tuple(landings))


@dataclasses.dataclass(frozen=True)
class Move:
    """One recorded move: `source` now lives at `target`, or was retired.

    A source ending in `/` is a folder, and its target is one too: every
    path below the source lives at the same relative path below the target.
    """

    source: str
    target: str | None
    retired: str | None
    origin: str


@dataclasses.dataclass(frozen=True)
class PointLossAck:
    """A reviewed loss: `point` may leave these commits' point sets (all, with no commits)."""

    point: str
    commits: tuple[str, ...]
    reason: str


@dataclasses.dataclass(frozen=True)
class MoveTable:
    """Where the files corrective commits touched went (`validation/moves.toml`).

    The audit maps a corrective commit to points by the paths it touched,
    without rename detection, so a move took that commit's points away unless
    points.toml kept the old spelling beside the new one (and the old one in
    `allow_unmatched_globs`), and nothing noticed a move that did neither
    unless a ledger row's points stopped intersecting. With the table, each
    path is matched under its own spelling and under the one the table
    resolves it to, so point globs name only current paths.

    The table is fail-closed (`_check_moves`): a path under `watch` that a
    corrective commit touched and that is gone from the tree must be resolved
    by a move to a path in the tree, or retired. Paths already gone when the
    table started (`since`) are outside the rule.
    """

    since: str | None
    watch: tuple[str, ...]
    moves: tuple[Move, ...]
    acknowledged: tuple[PointLossAck, ...] = ()

    def resolve(self, path: str) -> tuple[str | None, Move | None]:
        """The path's current spelling, and the last move that gave it.

        `(path, None)` when no move names it; `(None, move)` when the chain
        ends in a retirement, or never ends (a cycle, which `load_moves`
        refuses). A file moved twice is followed to the end.
        """

        current, last = path, None
        # A row used twice is a cycle, including one whose path grows each
        # time round (b/ -> c/b/ with c/ -> b/), which never revisits a path.
        used: set[str] = set()
        while True:
            move = self._move_for(current)
            if move is None:
                return current, last
            if move.source in used:
                return None, last
            used.add(move.source)
            last = move
            if move.target is None:
                return None, move
            current = (
                move.target + current[len(move.source):]
                if move.source.endswith("/") else move.target
            )

    def _move_for(self, path: str) -> Move | None:
        for move in self.moves:
            if move.source == path:
                return move
        folders = [
            move for move in self.moves
            if move.source.endswith("/") and path.startswith(move.source)
        ]
        return max(folders, key=lambda move: len(move.source)) if folders else None

    def watches(self, path: str) -> bool:
        normalized = normalize_path(path)
        return any(pattern.match(normalized) for pattern in _watch_patterns(self.watch))


@functools.lru_cache(maxsize=16)
def _watch_patterns(watch: tuple[str, ...]) -> tuple[re.Pattern[str], ...]:
    return tuple(glob_regex(pattern) for pattern in watch)


_MOVE_PATH_RE = re.compile(r"[A-Za-z0-9_.@+-][A-Za-z0-9_.@+/-]*")


def load_moves(path: Path = DEFAULT_MOVES) -> MoveTable | None:
    """Read the move table. A checkout without one has no table and no rule."""

    if not path.exists():
        return None
    try:
        with path.open("rb") as handle:
            raw = tomllib.load(handle)
    except (OSError, tomllib.TOMLDecodeError) as exc:
        raise HistoryError(f"cannot read {path}: {exc}") from exc
    if raw.get("version") != 1:
        raise HistoryError(f"{path.name} version must be 1")
    stray = set(raw) - {"version", "since", "watch", "moves", "acknowledged_point_loss"}
    if stray:
        raise HistoryError(f"{path.name} has unknown keys {', '.join(sorted(stray))}")
    since = raw.get("since")
    if since is not None and (not isinstance(since, str) or not re.fullmatch(r"[0-9a-f]{40}", since)):
        raise HistoryError(f"{path.name} since must be a full Git SHA")
    watch = raw.get("watch")
    if (not isinstance(watch, list) or not watch
            or any(not isinstance(item, str) or not item.strip() for item in watch)):
        raise HistoryError(f"{path.name} watch must be a nonempty list of globs")
    rows = raw.get("moves", [])
    if not isinstance(rows, list):
        raise HistoryError(f"{path.name} moves must be an array of tables")
    moves: list[Move] = []
    seen: set[str] = set()
    for index, item in enumerate(rows):
        where = f"{path.name} moves[{index}]"
        if (not isinstance(item, dict) or "from" not in item
                or not set(item) - {"from"} <= {"to", "retired"}
                or ("to" in item) == ("retired" in item)):
            raise HistoryError(f"{where} must contain from and exactly one of to, retired")
        source, target, retired = item["from"], item.get("to"), item.get("retired")
        for field, value in (("from", source), ("to", target)):
            if value is None:
                continue
            if (not isinstance(value, str) or not _MOVE_PATH_RE.fullmatch(value)
                    or "//" in value or any(part in (".", "..") for part in value.split("/"))):
                raise HistoryError(f"{where}.{field} must be a repository path, not a glob: {value!r}")
        if retired is not None and (not isinstance(retired, str) or not retired.strip() or "\n" in retired):
            raise HistoryError(f"{where}.retired must be a nonempty single-line reason")
        if target is not None and source.endswith("/") != target.endswith("/"):
            raise HistoryError(f"{where} moves a folder (ending in /) only to a folder")
        if source == target:
            raise HistoryError(f"{where} moves {source} to itself")
        if source in seen:
            raise HistoryError(f"{where} moves {source} a second time; move its later spelling instead")
        seen.add(source)
        moves.append(Move(source=source, target=target, retired=retired, origin=where))
    acknowledged: list[PointLossAck] = []
    acks = raw.get("acknowledged_point_loss", [])
    if not isinstance(acks, list):
        raise HistoryError(f"{path.name} acknowledged_point_loss must be an array of tables")
    for index, item in enumerate(acks):
        where = f"{path.name} acknowledged_point_loss[{index}]"
        if not isinstance(item, dict) or not {"point", "reason"} <= set(item) <= {"point", "commits", "reason"}:
            raise HistoryError(f"{where} must contain point, reason and optionally commits")
        point, reason, commits = item["point"], item["reason"], item.get("commits", [])
        if not isinstance(point, str) or not point.strip():
            raise HistoryError(f"{where}.point must be a point id")
        if not isinstance(reason, str) or not reason.strip() or "\n" in reason:
            raise HistoryError(f"{where}.reason must be a nonempty single line")
        if (not isinstance(commits, list)
                or any(not isinstance(c, str) or not re.fullmatch(r"[0-9a-f]{7,40}", c) for c in commits)):
            raise HistoryError(f"{where}.commits must be Git SHA prefixes")
        acknowledged.append(PointLossAck(point=point, commits=tuple(commits), reason=reason))
    table = MoveTable(since=since, watch=tuple(watch), moves=tuple(moves),
                      acknowledged=tuple(acknowledged))
    for move in table.moves:
        current, last = table.resolve(move.source + ("x" if move.source.endswith("/") else ""))
        if current is None and last is not None and last.target is not None:
            raise HistoryError(f"{move.origin} is part of a cycle of moves")
    return table


def landing_commit_title(subject: str) -> tuple[str, str] | None:
    """The PR title and number a landing commit's subject carries, if any.

    Every shape `main` carries: Forgejo's merge commit
    (`Merge pull request '<title>' (#N) from <branch> into main`), the
    manually formed `Merge PR #N: <title>` used by #569, an
    integration branch's plan merge (`Merge plan/C-08 (#461) at <sha>`, whose
    "title" is the branch), and a squashed PR (`<title> (#N)`).
    """

    for shape in (
        MERGE_SUBJECT_RE,
        MANUAL_MERGE_SUBJECT_RE,
        INTEGRATION_SUBJECT_RE,
        SQUASH_SUBJECT_RE,
    ):
        landed = shape.match(subject)
        if landed:
            return landed.group("title"), landed.group("pull")
    return None


def _git_env() -> dict[str, str]:
    env = os.environ.copy()
    # Hooks export repository-local paths for the outer checkout. History may
    # intentionally inspect a linked worktree or a fixture repository, where
    # inheriting those paths makes Git read the outer index or object store.
    for name in (
        "GIT_COMMON_DIR",
        "GIT_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_PREFIX",
        "GIT_SHALLOW_FILE",
        "GIT_WORK_TREE",
    ):
        env.pop(name, None)
    return env


def _git(root: Path, *args: str, stdin: str | None = None) -> str:
    try:
        return subprocess.run(
            ("git", *args),
            cwd=root,
            check=True,
            text=True,
            errors="replace",
            input=stdin,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=_git_env(),
        ).stdout
    except (OSError, subprocess.CalledProcessError) as exc:
        raise HistoryError(f"cannot inspect git history: {exc}") from exc


class _CatFile:
    """Blobs by object name (`<sha>`, `<commit>:<path>`), through one `git cat-file --batch`.

    The audit reads thousands of small files out of commits and trees; one
    process per read was most of its running time. Callers pass only names
    that cannot change (object IDs, or a full commit ID and a path), so
    answers are cached for the life of the reader.
    """

    def __init__(self, root: Path) -> None:
        self.root = root
        self._process: subprocess.Popen | None = None
        self._stderr = None
        self._cache: dict[str, str | None] = {}
        self._ids: dict[str, str] = {}
        self._by_id: dict[str, str] = {}

    def read(self, name: str) -> str | None:
        """The blob's text, or None when the name is missing or not a blob."""

        if "\n" in name:
            return None
        if name in self._cache:
            return self._cache[name]
        try:
            if self._process is None:
                # A file, not a pipe: nobody drains it while Git answers.
                self._stderr = tempfile.TemporaryFile("a+b")
                self._process = subprocess.Popen(
                    ("git", "cat-file", "--batch"), cwd=self.root, env=_git_env(),
                    stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=self._stderr,
                )
            assert self._process.stdin is not None and self._process.stdout is not None
            self._process.stdin.write(name.encode("utf-8") + b"\n")
            self._process.stdin.flush()
            header = self._process.stdout.readline().decode("utf-8", "replace").split()
            if not header:
                raise HistoryError(f"git cat-file stopped answering at {name!r}{self._why()}")
            if len(header) != 3 or header[-1] in ("missing", "ambiguous"):
                text = None
            else:
                data = self._process.stdout.read(int(header[2]))
                self._process.stdout.read(1)
                text = None
                if header[1] == "blob":
                    # One copy per blob, however many commits name it.
                    text = self._by_id.setdefault(header[0], data.decode("utf-8", "replace"))
                    self._ids[name] = header[0]
        except (OSError, ValueError) as exc:
            raise HistoryError(f"cannot read {name!r} from git: {exc}{self._why()}") from exc
        self._cache[name] = text
        return text

    def _why(self) -> str:
        """What Git last said on stderr, without any login in a URL it names."""

        if self._stderr is None:
            return ""
        self._stderr.seek(0)
        said = self._stderr.read().decode("utf-8", "replace").strip().splitlines()[-3:]
        return f" ({re.sub('//[^/@ ]*@', '//', '; '.join(said))})" if said else ""

    def blob_id(self, name: str) -> str | None:
        """The blob a name resolves to, or None when it names no blob."""

        self.read(name)
        return self._ids.get(name)

    def close(self) -> None:
        if self._process is not None:
            for stream in (self._process.stdin, self._process.stdout):
                if stream is not None:
                    # A Git that already died breaks the pipe; `read` reported why.
                    with contextlib.suppress(OSError):
                        stream.close()
            self._process.wait()
            self._process = None
        if self._stderr is not None:
            self._stderr.close()
            self._stderr = None


class Files:
    """The files the audit reads, as one checkout or one Git tree has them."""

    def is_file(self, path: str) -> bool:
        raise NotImplementedError

    def read(self, path: str) -> str | None:
        raise NotImplementedError

    def close(self) -> None:
        pass


class WorktreeFiles(Files):
    """Files as they are on disk, dirty edits included: a local run."""

    def __init__(self, root: Path) -> None:
        self.root = root

    def is_file(self, path: str) -> bool:
        return (self.root / path).is_file()

    def read(self, path: str) -> str | None:
        target = self.root / path
        if not target.is_file():
            return None
        try:
            return target.read_text(encoding="utf-8", errors="replace")
        except OSError:
            return None


class TreeFiles(Files):
    """Files as one immutable Git tree holds them: a merge candidate, or a merge target.

    A pull request is judged by comparing the audit of the tree it would land
    with the audit of the tree it lands on, so both sides are read the same
    way, from Git objects, never from whichever checkout happens to be on disk.
    """

    def __init__(self, root: Path, treeish: str, cat: _CatFile | None = None) -> None:
        self.root = root
        self.tree = _git(root, "rev-parse", "--verify", f"{treeish}^{{tree}}").strip()
        self._blobs: dict[str, str] = {}
        for record in _git(root, "ls-tree", "-r", "-z", "--full-tree", self.tree).split("\0"):
            if not record:
                continue
            meta, path = record.split("\t", 1)
            _mode, kind, sha = meta.split()
            if kind == "blob":
                self._blobs[path] = sha
        self._own_cat = cat is None
        self._cat = cat or _CatFile(root)

    def is_file(self, path: str) -> bool:
        return path in self._blobs

    def read(self, path: str) -> str | None:
        sha = self._blobs.get(path)
        return None if sha is None else self._cat.read(sha)

    def materialize(self, paths: tuple[str, ...], into: Path) -> None:
        """Write these files, or every file under these folders, beneath `into`."""

        for wanted in paths:
            prefix = wanted.rstrip("/") + "/"
            for path in sorted(p for p in self._blobs if p == wanted or p.startswith(prefix)):
                target = into / path
                target.parent.mkdir(parents=True, exist_ok=True)
                target.write_text(self.read(path) or "", encoding="utf-8")

    def close(self) -> None:
        if self._own_cat:
            self._cat.close()


class _Memo:
    """What one audit learns that a second audit, of a neighbouring state, can reuse.

    A pull request is judged by auditing its merge candidate and its merge
    target. Both share almost all of their history, and every fact here is a
    fact about an immutable object: a commit's patch, whether a landing's
    `Regression-Test:` line resolves in a given blob, a path's catalog points
    under one catalog text. So the second audit costs a fraction of the first.
    """

    def __init__(self, root: Path) -> None:
        self.cat = _CatFile(root)
        self.patches: dict[str, str] = {}
        self.resolved: dict[tuple[str, str], str | None] = {}
        self.points: dict[tuple[tuple[tuple[str, tuple[str, ...]], ...], str], frozenset[str]] = {}

    def close(self) -> None:
        self.cat.close()


def _by_prefix(shas) -> dict[str, list[str]]:
    """Full SHAs by their first seven digits: every ledger prefix has at least seven."""

    index: dict[str, list[str]] = {}
    for sha in shas:
        index.setdefault(sha[:7], []).append(sha)
    return index


def _named(index: dict[str, list[str]], prefix: str) -> tuple[str, ...]:
    """The SHAs in `index` that `prefix` (seven or more digits) names."""

    return tuple(sha for sha in index.get(prefix[:7], ()) if sha.startswith(prefix))


def _is_test_path(path: str) -> bool:
    return (
        path.startswith("tests/")
        or "/Tests/" in path
        or "/src/test/" in path
        or "/src/androidTest/" in path
    )


def _audit_tips(root: Path) -> tuple[str, ...]:
    """The commits whose combined history this audit should cover.

    Normally just HEAD, which the pre-commit hook sees as the parent of the
    commit being made. While a merge is in progress the commit will have two
    parents and its tree already carries both sides' coverage files, so the
    audit has to see both -- otherwise every entry arriving through MERGE_HEAD
    looks unmatched and a correct merge cannot be committed at all.

    MERGE_HEAD can name more than one commit for an octopus merge, so every
    line is taken.
    """
    # Asked of git rather than assembled from `root / ".git"`, because in a
    # worktree `.git` is a file and the real path lives elsewhere.
    merge_head = Path(_git(root, "rev-parse", "--git-path", "MERGE_HEAD").strip())
    if not merge_head.is_absolute():
        merge_head = root / merge_head
    try:
        tips = merge_head.read_text(encoding="ascii").splitlines()
    except FileNotFoundError:
        return ("HEAD",)
    except (OSError, UnicodeError) as exc:
        raise HistoryError(f"cannot read pending merge heads: {exc}") from exc
    if not tips or any(
        not re.fullmatch(r"(?:[0-9a-f]{40}|[0-9a-f]{64})", tip) for tip in tips
    ):
        raise HistoryError("pending MERGE_HEAD must contain full Git commit hashes")
    return ("HEAD", *tips)


def _history_heads(root: Path) -> tuple[str, ...]:
    """[`_audit_tips`] as resolved commit hashes, with the pending merge checked.

    The same tips, and deliberately a second function rather than a stricter
    version of the first. `_audit_tips` answers in the symbolic form a `git log`
    argument list wants and is what the audit's own contract tests pin. This
    answers in resolved hashes, because these heads are also handed to
    `rev-list ... --not <boundary>`, where a symbolic `HEAD` would silently mean
    whatever the boundary comparison happened to be run against.

    Resolving is also where a malformed pending merge stops being someone
    else's problem: `MERGE_HEAD` that does not hold full hashes is a broken
    worktree, and reading it as an ordinary single-parent audit would let
    unreachable regression mappings pass. That is an error, not a fallback.
    """

    tips = _audit_tips(root)
    pending = tips[1:]
    # A `MERGE_HEAD` that exists and names nothing is the same broken worktree
    # as one that names a non-hash, and `_audit_tips` cannot tell them apart:
    # it drops blank lines, so an empty file and no file both come back as
    # `("HEAD",)`. Asked here, where the difference decides between an error and
    # an ordinary single-parent audit.
    merge_head = Path(_git(root, "rev-parse", "--git-path", "MERGE_HEAD").strip())
    if not merge_head.is_absolute():
        merge_head = root / merge_head
    if merge_head.is_file() and not pending:
        raise HistoryError("pending MERGE_HEAD must contain full Git commit hashes")
    if any(
        not re.fullmatch(r"(?:[0-9a-f]{40}|[0-9a-f]{64})", head) for head in pending
    ):
        raise HistoryError("pending MERGE_HEAD must contain full Git commit hashes")
    heads = [
        _git(root, "rev-parse", "--verify", f"{head}^{{commit}}").strip()
        for head in tips
    ]
    return tuple(dict.fromkeys(heads))


def is_corrective(subject: str, sha: str, post_boundary: frozenset[str]) -> bool:
    """Which corrective rule judges this commit — the legacy one, or §3.2's.

    The boundary decides, per commit, and that is the whole of the freeze.
    A commit at or before the boundary keeps the requirement it was written
    under: its evidence is a `regressions.d/` fragment, those fragments are
    the only evidence that range will ever have, and re-judging it under a
    rule it never saw would either discard that evidence or demand new
    evidence for a commit nobody can amend. A commit past the boundary is
    judged by §3.2's prefix rule and carries its evidence as a
    `Regression-Test:` line on the commit that lands it instead.
    """

    rule = CORRECTIVE_RE if sha in post_boundary else ISSUE_RE
    return bool(rule.search(subject))


# Reads one repository-relative file out of some tree, or None when that tree
# does not carry it as a file.
TreeReader = Callable[[str], "str | None"]


def git_tree_reader(root: Path, treeish: str) -> TreeReader:
    """Files as they are in one commit or tree, never as they are on disk."""

    def read(path: str) -> str | None:
        try:
            kind = _git(root, "cat-file", "-t", f"{treeish}:{path}").strip()
        except HistoryError:
            return None
        if kind != "blob":
            return None
        return _git(root, "cat-file", "blob", f"{treeish}:{path}")

    return read


def worktree_reader(root: Path) -> TreeReader:
    """Files as they are in the checkout, for a local run with no revision."""

    base = root.resolve()

    def read(path: str) -> str | None:
        target = (base / path).resolve()
        if base not in target.parents or not target.is_file():
            return None
        try:
            return target.read_text(encoding="utf-8", errors="replace")
        except OSError:
            return None

    return read


def resolve_regression_test(value: str, read: TreeReader, where: str) -> str | None:
    """Why one `<path>::<name>` value does not resolve in a tree, or None.

    The single resolver both carriers use: the pre-merge check hands it the
    pull request's merge candidate, the merge audit hands it a landing
    commit's own tree. `where` names that tree in the message.
    """

    path, separator, name = value.partition("::")
    path, name = path.strip(), name.strip()
    if not separator or not path or not name:
        return f"{REGRESSION_TRAILER} {value!r} is not <path>::<name>"
    parts = path.split("/")
    if path.startswith("/") or "\\" in path or any(part in ("", ".", "..") for part in parts):
        return (
            f"{REGRESSION_TRAILER} names {path}, which is not a normalised "
            f"repository-relative path"
        )
    source = read(path)
    if source is None:
        return f"{REGRESSION_TRAILER} names {path}, which {where} does not carry"
    if not defines_test(source, name):
        return (
            f"{REGRESSION_TRAILER} names {name}, which {path} does not define "
            f"as a test in {where} (searched {path} for a Node title, a "
            f"declaration carrying or under #[test]/#[tokio::test]/@Test, or "
            f"a Swift `func test…()` or Python `def test…`)"
        )
    return None


@dataclasses.dataclass(frozen=True)
class LandingAudit:
    """What the landing commits past the boundary say, and what they cover.

    `covers` is every commit brought in by a landing commit whose
    `Regression-Test:` lines all resolve in its own tree (or which an erratum
    excuses). `introduced` is every commit brought in by any landing commit at
    all, and `landed` every commit some landing commit has as an ancestor. A
    corrective commit past the boundary in none of them is still on its way to
    `main` and is the pre-merge check's to judge; one that is `landed` but not
    `introduced` reached `main` without going through a pull request.
    """

    rows: tuple[MergeRegression, ...] = ()
    errors: tuple[str, ...] = ()
    covers: frozenset[str] = frozenset()
    introduced: dict[str, tuple[str, ...]] = dataclasses.field(default_factory=dict)
    landed: frozenset[str] = frozenset()


def _excuse(ledger: MergeLedger, sha: str) -> str | None:
    return next(
        (erratum.reason for erratum in ledger.errata if sha.startswith(erratum.commit)),
        None,
    )


def audit_merge_regressions(
    root: Path,
    history_heads: tuple[str, ...],
    ledger: MergeLedger,
    boundary: str | None,
    post_boundary: frozenset[str],
    landed_baseline: str | None = None,
    memo: _Memo | None = None,
) -> LandingAudit:
    """Audit the `Regression-Test:` lines on landing commits past the boundary.

    Each line is resolved against **the landing commit's own tree**, not the
    tree as it is today: a landing commit on `main` is immutable and so is its
    tree, and that exact-tree binding is the reason the field is a path and a
    name rather than a short SHA. With no boundary there is nothing to audit,
    which is phase A.
    """

    if boundary is None:
        return LandingAudit()
    rows: list[MergeRegression] = []
    errors: list[str] = []
    covers: set[str] = set()
    introduced: dict[str, list[str]] = {}
    landings: list[str] = []

    for erratum in ledger.errata:
        if not any(sha.startswith(erratum.commit) for sha in post_boundary):
            errors.append(
                f"merge errata row {erratum.commit} names no commit past the "
                f"boundary {ledger.enforce_after}"
            )

    for landing in ledger.landings:
        if landing.commit not in post_boundary:
            errors.append(f"verified landing {landing.commit} names no commit past the boundary {ledger.enforce_after}")

    # One `git log` carries every commit's parents, tree, subject and message;
    # per-landing `git show` and `rev-list` calls were minutes of the audit.
    log = _git(
        root, "log", "--format=%x00%H%x1f%P%x1f%T%x1f%s%x1f%B", *history_heads, "--not", boundary, "--"
    )
    candidates: list[tuple[str, list[str], tuple[str, str], str]] = []
    for record in log.split("\x00"):
        if not record.strip("\n"):
            continue
        sha, parents, tree, subject, message = record.split("\x1f", 4)
        landed = landing_commit_title(subject)
        verified = next((row for row in ledger.landings if row.commit == sha), None)
        if verified is not None:
            if (tuple(parents.split()) != verified.parents or subject != verified.title
                    or tree != verified.tree):
                errors.append(f"verified landing {sha[:8]} (#{verified.pull}) immutable merge identity mismatch")
                continue
            if landed is not None:
                errors.append(f"verified landing {sha[:8]} already has a canonical landing subject")
                continue
            landed = (verified.title, verified.pull)
        if landed is None:
            continue
        candidates.append((sha, parents.split(), landed, message))
    brought_by = _brought(root, history_heads, [(sha, parents) for sha, parents, _, _ in candidates])
    own_memo = memo is None
    memo = memo or _Memo(root)
    try:
        for sha, parent_list, (title, pull), message in candidates:
            landings.append(sha)
            for commit in brought_by[sha]:
                introduced.setdefault(commit, []).append(sha)
            _audit_one_landing(sha, title, pull, message, ledger, memo, rows, errors, covers,
                               brought_by[sha])
    finally:
        if own_memo:
            memo.close()

    if landed_baseline is not None:
        # The authenticated promotion base is actual main. Integration task
        # landings still validate their own fields, but their first-parent
        # ancestors have not thereby landed on main.
        landed_set = frozenset(
            _git(root, "rev-list", landed_baseline, "--not", boundary, "--").split()
        )
    else:
        landed_set = (
            frozenset(_git(root, "rev-list", *landings, "--not", boundary, "--").split())
            if landings
            else frozenset()
        )
    return LandingAudit(
        rows=tuple(rows),
        errors=tuple(errors),
        covers=frozenset(covers),
        introduced={commit: tuple(by) for commit, by in introduced.items()},
        landed=landed_set,
    )


def _brought(root: Path, heads: tuple[str, ...],
             landings: list[tuple[str, list[str]]]) -> dict[str, tuple[str, ...]]:
    """What each landing brought to its first parent: `git rev-list <first parent>..<landing>`.

    Answered from one `git rev-list --parents` over the whole graph, as
    ancestor bitsets, instead of one `rev-list` process per landing.
    """

    merges = [(sha, parents) for sha, parents in landings if len(parents) > 1]
    result: dict[str, tuple[str, ...]] = {sha: (sha,) for sha, parents in landings if len(parents) <= 1}
    if not merges:
        return result
    graph = [line.split() for line in _git(root, "rev-list", "--topo-order", "--parents", *heads, "--").splitlines()]
    order = [row[0] for row in reversed(graph)]
    index = {sha: position for position, sha in enumerate(order)}
    parents_of = {row[0]: row[1:] for row in graph}
    ancestors: dict[str, int] = {}
    for sha in order:
        bits = 1 << index[sha]
        for parent in parents_of[sha]:
            # Topological order: every parent reachable from the heads is already done.
            bits |= ancestors.get(parent, 0)
        ancestors[sha] = bits
    for sha, parents in merges:
        remaining = ancestors[sha] & ~ancestors.get(parents[0], 0)
        brought = []
        while remaining:
            low = remaining & -remaining
            brought.append(order[low.bit_length() - 1])
            remaining ^= low
        # Newest first, as `git rev-list` prints them.
        result[sha] = tuple(reversed(brought))
    return result


def _audit_one_landing(sha: str, title: str, pull: str, message: str, ledger: MergeLedger,
                       memo: _Memo, rows: list, errors: list[str], covers: set[str],
                       brought: tuple[str, ...]) -> None:
    excuse = _excuse(ledger, sha)
    cat, resolved_in = memo.cat, memo.resolved
    fields = parse_regression_fields(message)

    def read(path: str, sha: str = sha) -> str | None:
        return cat.read(f"{sha}:{path}")

    def resolve(value: str) -> str | None:
        # Whether a line resolves depends only on the blob its path names,
        # and most landings carry a test file another landing already had.
        blob = cat.blob_id(f"{sha}:{value.partition('::')[0].strip()}")
        if blob is None:
            return resolve_regression_test(value, read, "its own tree")
        if (blob, value) not in resolved_in:
            resolved_in[(blob, value)] = resolve_regression_test(value, read, "its own tree")
        return resolved_in[(blob, value)]

    problems = [problem for problem in (resolve(value) for value in fields) if problem is not None]
    corrective = bool(CORRECTIVE_RE.match(title))
    resolved = bool(fields) and not problems
    if excuse is None:
        for problem in problems:
            errors.append(f"landing commit {sha[:8]} (#{pull}): {problem}")
        if corrective and not fields:
            errors.append(
                f"corrective landing commit {sha[:8]} (#{pull}) carries no "
                f"{REGRESSION_TRAILER}: line: {title}"
            )
    if resolved or excuse is not None:
        covers.update(brought)
    rows.append(
        MergeRegression(
            landing=sha,
            pull=pull,
            title=title,
            corrective=corrective,
            tests=fields,
            resolved=resolved,
        )
    )


def discover_issues(
    root: Path,
    catalog: Catalog,
    explicit_prefixes: tuple[str, ...] = (),
    history_heads: tuple[str, ...] | None = None,
    post_boundary: frozenset[str] = frozenset(),
    files: Files | None = None,
    memo: _Memo | None = None,
    moves: MoveTable | None = None,
) -> tuple[IssueCommit, ...]:
    files = files or WorktreeFiles(root)
    heads = history_heads if history_heads is not None else _history_heads(root)

    resolved: dict[str, tuple[str, ...]] = {}

    def spellings(path: str) -> tuple[str, ...]:
        """The path as the commit touched it, and where the move table says it is now."""

        if moves is None:
            return (path,)
        if path not in resolved:
            current, _ = moves.resolve(path)
            resolved[path] = (path,) if current is None or current == path else (path, current)
        return resolved[path]

    # One `git log` names every commit's paths; a `diff-tree` per corrective
    # commit (6,000 of them) was most of the audit's seven minutes.
    history = _git(
        root, "-c", "log.showRoot=true", "log", "--no-merges", "--no-renames", "--name-only",
        "--format=%x00%H%x09%s", *heads, "--",
    )
    found: list[tuple[str, str, tuple[str, ...]]] = []
    explicit = _by_prefix(explicit_prefixes)
    for record in history.split("\x00"):
        if not record.strip():
            continue
        header, _, listing = record.partition("\n")
        sha, subject = header.split("\t", 1)
        if not is_corrective(subject, sha, post_boundary) and not any(
            sha.startswith(prefix) for prefix in explicit.get(sha[:7], ())
        ):
            continue
        found.append((sha, subject, tuple(path for path in listing.splitlines() if path)))

    evidence: dict[str, bool] = {}
    needs_patch: list[str] = []
    for sha, _, paths in found:
        # A test that moved is still the commit's test where it lives now.
        evidence[sha] = any(
            files.is_file(spelling)
            for path in paths if _is_test_path(path) for spelling in spellings(path)
        )
        if not evidence[sha] and any(
            files.is_file(spelling) for path in paths for spelling in spellings(path)
        ):
            needs_patch.append(sha)
    patches = memo.patches if memo is not None else {}
    patches.update(_patches(root, [sha for sha in needs_patch if sha not in patches]))
    for sha in needs_patch:
        evidence[sha] = bool(TEST_ADDITION_RE.search(patches[sha]))

    # Each catalog pattern resolved once for the whole audit, not looked up
    # again for every path.
    compiled = [
        (point.id, tuple(glob_regex(pattern) for pattern in point.paths)) for point in catalog.points
    ]
    # Keyed by the catalog's points as well as the path: the two audits of a
    # pull request share the cache only where they share the catalog.
    shape = tuple((point.id, point.paths) for point in catalog.points)
    points_for_path = memo.points if memo is not None else {}
    issues: list[IssueCommit] = []
    for sha, subject, paths in found:
        affected_points: set[str] = set()
        # A path keeps the points of its old spelling and gains those of the
        # one the move table resolves it to: a moved file keeps its history's
        # points without points.toml spelling its former path.
        for spelling in (spelling for path in paths for spelling in spellings(path)):
            if (shape, spelling) not in points_for_path:
                normalized = normalize_path(spelling)
                points_for_path[(shape, spelling)] = frozenset(
                    point_id for point_id, patterns in compiled
                    if any(pattern.match(normalized) for pattern in patterns)
                )
            affected_points.update(points_for_path[(shape, spelling)])
        points = tuple(point.id for point in catalog.points if point.id in affected_points)
        issues.append(
            IssueCommit(
                sha=sha,
                subject=subject,
                paths=paths,
                point_ids=points,
                direct_test_evidence=evidence[sha],
            )
        )
    return tuple(issues)


_PATCH_MARK = "\x00plurx-history-commit "


def _patches(root: Path, shas: list[str]) -> dict[str, str]:
    """Each commit's zero-context patch, from one `git log` over all of them."""

    if not shas:
        return {}
    output = _git(
        root, "-c", "log.showRoot=true", "log", "--no-walk=unsorted", "--stdin", "--no-color",
        "--no-ext-diff", "--unified=0", "-p", "--format=%x00plurx-history-commit %H",
        stdin="\n".join(shas) + "\n",
    )
    patches: dict[str, str] = {}
    for chunk in output.split(_PATCH_MARK)[1:]:
        sha, _, patch = chunk.partition("\n")
        patches[sha.strip()] = patch
    missing = [sha for sha in shas if sha not in patches]
    if missing:
        raise HistoryError(f"git log returned no patch for {len(missing)} commits, e.g. {missing[0]}")
    return patches


def _inside(root: Path, path: Path) -> str | None:
    """`path` relative to `root`, or None when it lies outside the repository."""

    try:
        return path.resolve().relative_to(root.resolve()).as_posix()
    except ValueError:
        return None


def audit_history(
    root: Path = REPO_ROOT,
    catalog: Catalog | None = None,
    coverage_path: Path = DEFAULT_COVERAGE,
    client_fixes_path: Path | None = None,
    merge_ledger_path: Path | None = None,
    landed_baseline: str | None = None,
    merge_target: str | None = None,
    candidate: str | None = None,
    moves_path: Path | None = None,
) -> HistoryReport:
    """The corrective-history audit.

    Without `merge_target` every gap is an error: the full audit, which is
    what judges `main` itself (`make history-check`, the landing check that
    runs on every push to main).

    With it -- a pull request, at push time (`scripts/paperwork`) or at
    landing (`scripts/land`) -- the same audit runs twice: once on the merge
    candidate, once on the merge target's own tree and history. The change's
    errors are the candidate's errors the target does not already have
    (`_own_errors`); the target's own gaps are returned in `inherited`, to be
    reported and never to fail the change, because nothing its author does can
    clear them. The landing check on main reports them where they are owned.

    The candidate is the checkout as it is on disk (dirty edits included,
    with any pending merge's heads), or, given `candidate`, that commit's tree
    and history -- what `scripts/land` is about to put on main.
    """

    client_fixes_path = client_fixes_path or root / "tests" / "client-fixes.toml"
    merge_ledger_path = merge_ledger_path or root / "validation" / "merge-errata.toml"
    moves_path = moves_path or root / "validation" / "moves.toml"
    memo = _Memo(root)
    try:
        if merge_target is None and candidate is None:
            catalog = catalog or load_catalog()
            report, _ = _audit(
                root, catalog, coverage_path, client_fixes_path, merge_ledger_path,
                landed_baseline, _history_heads(root), WorktreeFiles(root), memo,
                moves_path=moves_path,
            )
            return report
        try:
            target = (
                _git(root, "rev-parse", "--verify", f"{merge_target}^{{commit}}").strip()
                if merge_target is not None
                else None
            )
        except HistoryError as exc:
            raise HistoryError(f"merge target {merge_target!r} does not resolve") from exc
        # What counts as already on main. The target is main, so all of it
        # has landed; the candidate is the change on top of main, so what it
        # shares with main has (its fork point, or main itself for a merge
        # candidate). Judged this way on both sides, a corrective commit that
        # reached main without a landing commit is an error of main's own,
        # not of the next landing that brings it into `landed`.
        if landed_baseline is None and target is not None:
            head = candidate or _history_heads(root)[0]
            landed_baseline = _git(root, "merge-base", head, target).strip() or None
        try:
            candidate_report, candidate_errors = _audit_tree(
                root, catalog, coverage_path, client_fixes_path, merge_ledger_path,
                landed_baseline, candidate, memo, moves_path=moves_path,
            )
        except HistoryError as exc:
            if target is None:
                raise
            # A refusal to load is not an error the audit can subtract: the
            # candidate was never audited, so nothing this change adds was
            # judged. It fails, closed, whether or not main is broken too.
            try:
                _audit_tree(root, catalog, coverage_path, client_fixes_path,
                            merge_ledger_path, target, target, memo, moves_path=moves_path)
            except HistoryError as broken:
                raise HistoryError(
                    f"{exc} -- {merge_target} cannot be audited either ({broken}), so this "
                    f"change's corrective evidence is unverified, not passed: repair "
                    f"{merge_target} first (its landing check is red and names it)"
                ) from exc
            raise
        if target is None:
            return candidate_report
        target_report: HistoryReport | None
        try:
            target_report, target_errors = _audit_tree(
                root, catalog, coverage_path, client_fixes_path, merge_ledger_path,
                target, target, memo, moves_path=moves_path,
            )
        except HistoryError as exc:
            # Main cannot be audited at all; the landing check on main says
            # so. Nothing can be subtracted, so every candidate error counts,
            # and the point-loss guard, which needs main's point sets, fails
            # closed rather than passing what it never compared (Fable, B2).
            target_report, target_errors = None, _Errors()
            unaudited = str(exc)
        own, inherited = _own_errors(candidate_errors, target_errors)
        if target_report is not None:
            absent = {issue.sha for issue in target_report.issues} - {
                issue.sha for issue in candidate_report.issues
            }
            contained: frozenset[str] = frozenset()
            shallow = _git(root, "rev-parse", "--is-shallow-repository").strip() == "true"
            if absent and not shallow:
                heads = (candidate,) if candidate is not None else _history_heads(root)
                contained = frozenset(_git(root, "rev-list", *heads, "--").split()) & absent
            if shallow:
                # A cut graph would mark contained commits as behind (Fable, N12).
                own = own + (
                    "the point-loss guard could not run: the repository is shallow, so which "
                    f"of {merge_target}'s commits this change contains is unknown",
                )
            else:
                head = candidate or _history_heads(root)[0]
                bases = tuple(_git(root, "merge-base", "--all", head, target).split())
                own = own + _point_losses(
                    candidate_report, target_report, merge_target, contained,
                    _acknowledged_at(root, bases, target, target_report, moves_path, memo),
                )
        else:
            own = own + (
                f"the point-loss guard could not run: {merge_target} could not be audited "
                f"({unaudited})",
            )
        relative = _inside(root, moves_path)
        if relative is not None:
            target_has = TreeFiles(root, target, memo.cat).is_file(relative)
            candidate_has = (
                TreeFiles(root, candidate, memo.cat).is_file(relative)
                if candidate is not None else (root / relative).is_file()
            )
            if target_has and not candidate_has:
                own = own + (
                    f"{relative} is in {merge_target} and this change deletes it: without "
                    f"the table no move is checked",
                )
        return dataclasses.replace(
            candidate_report, errors=own, inherited=inherited, merge_target=merge_target
        )
    finally:
        memo.close()


def _points_for(paths: tuple[str, ...], catalog: Catalog, moves: MoveTable | None) -> tuple[str, ...]:
    """The points `paths` map to under one catalog and move table, as `discover_issues` maps them."""

    spellings: list[str] = []
    for path in paths:
        spellings.append(path)
        if moves is not None:
            current, _ = moves.resolve(path)
            if current is not None and current != path:
                spellings.append(current)
    normalized = [normalize_path(path) for path in spellings]
    return tuple(
        point.id for point in catalog.points
        if any(glob_regex(pattern).match(path) for pattern in point.paths for path in normalized)
    )


def _acknowledged_at(root: Path, bases: tuple[str, ...], target: str, target_report: HistoryReport,
                     moves_path: Path | None, memo: _Memo) -> tuple[tuple[PointLossAck, ...], ...]:
    """The acknowledgement rows the candidate's own history carries: each fork point's.

    A candidate that contains its target forks at it, so that is the
    target's rows. One behind or diverged never had the rows its target
    gained since, and is not deleting them (Fable, B5, the B3 class). A
    criss-cross history has several fork points; every one's rows are the
    candidate's, not only the one `git merge-base` would pick (NB on #2429).
    """

    landed = target_report.moves.acknowledged if target_report.moves else ()
    relative = _inside(root, moves_path) if moves_path is not None else None
    if target in bases or relative is None:
        return (landed,)
    tables: list[tuple[PointLossAck, ...]] = []
    for base in bases:
        text = TreeFiles(root, base, memo.cat).read(relative)
        if text is None:
            continue
        with tempfile.TemporaryDirectory(prefix="plurx-history-") as scratch:
            path = Path(scratch) / Path(relative).name
            path.write_text(text, encoding="utf-8")
            table = load_moves(path)
        if table is not None:
            tables.append(table.acknowledged)
    return tuple(tables)


def _point_losses(candidate: HistoryReport, target: HistoryReport, merge_target: str,
                  contained: frozenset[str] = frozenset(),
                  kept_from: tuple[tuple[PointLossAck, ...], ...] | None = None) -> tuple[str, ...]:
    """The merge-target guard: no corrective commit may lose a point this change does not acknowledge.

    A commit's points come from the paths it touched, the catalog and the
    move table. Every way to make a commit's evidence quietly stop applying
    after a move ends in the same place, a point leaving its set: a shim kept
    at the old path while the glob moves on, a deleted or narrowed table, a
    bumped `since`, a retirement of a file that moved, a glob dropped, a point
    renamed or removed. So the guard compares sets, not mechanisms.

    The baseline is each commit as the merge target maps it: the target's
    audit for the commits it has, and, for a commit new in this change, its
    paths under the target's catalog and table (a fix added and then shimmed
    away in the same pull request). A commit in the candidate's history that
    it no longer audits at all has lost every point; one the candidate does
    not contain (it is behind its target) is not its to lose (Fable, B3).
    `contained` is the target commits missing from the candidate's audit
    that its history does contain. (A candidate that diverged from its
    target is judged only on what it contains: a glob it drops that only
    target-side fixes use is caught when the merge itself is the candidate,
    as `scripts/paperwork` and `scripts/land` audit it, not by a HEAD audit
    against the target (Fable, N11).) A loss passes only when an
    `[[acknowledged_point_loss]]` row in validation/moves.toml, new in this
    change, names the point and the commit; a row naming no commits
    acknowledges a point the candidate catalog no longer has. Each commit a
    new row names must resolve to one audited commit that loses the point,
    so a row cannot name an unknown commit, or carry one beside a valid one,
    and sit unread (N8, N10). Gains are never errors.

    The rows are a record. A row is its point, its reason (whitespace aside)
    and the commits it names, read as full commits where a prefix resolves
    (N9). Every row the candidate's history had (`kept_from`, the rows of
    each of its fork points, unioned; the target's when it contains the target) must still be in
    the candidate, as it landed: deleting or rewording one is an error
    (N13). Rows the target gained after the fork are not the candidate's to
    keep (B5). A row the target
    has was judged when it landed and admits nothing again (B4); a row the
    candidate adds beyond the target's is new, and may name a pair a landed
    row already names, which is how a point restored to a commit and then
    lost again is acknowledged a second time (N14). It still admits only a
    real loss against the target.
    """

    after = {issue.sha: issue.point_ids for issue in candidate.issues}
    before: dict[str, tuple[str, ...]] = {issue.sha: issue.point_ids for issue in target.issues}
    subjects = {issue.sha: issue.subject for issue in (*target.issues, *candidate.issues)}
    if target.catalog is not None:
        for issue in candidate.issues:
            if issue.sha not in before:
                before[issue.sha] = _points_for(issue.paths, target.catalog, target.moves)

    known = _by_prefix(set(before) | set(after))

    def row(ack: PointLossAck) -> tuple[str, str, tuple[str, ...]]:
        commits = set()
        for prefix in ack.commits:
            named = _named(known, prefix)
            commits.add(named[0] if len(named) == 1 else prefix)
        return ack.point, " ".join(ack.reason.split()), tuple(sorted(commits))

    landed_rows = Counter(row(ack) for ack in (target.moves.acknowledged if target.moves else ()))
    required = landed_rows
    if kept_from is not None:
        required = Counter()
        for acks in kept_from:
            required |= Counter(row(ack) for ack in acks)
    kept = Counter(row(ack) for ack in (candidate.moves.acknowledged if candidate.moves else ()))
    errors: list[str] = []
    # Pairs a landed row named before this change deleted or reworded it: a
    # row standing in for it is that row edited, not a new acknowledgement.
    replaced: set[tuple[str, str | None]] = set()
    for (point, _, commits), count in sorted(required.items()):
        if kept[(point, _, commits)] < count:
            replaced.update((point, c) for c in commits) if commits else replaced.add((point, None))
            named = ", ".join(c[:8] for c in commits) or "every commit"
            errors.append(
                f"validation/moves.toml deletes or rewords the [[acknowledged_point_loss]] row for "
                f"{point} ({named}) that {merge_target} has: rows are a record, keep it as it "
                f"landed and add a new row"
            )
    current_points = {point.id for point in candidate.catalog.points} if candidate.catalog else set()
    # What this change's new rows admit, as pairs, each with the row text that named it.
    pairs: dict[tuple[str, str | None], str] = {}
    unclaimed = Counter(landed_rows)
    for ack in (candidate.moves.acknowledged if candidate.moves else ()):
        key = row(ack)
        if unclaimed[key]:
            unclaimed[key] -= 1  # landed: judged when it landed, never again (B4)
            continue
        if not ack.commits:
            if ack.point in current_points:
                errors.append(
                    f"validation/moves.toml acknowledges losing {ack.point} for every commit, but the "
                    f"catalog still has {ack.point}: name the commits"
                )
            elif (ack.point, None) not in replaced:
                pairs[(ack.point, None)] = "every commit"
            continue
        for prefix in ack.commits:
            named = _named(known, prefix)
            if len(named) != 1:
                errors.append(
                    f"validation/moves.toml acknowledges losing {ack.point} for {prefix}, which names "
                    f"{len(named)} audited commits"
                )
                continue
            if (ack.point, named[0]) not in replaced:
                pairs[(ack.point, named[0])] = prefix
    admitted: set[tuple[str, str | None]] = set()
    for sha, points in before.items():
        if sha not in after and sha not in contained:
            continue  # behind its target: not the candidate's to lose
        now = after.get(sha, ())
        lost: list[str] = []
        for point in points:
            if point in now:
                continue
            if (point, sha) in pairs:
                admitted.add((point, sha))
            elif (point, None) in pairs:
                admitted.add((point, None))
            else:
                lost.append(point)
        if lost:
            gone = "" if sha in after else " (it is no longer audited at all)"
            errors.append(
                f"corrective commit {sha[:8]} loses point(s) {', '.join(lost)} that it has on "
                f"{merge_target}{gone}: record the move in validation/moves.toml, keep the glob, "
                f"or add an [[acknowledged_point_loss]] row with a reason: {subjects[sha]}"
            )
    for (point, sha), named in pairs.items():
        if (point, sha) not in admitted:
            errors.append(
                f"validation/moves.toml acknowledges losing {point} for {named}, and no commit loses it"
                if sha is None else
                f"validation/moves.toml acknowledges losing {point} for {named}, and that commit "
                f"does not lose it"
            )
    return tuple(errors)

def _audit_tree(
    root: Path,
    catalog: Catalog,
    coverage_path: Path,
    client_fixes_path: Path,
    merge_ledger_path: Path,
    landed_baseline: str | None,
    commit: str | None,
    memo: _Memo,
    moves_path: Path | None = None,
) -> tuple[HistoryReport, _Errors]:
    """`_audit` of the worktree (`commit` None), or of one commit's tree and history.

    A commit's ledgers and catalog are its own versions, written to a scratch
    folder for the loaders; a ledger kept outside the repository has no
    version in any tree and is read where it is. With no `catalog`, each side
    reads `validation/points.toml` from its own tree. A refusal names paths as
    the tree does, never the scratch folder, so the two sides of a pull
    request refuse identically when the target is what is broken.
    """

    if commit is None:
        catalog = catalog or load_catalog()
        return _audit(
            root, catalog, coverage_path, client_fixes_path, merge_ledger_path,
            landed_baseline, _history_heads(root), WorktreeFiles(root), memo,
            moves_path=moves_path,
        )
    files = TreeFiles(root, commit, memo.cat)
    catalog_path = catalog.path if catalog is not None else root / "validation" / "points.toml"
    paths = {
        "coverage": coverage_path,
        # `load_coverage` refuses a tree that still has the legacy ledger.
        "legacy_coverage": coverage_path.with_suffix(".toml"),
        "client_fixes": client_fixes_path,
        "client_fix_fragments": client_fixes_path.with_name(client_fixes_path.stem + ".d"),
        "merge_ledger": merge_ledger_path,
        "catalog": catalog_path,
    }
    if moves_path is not None:
        paths["moves"] = moves_path
    with tempfile.TemporaryDirectory(prefix="plurx-history-") as scratch:
        into = Path(scratch)
        located: dict[str, Path] = {}
        for name, path in paths.items():
            relative = _inside(root, path)
            located[name] = path if relative is None else into / relative
            if relative is not None:
                files.materialize((relative,), into)
        # Git keeps no empty folders; an empty mapping folder is still one.
        if _inside(root, coverage_path) is not None:
            located["coverage"].mkdir(parents=True, exist_ok=True)
        try:
            catalog_in_tree = _inside(root, catalog_path)
            if catalog_in_tree is None:
                tree_catalog = catalog or load_catalog(catalog_path)
            elif not files.is_file(catalog_in_tree):
                raise HistoryError(f"{catalog_in_tree} is not in the tree: there is no catalog to audit against")
            else:
                tree_catalog = load_catalog(located["catalog"])
            return _audit(
                root, tree_catalog, located["coverage"], located["client_fixes"],
                located["merge_ledger"], landed_baseline, (commit,), files, memo,
                moves_path=located.get("moves"),
            )
        except (HistoryError, CatalogError) as exc:
            message = str(exc).replace(f"{into.resolve()}/", "").replace(f"{into}/", "")
            if isinstance(exc, HistoryError) and message == str(exc):
                raise
            raise HistoryError(message) from exc


def _check_moves(
    root: Path, moves: MoveTable, issues: tuple[IssueCommit, ...], files: Files, errors: _Errors,
) -> None:
    """The move table's fail-closed rule, and its targets' existence, in one state.

    Every path under `watch` that a corrective commit touched and that this
    tree no longer has must resolve, through the table, to a path the tree
    has, or to a retirement. One error per path, naming the first commit (in
    `git log` order) that touched it, so the two sides of a pull request
    word a shared gap identically and only a gap the change opens is its own.
    Paths already gone at `since` are exempt; so is a path no audited commit
    touched, because no point mapping depends on it.
    """

    found: dict[str, None] = {}  # ordered, so a row and a path never say it twice
    # A row whose file chain ends outside the tree is stale or mistyped,
    # whether or not a corrective commit touched it. Worded by path, not by
    # row index, which moves when rows are added above it.
    for move in moves.moves:
        current, _ = moves.resolve(move.source)
        if move.target is not None and not move.source.endswith("/") and current is not None \
                and not files.is_file(current):
            found[f"validation/moves.toml sends {move.source} to {current}, which is not in the tree"] = None
    first: dict[str, IssueCommit] = {}
    for issue in issues:
        for path in issue.paths:
            if path not in first and moves.watches(path) and not files.is_file(path):
                first[path] = issue
    at_since: set[str] = set()
    before_since: set[str] = set()
    if moves.since is not None:
        try:
            at_since = set(_git(root, "ls-tree", "-r", "-z", "--name-only", "--full-tree",
                                moves.since).split("\0"))
            before_since = set(_git(root, "rev-list", moves.since, "--").split())
        except HistoryError:
            errors.append(f"validation/moves.toml since does not resolve: {moves.since}")
            return
    if not first:
        for message in found:
            errors.append(message)
        return
    # Exempt only a path that was gone at `since` and that no corrective
    # commit after `since` touched: a path deleted before it, recreated, fixed
    # and moved after it is a move the table must account for (Fable, #2421 B1).
    touched_after: set[str] = {
        path for issue in issues if issue.sha not in before_since for path in issue.paths
    }
    for path, issue in first.items():
        if moves.since is not None and path not in at_since and path not in touched_after:
            continue  # already gone when the table started, and no later fix touched it
        current, move = moves.resolve(path)
        if move is not None and move.target is None:
            continue  # retired
        if move is None:
            found[
                f"{path} is gone from the tree, and corrective commit {issue.sha[:8]} "
                f"touched it: record where it went in validation/moves.toml "
                f"(`python3 -m validation.history --record-moves`), or retire it"
            ] = None
        elif current is None:
            found[f"validation/moves.toml sends {path} round a cycle of moves"] = None
        elif not files.is_file(current):
            found[f"validation/moves.toml sends {path} to {current}, which is not in the tree"] = None
    for message in found:
        errors.append(message)


def _audit(
    root: Path,
    catalog: Catalog,
    coverage_path: Path,
    client_fixes_path: Path,
    merge_ledger_path: Path,
    landed_baseline: str | None,
    history_heads: tuple[str, ...],
    files: Files,
    memo: _Memo,
    moves_path: Path | None = None,
) -> tuple[HistoryReport, _Errors]:
    """One audit of one state: the history behind `history_heads`, the files in `files`."""

    if landed_baseline is not None:
        if not re.fullmatch(r"[0-9a-f]{40}", landed_baseline):
            raise HistoryError("promotion history baseline must be an immutable commit SHA")
        _git(root, "merge-base", "--is-ancestor", landed_baseline, history_heads[0])
    entries = load_coverage(coverage_path)
    client_fixes = load_client_fixes(client_fixes_path)
    merge_ledger = load_merge_ledger(merge_ledger_path)
    moves = load_moves(moves_path) if moves_path is not None else None
    errors = _Errors()
    post_boundary: frozenset[str] = frozenset()
    boundary: str | None = None
    if merge_ledger.enforce_after:
        try:
            boundary = _git(
                root, "rev-parse", "--verify", f"{merge_ledger.enforce_after}^{{commit}}"
            ).strip()
            post_boundary = frozenset(
                _git(root, "rev-list", *history_heads, "--not", boundary, "--").split()
            )
        except HistoryError:
            boundary = None
            errors.append(
                "merge ledger enforce_after does not resolve: "
                f"{merge_ledger.enforce_after}"
            )
    issues = discover_issues(
        root,
        catalog,
        tuple(prefix for entry in entries for prefix in entry.commits)
        + tuple(prefix for entry in client_fixes.fixes for prefix in entry.commits),
        history_heads,
        post_boundary,
        files,
        memo,
        moves,
    )
    if moves is not None:
        _check_moves(root, moves, issues, files, errors)
    landing = audit_merge_regressions(
        root, history_heads, merge_ledger, boundary, post_boundary, landed_baseline, memo
    )
    for error in landing.errors:
        errors.append(error)

    by_sha = {issue.sha: issue for issue in issues}
    resolved: dict[str, CoverageEntry] = {}
    anchored: set[str] = set()

    # Which audited commits a ledger row's prefix names; prefixes have at
    # least seven digits.
    audited = _by_prefix(by_sha)
    past_boundary = _by_prefix(post_boundary)

    for entry in entries:
        where = entry.origin
        # The freeze, phase B. A fragment is evidence for the pre-boundary
        # range and nothing else: neither a new fragment nor a commit added to
        # an old one may name a commit past the boundary. Such a commit
        # carries its evidence on the commit that lands it, where the tree it
        # names can never change under it.
        for prefix in entry.commits:
            if _named(past_boundary, prefix):
                errors.append(
                    f"{where} maps {prefix}, which is past the frozen "
                    f"boundary {merge_ledger.enforce_after}: name its test in "
                    f"the pull request as `{REGRESSION_TRAILER}: <path>::<name>` "
                    f"so its landing commit carries it, instead of adding to "
                    f"validation/regressions.d"
                )
        if not entry.commits:
            errors.append(f"{where} has no commits")
        if not entry.reason:
            errors.append(f"{where} has no reason")
        if entry.ignore and (entry.points or entry.checks):
            errors.append(f"{where} ignore entries cannot claim points or checks")
        if not entry.ignore and not entry.checks:
            errors.append(f"{where} has no checks")
        for point in entry.points:
            if point not in catalog.point_map:
                errors.append(f"{where} references unknown point {point}")
        for check in entry.checks:
            if check not in catalog.check_map:
                errors.append(f"{where} references unknown check {check}")

        for prefix in entry.commits:
            matches_sha = _named(audited, prefix)
            if len(matches_sha) != 1:
                errors.append(
                    f"{where} commit {prefix} matches {len(matches_sha)} audited commits"
                )
                continue
            sha = matches_sha[0]
            issue = by_sha[sha]
            if sha in resolved:
                errors.append(f"corrective commit {prefix} is covered more than once")
                continue
            resolved[sha] = entry
            if (
                not entry.ignore
                and issue.point_ids
                and not set(issue.point_ids).intersection(entry.points)
            ):
                errors.append(
                    f"{where} commit {prefix} maps to {', '.join(issue.point_ids)}; "
                    f"entry claims {', '.join(entry.points) or 'no point'}"
                )

        allowed_checks = set(catalog.always_checks)
        for point in entry.points:
            if point in catalog.point_map:
                allowed_checks.update(catalog.point_map[point].checks)
        for check in entry.checks:
            if check in catalog.check_map and check not in allowed_checks:
                errors.append(
                    f"{where} check {check} is not evidence for its listed point(s)"
                )

    anchor_ids: set[str] = set()
    anchor_prefixes: set[str] = set()
    for index, entry in enumerate(client_fixes.fixes):
        where = f"fixes[{index}]"
        # A row's position moves when rows are added above it; its id does not.
        with errors.about(where, f"client fix {entry.id!r}"):
            if not entry.id or entry.id in anchor_ids:
                errors.append(f"{where} has a missing or duplicate id {entry.id!r}")
            anchor_ids.add(entry.id)
            for path, anchor, kind in (
                (entry.source, entry.source_anchor, "source"),
                (entry.test, entry.test_anchor, "test"),
            ):
                if not files.is_file(path):
                    errors.append(f"{where} missing {kind} path {path}")
                elif anchor not in (files.read(path) or ""):
                    errors.append(f"{where} lost {kind} anchor {anchor!r} in {path}")
            for prefix in entry.commits:
                if prefix in anchor_prefixes:
                    errors.append(f"client fix commit {prefix} is anchored more than once")
                    continue
                anchor_prefixes.add(prefix)
                matches_sha = _named(audited, prefix)
                if len(matches_sha) != 1:
                    errors.append(
                        f"{where} commit {prefix} matches {len(matches_sha)} corrective commits"
                    )
                    continue
                sha = matches_sha[0]
                if sha in resolved:
                    errors.append(f"corrective commit {prefix} has both ledger and anchor evidence")
                    continue
                if sha in anchored:
                    errors.append(f"corrective commit {prefix} is anchored more than once")
                    continue
                anchored.add(sha)

    explicit_commits: set[str] = set()
    if client_fixes.enforce_after:
        try:
            boundary = _git(
                root, "rev-parse", "--verify", f"{client_fixes.enforce_after}^{{commit}}"
            ).strip()
            explicit_commits.update(
                _git(root, "rev-list", *history_heads, "--not", boundary, "--").splitlines()
            )
        except HistoryError:
            errors.append(
                f"client fix enforce_after does not resolve: {client_fixes.enforce_after}"
            )

    pending: set[str] = set()
    trailer_covered: set[str] = set()
    for issue in issues:
        client_anchor_required = issue.sha in explicit_commits and any(
            path.startswith("clients/") for path in issue.paths
        )
        if issue.sha in post_boundary:
            # Phase B. The client anchor rule is not part of the ledger this
            # plan freezes, so it still applies; everything else a pre-boundary
            # commit could offer (a fragment, a direct test change) is replaced
            # by the `Regression-Test:` lines on the commit that lands it.
            if client_anchor_required and issue.sha not in anchored:
                errors.append(
                    f"corrective client commit {issue.sha[:8]} needs a "
                    f"tests/client-fixes.toml anchor row: {issue.subject}"
                )
            if not is_corrective(issue.subject, issue.sha, post_boundary):
                # Here only because a `tests/client-fixes.toml` row names it.
                # The pull request field check asks `CORRECTIVE_RE` alone, so
                # demanding a landing line of this commit would pass it before
                # the merge and turn every later `make history-check` red after
                # it. Its anchor row, checked above, is its evidence.
                continue
            if issue.sha in landing.covers:
                trailer_covered.add(issue.sha)
            elif issue.sha in landing.introduced:
                by = ", ".join(sha[:8] for sha in landing.introduced[issue.sha])
                errors.append(
                    f"corrective commit {issue.sha[:8]} landed in {by} with no "
                    f"{REGRESSION_TRAILER}: line that resolves: {issue.subject}"
                )
            elif issue.sha in landing.landed and _excuse(merge_ledger, issue.sha) is None:
                errors.append(
                    f"corrective commit {issue.sha[:8]} reached main outside any "
                    f"landing commit, so nothing can carry its "
                    f"{REGRESSION_TRAILER}: line: {issue.subject}"
                )
            elif issue.sha not in landing.landed:
                # Not on `main` yet. Its pull request's description is where
                # the field lives until it lands, and the fast lane's
                # `validation.regression_field` step is what judges it.
                pending.add(issue.sha)
            continue
        if client_anchor_required:
            if issue.sha not in anchored:
                errors.append(
                    f"corrective client commit {issue.sha[:8]} needs a "
                    f"tests/client-fixes.toml anchor row: {issue.subject}"
                )
            continue
        runtime_mapping_required = issue.sha in explicit_commits and any(
            path.startswith("crates/") for path in issue.paths
        )
        if runtime_mapping_required:
            if issue.sha not in resolved and issue.sha not in anchored:
                errors.append(
                    f"corrective runtime commit {issue.sha[:8]} needs an explicit "
                    f"regressions.d mapping or client-fix anchor: {issue.subject}"
                )
            continue
        if issue.point_ids and issue.direct_test_evidence:
            continue
        if issue.sha not in resolved:
            missing = "functionality point" if not issue.point_ids else "regression evidence"
            errors.append(
                f"corrective commit {issue.sha[:8]} has no {missing}: {issue.subject}"
            )

    return HistoryReport(
        issues=issues,
        covered_by_entry=tuple(
            sorted(sha for sha, entry in resolved.items() if not entry.ignore)
        ),
        covered_by_anchor=tuple(sorted(anchored)),
        ignored=tuple(sorted(sha for sha, entry in resolved.items() if entry.ignore)),
        errors=tuple(errors),
        merges=landing.rows,
        pending=tuple(sorted(pending)),
        covered_by_trailer=tuple(sorted(trailer_covered)),
        catalog=catalog,
        moves=moves,
    ), errors


def record_moves(root: Path = REPO_ROOT, moves_path: Path | None = None,
                 merge_target: str | None = None) -> list[tuple[str, str]]:
    """Append to the move table every move under `watch` that it does not resolve yet.

    Git's rename detection proposes the moves, commit by commit (a file
    edited before it moved is still one commit's rename), over the commits
    since `since` (or, in a table without one, since HEAD's fork point with
    the merge target).
    It only proposes: the rows are data the pull request shows and its review
    reads, and the audit judges the table, never the detection. A move
    detection does not see (a file rewritten as it moved) is still the
    audit's error, and its row is written by hand.
    """

    moves_path = moves_path or root / "validation" / "moves.toml"
    moves = load_moves(moves_path)
    if moves is None:
        raise HistoryError(f"{moves_path} does not exist: there is no table to record into")
    # One range, the widest the table allows: `since..HEAD`, or the fork
    # point with the merge target when the table has no `since`. Excluding
    # both would drop every move already on the target, so a move landed
    # without its rows could never be recorded afterwards.
    if moves.since:
        bases = [moves.since]
    elif merge_target is not None:
        bases = [_git(root, "merge-base", "HEAD", merge_target).strip()]
    else:
        raise HistoryError("recording moves needs the table's since or a merge target")
    listing = _git(
        root, "-c", "core.quotePath=false", "-c", "diff.renameLimit=0", "-c", "diff.renames=true",
        "log", "--no-merges", "--reverse", "-M50%",
        "--diff-filter=R", "--name-status", "-z", "--no-ext-diff", "--format=", "HEAD",
        *(f"^{base}" for base in bases), "--",
    )
    # Each path as a base had it, followed through every rename after it:
    # a chain (moved, then moved again) is one row to where it is now, and a
    # path born inside the range is no row, because no commit's history
    # can name it under a spelling the bases lack.
    at_base: set[str] = set()
    for base in bases:
        at_base.update(_git(root, "ls-tree", "-r", "-z", "--name-only", "--full-tree", base).split("\0"))
    where: dict[str, str] = {}
    fields = [field.strip("\n") for field in listing.split("\0")]
    index = 0
    while index + 2 < len(fields):
        status, old, new = fields[index:index + 3]
        if not re.fullmatch(r"R[0-9]{3}", status):
            index += 1
            continue
        index += 3
        followed = [start for start, current in where.items() if current == old]
        for start in followed:
            where[start] = new
        if not followed and old in at_base:
            where[old] = new
    rows = []
    for old, new in sorted(where.items()):
        _, move = moves.resolve(old)
        if (old == new or not moves.watches(old) or move is not None
                or not _MOVE_PATH_RE.fullmatch(old) or not _MOVE_PATH_RE.fullmatch(new)):
            continue  # moved back, outside the table, already recorded or retired, or unholdable
        if (root / old).is_file():
            continue  # copied, not moved: the old path is still here
        rows.append((old, new))
    if rows:
        text = moves_path.read_text(encoding="utf-8")
        if not text.endswith("\n"):
            text += "\n"
        for old, new in rows:
            text += f'\n[[moves]]\nfrom = "{old}"\nto = "{new}"\n'
        moves_path.write_text(text, encoding="utf-8")
        load_moves(moves_path)  # what was written must still load
    return rows


def _write_report(path: Path, report: HistoryReport) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    mapped = set(report.covered_by_entry)
    anchored = set(report.covered_by_anchor)
    ignored = set(report.ignored)
    trailer_covered = set(report.covered_by_trailer)
    pending = set(report.pending)
    payload = {
        "summary": {
            "corrective_commits": len(report.issues),
            "direct_test_evidence": report.direct_count,
            "explicit_check_mapping": report.mapped_count,
            "client_fix_anchor": report.anchored_count,
            "non_runtime_correction": report.ignored_count,
            "landing_commits_past_boundary": len(report.merges),
            "landing_trailer": len(report.covered_by_trailer),
            "awaiting_landing": len(report.pending),
            "errors": len(report.errors),
            "inherited_from_merge_target": len(report.inherited),
        },
        "merge_target": report.merge_target,
        # Generated, never tracked. The whole point of the merge trailer is
        # that landing a PR adds no file to the repository.
        "merges": [
            {
                "landing": merge.landing,
                "pull": merge.pull,
                "title": merge.title,
                "corrective": merge.corrective,
                "tests": list(merge.tests),
                "resolved": merge.resolved,
            }
            for merge in report.merges
        ],
        "commits": [
            {
                "commit": issue.sha,
                "subject": issue.subject,
                "points": list(issue.point_ids),
                "coverage": (
                    "landing-trailer"
                    if issue.sha in trailer_covered
                    else "awaiting-landing"
                    if issue.sha in pending
                    else "client-fix-anchor"
                    if issue.sha in anchored
                    else "direct-test"
                    if issue.direct_test_evidence
                    else "non-runtime"
                    if issue.sha in ignored
                    else "explicit-check"
                ),
                "explicitly_mapped": issue.sha in mapped,
                "explicitly_anchored": issue.sha in anchored,
            }
            for issue in report.issues
        ],
        "errors": list(report.errors),
        "inherited": list(report.inherited),
    }
    path.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")


def authenticated_history_baseline(environment: dict[str, str], root: Path) -> str | None:
    """Inputs select authentication; they never authorize a baseline themselves."""
    fields = ("PLURX_PROMOTION_PR", "PLURX_PROMOTION_HEAD_SHA", "PLURX_PROMOTION_BASE_SHA")
    effort_task = environment.get("PLURX_HISTORY_CONTEXT") == "effort-task"
    if not effort_task and not any(environment.get(field) for field in fields):
        return None
    from validation.qualification import (
        QualificationError, resolve_effort_history_binding, resolve_manual_binding,
    )

    try:
        if effort_task:
            if any(environment.get(field) for field in fields):
                raise QualificationError("ambiguous history context")
            binding = resolve_effort_history_binding(environment, root)
        else:
            # Preflight may start after main moved past the dispatched base; an
            # effort promotion keeps that base while main contains it.
            binding = resolve_manual_binding(environment, root, main_may_move=True)
    except QualificationError as exc:
        raise HistoryError("authenticated promotion history binding refused") from exc
    return str(binding["base_sha"])


def _check_push(before: str, after: str, report_path: Path | None, root: Path = REPO_ROOT) -> int:
    """Judge main after a push: every error fails, and each is named as new or standing.

    The pull request audits subtract main's errors so that no change fails
    for what it did not do. That only holds if main's errors are owned
    somewhere: here, on main's own run, where a push that brings one is
    named and a standing one keeps the run red until it is repaired.
    """

    known = bool(before.strip("0"))
    if known:
        try:
            _git(root, "rev-parse", "--verify", f"{before}^{{commit}}")
        except HistoryError:
            known = False
    after = _git(root, "rev-parse", "--verify", f"{after}^{{commit}}").strip()
    coverage = root / "validation" / "regressions.d"
    # The pushed commit is main: everything reachable from it has landed.
    if known:
        report = audit_history(root, coverage_path=coverage, merge_target=before, candidate=after,
                               landed_baseline=after)
        new, standing = report.errors, report.inherited
    else:
        report = audit_history(root, coverage_path=coverage, candidate=after, landed_baseline=after)
        new, standing = (), report.errors
    if report_path:
        _write_report(report_path, report)
    if not new and not standing:
        print(f"history ok on {after[:9]}: {len(report.issues)} corrective commits, "
              f"{len(report.merges)} landing commits past the boundary")
        return 0
    for error in new:
        print(f"::error::new in this push: {error.splitlines()[0]}")
    for error in standing:
        print(f"::error::standing on main: {error.splitlines()[0]}")
    if new:
        print(f"BOOKKEEPING ERRORS THIS PUSH BROUGHT TO MAIN ({before[:9]}..{after[:9]}):",
              file=sys.stderr)
        for error in new:
            print(f"  - {error}", file=sys.stderr)
    if standing:
        print("bookkeeping errors already standing on main before this push:", file=sys.stderr)
        for error in standing:
            print(f"  - {error}", file=sys.stderr)
    print(
        "Pull requests no longer fail for these: their audit subtracts main's errors, so "
        "main's own run is where they are owned. Repair each on main in one pull request "
        "(the missing anchor row or evidence, or an [[errata]] row in "
        "validation/merge-errata.toml for a landing commit that cannot be amended).",
        file=sys.stderr,
    )
    return 1


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Verify every historical corrective commit has validation evidence."
    )
    parser.add_argument("--report", type=Path, help="write the machine-readable audit JSON")
    parser.add_argument(
        "--merge-target",
        default=os.environ.get("PLURX_HISTORY_MERGE_TARGET") or None,
        help=(
            "pull request mode: fail only on errors REF does not already have, comparing "
            "this audit with one of REF's own tree and history; REF's errors are reported "
            "and do not fail (default: $PLURX_HISTORY_MERGE_TARGET; unset audits the whole "
            "history and fails on any gap)"
        ),
        metavar="REF",
    )
    parser.add_argument(
        "--push-before",
        metavar="COMMIT",
        help=(
            "main's landing check: the full audit of --candidate (default HEAD), failing on "
            "any error, with the errors this push brought apart from those already standing "
            "at COMMIT. An unknown or all-zero COMMIT (a new branch) is the full audit alone"
        ),
    )
    parser.add_argument(
        "--candidate",
        help="audit this commit's tree and history instead of the checkout (a merge candidate)",
        metavar="COMMIT",
    )
    parser.add_argument(
        "--record-moves",
        action="store_true",
        help=(
            "append to validation/moves.toml every move under its `watch` that Git's rename "
            "detection finds since its `since` (or, in a table without one, since the fork "
            "point with --merge-target) "
            "and the table does not resolve yet; then rerun the audit"
        ),
    )
    parser.add_argument(
        "--compare-legacy",
        type=Path,
        help="prove the fragment ledger is semantically identical to a legacy ledger",
    )
    args = parser.parse_args(argv)
    try:
        if args.record_moves:
            for old, new in record_moves(REPO_ROOT, DEFAULT_MOVES, args.merge_target):
                print(f"recorded {old} -> {new}")
            return 0
        if args.compare_legacy:
            verify_migration_fidelity(args.compare_legacy, DEFAULT_COVERAGE)
            print("regression-ledger migration preserves every legacy entry")
            return 0
        if args.push_before is not None:
            return _check_push(args.push_before, args.candidate or "HEAD", args.report)
        baseline = authenticated_history_baseline(dict(os.environ), REPO_ROOT)
        report = audit_history(
            landed_baseline=baseline, merge_target=args.merge_target, candidate=args.candidate
        )
    except (HistoryError, CatalogError) as exc:
        print(f"history audit error: {exc}", file=sys.stderr)
        return 2
    if args.report:
        _write_report(args.report, report)
    if report.inherited:
        print(
            f"history errors already on {report.merge_target} -- reported, NOT failing this "
            f"change; the landing check on {report.merge_target} owns them:"
        )
        for error in report.inherited:
            print(f"  - [on {report.merge_target}] {error}")
    if report.errors:
        print("historical regression coverage is incomplete:", file=sys.stderr)
        for error in report.errors:
            print(f"  - {error}", file=sys.stderr)
        return 1
    print(
        "history ok: "
        f"{len(report.issues)} corrective commits · "
        f"{report.direct_count} direct test changes · "
        f"{report.mapped_count} explicit current-check mappings · "
        f"{report.anchored_count} client-fix anchors · "
        f"{report.ignored_count} non-runtime corrections · "
        f"{len(report.merges)} landing commits past the boundary · "
        f"{len(report.covered_by_trailer)} covered by a landing trailer · "
        f"{len(report.pending)} awaiting their landing commit"
    )
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
