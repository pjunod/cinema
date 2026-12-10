"""Prove that a commit only moves code, so review can skip it.

For each commit (one, or every commit of `base..head`) the checker diffs it
against its first parent (`git diff -M -U0 --histogram`) and accounts for
every changed line:

* **moved**: an added line that continues a removed run. Added runs are
  covered greedily by the longest runs of removed lines; each removed line is
  used once. Rust lines are compared with surrounding whitespace stripped
  (re-indenting is a move) and blank Rust lines are ignored; every other file
  is compared byte for byte, blank lines included. A whole-file rename is a
  move.
* **wiring** (Rust), only where the commit proves it:
  - a `mod x;` / `mod x {` line, its closing `}` and a `#[path]` attribute on
    it, when the file the declaration names is added, deleted or renamed in
    the same commit;
  - a `use` line, when every import the commit adds to or removes from that
    file is of an item or module the commit moves, or is the same import
    moving with its code (taken from a file the code left, or given to a file
    the code arrived in).
* **path rewrite**: in any file, a removed/added pair that is equal once the
  commit's renames (old file and directory paths) are applied: a registry
  entry following its file.
* **mechanical** (Rust): a removed/added pair equal once visibility
  (`pub(...)`) is dropped and `crate::` / `super::` / `self::` qualifiers are
  removed: a moved item opened to its old neighbours, or a path re-spelled from
  its new place. The compiler checks that these still resolve.

A moved run counts as a move only if, on both sides, it is a sequence of whole
items at module, impl or trait level (attributes included; comment lines do
not matter). A run that starts or ends inside a function, match, enum or
struct body, a lone attribute line and any moved line outside Rust are
**partial** runs: they are how a reorder shows, so they are listed for review.
Wiring the commit does not prove (a `cfg` added to a `mod`, a `mod` wrapped
around existing code, a `use` retargeted, a module file added or renamed that
no declaration in the commit mounts) is listed as **unproven wiring**.

Verdicts, per commit, most severe first: `EDIT` (lists every edited line),
`MOVE+PARTIAL`, `MOVE+WIRING`, `MOVE+MECHANICAL` and `MOVE-ONLY` (moved, proven
wiring and path-rewrite lines only). Only `MOVE-ONLY` skips review. Exit
status 0 when every commit is `MOVE-ONLY`, 1 otherwise (a merge commit in a
range is not checked, so it also gives 1), 2 on a usage error.
"""

from __future__ import annotations

import collections
import dataclasses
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
_ROOT_FILE = re.compile(r"(?:^|/)(?:src/(?:lib|main)\.rs|src/bin/[^/]+\.rs|src/bin/[^/]+/main\.rs|build\.rs|"
                        r"(?:tests|benches|examples)/[^/]+\.rs|(?:tests|benches|examples)/[^/]+/main\.rs)$")
_CONTAINERS = ("mod", "impl", "trait")
_QUALIFIERS = ("crate", "$crate", "super", "self")


@dataclasses.dataclass
class Line:
    path: str
    lineno: int  # in the old file for removed lines, the new file for added ones
    text: str

    @property
    def rust(self) -> bool:
        return (self.path or "").endswith(".rs")

    @property
    def key(self) -> str:
        return self.text.strip() if self.rust else self.text


@dataclasses.dataclass
class FileDiff:
    old: str | None
    new: str | None
    status: str
    removed: list  # runs: list[list[Line]]
    added: list


def git(*args, cwd=None) -> str:
    return subprocess.run(["git", *args], cwd=cwd, capture_output=True, text=True, check=True).stdout


def parse_diff(text: str):
    """Files of a `git diff` with their removed and added runs.

    Header lines are read only between `diff --git` and the first `@@`; a hunk
    body is consumed by the hunk's line counts, so a removed `-- x` or an added
    `++ x` line is content, never a header.
    """
    files = []
    cur = None
    lines = text.split("\n")
    i, n = 0, len(lines)
    while i < n:
        raw = lines[i]
        i += 1
        if raw.startswith("diff --git "):
            cur = FileDiff(None, None, "M", [], [])
            files.append(cur)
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
        while (rleft > 0 or aleft > 0) and i < n:
            body = lines[i]
            i += 1
            if body.startswith("\\"):  # "\ No newline at end of file"
                continue
            tag, rest = body[:1], body[1:]
            if tag == "-" and rleft > 0:
                run_r.append(Line(cur.old, ro, rest))
                ro += 1
                rleft -= 1
            elif tag == "+" and aleft > 0:
                run_a.append(Line(cur.new, an, rest))
                an += 1
                aleft -= 1
            else:  # context (absent with -U0) ends a run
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
    first: int = 0  # first and last line
    last: int = 0
    aligned: bool = False  # nothing else on its first and last lines
    inline: bool = False  # `mod x { … }`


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


