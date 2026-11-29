"""Client-fix markers: a client fix's proof, written in the test that proves it.

A corrective commit that touches `clients/` has no test in the Rust gate, so
the history audit (`validation/history.py`) needs to know which test proves
it and which source line it fixed. That fact used to be a row in a central
ledger. It now lives as one comment line directly above the test:

    <comment leader> client-fix: <id> source=<path> anchor=<JSON string> [supplements=<id>]

The comment leader is the test language's own: `//`, `#` or `--`. The line
names the fix (`id`, unique in the repository), the source file it fixed
and a literal `anchor` that must still occur in that file (a JSON string, so
quotes and newlines survive). The first line below the marker or markers
that is not itself a marker is the test's anchor and must not be blank.
`supplements` makes the marker an extra obligation of another fix and not a
fix of its own.

Which commit a marker anchors is not written on it:

- The pull request that lands the fix adds the marker. For a landing commit
  M, the ids added between M^1 and M anchor every corrective `clients/`
  commit M brings (`changes`).
- For commits that landed before the cutover, the old commit-to-id map is
  kept, frozen, in `validation/client-fix-history.toml` (`HISTORY`).
- A pull request that removes a marker says so in its description with
  `Client-Fix-Retired: <id> — <reason>`, which lands on its merge commit. A
  guard is never dropped silently.

Markdown files are never scanned, so documentation can show the form.
"""

from __future__ import annotations

import dataclasses
import json
from pathlib import Path
import re
import subprocess
import tomllib

ID = r"[a-z0-9][a-z0-9._-]*"
TAG = "client-fix:"
# A comment line that carries the tag. Anything after the tag must then be a
# well-formed marker, or the scan refuses it.
# One leader rule for the grep and the parser, so the two can never disagree
# about which lines are markers.
LINE_RE = re.compile(r"^(?P<indent>[ \t]*)(?:/{2,}|#+|-{2,})[ \t]*client-fix:(?P<rest>.*)$")
BODY_RE = re.compile(
    rf"^ (?P<id>{ID}) source=(?P<source>\S+) anchor=(?P<anchor>\"(?:[^\"\\]|\\.)*\")"
    rf"(?: supplements=(?P<supplements>{ID}))?[ \t]*$"
)
GREP_PATTERN = r"^[[:blank:]]*(//+|#+|--+)[[:blank:]]*client-fix:"
# Pathspecs every scan and diff uses: the whole repository except Markdown.
PATHSPEC = ("--", ".", ":(exclude,glob)**/*.md")
RETIRED_FIELD = "Client-Fix-Retired"
RETIRED_RE = re.compile(
    rf"^[ \t]*{RETIRED_FIELD}:[ \t]*(?P<id>\S+)(?:[ \t]+(?:—|--|-|:)[ \t]*(?P<reason>\S.*?))?[ \t]*$"
)
HISTORY = "validation/client-fix-history.toml"
_COMMENT_LINE_RE = re.compile(r"^(?://|/?\*|#(?!\[)|--)")


_LINE_BREAKS = "\v\f\x1c\x1d\x1e\x85\u2028\u2029\r"


def _lines(text: str) -> list[str]:
    """Lines as `git grep -n` numbers them: split on newline only."""

    return text.split("\n")


class MarkerError(ValueError):
    """A marker, the frozen history map or a retirement line is malformed."""


@dataclasses.dataclass(frozen=True)
class Marker:
    id: str
    source: str
    source_anchor: str
    supplements: str | None
    file: str
    line: int
    # The first non-marker line below the marker, stripped: the test it marks.
    test_anchor: str


@dataclasses.dataclass(frozen=True)
class History:
    """The frozen pre-cutover map (`validation/client-fix-history.toml`)."""

    enforce_after: str | None
    cutover: str | None
    commits: dict[str, tuple[str, ...]]


