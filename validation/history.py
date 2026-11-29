"""Audit corrective commits against current validation evidence."""

from __future__ import annotations

import argparse
from collections import Counter
import contextlib
import dataclasses
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tomllib
from typing import Callable

from validation import client_fix_markers
from validation.runner import Catalog, REPO_ROOT, load_catalog, matches
from validation.test_markers import TEST_ADDITION_RE, defines_test


DEFAULT_COVERAGE = REPO_ROOT / "validation" / "regressions.d"
DEFAULT_MERGE_LEDGER = REPO_ROOT / "validation" / "merge-errata.toml"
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
    # The file and line the marker sits on. Errors about the marker are the
    # pull request's own when it touched this file.
    file: Path | None = None
    line: int = 0


@dataclasses.dataclass(frozen=True)
class ClientFixLedger:
    enforce_after: str | None
    fixes: tuple[ClientFixEntry, ...]
    # Commits at or before `cutover` are anchored by `history` (id -> commit
    # prefixes); later ones by the landing that adds their marker.
    cutover: str | None = None
    history: dict[str, tuple[str, ...]] = dataclasses.field(default_factory=dict)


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
    # With a merge target: the gaps that came only from commits and files
    # already on it. Reported, never failing (`audit_history`'s `merge_target`).
    inherited: tuple[str, ...] = ()
    merge_target: str | None = None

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
    """Error messages, each remembering the commits and files it is about.

    A plain `append` is about nothing in particular, so it is always the
    change's own error. `add` (or an `about` block) records the commits and
    tracked paths that produced the error; `audit_history` uses that to tell
    a gap the change introduced from one that is already on its merge target.
    """

    def __init__(self) -> None:
        super().__init__()
        self.blame: dict[str, tuple[frozenset[str], frozenset[str]]] = {}
        self.unblamed: set[str] = set()
        self._scope: tuple[tuple[str, ...], tuple[str, ...]] | None = None

    def append(self, message: str) -> None:  # type: ignore[override]
        if self._scope is None:
            super().append(message)
            self.unblamed.add(message)
        else:
            self.add(message, *self._scope)

    def add(self, message: str, commits=(), paths=()) -> None:
        super().append(message)
        if not commits and not paths:
            self.unblamed.add(message)
            return
        old_commits, old_paths = self.blame.get(message, (frozenset(), frozenset()))
        self.blame[message] = (old_commits | frozenset(commits), old_paths | frozenset(paths))

    @contextlib.contextmanager
    def about(self, commits=(), paths=()):
        previous = self._scope
        self._scope = (tuple(commits), tuple(paths))
        try:
            yield
        finally:
            self._scope = previous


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


def load_client_fixes(root: Path = REPO_ROOT, history_path: Path | None = None) -> ClientFixLedger:
    """The client-fix markers in `root`'s tests, with the frozen pre-cutover commit map.

    The markers are the ledger (`validation/client_fix_markers.py`): each
    becomes one entry whose `test` is the file it sits in and whose
    `test_anchor` is the line it sits above. A marker's commits come only
    from `validation/client-fix-history.toml`, which holds the commits that
    landed before the cutover; a later fix is bound by the landing that adds
    its marker (`audit_history`).
    """

    for retired in MIGRATED_CLIENT_LEDGER:
        if (root / retired).exists():
            raise HistoryError(
                f"{retired} was retired at the cutover; a client fix is a client-fix: marker "
                f"in its test now (validation/client_fix_markers.py)"
            )
    try:
        history = client_fix_markers.load_history(history_path or root / client_fix_markers.HISTORY)
        markers = client_fix_markers.scan(root)
    except client_fix_markers.MarkerError as exc:
        raise HistoryError(str(exc)) from exc
    entries = tuple(
        ClientFixEntry(
            id=marker.id,
            commits=history.commits.get(marker.id, ()),
            source=marker.source,
            source_anchor=marker.source_anchor,
            test=marker.file,
            test_anchor=marker.test_anchor,
            supplements=marker.supplements,
            file=Path(marker.file),
            line=marker.line,
        )
        for marker in markers
    )
    # A supplementary marker adds live obligations to exactly one primary; it
    # does not own a second copy of that primary's corrective commit.
    for entry in entries:
        where = f"{entry.test}:{entry.line} ({entry.id})"
        if entry.supplements is None:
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
    return ClientFixLedger(
        enforce_after=history.enforce_after,
        fixes=entries,
        cutover=history.cutover,
        history=history.commits,
    )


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