def _level_items(masked: str):
    """Every item at file, inline-module, impl or trait level, attributes included."""
    out = []

    def scan(i, stop, level):
        while i < stop:
            i = _WS.match(masked, i).end()
            if i >= stop:
                return
            s = i
            mt = _ATTR_START.match(masked, i)
            if mt and mt.group(1) == "!":
                e = min(_match_close(masked, mt.end() - 1), stop)
                out.append(Span(s, e, "attr!", None, level))
                i = e
                continue
            while mt and mt.group(1) != "!":
                i = _WS.match(masked, _match_close(masked, mt.end() - 1)).end()
                mt = _ATTR_START.match(masked, i) if i < stop else None
            if i >= stop:
                out.append(Span(s, stop, "other", None, level))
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
            sp = Span(s, e, kind, head.group(2) if head else None, level)
            out.append(sp)
            if kind in _CONTAINERS and masked[e - 1] == "}":
                o = _body_open(masked, i, e)
                if o >= 0:
                    sp.inline = kind == "mod"
                    scan(o + 1, e - 1, kind)
            i = e

    scan(0, len(masked), "file")
    return out


class RustView:
    """One side of one Rust file: its items, `mod` declarations and `use` imports."""

    def __init__(self, path: str, text: str):
        self.path = path
        self.syn = FileSyntax(text)
        m = self.syn.masked
        self.masked = m
        self.line_starts = [0] + [x + 1 for x in self.syn._newlines]
        self.spans = _level_items(m)
        self.by_first = collections.defaultdict(list)
        for sp in self.spans:
            sp.first = self.syn.line_of(sp.start)
            sp.last = self.syn.line_of(max(sp.start, sp.end - 1))
            ls, le = self._line_bounds(sp.first)[0], self._line_bounds(sp.last)[1]
            sp.aligned = not m[ls : sp.start].strip() and not m[sp.end : le].strip()
            self.by_first[sp.first].append(sp)
        self.decls = []  # (name, inline, candidates, wiring char spans [(a, b, kind)])
        all_decls = self.syn.mod_decls()
        for name, start, end, inline, item in all_decls:
            around = [d for d in all_decls if d[3] and d[1] < start and end <= d[2]]
            around.sort(key=lambda d: d[1])
            explicit = _attr_path(item)
            cands = _mod_candidates(path, name, [d[0] for d in around], explicit)
            spans = []
            for a in item.attrs if item else []:
                is_path = re.match(r"\s*path\s*=", a.raw) is not None
                spans.append((a.start, a.end, "path" if is_path else "attr"))
            head_end = end if not inline else m.find("{", start) + 1
            spans.append((start, head_end, "head"))
            if inline:
                spans.append((end - 1, end, "close"))
            self.decls.append((name, inline, cands, spans))
        self.uses = []  # (start, end) of every `use` item, attributes included
        self.leaves = collections.Counter()
        for ut in _USE_ITEM.finditer(m):
            semi = m.find(";", ut.end())
            if semi < 0:
                continue
            a = ut.start()
            it = next((x for x in self.syn.items if x.start == a), None)
            if it and it.attrs:
                a = it.attrs[0].start
            self.uses.append((a, semi + 1))
            leaves, _ = _parse_tree(m[: semi], ut.end())
            for segs, alias in leaves:
                self.leaves[_norm_leaf(segs, alias)] += 1

    def _line_bounds(self, line: int):
        a = self.line_starts[line - 1] if line - 1 < len(self.line_starts) else len(self.masked)
        b = self.masked.find("\n", a)
        return a, (len(self.masked) if b < 0 else b)

    def neutral(self, line: int) -> bool:
        """A line with no code: blank or comment only."""
        a, b = self._line_bounds(line)
        return not self.masked[a:b].strip()

    def wiring_of(self, line: int):
        """[(what, id, kind)] covering every code character of the line, or None."""
        a, b = self._line_bounds(line)
        out = []
        for j in range(a, b):
            if self.masked[j].isspace():
                continue
            hit = None
            for di, (_n, _i, _c, spans) in enumerate(self.decls):
                for x, y, kind in spans:
                    if x <= j < y:
                        hit = ("mod", di, kind)
                        break
                if hit:
                    break
            if hit is None:
                for ui, (x, y) in enumerate(self.uses):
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

    def names_within(self, spans):
        out = set()
        for top in spans:
            for sp in self.spans:
                if top.start <= sp.start and sp.end <= top.end and sp.name and sp.kind not in ("impl", "use"):
                    out.add(sp.name)
        return out


