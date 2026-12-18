"""Prove that a commit only moves code, so review can skip it.

MOVE-ONLY, the one verdict that skips review, is a positive allow-list. Every
rename is an identical `.rs` file inside one crate's src/ (a Cargo.toml on both
sides), mode 100644 on both sides and mounted under the same cfg chain on both
sides; the only target-root rename allowed is src/main.rs -> src/lib.rs. Its
mounting `mod` line is replaced in place, in the same hunk, with only the name
changed and no `#[path]`, or is untouched because the module path stays the
same. A module renamed to a new name must leave no other use of either name
as an identifier in the crate (a glob-imported namesake could capture the
path). Every other changed line is the i-th removed and i-th added line of
one hunk, equal once full repo paths of the renamed files are substituted (a
registry entry following its file). No file is added or deleted, and no `use`
line or module-stem rewrite in code is part of it: those need name
resolution, so they are MOVE-ITEMS, and so is a renamed directory module
(x/mod.rs). A renamed file must not hold a construct whose meaning depends on
where it sits (`super::`, `pub(super)`, `pub(in …)`, `include*!`, `#[path]`,
`mod x;`, `file!`, `module_path!`, `type_name`, `CARGO_MANIFEST_DIR`,
`macro_rules!`, `#[macro_use]`), unless its directory and module path stay the
same (main.rs -> lib.rs), when only `file!` counts. The diff is pinned against
git config (no inter-hunk context, submodules shown).

The namesake search covers every tracked .rs file of the repository and every
file under the crate, on both sides, and fails closed: a listed file that git
cannot produce (a partial clone, a damaged store) is never MOVE-ONLY; names made by `paste!` or proc macros,
files generated into OUT_DIR, and doctests are out of its reach. git runs
without the caller's GIT_* variables and global or system config.

A MOVE-ONLY commit still needs `registries --moved OLD=NEW` (with no "pattern
covers" row) and `registries --check` to pass: a glob a file leaves, test
names and log targets (`module_path!`) change with a rename. Every other move
that the checks below accept is
MOVE-ITEMS: the item-level checks approximate Rust name resolution line by
line, so they are advisory detail for a reviewer, not a proof.

For each commit (one, or every commit of `base..head`) the checker diffs it
against its first parent (`git diff -M -U0 --histogram`) and accounts for
every changed line:

* **moved**: an added line that continues a removed run. Added runs are
  covered greedily by the longest runs of removed lines; each removed line is
  used once. Rust code lines are compared with surrounding whitespace stripped
  (re-indenting is a move) and blank Rust lines are ignored, except inside a
  string literal: a line that holds part of a multi-line literal is compared
  byte for byte, blank or not, like every line of every other file. A
  whole-file rename is a move.
* **wiring** (Rust), only where the commit proves it:
  - a `mod x;` / `mod x {` line, its closing `}` and a `#[path]` attribute on
    it, when the declaration resolves after the commit to the rename target of
    the file it resolved to before; or, for a declaration the commit adds, to
    a file the commit adds or renames; for one it removes, to a file it
    deletes or renames away; or (inline modules) when a `mod x { … }` becomes
    `mod x;` with the file added, or the reverse;
  - a `use` line, when every import the commit adds to or removes from that
    file resolves (to an absolute path, from the file's module) to the same
    import removed or added elsewhere with the same text, or to the old or new
    path of an item or module the commit moves. An import re-spelled to the
    same target (`super::` for `crate::`) is **mechanical**, not wiring.
  Attributes on a `use`, and attributes other than `#[path]` on a `mod`, are
  never wiring.
* **path rewrite**: in any file, a removed/added pair that is equal once the
  commit's renames (old file and directory paths) are applied, and, in Rust
  code only (never in a string), a renamed module's name in path position (`x::`,
  `::x`, `mod x`): a registry entry following its file.
* **mechanical** (Rust): a removed/added pair equal once visibility
  (`pub(...)`) is dropped and `crate::` / `super::` / `self::` qualifiers are
  removed: a moved item opened to its old neighbours, or a path re-spelled from
  its new place. The compiler checks that these still resolve.

A moved run counts as a move only if:

* on both sides it is a sequence of whole items at module, impl or trait
  level (attributes included; comment lines do not matter, lines of a string
  literal do);
* the items land in the same kind of container: an impl- or trait-level item
  under an identical header (attributes included), a module-level item at
  module level, and in both cases under the same chain of attributes on the
  modules around it (the inline `mod` blocks and the `mod` declarations that
  mount its file, `#[path]` and doc attributes aside, and the inner `#![…]`
  attributes of each file and inline module included); an impl-level item
  only under the same impl, in the same file (as renamed) and with the same
  header text;
* no moved line holds a block-comment delimiter (`/*`, `*/`); a `use` inside
  a function body is not wiring, so moving it between bodies is partial;
* no item of the same kind and name leaves the place it lands in, in the same
  commit (a swap).

Anything else that moves is **partial**: how a reorder, a swap or a move under
another `cfg` shows. Wiring the commit does not prove, and a module file added
or renamed that no declaration in the commit mounts, is **unproven wiring**
(also any change of `#[path]` on an inline module). A file mode change, and
an empty file added or deleted, is an edit. A directory rename is applied to
paths only when no file is left in the old directory; renames apply at path
boundaries.

Verdicts, per commit, most severe first: `EDIT` (lists every edited line),
`MOVE+PARTIAL`, `MOVE+WIRING`, `MOVE+MECHANICAL`, `MOVE-ITEMS` (the item-level
checks pass; advisory) and `MOVE-ONLY` (whole-file renames and the wiring that
follows them). Only `MOVE-ONLY` skips review. Exit
status 0 when every commit is `MOVE-ONLY`, 1 otherwise (a merge commit in a
range is not checked, so it also gives 1), 2 on a usage error.

Limits of the advisory item-level detail (MOVE-ONLY does not depend on them):
`_mech` drops `crate::` qualifiers, so a `crate::a::f` path re-spelled after a
rename shows as mechanical; two `macro_rules!` of the same name,
or a move past a second same-name macro or `#[macro_use] mod`, and two glob
imports that shadow each other, can swap order unseen; a module-level `use`
moved alone to another file can shadow a glob or prelude name. A dedented
extraction of an inline module that holds a multi-line literal reads as an
edit. A file mounted by `#[path]` from a parent
that is not its standard parent (vod/ from vodserve.rs) has an unknown mount
chain, so a move into or out of it is partial.
"""

from __future__ import annotations

import collections
import dataclasses
import os
import posixpath
import re
import subprocess
import sys

from .census import _parse_tree
from .rust import _ATTR_START, _WS, FileSyntax, _attr_path, _item_end, _match_close

_HUNK = re.compile(r"^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@")
_VIS = re.compile(r"\bpub\s*(?:\(\s*(?:crate|super|self|in\s+[\w:]+)\s*\))?\s*")
_QUAL = re.compile(r"(?:\$?crate|super|self)(?:\s*::\s*(?:super|\w+))*\s*::\s*")
_ITEM_HEAD = re.compile(
    r"(?:pub\s*(?:\([^)]*\))?\s*)?"
    r"(?:(?:async|unsafe|const|default|extern\s*(?:\"[^\"]*\")?)\s+)*"
    r"(fn|mod|impl|trait|struct|enum|union|type|const|static|macro_rules\s*!|use|extern\s+crate)"
    r"(?![\w])\s*(?:r#)?([A-Za-z_]\w*)?"
)
_USE_ITEM = re.compile(r"(?<![\w$])(?:pub\s*(?:\([^)]*\))?\s*)?use\s+")
_ROOT_FORM = re.compile(r"(?:src/(?:lib|main)\.rs|src/bin/[^/]+\.rs|src/bin/[^/]+/main\.rs|build\.rs|"
                        r"(?:tests|benches|examples)/[^/]+\.rs|(?:tests|benches|examples)/[^/]+/main\.rs)$")