def _git(root: Path, *args: str) -> str:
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
    try:
        return subprocess.run(
            ("git", *args),
            cwd=root,
            check=True,
            text=True,
            errors="replace",
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            env=env,
        ).stdout
    except (OSError, subprocess.CalledProcessError) as exc:
        raise HistoryError(f"cannot inspect git history: {exc}") from exc


def _is_test_path(path: str) -> bool:
    return (
        path.startswith("tests/")
        or "/Tests/" in path
        or "/src/test/" in path
        or "/src/androidTest/" in path
    )


# The client-fix ledger before the cutover. An edit to it was a commit's test
# evidence while it existed; its rows now live as client-fix: markers in the
# tests (validation/client-fix-history.toml), so that edit still counts.
# `load_client_fixes` refuses a checkout that carries either path again, so
# nothing after the cutover can earn evidence from them.
MIGRATED_CLIENT_LEDGER = ("tests/client-fixes.toml", "tests/client-fixes.d/")


def _is_migrated_client_ledger(path: str) -> bool:
    return path == MIGRATED_CLIENT_LEDGER[0] or path.startswith(MIGRATED_CLIENT_LEDGER[1])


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
    # error -> the landing commit it is about; errors absent here are about
    # the ledger itself.
    blame: dict[str, str] = dataclasses.field(default_factory=dict)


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
    blame: dict[str, str] = {}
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

    log = _git(
        root, "log", "--format=%H%x1f%P%x1f%s%x1e", *history_heads, "--not", boundary, "--"
    )
    for record in log.split("\x1e"):
        record = record.strip("\n")
        if not record:
            continue
        sha, parents, subject = record.split("\x1f", 2)
        landed = landing_commit_title(subject)
        verified = next((row for row in ledger.landings if row.commit == sha), None)
        if verified is not None:
            if (tuple(parents.split()) != verified.parents or subject != verified.title
                    or _git(root, "show", "-s", "--format=%T", sha).strip() != verified.tree):
                errors.append(f"verified landing {sha[:8]} (#{verified.pull}) immutable merge identity mismatch")
                continue
            if landed is not None:
                errors.append(f"verified landing {sha[:8]} already has a canonical landing subject")
                continue
            landed = (verified.title, verified.pull)
        if landed is None:
            continue
        title, pull = landed
        landings.append(sha)
        parent_list = parents.split()
        brought = (
            _git(root, "rev-list", f"{parent_list[0]}..{sha}", "--").split()
            if len(parent_list) > 1
            else [sha]
        )
        for commit in brought:
            introduced.setdefault(commit, []).append(sha)

        excuse = _excuse(ledger, sha)
        message = _git(root, "show", "-s", "--format=%B", sha)
        fields = parse_regression_fields(message)
        read = git_tree_reader(root, sha)
        problems = [
            problem
            for problem in (
                resolve_regression_test(value, read, "its own tree") for value in fields
            )
            if problem is not None
        ]
        corrective = bool(CORRECTIVE_RE.match(title))
        resolved = bool(fields) and not problems
        if excuse is None:
            for problem in problems:
                errors.append(f"landing commit {sha[:8]} (#{pull}): {problem}")
                blame[errors[-1]] = sha
            if corrective and not fields:
                errors.append(
                    f"corrective landing commit {sha[:8]} (#{pull}) carries no "
                    f"{REGRESSION_TRAILER}: line: {title}"
                )
                blame[errors[-1]] = sha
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
        blame=blame,
    )