def parse_line(text: str, where: str) -> tuple[str, str, str, str | None] | None:
    """(id, source, anchor, supplements) for a marker line, None for any other line."""

    line = LINE_RE.match(text)
    if line is None:
        return None
    body = BODY_RE.match(line.group("rest"))
    if body is None:
        raise MarkerError(
            f"{where}: malformed client-fix marker; the form is "
            f"`client-fix: <id> source=<path> anchor=\"<text>\" [supplements=<id>]`"
        )
    try:
        anchor = json.loads(body.group("anchor"))
    except json.JSONDecodeError as exc:
        raise MarkerError(f"{where}: client-fix anchor is not a JSON string: {exc}") from exc
    if not anchor.strip():
        raise MarkerError(f"{where}: client-fix anchor is empty")
    source = body.group("source")
    parts = source.split("/")
    if source.startswith("/") or "\\" in source or any(part in ("", ".", "..") for part in parts):
        raise MarkerError(f"{where}: client-fix source {source} is not a repository-relative path")
    return body.group("id"), source, anchor, body.group("supplements")


def render_line(indent: str, leader: str, id: str, source: str, anchor: str,
                supplements: str | None = None) -> str:
    """The marker line `parse_line` reads back as exactly these values."""

    encoded = json.dumps(anchor, ensure_ascii=False)
    # Characters Python reads as line breaks but Git does not stay escaped, so
    # the marker is one line for both.
    for char in _LINE_BREAKS:
        encoded = encoded.replace(char, f"\\u{ord(char):04x}")
    text = f"{indent}{leader} {TAG} {id} source={source} anchor={encoded}"
    return text + (f" supplements={supplements}" if supplements else "")