def _is_root(path: str) -> bool:
    """A cargo target root: lib.rs, main.rs, a bin, build.rs, or a test, bench or example
    directly under a crate directory (not a file under src/, such as src/x/tests/y.rs)."""
    for mt in _ROOT_FORM.finditer(path):
        prefix = path[: mt.start()]
        if (prefix == "" or prefix.endswith("/")) and not {"src", "tests", "benches", "examples"} & set(prefix.split("/")):
            return True
    return False
_CRATE_SRC = re.compile(r"^(.*?/)?src/")
# constructs whose meaning depends on where a file sits (masked text: comments and literals blank)
_POSITIONAL = re.compile(
    r"\bsuper\s*::|\bpub\s*\(\s*(?:super|in)\b|\binclude(?:_str|_bytes)?\s*!|#\s*\[\s*path\b|\bfile\s*!|"
    r"\bmodule_path\s*!|\btype_name\b|\bCARGO_MANIFEST_DIR\b|\bmacro_rules\s*!|#\s*\[\s*macro_use\b|"
    r"(?<![\w])mod\s+\w+\s*;"
)
_NAMED = re.compile(r"\bfile\s*!")
_CONTAINERS = ("mod", "impl", "trait")


def _ws(s: str) -> str:
    return re.sub(r"\s+", " ", s).strip()


def _mech(s: str) -> str:
    return _ws(_VIS.sub("", _QUAL.sub("", s)))


@dataclasses.dataclass
class Line:
    path: str
    lineno: int  # in the old file for removed lines, the new file for added ones
    text: str
    lit: bool = False  # holds part of a multi-line string literal

    @property
    def rust(self) -> bool:
        return (self.path or "").endswith(".rs")

    @property
    def key(self) -> str:
        return self.text.strip() if self.rust and not self.lit else self.text


@dataclasses.dataclass
class FileDiff:
    old: str | None
    new: str | None
    status: str
    removed: list  # runs: list[list[Line]]
    added: list
    mode: str = ""  # "old -> new" when the file mode changes
    hunks: list = dataclasses.field(default_factory=list)  # per hunk: (removed lines, added lines)


def _git_env():
    """The caller's environment without git's own variables (GIT_DIFF_OPTS, GIT_CONFIG_*,
    …) and without global or system config, so the user's settings cannot change a diff."""
    env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
    env.update(GIT_CONFIG_GLOBAL=os.devnull, GIT_CONFIG_NOSYSTEM="1")
    return env


def git(*args, cwd=None) -> str:
    """git output as text: undecodable bytes survive (surrogateescape) and a lone CR stays a CR."""
    out = subprocess.run(["git", *args], cwd=cwd, capture_output=True, check=True, env=_git_env()).stdout
    return out.decode("utf-8", "surrogateescape")


class _Unreadable(Exception):
    """A blob the tree lists but git cannot produce (a partial clone, a damaged store)."""


class _GitTree:
    """Every file of one revision (mode, blob) from one `ls-tree`; contents through a
    shared `cat-file --batch` process instead of one `git show` per lookup."""

    def __init__(self, rev, cwd, batch):
        self.batch = batch
        self.entries = {}
        for rec in git("ls-tree", "-r", "-z", "--full-tree", rev, cwd=cwd).split("\0"):
            if not rec:
                continue
            meta, path = rec.split("\t", 1)
            mode, typ, sha = meta.split()
            if typ == "blob":
                self.entries[path] = (mode, sha)

    def mode(self, path):
        e = self.entries.get(path)
        return e[0] if e else None

    def read(self, path):
        e = self.entries.get(path)
        if e is None:
            return None
        data = self.batch.read(e[1])
        if data is None:
            raise _Unreadable(path)
        return data


class _Batch:
    def __init__(self, cwd):
        self.proc = subprocess.Popen(
            ["git", "cat-file", "--batch"], cwd=cwd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, env=_git_env()
        )

    def read(self, sha):
        """The blob's text, or None when git answers "missing". Anything else that is
        not a complete, well-formed answer raises _Unreadable: never a short or empty text."""
        try:
            self.proc.stdin.write(sha.encode() + b"\n")
            self.proc.stdin.flush()
            line = self.proc.stdout.readline()
        except (BrokenPipeError, OSError) as e:
            raise _Unreadable(f"{sha}: git cat-file died ({e})") from e
        header = line.split()
        if len(header) >= 2 and header[1] == b"missing":
            return None  # the caller raises for a listed blob
        if len(header) != 3 or not header[2].isdigit():
            raise _Unreadable(f"{sha}: unexpected git cat-file reply {line[:80]!r}")
        size = int(header[2])
        data = self.proc.stdout.read(size)
        if len(data) != size or self.proc.stdout.read(1) != b"\n":
            raise _Unreadable(f"{sha}: short read from git cat-file ({len(data)} of {size} bytes)")
        return data.decode("utf-8", "surrogateescape")

    def close(self) -> int:
        try:
            self.proc.stdin.close()
        except (BrokenPipeError, OSError):
            pass  # it died; wait() reports how
        self.proc.stdout.close()
        return self.proc.wait()


def parse_diff(text: str):
    """Files of a `git diff` with their removed and added runs.

    Header lines are read only between `diff --git` and the first `@@`; a hunk
    body is consumed by the hunk's line counts, so a removed `-- x` or an added
    `++ x` line is content, never a header.
    """
    files = []
    cur = None
    old_mode = ""
    lines = text.split("\n")
    i, n = 0, len(lines)
    while i < n:
        raw = lines[i]
        i += 1
        if raw.startswith("diff --git "):
            cur = FileDiff(None, None, "M", [], [])
            mt = re.match(r"diff --git a/(.*) b/(.*)$", raw)
            if mt and mt.group(1) == mt.group(2):  # a mode-only change has no ---/+++ lines
                cur.old = cur.new = mt.group(1)
            files.append(cur)
            old_mode = ""
            continue
        if cur is None:
            continue
        mt = _HUNK.match(raw)
        if not mt:
            if raw.startswith("rename from "):
                cur.old, cur.status = raw[len("rename from ") :], "R"
            elif raw.startswith("rename to "):
                cur.new = raw[len("rename to ") :]
            elif raw.startswith("new file mode"):
                cur.status = "A"
            elif raw.startswith("deleted file mode"):
                cur.status = "D"
            elif raw.startswith("old mode "):
                old_mode = raw[len("old mode ") :]
            elif raw.startswith("new mode "):
                cur.mode = f"{old_mode} -> {raw[len('new mode ') :]}"
            elif raw.startswith("--- "):
                p = raw[4:]
                cur.old = None if p == "/dev/null" else p[2:] if p.startswith("a/") else p
            elif raw.startswith("+++ "):
                p = raw[4:]
                cur.new = None if p == "/dev/null" else p[2:] if p.startswith("b/") else p
            elif raw.startswith("Binary files"):
                cur.status = "B"
            continue
        ro, an = int(mt.group(1)), int(mt.group(3))
        rleft = int(mt.group(2)) if mt.group(2) is not None else 1
        aleft = int(mt.group(4)) if mt.group(4) is not None else 1
        run_r, run_a = [], []
        hunk = ([], [])
        cur.hunks.append(hunk)
        while (rleft > 0 or aleft > 0) and i < n:
            body = lines[i]
            i += 1
            if body.startswith("\\"):  # "\ No newline at end of file"
                continue
            tag, rest = body[:1], body[1:]
            if tag == "-" and rleft > 0:
                run_r.append(Line(cur.old, ro, rest))
                hunk[0].append(run_r[-1])
                ro += 1
                rleft -= 1
            elif tag == "+" and aleft > 0:
                run_a.append(Line(cur.new, an, rest))
                hunk[1].append(run_a[-1])
                an += 1
                aleft -= 1
            else:  # context (absent with -U0) ends a run and a replacement pair
                hunk = ([], [])
                cur.hunks.append(hunk)
                if run_r:
                    cur.removed.append(run_r)
                if run_a:
                    cur.added.append(run_a)
                run_r, run_a = [], []
                ro += 1
                an += 1
                rleft -= 1
                aleft -= 1
        if run_r:
            cur.removed.append(run_r)
        if run_a:
            cur.added.append(run_a)
    return files


# ------------------------------------------------------------- Rust file view