def discover_issues(
    root: Path,
    catalog: Catalog,
    explicit_prefixes: tuple[str, ...] = (),
    history_heads: tuple[str, ...] | None = None,
    post_boundary: frozenset[str] = frozenset(),
) -> tuple[IssueCommit, ...]:
    issues: list[IssueCommit] = []
    points_for_path: dict[str, frozenset[str]] = {}
    heads = history_heads if history_heads is not None else _history_heads(root)
    history = _git(root, "log", "--no-merges", "--format=%H%x09%s", *heads, "--")
    for line in history.splitlines():
        sha, subject = line.split("\t", 1)
        if not is_corrective(subject, sha, post_boundary) and not any(
            sha.startswith(prefix) for prefix in explicit_prefixes
        ):
            continue
        paths = tuple(
            path
            for path in _git(
                root,
                "diff-tree",
                "--root",
                "--no-commit-id",
                "--name-only",
                "-r",
                sha,
            ).splitlines()
            if path
        )
        affected_points: set[str] = set()
        for path in paths:
            if path not in points_for_path:
                # The retired ledger's commits keep the point its successor has.
                owner = client_fix_markers.HISTORY if _is_migrated_client_ledger(path) else path
                points_for_path[path] = frozenset(
                    point.id for point in catalog.points if matches(owner, point.paths)
                )
            affected_points.update(points_for_path[path])
        points = tuple(point.id for point in catalog.points if point.id in affected_points)
        direct_evidence = any(
            (root / path).is_file() or _is_migrated_client_ledger(path)
            for path in paths if _is_test_path(path)
        )
        if not direct_evidence and any((root / path).is_file() for path in paths):
            patch = _git(root, "show", "--format=", "--unified=0", "--no-ext-diff", sha)
            direct_evidence = bool(TEST_ADDITION_RE.search(patch))
        issues.append(
            IssueCommit(
                sha=sha,
                subject=subject,
                paths=paths,
                point_ids=points,
                direct_test_evidence=direct_evidence,
            )
        )
    return tuple(issues)


class _MarkerAudit:
    """How client-fix markers anchor commits past the cutover (`client_fix_markers`).

    A corrective `clients/` commit is anchored by the change that brings it
    onto the landed line: its landing commit M (the diff M^1..M), or the
    commit itself when it sits on that line directly. That change must add a
    primary marker whose `source` is a file the commit changed. A commit not
    on the landed line yet is judged by its pull request as a whole: the
    checkout against the merge base with the merge target.
    """

    def __init__(self, root: Path, post_cutover: frozenset[str], landed_tip: str | None,
                 landed_line: frozenset[str], pending_base: str | None) -> None:
        self.root = root
        self.post_cutover = post_cutover
        self.landed_tip = landed_tip
        self.landed_line = landed_line
        self.pending_base = pending_base
        self.retired: set[str] = set()
        self.bound: set[str] = set()
        self._changes: dict[str, client_fix_markers.Change] = {}

    def change(self, commit: str | None) -> client_fix_markers.Change:
        """The marker change a landing made (None: the unlanded checkout against its base)."""

        key = commit or ""
        if key not in self._changes:
            if commit is not None:
                self._changes[key] = client_fix_markers.changes(self.root, f"{commit}^1", commit)
            elif self.pending_base:
                self._changes[key] = client_fix_markers.changes(self.root, self.pending_base)
            else:
                self._changes[key] = client_fix_markers.Change(added={}, removed=frozenset())
        return self._changes[key]

    def landing_of(self, sha: str) -> str | None:
        """The landed-line commit that brought `sha` in, or None when it has not landed."""

        if sha in self.landed_line:
            return sha
        if self.landed_tip is None:
            return None
        try:
            _git(self.root, "merge-base", "--is-ancestor", sha, self.landed_tip)
        except HistoryError:
            return None
        line = _git(self.root, "rev-list", "--first-parent", "--ancestry-path",
                    f"{sha}..{self.landed_tip}", "--").split()
        return line[-1] if line else None

    def anchors(self, issue: IssueCommit, anchored: set[str]) -> bool:
        if issue.sha in anchored:
            return True
        if issue.sha not in self.post_cutover:
            return False
        added = self.change(self.landing_of(issue.sha)).added
        ok = any(
            supplements is None and source in issue.paths
            for source, supplements in added.values()
        )
        if ok:
            self.bound.add(issue.sha)
        return ok