def _git(root: Path, *args: str, ok: tuple[int, ...] = (0,)) -> str:
    proc = subprocess.run(("git", *args), cwd=root, text=True, errors="replace",
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    if proc.returncode not in ok:
        raise MarkerError(f"git {' '.join(args[:2])} failed: {proc.stderr.strip()}")
    return proc.stdout


def _grep(root: Path, treeish: str | None) -> list[tuple[str, int]]:
    """(path, line number) of every candidate marker line, in the checkout or in a tree."""

    args = ["grep", "-n", "-I", "-E", GREP_PATTERN]
    if treeish is not None:
        args.append(treeish)
    out = _git(root, *args, *PATHSPEC, ok=(0, 1))
    hits = []
    for row in out.splitlines():
        if treeish is not None:
            row = row.split(":", 1)[1]
        path, number, _ = row.split(":", 2)
        hits.append((path, int(number)))
    return hits


def scan(root: Path) -> tuple[Marker, ...]:
    """Every marker in the checkout's tracked files. Raises MarkerError on a malformed one."""

    by_file: dict[str, list[int]] = {}
    for path, number in _grep(root, None):
        by_file.setdefault(path, []).append(number)
    markers: list[Marker] = []
    problems: list[str] = []
    for path, numbers in sorted(by_file.items()):
        lines = _lines((root / path).read_text(encoding="utf-8", errors="replace"))
        for number in numbers:
            where = f"{path}:{number}"
            try:
                parsed = parse_line(lines[number - 1].rstrip("\r"), where)
            except MarkerError as exc:
                problems.append(str(exc))
                continue
            if parsed is None:
                problems.append(f"{where}: a client-fix: line that is not a marker")
                continue
            below = number
            while below < len(lines) and LINE_RE.match(lines[below]):
                below += 1
            anchor = lines[below].strip() if below < len(lines) else ""
            # The line it marks must be code: not blank, not a lone brace.
            if not re.search(r"\w", anchor) or (_COMMENT_LINE_RE.match(anchor) and TAG not in anchor):
                problems.append(f"{where}: client-fix marker {parsed[0]} is not directly above a test")
                continue
            markers.append(Marker(*parsed, file=path, line=number, test_anchor=anchor))
    if problems:
        raise MarkerError("\n".join(problems))
    return tuple(markers)


@dataclasses.dataclass(frozen=True)
class Change:
    """What a diff did to the markers. A marker that only moves is in neither set."""

    # id -> (source, supplements) of every marker the diff adds
    added: dict[str, tuple[str, str | None]]
    removed: frozenset[str]


def _diff_markers(diff: str) -> Change:
    plus: dict[str, tuple[str, str | None]] = {}
    minus: set[str] = set()
    for row in _lines(diff):
        if row.startswith(("+++ ", "--- ")) or row[:1] not in ("+", "-"):
            continue
        try:
            parsed = parse_line(row[1:].rstrip("\r"), "diff")
        except MarkerError:
            continue  # the scan of the tree refuses it; a diff only counts real markers
        if parsed is None:
            continue
        if row[0] == "+":
            plus[parsed[0]] = (parsed[1], parsed[3])
        else:
            minus.add(parsed[0])
    return Change(added={id: value for id, value in plus.items() if id not in minus},
                  removed=frozenset(minus - set(plus)))


def changes(root: Path, before: str, after: str | None = None) -> Change:
    """The markers added and removed from `before` to `after` (the checkout when None)."""

    target = () if after is None else (after,)
    diff = _git(root, "diff", "-U0", "--no-ext-diff", "--no-color", before, *target, *PATHSPEC)
    return _diff_markers(diff)


def touching_landings(root: Path, heads: tuple[str, ...], boundary: str | None) -> tuple[str, ...]:
    """First-parent commits past `boundary` (all, when None) whose own change adds or removes a marker line."""

    exclude = ("--not", boundary) if boundary else ()
    out = _git(root, "log", "--first-parent", "--diff-merges=first-parent", "--no-patch", "-G", "client-fix:",
               "--format=%H", *heads, *exclude, *PATHSPEC)
    return tuple(out.split())


def parse_retired(text: str) -> dict[str, str]:
    """`Client-Fix-Retired:` ids and reasons in a description or a commit message.

    Read like the `Changelog:` field: lines in HTML comments or code fences do
    not count. Raises MarkerError for a line with no reason.
    """

    from validation.changelog_field import _visible_lines  # noqa: PLC0415 (it imports history)

    retired: dict[str, str] = {}
    for line in _visible_lines(text):
        match = RETIRED_RE.match(line)
        if match is None:
            continue
        if not match.group("reason"):
            raise MarkerError(f"{RETIRED_FIELD}: {match.group('id')} gives no reason")
        retired[match.group("id")] = match.group("reason")
    return retired


def load_history(path: Path) -> History:
    if not path.exists():
        return History(enforce_after=None, cutover=None, commits={})
    try:
        with path.open("rb") as handle:
            raw = tomllib.load(handle)
    except (OSError, tomllib.TOMLDecodeError) as exc:
        raise MarkerError(f"cannot read {path}: {exc}") from exc
    if raw.get("version") != 1 or set(raw) - {"version", "enforce_after", "cutover", "commits"}:
        raise MarkerError(f"{path.name} holds version = 1, enforce_after, cutover and [commits] only")
    sha = re.compile(r"[0-9a-f]{7,40}")
    for key in ("enforce_after", "cutover"):
        value = raw.get(key)
        if value is not None and (not isinstance(value, str) or not sha.fullmatch(value)):
            raise MarkerError(f"{path.name} {key} must be a Git SHA prefix")
    commits: dict[str, tuple[str, ...]] = {}
    for id, prefixes in raw.get("commits", {}).items():
        if (not re.fullmatch(ID, id) or not isinstance(prefixes, list) or not prefixes
                or not all(isinstance(p, str) and sha.fullmatch(p) for p in prefixes)):
            raise MarkerError(f"{path.name} commits.{id} must be a nonempty list of Git SHA prefixes")
        commits[id] = tuple(prefixes)
    return History(enforce_after=raw.get("enforce_after"), cutover=raw.get("cutover"), commits=commits)