@dataclasses.dataclass
class Span:
    start: int  # first character, attributes included
    end: int
    kind: str  # fn, impl, mod, use, ..., attr! (inner attribute), other
    name: str | None
    level: str  # file, mod, impl, trait (what the item sits in)
    chain: tuple  # containers inside the file, outermost first: ("mod", name, attrs) / ("impl", header)
    attrs: tuple = ()  # its own attributes, normalised (path and doc left out)
    first: int = 0  # first and last line
    last: int = 0
    aligned: bool = False  # nothing else on its first and last lines
    inline: bool = False  # `mod x { … }`
    inner: tuple = ()  # a container's inner attributes (`#![…]`)


def _attr_key(raw: str):
    body = _ws(raw)
    return None if re.match(r"(?:path|doc)\b", body) else body


def _body_open(masked: str, i: int, end: int) -> int:
    depth = 0
    for j in range(i, end):
        c = masked[j]
        if c == "{" and depth == 0:
            return j
        if c in "([":
            depth += 1
        elif c in ")]":
            depth -= 1
    return -1


def _level_items(text: str, masked: str):
    """Every item at file, inline-module, impl or trait level, attributes included."""
    out = []

    def scan(i, stop, level, chain):
        while i < stop:
            i = _WS.match(masked, i).end()
            if i >= stop:
                return
            s = i
            mt = _ATTR_START.match(masked, i)
            if mt and mt.group(1) == "!":
                e = min(_match_close(masked, mt.end() - 1), stop)
                out.append(Span(s, e, "attr!", None, level, chain, (_ws(text[mt.end() : max(mt.end(), e - 1)]),)))
                i = e
                continue
            attrs = []
            while mt and mt.group(1) != "!":
                close = _match_close(masked, mt.end() - 1)
                key = _attr_key(text[mt.end() : close - 1])
                if key is not None:
                    attrs.append(key)
                i = _WS.match(masked, close).end()
                mt = _ATTR_START.match(masked, i) if i < stop else None
            if i >= stop:
                out.append(Span(s, stop, "other", None, level, chain, tuple(attrs)))
                return
            if masked[i] in ";}":
                i += 1
                continue
            e = min(_item_end(masked, i), stop)
            if e <= i:
                nl = masked.find("\n", i)
                e = stop if nl < 0 or nl >= stop else nl + 1
            head = _ITEM_HEAD.match(masked, i)
            kind = re.sub(r"\s+", " ", head.group(1)) if head else "other"
            kind = "macro_rules" if kind.startswith("macro_rules") else kind
            sp = Span(s, e, kind, head.group(2) if head else None, level, chain, tuple(attrs))
            out.append(sp)
            if kind in _CONTAINERS and masked[e - 1] == "}":
                o = _body_open(masked, i, e)
                if o >= 0:
                    sp.inline = kind == "mod"
                    if kind == "mod":
                        elem = ("mod", sp.name, tuple(attrs))
                    else:
                        elem = (kind, tuple(attrs), _mech(masked[i:o]))
                    scan(o + 1, e - 1, kind, chain + (elem,))
            i = e

    scan(0, len(masked), "file", ())
    return out


@dataclasses.dataclass
class Decl:
    name: str
    inline: bool
    key: tuple  # (names of the inline mods around it, name)
    attrs: tuple  # normalised, path and doc left out
    explicit: str | None  # #[path]
    around: list  # names of the inline mods around it
    spans: list  # wiring characters: (a, b, kind) with kind head / close / path / attr
    start: int = 0
    vis: str = ""  # `pub`, `pub(crate)`, … or ""
    resolved: str | None = None  # the file it names on this side ("inline" for `mod x { }`)
    ok: bool = False


class RustView:
    """One side of one Rust file: its items, `mod` declarations and `use` items."""

    def __init__(self, path: str, text: str):
        self.path = path
        self.syn = FileSyntax(text)
        m = self.syn.masked
        self.masked = m
        self.line_starts = [0] + [x + 1 for x in self.syn._newlines]
        self.lit_lines = set()
        for a, b in self.syn.literals:
            if "\n" in text[a:b]:
                self.lit_lines.update(range(self.syn.line_of(a), self.syn.line_of(b) + 1))
        self.spans = _level_items(text, m)
        self.by_first = collections.defaultdict(list)
        for sp in self.spans:
            sp.first = self.syn.line_of(sp.start)
            sp.last = self.syn.line_of(max(sp.start, sp.end - 1))
            ls, le = self._line_bounds(sp.first)[0], self._line_bounds(sp.last)[1]
            sp.aligned = not m[ls : sp.start].strip() and not m[sp.end : le].strip()
            self.by_first[sp.first].append(sp)
        self.inner = tuple(sp.attrs[0] for sp in self.spans if sp.kind == "attr!" and not sp.chain)
        for sp in self.spans:
            if sp.kind in _CONTAINERS and sp.end > sp.start:
                n = len(sp.chain) + 1
                sp.inner = tuple(
                    a.attrs[0]
                    for a in self.spans
                    if a.kind == "attr!" and len(a.chain) == n and a.chain[:-1] == sp.chain and sp.start < a.start < sp.end
                )
        self.decls = []
        all_decls = self.syn.mod_decls()
        for name, start, end, inline, item in all_decls:
            around = [d for d in all_decls if d[3] and d[1] < start and end <= d[2]]
            around.sort(key=lambda d: d[1])
            spans, attrs = [], []
            for a in item.attrs if item else []:
                is_path = re.match(r"\s*path\s*=", a.raw) is not None
                spans.append((a.start, a.end, "path" if is_path else "attr"))
                key = _attr_key(a.raw)
                if key is not None:
                    attrs.append(key)
            head_end = end if not inline else m.find("{", start) + 1
            spans.append((start, head_end, "head"))
            if inline:
                spans.append((end - 1, end, "close"))
            names = [d[0] for d in around]
            vis = _ws(re.match(r"(?:pub\s*(?:\([^)]*\))?\s*)?", m[start:]).group())
            self.decls.append(
                Decl(name, inline, (tuple(names), name), tuple(attrs), _attr_path(item), names, spans, start, vis)
            )
        # module-level `use` items only: a `use` in a function body is scoped to that body, so
        # moving it is a line move, not wiring
        self.uses = []  # (start, end, [(segs, alias)], module names of inline mods around it, visibility)
        for sp in self.spans:
            if sp.kind != "use" or sp.level not in ("file", "mod"):
                continue
            ut = _USE_ITEM.search(m, sp.start, sp.end)
            if not ut:
                continue
            semi = m.find(";", ut.end(), sp.end)
            if semi < 0:
                continue
            leaves, _ = _parse_tree(m[:semi], ut.end())
            vis = _ws(re.match(r"(?:pub\s*(?:\([^)]*\))?\s*)?", m[ut.start() :]).group())
            self.uses.append((ut.start(), semi + 1, leaves, self.inline_mods_at(ut.start()), vis))

    def inline_mods_at(self, pos: int):
        return [sp.name for sp in self.spans if sp.kind == "mod" and sp.inline and sp.start < pos < sp.end]

    def containers_at(self, start: int, end: int):
        """Inline mods, impls and traits around [start, end), outermost first."""
        out = [
            sp
            for sp in self.spans
            if sp.kind in _CONTAINERS and (sp.kind != "mod" or sp.inline) and sp.end > sp.start and sp.start < start and end <= sp.end and (sp.start, sp.end) != (start, end)
        ]
        return sorted(out, key=lambda sp: sp.start)

    def cfg_around(self, start: int, end: int):
        """The attributes (outer and inner) of the inline mods around a position, flattened."""
        return tuple(a for sp in self.containers_at(start, end) if sp.kind == "mod" for a in sp.attrs + sp.inner)

    def _line_bounds(self, line: int):
        a = self.line_starts[line - 1] if line - 1 < len(self.line_starts) else len(self.masked)
        b = self.masked.find("\n", a)
        return a, (len(self.masked) if b < 0 else b)

    def masked_line(self, line: int) -> str:
        a, b = self._line_bounds(line)
        return self.masked[a:b]

    def neutral(self, line: int) -> bool:
        """A line with no code: blank or comment only, and not inside a string literal."""
        return line not in self.lit_lines and not self.masked_line(line).strip()

    def wiring_of(self, line: int):
        """[(what, index, kind)] covering every code character of the line, or None."""
        if line in self.lit_lines:
            return None
        a, b = self._line_bounds(line)
        out = []
        for j in range(a, b):
            if self.masked[j].isspace():
                continue
            hit = None
            for di, d in enumerate(self.decls):
                for x, y, kind in d.spans:
                    if x <= j < y:
                        hit = ("mod", di, kind)
                        break
                if hit:
                    break
            if hit is None:
                for ui, (x, y, _l, _m, _v) in enumerate(self.uses):
                    if x <= j < y:
                        hit = ("use", ui, "use")
                        break
            if hit is None:
                return None
            if hit not in out:
                out.append(hit)
        return out or None

    def tiles(self, lines) -> list | None:
        """The whole items that exactly cover `lines` (their code lines), or None."""
        lines = set(lines)
        code = sorted(x for x in lines if not self.neutral(x))
        if not code:
            return []
        a, b = code[0], code[-1]
        if any(x not in lines and not self.neutral(x) for x in range(a, b + 1)):
            return None
        out = []
        cur = a
        while True:
            cands = [
                sp
                for sp in self.by_first.get(cur, ())
                if sp.aligned and sp.last <= b and sp.kind != "attr!" and sp.level in ("file",) + _CONTAINERS
            ]
            if not cands:
                return None
            sp = max(cands, key=lambda x: x.last)
            out.append(sp)
            if sp.last == b:
                return out
            cur = next((x for x in range(sp.last + 1, b + 1) if not self.neutral(x)), None)
            if cur is None:
                return out

    def nested(self, top: Span):
        """`top` and the items inside it that sit only in modules (no impl or trait)."""
        out = []
        for sp in self.spans:
            if top.start <= sp.start and sp.end <= top.end:
                inner = sp.chain[len(top.chain) :]
                if all(e[0] == "mod" for e in inner):
                    out.append(sp)
        return out