def _client_anchor_error(issue: IssueCommit) -> str:
    return (
        f"corrective client commit {issue.sha[:8]} needs a client-fix: marker, added by the "
        f"pull request that lands it above the test that proves it, naming a source file the "
        f"commit changed (validation/client_fix_markers.py): {issue.subject}"
    )


def _audit_client_markers(
    root: Path,
    history_heads: tuple[str, ...],
    client_fixes: ClientFixLedger,
    merge_ledger: MergeLedger,
    errors: "_Errors",
    merge_target: str | None,
    pending_retired: frozenset[str] | None,
) -> _MarkerAudit:
    """Bind post-cutover client fixes, and refuse a silent marker removal.

    The landed line is the merge target's first-parent history (HEAD's in a
    full audit). Every commit on it past the cutover that removes a marker
    must carry a `Client-Fix-Retired:` line for it (an erratum in
    validation/merge-errata.toml excuses a landing that cannot be amended).
    The unlanded change, with a merge target, is judged as one: what it
    removes against the merge base must be retired in its description.
    """

    cutover = None
    if client_fixes.cutover:
        try:
            cutover = _git(root, "rev-parse", "--verify", f"{client_fixes.cutover}^{{commit}}").strip()
        except HistoryError:
            errors.append(f"client fix cutover does not resolve: {client_fixes.cutover}")
            return _MarkerAudit(root, frozenset(), None, frozenset(), None)
    exclude = ("--not", cutover) if cutover else ()
    post_cutover = frozenset(_git(root, "rev-list", *history_heads, *exclude, "--").split())
    if merge_target is not None:
        landed_tip = _git(root, "merge-base", "HEAD", merge_target).strip()
        pending_base = landed_tip
    else:
        landed_tip = _git(root, "rev-parse", "HEAD").strip()
        pending_base = _git(root, "log", "--first-parent", "--merges", "-1", "--format=%H",
                            "HEAD", "--").strip() or cutover
    landed_line = frozenset(_git(root, "rev-list", "--first-parent", landed_tip, *exclude, "--").split())
    audit = _MarkerAudit(root, post_cutover, landed_tip, landed_line, pending_base)
    audit.retired.update(pending_retired or ())
    for landing in client_fix_markers.touching_landings(root, (landed_tip,), cutover):
        if not _git(root, "show", "-s", "--format=%P", landing).split():
            continue
        removed = audit.change(landing).removed
        message = _git(root, "show", "-s", "--format=%B", landing)
        try:
            retired = client_fix_markers.parse_retired(message)
        except client_fix_markers.MarkerError as exc:
            retired = {}
            errors.add(f"landing commit {landing[:8]}: {exc}", (landing,), ())
        audit.retired.update(retired)
        missing = sorted(removed - set(retired))
        if missing and _excuse(merge_ledger, landing) is None:
            errors.add(
                f"landing commit {landing[:8]} removes client-fix marker(s) {', '.join(missing)} "
                f"with no {client_fix_markers.RETIRED_FIELD}: <id> — <reason> line for each",
                (landing,), (),
            )
    # Only when the description is known: paperwork checks it otherwise.
    if merge_target is not None and pending_retired is not None:
        missing = sorted(audit.change(None).removed - pending_retired)
        if missing:
            errors.append(
                f"this change removes client-fix marker(s) {', '.join(missing)}; retire each with "
                f"a {client_fix_markers.RETIRED_FIELD}: <id> — <reason> line in the pull request description"
            )
    return audit