def _mod_candidates(path: str, name: str, around: list, explicit):
    d = posixpath.dirname(path)
    stem = posixpath.splitext(posixpath.basename(path))[0]
    out = set()
    for base in (d, posixpath.join(d, stem)):  # mod-rs file, or not
        b = posixpath.join(base, *around) if around else base
        if explicit is not None:
            out.add(posixpath.normpath(posixpath.join(d if not around else b, explicit)))
        else:
            out.add(posixpath.normpath(posixpath.join(b, name + ".rs")))
            out.add(posixpath.normpath(posixpath.join(b, name, "mod.rs")))
    return out


def _norm_leaf(segs, alias):
    segs = [s for s in segs]
    while segs and segs[0] in _QUALIFIERS:
        segs = segs[1:]
    return (tuple(segs), alias)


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
            ("partial moved runs (not whole module/impl-level items: check for a reorder)", self.partial),
            ("unproven wiring", self.unproven_wiring),
            ("edits", self.edits),
            ("wiring", self.wiring),
            ("path rewrites", self.path_rewrites),
        ):
            if rows:
                L.append(f"  {title}:")
                L.extend(f"    {r}" for r in rows)
        return "\n".join(L)


def classify(diff_text: str, new_source, old_source, commit="", subject="") -> Verdict:
    """`new_source(path)` / `old_source(path)` return file text after / before the commit."""
    files = parse_diff(diff_text)
    renames = []
    rename_map = {}
    changed_paths = set()
    for f in files:
        if f.status == "R" and f.old and f.new:
            renames.append(f"{f.old} -> {f.new}")
            rename_map[f.old] = f.new
        if f.status in ("A", "D", "R"):
            changed_paths.update(p for p in (f.old, f.new) if p)
    # directory renames implied by file renames (a/b/x.rs -> a/c/x.rs gives a/b/ -> a/c/)
    dir_map = {}
    for o, n in rename_map.items():
        po, pn = o.rsplit("/", 1), n.rsplit("/", 1)
        if len(po) == 2 and len(pn) == 2 and po[1] == pn[1] and po[0] != pn[0]:
            dir_map[po[0] + "/"] = pn[0] + "/"
    subs = sorted(list(rename_map.items()) + list(dir_map.items()), key=lambda kv: -len(kv[0]))
    stems = {}
    for o, n in rename_map.items():  # a plurxd source path also appears without its src/ prefix and .rs suffix
        for prefix in ("crates/plurxd/src/",):
            if o.startswith(prefix) and n.startswith(prefix) and o.endswith(".rs") and n.endswith(".rs"):
                stems[o[len(prefix) : -3]] = n[len(prefix) : -3]

    def rewrite(s: str) -> str:
        for o, n in subs:
            s = s.replace(o, n)
        return s

    views = {}

    def view(side, path):
        key = (side, path)
        if key not in views:
            text = None
            if path and path.endswith(".rs"):
                try:
                    text = (new_source if side == "new" else old_source)(path)
                except Exception:  # noqa: BLE001 - a file we cannot read has no structure
                    text = None
            views[key] = RustView(path, text) if text is not None else None
        return views[key]

    removed_runs = []
    added_runs = []
    for f in files:
        if f.status == "B":
            continue
        for r in f.removed:
            removed_runs.append([x for x in r if not (x.rust and not x.key)])
        for a in f.added:
            added_runs.append([x for x in a if not (x.rust and not x.key)])

    def mech(line):
        s = _QUAL.sub("", line.key)
        return re.sub(r"\s+", " ", _VIS.sub("", s)).strip()

    def mkey(line):
        return ("rs", mech(line)) if line.rust else ("", line.key)

    # index removed lines; Rust lines match on their mechanical form, so a moved
    # run carries on across a visibility change or a re-spelled path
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

    # --- which moved runs are whole items; what the commit moves
    moved_names = set()
    moved_modules = {posixpath.basename(_mount_key(p)) for p in changed_paths if p.endswith(".rs")}
    moved_from, moved_to = set(), set()
    for f in files:
        if f.status in ("D", "R") and f.old:
            moved_from.add(f.old)
        if f.status in ("A", "R") and f.new:
            moved_to.add(f.new)
    whole = []  # per piece: (old tiles, new tiles) or None
    for rem, add in pieces:
        moved_from.add(rem[0].path)
        moved_to.add(add[0].path)
        if not (rem[0].rust and add[0].rust):
            whole.append(None)
            continue
        vo, vn = view("old", rem[0].path), view("new", add[0].path)
        to = vo.tiles([x.lineno for x in rem]) if vo else None
        tn = vn.tiles([x.lineno for x in add]) if vn else None
        if to is None or tn is None:
            whole.append(None)
            continue
        whole.append((to, tn))
        moved_names |= vo.names_within(to) | vn.names_within(tn)

    # --- mod declarations: proven when they name a file the commit adds, deletes or renames
    def decl_ok(v, di) -> bool:
        return bool(v.decls[di][2] & changed_paths)

    for side, path in {("old", x.path) for x in unmatched_removed} | {("new", x.path) for x in unmatched_added}:
        v = view(side, path)
        if v:
            for di, (name, inline, cands, _s) in enumerate(v.decls):
                if inline and decl_ok(v, di):
                    moved_modules.add(name)

    # --- use imports, per file: what the commit adds and removes
    leaf_diff = []  # (file, added leaves, removed leaves)
    all_added, all_removed = collections.Counter(), collections.Counter()
    for f in files:
        if f.status == "B" or not ((f.old or "").endswith(".rs") or (f.new or "").endswith(".rs")):
            continue
        vo, vn = view("old", f.old), view("new", f.new)
        lo = vo.leaves if vo else collections.Counter()
        ln = vn.leaves if vn else collections.Counter()
        add, rem = ln - lo, lo - ln
        all_added += add
        all_removed += rem
        leaf_diff.append((f, add, rem))
    from_pool, to_pool = set(), set()
    for p in moved_from:
        v = view("old", p)
        if v:
            from_pool |= set(v.leaves)
    for p in moved_to:
        v = view("new", p)
        if v:
            to_pool |= set(v.leaves)

    def leaf_ok(leaf, added: bool, path: str) -> bool:
        segs, alias = leaf
        if (segs and segs[-1] in moved_names) or alias in moved_names:
            return True
        if any(s in moved_modules for s in segs):
            return True
        if added:
            return leaf in all_removed or (path in moved_to and leaf in from_pool)
        return leaf in all_added or (path in moved_from and leaf in to_pool)

    use_bad = {}  # (side, path) -> [leaf text]
    for f, add, rem in leaf_diff:
        bad_new = [lf for lf in add if not leaf_ok(lf, True, f.new)]
        bad_old = [lf for lf in rem if not leaf_ok(lf, False, f.old)]
        use_bad[("new", f.new)] = bad_new
        use_bad[("old", f.old)] = bad_old

    def wiring_status(line: Line, side: str):
        """None: not wiring; True: proven; else the reason it is not."""
        if not line.rust:
            return None
        v = view(side, line.path)
        if v is None:
            return None
        cover = v.wiring_of(line.lineno)
        if cover is None:
            return None
        for what, idx, kind in cover:
            if what == "mod":
                if not decl_ok(v, idx):
                    return f"`mod {v.decls[idx][0]}` names no file this commit adds, deletes or renames"
                if kind == "attr":
                    return f"attribute on `mod {v.decls[idx][0]}` with no counterpart"
            else:
                bad = use_bad.get((side, line.path), [])
                if bad:
                    return "imports not tied to a moved item: " + ", ".join(
                        "::".join(s) + ("" if a in (None, s[-1] if s else None) else f" as {a}") for s, a in bad[:4]
                    )
        return True

    wiring, unproven = [], []
    rest_added, rest_removed = [], []
    for side, sign, lines, rest in (("new", "+", unmatched_added, rest_added), ("old", "-", unmatched_removed, rest_removed)):
        for line in lines:
            st = wiring_status(line, side)
            if st is None:
                rest.append(line)
            elif st is True:
                wiring.append(f"{sign} {line.path}:{line.lineno}: {line.key}")
            else:
                unproven.append(f"{sign} {line.path}:{line.lineno}: {line.key}  ({st})")

    # moved runs: whole items, or lines that are proven wiring on both sides
    moved = 0
    mechanical = []
    partial = []
    for (rem, add), w in zip(pieces, whole):
        if w is None and all(wiring_status(x, "old") is True for x in rem) and all(
            wiring_status(x, "new") is True for x in add
        ):
            wiring += [f"~ {a.path}:{a.lineno}: {a.key}" for a in add]
            continue
        if w is None:
            head = add[0]
            where = "outside Rust" if not head.rust else f"from {rem[0].path}:{rem[0].lineno}"
            partial.append(f"{head.path}:{head.lineno}+{len(add)} ({where}): {head.key[:80]}")
        else:
            # a `mod x;` that moves must still name the same files, or files the commit changes
            to, tn = w
            vo, vn = view("old", rem[0].path), view("new", add[0].path)
            co = _decl_files(vo, to)
            cn = _decl_files(vn, tn)
            if co != cn and not (cn and all(c & changed_paths for c in cn)):
                unproven.append(f"~ {add[0].path}:{add[0].lineno}: moved `mod` declaration names other files")
        for r_line, a_line in zip(rem, add):
            if r_line.key != a_line.key:
                mechanical.append(f"{a_line.path}:{a_line.lineno}: {r_line.key}  =>  {a_line.key}")
            else:
                moved += 1

    # module files the commit adds or renames must be mounted by a declaration it shows
    mounted = set()
    for f in files:
        if f.new and f.new.endswith(".rs"):
            v = view("new", f.new)
            if v:
                for _n, _i, cands, _s in v.decls:
                    mounted |= cands
    for f in files:
        if f.status not in ("A", "R") or not (f.new or "").endswith(".rs") or _ROOT_FILE.search(f.new):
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
        for o, n in stems.items():
            s = re.sub(r"(?<![\w/])" + re.escape(o) + r"(?![\w])", n, s)
        return s

    pr, rest_removed, rest_added = pair(path_norm, lambda x: x.key, rest_removed, rest_added)
    path_rewrites = [f"{a.path}:{a.lineno}: {r.key}  =>  {a.key}" for r, a in pr]

    rs_r = [x for x in rest_removed if x.rust]
    rs_a = [x for x in rest_added if x.rust]
    mp, left_r, left_a = pair(mech, mech, rs_r, rs_a)
    mechanical += [f"{a.path}:{a.lineno}: {r.key}  =>  {a.key}" for r, a in mp]
    left_r += [x for x in rest_removed if not x.rust]
    left_a += [x for x in rest_added if not x.rust]
    edits = [f"- {x.path}:{x.lineno}: {x.key}" for x in left_r] + [f"+ {x.path}:{x.lineno}: {x.key}" for x in left_a]
    for f in files:
        if f.status == "B" and not (f.old and f.new and f.old in rename_map):
            edits.append(f"binary {f.old or f.new}")

    if edits:
        verdict = "EDIT"
    elif partial:
        verdict = "MOVE+PARTIAL"
    elif unproven:
        verdict = "MOVE+WIRING"
    elif mechanical:
        verdict = "MOVE+MECHANICAL"
    else:
        verdict = "MOVE-ONLY"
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
    return Verdict(commit, subject, verdict, counts, renames, wiring, path_rewrites, mechanical, partial, unproven, edits)