def _mod_candidates(path: str, name: str, around: list, explicit, modrs_first: bool):
    d = posixpath.dirname(path)
    stem = posixpath.splitext(posixpath.basename(path))[0]
    out = []
    bases = (d, posixpath.join(d, stem)) if modrs_first else (posixpath.join(d, stem), d)
    for base in bases:
        b = posixpath.join(base, *around) if around else base
        if explicit is not None:
            c = [posixpath.normpath(posixpath.join(d if not around else b, explicit))]
        else:
            c = [posixpath.normpath(posixpath.join(b, name + ".rs")), posixpath.normpath(posixpath.join(b, name, "mod.rs"))]
        out += [x for x in c if x not in out]
    return out


def _mount_key(path: str) -> str:
    p = path[:-3] if path.endswith(".rs") else path
    return p[: -len("/mod")] if p.endswith("/mod") else p


# ------------------------------------------------------------------- verdict


@dataclasses.dataclass
class Verdict:
    commit: str
    subject: str
    verdict: str
    counts: dict
    renames: list
    wiring: list
    path_rewrites: list
    mechanical: list
    partial: list
    unproven_wiring: list
    edits: list
    items: list = dataclasses.field(default_factory=list)  # why this is not MOVE-ONLY (MOVE-ITEMS)

    def report(self) -> str:
        L = [f"{self.commit[:12]} {self.verdict}  {self.subject}"]
        c = self.counts
        L.append(
            "  lines: moved {moved}, wiring {wiring}, path-rewrite {path_rewrite}, mechanical {mechanical}, "
            "partial {partial}, unproven wiring {unproven_wiring}, edit {edit}; whole-file renames {renames}".format(**c)
        )
        for title, rows in (
            ("whole-file renames", self.renames),
            ("mechanical (equal without visibility / crate|super|self qualifiers)", self.mechanical),
            ("partial moved runs (not whole items, another container or cfg, or a swap: review)", self.partial),
            ("unproven wiring", self.unproven_wiring),
            ("edits", self.edits),
            ("not a whole-file rename (MOVE-ITEMS: the detail below is advisory, not a proof; review)", self.items),
            ("wiring", self.wiring),
            ("path rewrites", self.path_rewrites),
        ):
            if rows:
                L.append(f"  {title}:")
                L.extend(f"    {r}" for r in rows)
        return "\n".join(L)


class _Tree:
    """Both sides of the commit as far as the checker needs them: file views,
    which files exist, module paths and mount chains."""

    def __init__(self, new_source, old_source):
        self.src = {"new": new_source, "old": old_source}
        self._text = {}
        self._views = {}
        self._mount = {}
        self.unreadable = set()  # (side, path) of listed files git could not produce

    def text(self, side, path):
        key = (side, path)
        if key not in self._text:
            t = None
            if path:
                try:
                    t = self.src[side](path)
                except Exception:  # noqa: BLE001 - any failure to read is unreadable, never "no file"
                    self.unreadable.add(key)
            self._text[key] = t
        return self._text[key]

    def exists(self, side, path) -> bool:
        return self.text(side, path) is not None

    def view(self, side, path):
        key = (side, path)
        if key not in self._views:
            t = self.text(side, path) if path and path.endswith(".rs") else None
            self._views[key] = RustView(path, t) if t is not None else None
        return self._views[key]

    def resolve(self, side, view, decl):
        if decl.inline:
            return "inline"
        base = posixpath.basename(view.path)
        modrs = base in ("mod.rs", "lib.rs", "main.rs")
        for c in _mod_candidates(view.path, decl.name, decl.around, decl.explicit, modrs):
            if self.exists(side, c):
                return c
        return None

    def mount(self, side, path):
        """(module names from the crate root, attribute chain) of a file, or None if unknown."""
        key = (side, path)
        if key in self._mount:
            return self._mount[key]
        self._mount[key] = None  # a cycle reads as unknown
        out = None
        if _is_root(path):
            out = ((), ())
        else:
            d = posixpath.dirname(path)
            if posixpath.basename(path) == "mod.rs":
                name, pdir = posixpath.basename(d), posixpath.dirname(d)
            else:
                name, pdir = posixpath.splitext(posixpath.basename(path))[0], d
            parents = [pdir + ".rs", posixpath.join(pdir, "mod.rs"), posixpath.join(pdir, "lib.rs"), posixpath.join(pdir, "main.rs")]
            for parent in parents:
                v = self.view(side, parent)
                if v is None:
                    continue
                for decl in v.decls:
                    if decl.name == name and not decl.inline and self.resolve(side, v, decl) == path:
                        up = self.mount(side, parent)
                        if up is not None:
                            chain = up[1] + (v.inner, v.cfg_around(decl.start, decl.start + 1), decl.attrs)
                            out = (up[0] + tuple(decl.around) + (name,), chain)
                        break
                if out is not None:
                    break
        self._mount[key] = out
        return out

    def file_cfg(self, side, path):
        """Every attribute that applies to a file's top level: its mount chain and its own `#![…]`."""
        mnt = self.mount(side, path)
        v = self.view(side, path)
        if mnt is None or v is None:
            return None
        return tuple(a for level in mnt[1] for a in level) + v.inner

    def crate_of(self, path):
        m = _CRATE_SRC.match(path or "")
        return m.group(1) or "" if m else None

    def module_path(self, side, path):
        """Absolute module path of a file: (crate dir, names…), or None."""
        crate = self.crate_of(path)
        mnt = self.mount(side, path) if path else None
        if crate is None or mnt is None:
            return None
        return (crate,) + mnt[0]


_MOD_LINE = re.compile(r"^(\s*(?:pub\s*(?:\([^)]*\))?\s+)?mod\s+)(?:r#)?([A-Za-z_]\w*)(\s*;\s*)$")