def audit_history(
    root: Path = REPO_ROOT,
    catalog: Catalog | None = None,
    coverage_path: Path = DEFAULT_COVERAGE,
    client_fix_history_path: Path | None = None,
    merge_ledger_path: Path | None = None,
    landed_baseline: str | None = None,
    merge_target: str | None = None,
    pending_retired: frozenset[str] | None = None,
) -> HistoryReport:
    """The corrective-history audit.

    Without `merge_target` every gap is an error: the full audit, which is
    what judges `main` itself (`make history-check`, `ci.yml`). With it --
    the pull request lane -- an error fails only when the change is
    responsible for it: it is about a commit not reachable from the merge
    target, or about a ledger, fragment or anchored file the change edits,
    or it is about nothing more specific (a malformed ledger). A gap that came
    only from commits and files already on the merge target cannot be fixed by
    the change's author and is returned in `inherited` instead, to be reported
    and followed up on that branch.
    """
    if landed_baseline is not None:
        if not re.fullmatch(r"[0-9a-f]{40}", landed_baseline):
            raise HistoryError("promotion history baseline must be an immutable commit SHA")
        _git(root, "merge-base", "--is-ancestor", landed_baseline, "HEAD")
    entries = load_coverage(coverage_path)
    client_fixes = load_client_fixes(root, client_fix_history_path)
    merge_ledger = load_merge_ledger(
        merge_ledger_path or root / "validation" / "merge-errata.toml"
    )
    catalog = catalog or load_catalog()
    history_heads = _history_heads(root)
    errors = _Errors()
    coverage_file = _relative(root, coverage_path)
    client_fixes_file = _relative(
        root, client_fix_history_path or root / client_fix_markers.HISTORY
    )
    ledger_file = _relative(root, merge_ledger_path or root / "validation" / "merge-errata.toml")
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
        + tuple(prefix for prefixes in client_fixes.history.values() for prefix in prefixes),
        history_heads,
        post_boundary,
    )
    landing = audit_merge_regressions(
        root, history_heads, merge_ledger, boundary, post_boundary, landed_baseline
    )
    for error in landing.errors:
        if error in landing.blame:
            errors.add(error, (landing.blame[error],), (ledger_file,))
        else:
            errors.append(error)

    by_sha = {issue.sha: issue for issue in issues}
    resolved: dict[str, CoverageEntry] = {}
    anchored: set[str] = set()

    # Which audited commits a ledger row's prefixes name, for attributing its
    # errors (`_split_by_merge_target`). Prefixes are at least seven digits.
    by_prefix: dict[str, list[str]] = {}
    for sha in {*by_sha, *post_boundary}:
        by_prefix.setdefault(sha[:7], []).append(sha)

    def named_by(prefixes: tuple[str, ...]) -> tuple[str, ...]:
        return tuple(
            sha for prefix in prefixes for sha in by_prefix.get(prefix[:7], ())
            if sha.startswith(prefix)
        )

    for entry in entries:
        entry_commits = named_by(entry.commits)
        entry_path = f"{coverage_file}/{entry.origin}"
        catalog_paths = (entry_path, _relative(root, catalog.path))
        with errors.about(entry_commits, (entry_path,)):
            where = entry.origin
            # The freeze, phase B. A fragment is evidence for the pre-boundary
            # range and nothing else: neither a new fragment nor a commit added to
            # an old one may name a commit past the boundary. Such a commit
            # carries its evidence on the commit that lands it, where the tree it
            # names can never change under it.
            for prefix in entry.commits:
                if any(sha.startswith(prefix) for sha in post_boundary):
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
                    errors.add(f"{where} references unknown point {point}", entry_commits, catalog_paths)
            for check in entry.checks:
                if check not in catalog.check_map:
                    errors.add(f"{where} references unknown check {check}", entry_commits, catalog_paths)

            for prefix in entry.commits:
                matches_sha = tuple(sha for sha in by_sha if sha.startswith(prefix))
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
                    errors.add(
                        f"{where} commit {prefix} maps to {', '.join(issue.point_ids)}; "
                        f"entry claims {', '.join(entry.points) or 'no point'}",
                        entry_commits, catalog_paths,
                    )

            allowed_checks = set(catalog.always_checks)
            for point in entry.points:
                if point in catalog.point_map:
                    allowed_checks.update(catalog.point_map[point].checks)
            for check in entry.checks:
                if check in catalog.check_map and check not in allowed_checks:
                    errors.add(
                        f"{where} check {check} is not evidence for its listed point(s)",
                        entry_commits, catalog_paths,
                    )

    markers = _audit_client_markers(
        root, history_heads, client_fixes, merge_ledger, errors, merge_target, pending_retired
    )
    live_ids: set[str] = set()
    for entry in client_fixes.fixes:
        where = f"{entry.test}:{entry.line} ({entry.id})"
        with errors.about(named_by(entry.commits), (entry.test, entry.source)):
            if entry.id in live_ids:
                errors.append(f"{where} repeats client-fix id {entry.id}, which another marker already uses")
            live_ids.add(entry.id)
            target = root / entry.source
            if not target.is_file():
                errors.append(f"{where} missing source path {entry.source}")
            elif entry.source_anchor not in target.read_text(encoding="utf-8"):
                errors.append(f"{where} lost source anchor {entry.source_anchor!r} in {entry.source}")

    # The frozen map. Its commits are anchored by their id while a marker
    # carries it, or after a landing retired it; it never names a commit past
    # the cutover, whose fixes are bound by the landing that adds the marker.
    anchor_prefixes: set[str] = set()
    for id, prefixes in client_fixes.history.items():
        with errors.about(named_by(prefixes), (client_fixes_file,)):
            where = f"{client_fixes_file} commits.{id}"
            if id not in live_ids and id not in markers.retired:
                errors.append(f"{where}: no test carries a client-fix: {id} marker and no landing retired it")
            for prefix in prefixes:
                if prefix in anchor_prefixes:
                    errors.append(f"client fix commit {prefix} is anchored more than once")
                    continue
                anchor_prefixes.add(prefix)
                if any(sha.startswith(prefix) for sha in markers.post_cutover):
                    errors.append(
                        f"{where} names {prefix}, which is past the cutover {client_fixes.cutover}: "
                        f"the pull request that lands it adds its client-fix: marker instead"
                    )
                    continue
                matches_sha = tuple(sha for sha in by_sha if sha.startswith(prefix))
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
            if client_anchor_required and not markers.anchors(issue, anchored):
                errors.add(_client_anchor_error(issue), (issue.sha,), (client_fixes_file,))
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
                errors.add(
                    f"corrective commit {issue.sha[:8]} landed in {by} with no "
                    f"{REGRESSION_TRAILER}: line that resolves: {issue.subject}",
                    (issue.sha, *landing.introduced[issue.sha]), (ledger_file,),
                )
            elif issue.sha in landing.landed and _excuse(merge_ledger, issue.sha) is None:
                errors.add(
                    f"corrective commit {issue.sha[:8]} reached main outside any "
                    f"landing commit, so nothing can carry its "
                    f"{REGRESSION_TRAILER}: line: {issue.subject}",
                    (issue.sha,), (ledger_file,),
                )
            elif issue.sha not in landing.landed:
                # Not on `main` yet. Its pull request's description is where
                # the field lives until it lands, and the fast lane's
                # `validation.regression_field` step is what judges it.
                pending.add(issue.sha)
            continue
        if client_anchor_required:
            if not markers.anchors(issue, anchored):
                errors.add(_client_anchor_error(issue), (issue.sha,), (client_fixes_file,))
            continue
        runtime_mapping_required = issue.sha in explicit_commits and any(
            path.startswith("crates/") for path in issue.paths
        )
        if runtime_mapping_required:
            if issue.sha not in resolved and not markers.anchors(issue, anchored):
                errors.add(
                    f"corrective runtime commit {issue.sha[:8]} needs an explicit "
                    f"regressions.d mapping or client-fix anchor: {issue.subject}",
                    (issue.sha,), (coverage_file, client_fixes_file),
                )
            continue
        if issue.point_ids and issue.direct_test_evidence:
            continue
        if issue.sha not in resolved:
            missing = "functionality point" if not issue.point_ids else "regression evidence"
            errors.add(
                f"corrective commit {issue.sha[:8]} has no {missing}: {issue.subject}",
                (issue.sha,), (coverage_file, client_fixes_file),
            )

    failing, inherited = tuple(errors), ()
    if merge_target is not None:
        failing, inherited = _split_by_merge_target(root, errors, history_heads, merge_target)

    return HistoryReport(
        issues=issues,
        covered_by_entry=tuple(
            sorted(sha for sha, entry in resolved.items() if not entry.ignore)
        ),
        covered_by_anchor=tuple(sorted(anchored | markers.bound)),
        ignored=tuple(sorted(sha for sha, entry in resolved.items() if entry.ignore)),
        errors=failing,
        merges=landing.rows,
        pending=tuple(sorted(pending)),
        covered_by_trailer=tuple(sorted(trailer_covered)),
        inherited=inherited,
        merge_target=merge_target,
    )