def _decl_files(v, spans):
    """Candidate files of the non-inline `mod x;` declarations among `spans`."""
    out = []
    for sp in spans:
        for name, inline, cands, dspans in v.decls:
            if not inline and sp.start <= dspans[-1][0] < sp.end:
                out.append(frozenset(cands))
    return sorted(out, key=sorted)


def check_commit(commit: str, cwd=None) -> Verdict:
    parents = git("rev-list", "--parents", "-n", "1", commit, cwd=cwd).split()
    sha = parents[0]
    subject = git("log", "-1", "--format=%s", sha, cwd=cwd).strip()
    if len(parents) < 2:
        raise SystemExit(f"{sha}: a root commit has nothing to compare with")
    parent = parents[1]
    diff = git("diff", "-M", "-U0", "--histogram", "--no-color", "--no-ext-diff", parent, sha, cwd=cwd)

    def show(rev):
        def read(path):
            try:
                return git("show", f"{rev}:{path}", cwd=cwd)
            except subprocess.CalledProcessError:
                return None

        return read

    v = classify(diff, show(sha), show(parent), sha, subject)
    if len(parents) > 2:
        v.verdict = "EDIT"
        v.edits.append("merge commit: compare its result with scripts/land's merge check, not here")
    return v


def run(args) -> int:
    target = args.target
    if ".." in target:
        commits = git("rev-list", "--reverse", "--no-merges", target).split()
        merges = git("rev-list", "--merges", target).split()
    else:
        commits, merges = [git("rev-parse", target).strip()], []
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