def _name_still_used(tree, files_of, crate, old_name, new_name):
    """Why a module rename could re-resolve an untouched path, or None: the old name
    still appears as an identifier in the crate's code after the commit, or the new
    name already did before it (a glob-imported namesake could capture it)."""
    if files_of is None:
        return "the crate's other files are unknown, so a namesake cannot be ruled out"
    for side, name in (("new", old_name), ("old", new_name)):
        pat = re.compile(r"(?<![\w])(?:r#)?" + re.escape(name) + r"(?![\w])")
        for path in files_of[side]:
            # every Rust file of the repository (integration tests, other crates and
            # #[path]-mounted files reach the module too), and every file of the crate
            # (include!d sources need not end in .rs)
            rust = path.endswith(".rs")
            if not (rust or path.startswith(crate)):
                continue
            t = tree.text(side, path)
            if t is None and (side, path) in tree.unreadable:
                return f"{path} could not be read ({side} side), so a namesake cannot be ruled out"
            if not t or not pat.search(t):
                continue
            if not rust or pat.search(FileSyntax(t).masked):
                when = "after" if side == "new" else "before"
                return f"`{name}` is an identifier in {path} {when} the commit; a namesake could capture the renamed module's path"
    return None


def _move_only_allowlist(files, tree, rename_map, modes, files_of=None):
    """Reasons a commit is not MOVE-ONLY under the positive allow-list, or [].

    MOVE-ONLY holds only when every rename is a `.rs` file inside one crate's
    src/ (a crate with a Cargo.toml on both sides), identical (no lines), mode
    100644 on both sides, not a target root (unless a root renamed in place),
    with the same cfg chain on both sides; its mounting `mod` line is replaced in
    place, in the same hunk, with only the name changed (or is untouched because
    the module path does not change); and every other changed line is the i-th
    removed and i-th added line of one hunk, equal once full repo paths of the
    renamed files are substituted. Nothing else.
    """
    why = []
    subs = [
        (re.compile(r"(?<![\w./-])" + re.escape(o) + r"(?![\w.-])"), n)
        for o, n in sorted(rename_map.items(), key=lambda kv: -len(kv[0]))
    ]

    def substituted(text):
        for pat, n in subs:
            text = pat.sub(lambda _m, n=n: n, text)
        return text

    mod_pairs = {}  # (old file, new file) -> count of in-place mod line replacements
    for f in files:
        if f.status == "R":
            continue
        if f.status != "M" or f.mode or not f.old or f.old != f.new:
            why.append(f"{f.new or f.old}: {'added' if f.status == 'A' else 'deleted' if f.status == 'D' else 'changed'} file beside the renames")
            continue
        for rem, add in f.hunks:
            if len(rem) != len(add):
                why.append(f"{f.new}:{(add or rem)[0].lineno}: lines added or removed, not replaced in place")
                continue
            for r, a in zip(rem, add):
                mr, ma = _MOD_LINE.match(r.text), _MOD_LINE.match(a.text)
                if f.new.endswith(".rs") and mr and ma and (mr.group(1), mr.group(3)) == (ma.group(1), ma.group(3)):
                    vo, vn = tree.view("old", f.old), tree.view("new", f.new)
                    do = next((d for d in (vo.decls if vo else []) if d.name == mr.group(2) and vo.syn.line_of(d.start) == r.lineno), None)
                    dn = next((d for d in (vn.decls if vn else []) if d.name == ma.group(2) and vn.syn.line_of(d.start) == a.lineno), None)
                    if do and dn and not do.inline and not dn.inline and do.explicit is None and dn.explicit is None:
                        key = (tree.resolve("old", vo, do), tree.resolve("new", vn, dn))
                        if rename_map.get(key[0]) == key[1]:
                            mod_pairs[key] = mod_pairs.get(key, 0) + 1
                            continue
                    why.append(f"{f.new}:{a.lineno}: `mod` line not replaced by the one that mounts the renamed file")
                    continue
                if substituted(r.text) != a.text or r.text == a.text:
                    why.append(f"{f.new}:{a.lineno}: not the same line with a renamed file's repo path substituted")
    for f in files:
        if f.status != "R":
            continue
        o, n = f.old, f.new
        label = f"{o} -> {n}"
        if f.removed or f.added or f.mode or f.status == "B":
            continue  # already reported
        if not (o.endswith(".rs") and n.endswith(".rs")):
            why.append(f"{label}: only .rs renames inside a crate's src/ can be MOVE-ONLY")
            continue
        co, cn = tree.crate_of(o), tree.crate_of(n)
        if co is None or co != cn or not tree.exists("old", co + "Cargo.toml") or not tree.exists("new", cn + "Cargo.toml"):
            why.append(f"{label}: not inside one crate's src/")
            continue
        if modes is None or modes["old"](o) != "100644" or modes["new"](n) != "100644":
            why.append(f"{label}: mode is not 100644 on both sides")
            continue
        ro, rn = _is_root(o), _is_root(n)
        if ro or rn:
            if not (o == co + "src/main.rs" and n == cn + "src/lib.rs"):
                why.append(f"{label}: renames a target root (only src/main.rs -> src/lib.rs is allowed)")
            continue
        fo, fn = tree.file_cfg("old", o), tree.file_cfg("new", n)
        if fo is None or fn is None or fo != fn:
            why.append(f"{label}: mounted under another cfg chain (or not known)")
            continue
        k = mod_pairs.get((o, n), 0)
        mo, mn = tree.mount("old", o), tree.mount("new", n)
        if mo is not None and mn is not None and mo[0] and mn[0] and mo[0][-1] != mn[0][-1]:
            hit = _name_still_used(tree, files_of, co, mo[0][-1], mn[0][-1])
            if hit:
                why.append(f"{label}: {hit}")
                continue
        if k == 1 or (k == 0 and mo is not None and mn is not None and mo[0] == mn[0]):
            continue
        why.append(f"{label}: its `mod` line is not replaced in place, in the same hunk, with only the name changed")
    return why