def _relative(root: Path, path: Path) -> str:
    try:
        return Path(os.path.relpath(Path(path).resolve(), Path(root).resolve())).as_posix()
    except ValueError:
        return Path(path).as_posix()


def _split_by_merge_target(
    root: Path, errors: _Errors, history_heads: tuple[str, ...], merge_target: str
) -> tuple[tuple[str, ...], tuple[str, ...]]:
    """(the change's own errors, the errors already on `merge_target`).

    Own commits are those the audited heads have and the merge target does
    not; own files are those that differ between the merge base and the
    checkout. An error stays the change's own when it is about any own commit
    or own file, or about nothing recorded at all.
    """

    target = _git(root, "rev-parse", "--verify", f"{merge_target}^{{commit}}").strip()
    own_commits = frozenset(
        _git(root, "rev-list", *history_heads, "--not", target, "--").split()
    )
    base = _git(root, "merge-base", history_heads[0], target).strip()
    # Report both sides of a rename: an anchored path that disappears is a
    # change to that path even when Git detects its contents at a new name.
    own_paths = frozenset(_git(root, "diff", "--no-renames", "--name-only", base, "--").splitlines())

    def touched(path: str) -> bool:
        path = path.rstrip("/")
        return any(changed == path or changed.startswith(path + "/") for changed in own_paths)

    def own(message: str) -> bool:
        if message in errors.unblamed or message not in errors.blame:
            return True
        commits, paths = errors.blame[message]
        return bool(commits & own_commits) or any(touched(path) for path in paths)

    failing = tuple(dict.fromkeys(error for error in errors if own(error)))
    inherited = tuple(dict.fromkeys(error for error in errors if not own(error)))
    return failing, inherited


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
            binding = resolve_manual_binding(environment, root)
    except QualificationError as exc:
        raise HistoryError("authenticated promotion history binding refused") from exc
    return str(binding["base_sha"])


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        description="Verify every historical corrective commit has validation evidence."
    )
    parser.add_argument("--report", type=Path, help="write the machine-readable audit JSON")
    parser.add_argument(
        "--merge-target",
        default=os.environ.get("PLURX_HISTORY_MERGE_TARGET") or None,
        help=(
            "pull request mode: fail only on gaps this change introduces (commits not "
            "reachable from REF, or ledger/anchor files it edits); gaps already on REF "
            "are reported and do not fail (default: $PLURX_HISTORY_MERGE_TARGET; unset "
            "audits the whole history and fails on any gap)"
        ),
        metavar="REF",
    )
    parser.add_argument(
        "--compare-legacy",
        type=Path,
        help="prove the fragment ledger is semantically identical to a legacy ledger",
    )
    args = parser.parse_args(argv)
    try:
        if args.compare_legacy:
            verify_migration_fidelity(args.compare_legacy, DEFAULT_COVERAGE)
            print("regression-ledger migration preserves every legacy entry")
            return 0
        baseline = authenticated_history_baseline(dict(os.environ), REPO_ROOT)
        pending_retired: frozenset[str] | None = None
        if args.merge_target:
            # A pull request that removes a marker retires it in its
            # description; the lane's event payload carries that text.
            from validation import pr_event  # noqa: PLC0415

            body = pr_event.body()
            try:
                if body is not None:
                    pending_retired = frozenset(client_fix_markers.parse_retired(body))
            except client_fix_markers.MarkerError as exc:
                raise HistoryError(str(exc)) from exc
        report = audit_history(
            landed_baseline=baseline, merge_target=args.merge_target, pending_retired=pending_retired
        )
    except HistoryError as exc:
        print(f"history audit error: {exc}", file=sys.stderr)
        return 2
    if args.report:
        _write_report(args.report, report)
    if report.inherited:
        print(
            f"history gaps already on {report.merge_target} -- reported, NOT failing this "
            f"change; they need a follow-up on {report.merge_target} "
            f"(an errata row in validation/merge-errata.toml, or the missing evidence):"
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