def classify(
    diff_text: str, new_source, old_source, commit="", subject="", new_files=None, modes=None, old_files=None
) -> Verdict:
    """`new_source(path)` / `old_source(path)` return file text after / before the commit;
    `new_files` lists every file after it (a directory rename is assumed only when it is given)."""
    files = parse_diff(diff_text)
    tree = _Tree(new_source, old_source)
    files_of = {"new": new_files, "old": old_files} if new_files is not None and old_files is not None else None
    view = tree.view
    renames = []
    rename_map = {}
    added_files, deleted_files = set(), set()
    for f in files:
        if f.status == "R" and f.old and f.new:
            renames.append(f"{f.old} -> {f.new}")
            rename_map[f.old] = f.new
        if f.status == "A" and f.new:
            added_files.add(f.new)
        if f.status == "D" and f.old:
            deleted_files.add(f.old)
    renamed_to = set(rename_map.values())
    reverse_rename = {n: o for o, n in rename_map.items()}
    # directory renames implied by file renames (a/b/x.rs -> a/c/x.rs gives a/b/ -> a/c/)
    # (only when no file is left in the old directory: otherwise a rewrite to the new
    # directory could name an unmoved file)
    dir_map = {}
    for o, n in rename_map.items():
        po, pn = o.rsplit("/", 1), n.rsplit("/", 1)
        if len(po) == 2 and len(pn) == 2 and po[1] == pn[1] and po[0] != pn[0]:
            d = po[0] + "/"
            if new_files is not None and not any(x.startswith(d) for x in new_files):
                dir_map[d] = pn[0] + "/"
    subs = [
        (re.compile(r"(?<![\w./-])" + re.escape(o) + ("" if o.endswith("/") else r"(?![\w.-])")), n)
        for o, n in sorted(list(rename_map.items()) + list(dir_map.items()), key=lambda kv: -len(kv[0]))
    ]
    stems = []  # module-path spellings of renamed plurxd source files: vod -> vodserve, a::b -> a::c
    for o, n in rename_map.items():
        mo, mn = _CRATE_SRC.match(o), _CRATE_SRC.match(n)
        if mo and mn and o.endswith(".rs") and n.endswith(".rs"):
            so, sn = _mount_key(o[mo.end() :]), _mount_key(n[mn.end() :])
            if so not in ("lib", "main") and sn not in ("lib", "main"):
                stems.append((so.replace("/", "::"), sn.replace("/", "::")))

    def rewrite(s: str) -> str:
        for pat, n in subs:
            s = pat.sub(lambda _m, n=n: n, s)
        return s

    # --- lines; a line inside a multi-line string literal is compared as it is
    removed_runs = []
    added_runs = []
    for f in files:
        if f.status == "B":
            continue
        for side, runs, out in (("old", f.removed, removed_runs), ("new", f.added, added_runs)):
            for run in runs:
                kept = []
                for x in run:
                    if x.rust:
                        v = view(side, x.path)
                        x.lit = bool(v and x.lineno in v.lit_lines)
                        if not x.lit and not x.text.strip():
                            continue
                    kept.append(x)
                out.append(kept)

    def mech(line):
        return _mech(line.key)

    def mkey(line):
        if line.rust and not line.lit:
            return ("rs", mech(line))
        return ("", line.key)

    # index removed lines; Rust code lines match on their mechanical form, so a
    # moved run carries on across a visibility change or a re-spelled path
    index = collections.defaultdict(list)
    rkeys = [[mkey(x) for x in run] for run in removed_runs]
    for ri, run in enumerate(removed_runs):
        for pi in range(len(run)):
            index[rkeys[ri][pi]].append((ri, pi))
    used = set()
    pieces = []  # (removed lines, added lines)
    unmatched_added = []
    for run in added_runs:
        akeys = [mkey(x) for x in run]
        i = 0
        while i < len(run):
            best = None
            for ri, pi in index.get(akeys[i], ()):
                if (ri, pi) in used:
                    continue
                k = 0
                rr = removed_runs[ri]
                while (
                    i + k < len(run)
                    and pi + k < len(rr)
                    and (ri, pi + k) not in used
                    and rkeys[ri][pi + k] == akeys[i + k]
                ):
                    k += 1
                if best is None or k > best[2]:
                    best = (ri, pi, k)
            if best is None:
                unmatched_added.append(run[i])
                i += 1
                continue
            ri, pi, k = best
            for j in range(k):
                used.add((ri, pi + j))
            pieces.append((removed_runs[ri][pi : pi + k], run[i : i + k]))
            i += k
    unmatched_removed = [line for ri, run in enumerate(removed_runs) for pi, line in enumerate(run) if (ri, pi) not in used]

    # --- mod declarations: each resolves to a file on its side; pair them by file and key
    for f in files:
        for side, path in (("old", f.old), ("new", f.new)):
            v = view(side, path) if path else None
            if v:
                for d in v.decls:
                    d.resolved = tree.resolve(side, v, d)
    for f in files:
        vo = view("old", f.old) if f.old else None
        vn = view("new", f.new) if f.new else None
        old_by = {d.key: d for d in (vo.decls if vo else [])}
        new_by = {d.key: d for d in (vn.decls if vn else [])}
        for key in set(old_by) | set(new_by):
            do, dn = old_by.get(key), new_by.get(key)
            ro = do.resolved if do else None
            rn = dn.resolved if dn else None
            if do and dn:
                if ro == "inline" and rn == "inline":
                    ok = do.explicit == dn.explicit  # #[path] on an inline mod moves its children
                elif ro == "inline":
                    ok = rn in added_files
                elif rn == "inline":
                    ok = ro in deleted_files
                else:
                    ok = ro is not None and rn is not None and (ro == rn or rename_map.get(ro) == rn)
            elif dn:
                ok = rn not in (None, "inline") and (rn in added_files or rn in renamed_to)
            else:
                ok = ro not in (None, "inline") and (ro in deleted_files or ro in rename_map)
            for d in (do, dn):
                if d:
                    d.ok = ok

    # --- moved runs: whole items, landing in the same kind of place
    moved_items_old, moved_items_new = set(), set()  # absolute paths of moved items
    moved_mods_old, moved_mods_new = set(), set()  # absolute paths of moved modules (renamed, added, deleted files)
    for f in files:
        if not ((f.old or "").endswith(".rs") or (f.new or "").endswith(".rs")):
            continue
        if f.old and f.status in ("D", "R"):
            mp = tree.module_path("old", f.old)
            if mp:
                moved_mods_old.add(mp)
        if f.new and f.status in ("A", "R"):
            mp = tree.module_path("new", f.new)
            if mp:
                moved_mods_new.add(mp)

    def place(side, line, sp):
        """Where an item sits: (every attribute on the modules around it, its file's included,
        and the innermost impl/trait: its file, as an old path, and its exact header)."""
        v = view(side, line.path)
        fc = tree.file_cfg(side, line.path)
        if fc is None or v is None:
            return ("?", line.path)
        attrs = fc + v.cfg_around(sp.start, sp.end)
        holders = [c for c in v.containers_at(sp.start, sp.end) if c.kind in ("impl", "trait")]
        holder = None
        if holders:
            h = holders[-1]
            o = v.masked.find("{", h.start)
            fpath = line.path if side == "old" else reverse_rename.get(line.path, line.path)
            holder = (fpath, h.attrs, h.inner, _ws(v.syn.text[h.start : o]))
        return (attrs, holder)

    def item_path(side, line, sp):
        mp = tree.module_path(side, line.path)
        if mp is None or not sp.name or sp.kind in ("impl", "use", "other", "attr!"):
            return None
        if any(e[0] in ("impl", "trait") for e in sp.chain):
            return None
        return mp + tuple(e[1] for e in sp.chain if e[0] == "mod") + (sp.name,)

    whole = []  # per piece: (old tiles, new tiles) or None
    landed = []  # (piece index, new file as an old path, place, kind, name)
    left = collections.defaultdict(set)  # (old path, place, kind, name) -> moved runs that take it away
    for pi_, (rem, add) in enumerate(pieces):
        if not (rem[0].rust and add[0].rust):
            whole.append(None)
            continue
        vo, vn = view("old", rem[0].path), view("new", add[0].path)
        to = vo.tiles([x.lineno for x in rem]) if vo else None
        tn = vn.tiles([x.lineno for x in add]) if vn else None
        if to is None or tn is None or len(to) != len(tn):
            whole.append(None)
            continue
        po = [place("old", rem[0], sp) for sp in to]
        pn = [place("new", add[0], sp) for sp in tn]
        if po != pn or any(p[0] == "?" for p in po):
            whole.append(("moved-elsewhere", to, tn))
            continue
        whole.append((to, tn))
        dest_old_path = reverse_rename.get(add[0].path, add[0].path)
        for spo, spn, p in zip(to, tn, po):
            left[(rem[0].path, p, spo.kind, spo.name)].add(pi_)
            landed.append((pi_, dest_old_path, p, spn.kind, spn.name))
            for sp in vo.nested(spo):
                ip = item_path("old", rem[0], sp)
                if ip:
                    moved_items_old.add(ip)
            for sp in vn.nested(spn):
                ip = item_path("new", add[0], sp)
                if ip:
                    moved_items_new.add(ip)
    swapped = {pi_ for pi_, path, p, kind, name in landed if name and left.get((path, p, kind, name), set()) - {pi_}}
    for pi_, (rem, add) in enumerate(pieces):
        if pi_ in swapped and whole[pi_] and whole[pi_][0] != "moved-elsewhere":
            whole[pi_] = ("swap",) + tuple(whole[pi_])

    # --- use imports, per file, as absolute paths
    crate_idents = {}  # plurxd_base -> crates/plurxd-base/, for every crate the commit touches
    for f in files:
        for p_ in (f.old, f.new):
            c = tree.crate_of(p_) if p_ else None
            if c:
                crate_idents[posixpath.basename(c.rstrip("/")).replace("-", "_")] = c

    def absolute(side, path, segs, alias, inline_mods):
        mp = tree.module_path(side, path)
        if mp is None:
            return None
        here = mp + tuple(inline_mods)
        segs = list(segs)
        if not segs:
            return None
        if segs[0] in ("crate", "$crate"):
            target = (mp[0],) + tuple(segs[1:])
        elif segs[0] in crate_idents and len(segs) > 1:  # another crate of the commit, by its name
            target = (crate_idents[segs[0]],) + tuple(segs[1:])
        elif segs[0] in ("self", "super"):
            cur = list(here)
            while segs and segs[0] in ("self", "super"):
                if segs.pop(0) == "super":
                    if len(cur) <= 1:
                        return None
                    cur.pop()
            target = tuple(cur) + tuple(segs)
        else:  # a 2018 path: a name in this module, else an extern crate; read it as local
            target = here + tuple(segs)
        return (target, alias)

    leaf_diffs = []  # (file diff, side, path, Counter of (abs, text))
    for f in files:
        if f.status == "B" or not ((f.old or "").endswith(".rs") or (f.new or "").endswith(".rs")):
            continue
        per = {}
        for side, path in (("old", f.old), ("new", f.new)):
            c = collections.Counter()
            v = view(side, path) if path else None
            for _a, _b, leaves, mods, vis in (v.uses if v else []):
                for segs, alias in leaves:
                    c[(absolute(side, path, segs, alias, mods), "::".join(segs), alias, tuple(mods), vis)] += 1
            per[side] = c
        leaf_diffs.append((f, per["new"] - per["old"], per["old"] - per["new"]))
    all_added = collections.Counter()
    all_removed = collections.Counter()
    for _f, add, rem in leaf_diffs:
        all_added += add
        all_removed += rem
    added_abs = collections.Counter()
    removed_abs = collections.Counter()
    for (ab, _t, al, _sc, _vis), k in all_added.items():
        added_abs[(ab, al)] += k
    for (ab, _t, al, _sc, _vis), k in all_removed.items():
        removed_abs[(ab, al)] += k

    def under(target, mods):
        return any(target[: len(m)] == m for m in mods)

    def leaf_level(leaf, added: bool):
        """'exact' | 'moved' | 'respelled' | None."""
        ab, text, alias, _scope, _vis = leaf
        if ab is None or ab[0] is None:
            return None
        target = ab[0]
        other_full = all_removed if added else all_added
        if other_full.get(leaf, 0) > 0:
            return "exact"
        items = moved_items_new if added else moved_items_old
        mods = moved_mods_new if added else moved_mods_old
        if target in items or under(target, mods):
            return "moved"
        other_abs = removed_abs if added else added_abs
        if other_abs.get((ab, alias), 0) > 0:
            return "respelled"
        return None

    use_status = {}  # (side, path) -> (True | "mechanical" | reason)
    for f, add, rem in leaf_diffs:
        bad, resp = [], False
        for leaves, added in ((add, True), (rem, False)):
            for leaf in leaves:
                lv = leaf_level(leaf, added)
                if lv is None:
                    bad.append(leaf[1] + ("" if leaf[2] in (None, leaf[1].rsplit("::", 1)[-1]) else f" as {leaf[2]}"))
                elif lv == "respelled":
                    resp = True
        st = ("imports not tied to a moved item: " + ", ".join(sorted(bad)[:4])) if bad else ("mechanical" if resp else True)
        for side, path in (("old", f.old), ("new", f.new)):
            if path:
                use_status[(side, path)] = st

    def wiring_status(line: Line, side: str):
        """None: not wiring; True: proven; "mechanical"; else the reason it is not proven."""
        if not line.rust or line.lit:
            return None
        v = view(side, line.path)
        if v is None:
            return None
        cover = v.wiring_of(line.lineno)
        if cover is None:
            return None
        result = True
        for what, idx, kind in cover:
            if what == "mod":
                d = v.decls[idx]
                if kind == "attr":
                    return f"attribute on `mod {d.name}`"
                if not d.ok:
                    return f"`mod {d.name}` does not follow its file (resolves to {d.resolved or 'nothing'})"
            else:
                st = use_status.get((side, line.path), True)
                if st == "mechanical":
                    result = "mechanical"
                elif st is not True:
                    return st
        return result

    wiring, unproven, mechanical = [], [], []
    rest_added, rest_removed = [], []
    for side, sign, lines, rest in (("new", "+", unmatched_added, rest_added), ("old", "-", unmatched_removed, rest_removed)):
        for line in lines:
            st = wiring_status(line, side)
            if st is None:
                rest.append(line)
            elif st is True:
                wiring.append(f"{sign} {line.path}:{line.lineno}: {line.key}")
            elif st == "mechanical":
                mechanical.append(f"{sign} {line.path}:{line.lineno}: {line.key}  (import re-spelled to the same target)")
            else:
                unproven.append(f"{sign} {line.path}:{line.lineno}: {line.key}  ({st})")

    # moved runs
    moved = 0
    partial = []
    for (rem, add), w in zip(pieces, whole):
        if (
            w is None
            and all(r.key == a.key for r, a in zip(rem, add))
            and all(wiring_status(x, "old") is True for x in rem)
            and all(wiring_status(x, "new") is True for x in add)
        ):
            wiring += [f"~ {a.path}:{a.lineno}: {a.key}" for a in add]
            continue
        head = add[0]
        delim = next((x for x in list(rem) + list(add) if x.rust and not x.lit and ("/*" in x.text or "*/" in x.text)), None)
        if delim is not None:
            partial.append(f"{delim.path}:{delim.lineno} (moves a block-comment delimiter): {delim.key[:80]}")
            continue
        if w is None:
            where = "outside Rust" if not head.rust else f"not whole items; from {rem[0].path}:{rem[0].lineno}"
            partial.append(f"{head.path}:{head.lineno}+{len(add)} ({where}): {head.key[:80]}")
        elif w[0] == "moved-elsewhere":
            partial.append(
                f"{head.path}:{head.lineno}+{len(add)} (lands under another impl/trait or module cfg; "
                f"from {rem[0].path}:{rem[0].lineno}): {head.key[:80]}"
            )
        elif w[0] == "swap":
            partial.append(
                f"{head.path}:{head.lineno}+{len(add)} (replaces an item of the same name that moves away: a swap; "
                f"from {rem[0].path}:{rem[0].lineno}): {head.key[:80]}"
            )
        else:
            to, tn = w
            vo, vn = view("old", rem[0].path), view("new", add[0].path)
            for v, tiles in ((vo, to), (vn, tn)):
                for sp in tiles:
                    for d in v.decls:
                        if not d.inline and sp.start <= d.spans[-1][0] < sp.end and not d.ok:
                            unproven.append(f"~ {add[0].path}:{add[0].lineno}: moved `mod {d.name}` does not follow its file")
        for r_line, a_line in zip(rem, add):
            if r_line.key != a_line.key:
                mechanical.append(f"{a_line.path}:{a_line.lineno}: {r_line.key}  =>  {a_line.key}")
            else:
                moved += 1

    # module files the commit adds or renames must be mounted by a declaration
    mounted = set()
    for f in files:
        if f.new and f.new.endswith(".rs"):
            v = view("new", f.new)
            if v:
                mounted |= {d.resolved for d in v.decls if d.resolved}
    for f in files:
        if f.status not in ("A", "R") or not (f.new or "").endswith(".rs") or _is_root(f.new):
            continue
        if f.status == "R" and _mount_key(f.old) == _mount_key(f.new):
            continue
        if f.new not in mounted:
            unproven.append(f"{f.new}: no `mod` declaration in this commit mounts it")

    def pair(norm_r, norm_a, rem, add):
        pool = collections.defaultdict(list)
        for line in rem:
            pool[norm_r(line)].append(line)
        paired, left_a = [], []
        for line in add:
            bucket = pool.get(norm_a(line))
            if bucket:
                paired.append((bucket.pop(0), line))
            else:
                left_a.append(line)
        left_r = [line for b in pool.values() for line in b]
        return paired, left_r, left_a

    def path_norm(line):
        s = rewrite(line.key)
        if not stems or not line.rust or line.lit:
            return s
        v = view("old", line.path)
        if v is None:
            return s
        m = v.masked_line(line.lineno)
        raw = line.text
        if len(m) != len(raw):
            return s
        out, pos = [], 0
        for o, n in stems:
            pat = re.compile(r"(?<![\w:])" + re.escape(o) + r"(?![\w])")
            for mt in pat.finditer(m):
                a, b = mt.span()
                if raw[a:b] != m[a:b]:
                    continue
                path_pos = (
                    re.match(r"\s*::", m[b:]) or re.search(r"::\s*$", m[:a]) or re.search(r"\bmod\s+$", m[:a])
                )
                if path_pos and a >= pos:
                    out.append(raw[pos:a] + n)
                    pos = b
        out.append(raw[pos:])
        return rewrite("".join(out).strip())

    pr, rest_removed, rest_added = pair(path_norm, lambda x: x.key, rest_removed, rest_added)
    path_rewrites = [f"{a.path}:{a.lineno}: {r.key}  =>  {a.key}" for r, a in pr]

    rs_r = [x for x in rest_removed if x.rust and not x.lit]
    rs_a = [x for x in rest_added if x.rust and not x.lit]
    mp, left_r, left_a = pair(mech, mech, rs_r, rs_a)
    mechanical += [f"{a.path}:{a.lineno}: {r.key}  =>  {a.key}" for r, a in mp]
    left_r += [x for x in rest_removed if not (x.rust and not x.lit)]
    left_a += [x for x in rest_added if not (x.rust and not x.lit)]
    edits = [f"- {x.path}:{x.lineno}: {x.key}" for x in left_r] + [f"+ {x.path}:{x.lineno}: {x.key}" for x in left_a]
    for f in files:
        if f.status == "B" and not (f.old and f.new and f.old in rename_map):
            edits.append(f"binary {f.old or f.new}")
        if f.mode:
            edits.append(f"mode {f.new or f.old}: {f.mode}")
        if any((x or "").startswith('"') for x in (f.old, f.new)):
            edits.append(f"quoted path {f.new or f.old}: not checked")
        if f.status in ("A", "D") and not f.removed and not f.added:
            edits.append(f"{'added' if f.status == 'A' else 'deleted'} empty file {f.new or f.old}")

    # MOVE-ONLY is narrow by design: same-crate whole-file renames with identical content
    # and mode, plus the mod/use/registry lines that follow them. Anything else that the
    # checks above accept is MOVE-ITEMS: the item-level checks approximate Rust name
    # resolution line by line, so they are advisory detail for a review, not a proof.
    items = []
    if pieces:
        items.append(f"{len(pieces)} moved run(s) of lines (item-level moves)")
    if mechanical:
        items.append("mechanical re-spellings")
    for f in files:
        if f.status in ("A", "D") and (f.new or f.old or "").endswith(".rs"):
            items.append(f"{'added' if f.status == 'A' else 'deleted'} file {f.new or f.old}")
        elif f.status == "R":
            if f.removed or f.added:
                items.append(f"{f.old} -> {f.new}: renamed with changes")
            if (f.new or "").endswith(".rs") and tree.crate_of(f.old) != tree.crate_of(f.new):
                items.append(f"{f.old} -> {f.new}: moves to another crate (crate::, edition and dependencies change meaning)")
            if (f.new or "").endswith(".rs"):
                t = tree.text("new", f.new) or ""
                masked = FileSyntax(t).masked
                mo, mn = tree.module_path("old", f.old), tree.module_path("new", f.new)
                moved_place = mo is None or mo != mn or posixpath.dirname(f.old) != posixpath.dirname(f.new)
                pat = _POSITIONAL if moved_place else _NAMED  # same directory and module: only the file name changes
                found = sorted({re.sub(r"\s+", "", mt.group(0)) for mt in pat.finditer(masked)})
                if moved_place and "CARGO_MANIFEST_DIR" in t and "CARGO_MANIFEST_DIR" not in found:
                    found.append("CARGO_MANIFEST_DIR")
                if found:
                    items.append(f"{f.new}: position-dependent constructs: {', '.join(found[:6])}")
    for o, n in rename_map.items():
        if not o.endswith(".rs"):
            continue
        olds = [(d, v) for ff in files for v in [view("old", ff.old) if ff.old else None] if v for d in v.decls if d.resolved == o]
        news = [(d, v) for ff in files for v in [view("new", ff.new) if ff.new else None] if v for d in v.decls if d.resolved == n]
        if _is_root(o) and _is_root(n):
            continue
        if len(olds) > 1 or len(news) > 1 or (bool(olds) != bool(news)):
            items.append(f"{o} -> {n}: not exactly one `mod` line removed and one added in this commit")
        elif olds and (olds[0][0].attrs, olds[0][0].vis) != (news[0][0].attrs, news[0][0].vis):
            items.append(f"{o} -> {n}: the `mod` line changes its attributes or visibility")
    if dir_map:
        items.append("directory-wide path rewrites")

    if edits:
        verdict = "EDIT"
    elif partial:
        verdict = "MOVE+PARTIAL"
    elif unproven:
        verdict = "MOVE+WIRING"
    elif mechanical:
        verdict = "MOVE+MECHANICAL"
    elif items:
        verdict = "MOVE-ITEMS"
    else:
        verdict = "MOVE-ONLY"
    if verdict == "MOVE-ONLY":
        why = _move_only_allowlist(files, tree, rename_map, modes, files_of)
        if tree.unreadable:
            why.append(
                "unreadable files (a partial clone?): "
                + ", ".join(f"{p} ({sd})" for sd, p in sorted(tree.unreadable)[:4])
            )
        if why:
            verdict = "MOVE-ITEMS"
            items += why
    counts = {
        "moved": moved,
        "wiring": len(wiring),
        "path_rewrite": len(path_rewrites),
        "mechanical": len(mechanical),
        "partial": len(partial),
        "unproven_wiring": len(unproven),
        "edit": len(edits),
        "renames": len(renames),
    }
    return Verdict(commit, subject, verdict, counts, renames, wiring, path_rewrites, mechanical, partial, unproven, edits, items)


def check_commit(commit: str, cwd=None) -> Verdict:
    parents = git("rev-list", "--parents", "-n", "1", commit, cwd=cwd).split()
    sha = parents[0]
    subject = git("log", "-1", "--format=%s", sha, cwd=cwd).strip()
    if len(parents) < 2:
        raise SystemExit(f"{sha}: a root commit has nothing to compare with")
    parent = parents[1]
    top = git("rev-parse", "--show-toplevel", cwd=cwd).strip()
    diff = git(
        "-c", "core.quotePath=false", "diff", "-M", "-U0", "--histogram", "--no-color", "--no-ext-diff",
        "--no-relative", "--no-textconv", "--src-prefix=a/", "--dst-prefix=b/", "--inter-hunk-context=0",
        "--ignore-submodules=none", "--submodule=short", parent, sha, cwd=top,
    )
    batch = _Batch(top)
    try:
        new_tree, old_tree = _GitTree(sha, top, batch), _GitTree(parent, top, batch)
        v = classify(
            diff, new_tree.read, old_tree.read, sha, subject,
            new_files=list(new_tree.entries), modes={"old": old_tree.mode, "new": new_tree.mode},
            old_files=list(old_tree.entries),
        )
    finally:
        rc = batch.close()
    if rc != 0 and v.verdict == "MOVE-ONLY":  # git cat-file failed: nothing it returned is a proof
        v.verdict = "MOVE-ITEMS"
        v.items.append(f"git cat-file --batch exited {rc}")
    if len(parents) > 2:
        v.verdict = "EDIT"
        v.edits.append("merge commit: compare its result with scripts/land's merge check, not here")
    return v


def run(args) -> int:
    target = args.target
    try:
        if ".." in target:
            commits = git("rev-list", "--reverse", "--no-merges", target).split()
            merges = git("rev-list", "--merges", target).split()
        else:
            commits, merges = [git("rev-parse", "--verify", target + "^{commit}").strip()], []
    except subprocess.CalledProcessError:
        sys.stderr.write(f"move-proof: unknown revision or range: {target}\n")
        return 2
    if not commits and not merges:
        sys.stderr.write(f"move-proof: {target} has no commits\n")
        return 2
    worst = 0
    out = []
    for c in commits:
        v = check_commit(c)
        out.append(v.report())
        if v.verdict != "MOVE-ONLY":
            worst = 1
    for m in merges:
        out.append(f"{m[:12]} MERGE  (not checked: no move proof; check it with scripts/land's merge check)")
        worst = 1
    sys.stdout.write("\n".join(out) + "\n")
    return worst
