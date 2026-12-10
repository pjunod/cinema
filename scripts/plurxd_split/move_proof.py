"""Prove that a commit only moves code, so review can skip it.

For each commit (one, or every commit of `base..head`) the checker diffs it
against its first parent (`git diff -M -U0 --histogram`) and accounts for
every changed line:

* **moved**: an added line that is the continuation of a removed run. Added
  runs are covered greedily by the longest runs of removed lines (compared with
  surrounding whitespace stripped, so re-indenting is a move; blank lines are
  ignored). Each removed line is used once. A whole-file rename is a move.
* **wiring** (Rust): a line that is part of a `mod` declaration, a `#[path]`
  or `cfg` attribute on one, or a `use` / `pub use` item: the lines that hang
  moved code back onto the module tree and keep old paths compiling (shims).
* **path rewrite**: in any file, a removed/added pair that is equal once the
  commit's renames (old file and directory paths) are applied: a registry
  entry following its file.
* **mechanical** (Rust): a removed/added pair equal once visibility
  (`pub(...)`) is dropped and `crate::` / `super::` / `self::` qualifiers are
  removed: a moved item opened to its old neighbours, or a path re-spelled from
  its new place. The compiler checks that these still resolve.

Anything else is an **edit**. A moved run that starts or ends inside a block
(its brackets do not balance) is also reported, because reordering lines in a
function shows up as moved runs cut at a brace; git's diff can also slide a
lone `}` across a hunk boundary, so those are listed for a look, not treated
as edits.

Verdicts, per commit: `MOVE-ONLY` (moved and wiring/path-rewrite lines only),
`MOVE+MECHANICAL` (also mechanical pairs, all listed), `MOVE+SPLIT-RUNS`
(also unbalanced moved runs, listed) and `EDIT` (lists every edited line).
Exit status 0 when no commit is `EDIT`, 1 otherwise, 2 on a usage error.
"""

from __future__ import annotations

import collections
import dataclasses
import re
import subprocess
import sys

from .rust import FileSyntax, mask

_HUNK = re.compile(r"^@@ -(\d+)(?:,(\d+))? \+(\d+)(?:,(\d+))? @@")
_VIS = re.compile(r"\bpub\s*(?:\(\s*(?:crate|super|self|in\s+[\w:]+)\s*\))?\s*")
_QUAL = re.compile(r"(?:\$?crate|super|self)(?:\s*::\s*(?:super|\w+))*\s*::\s*")


@dataclasses.dataclass
class Line:
    path: str
    lineno: int  # in the old file for removed lines, the new file for added ones
    text: str

    @property
    def key(self) -> str:
        return self.text.strip()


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
    files = []
    cur = None
    run_r: list = []
    run_a: list = []
    ro = an = 0

    def flush():
        nonlocal run_r, run_a
        if cur is not None:
            if run_r:
                cur.removed.append(run_r)
            if run_a:
                cur.added.append(run_a)
        run_r, run_a = [], []

    for raw in text.splitlines():
        if raw.startswith("diff --git "):
            flush()
            cur = FileDiff(None, None, "M", [], [])
            files.append(cur)
            continue
        if cur is None:
            continue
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
        elif raw.startswith("@@"):
            flush()
            m = _HUNK.match(raw)
            ro, an = int(m.group(1)), int(m.group(3))
        elif raw.startswith("-"):
            run_r.append(Line(cur.old, ro, raw[1:]))
            ro += 1
        elif raw.startswith("+"):
            run_a.append(Line(cur.new, an, raw[1:]))
            an += 1
    flush()
    return files


def _balanced(lines) -> bool:
    text = mask("\n".join(line.text for line in lines))
    for o, c in ("{}", "()", "[]"):
        if text.count(o) != text.count(c):
            return False
    return True


def _wiring_lines(source: str) -> set:
    """Line numbers of `mod` declarations (with their attributes) and `use` items."""
    syn = FileSyntax(source)
    out = set()
    m = syn.masked
    for name, start, end, inline, item in syn.mod_decls():
        a = item.attrs[0].start if item and item.attrs else start
        last = end if not inline else m.find("{", start) + 1
        out.update(range(syn.line_of(a), syn.line_of(max(a, last - 1)) + 1))
        if inline:
            out.add(syn.line_of(end - 1))  # the closing brace of `mod x { … }`
    for ut in re.finditer(r"(?<![\w$])(?:pub\s*(?:\([^)]*\))?\s*)?use\s+", m):
        semi = m.find(";", ut.end())
        if semi < 0:
            continue
        a = ut.start()
        it = next((i for i in syn.items if i.start == a), None)
        if it and it.attrs:
            a = it.attrs[0].start
        out.update(range(syn.line_of(a), syn.line_of(semi) + 1))
    return out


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
    split_runs: list
    edits: list

    def report(self) -> str:
        L = [f"{self.commit[:12]} {self.verdict}  {self.subject}"]
        c = self.counts
        L.append(
            "  lines: moved {moved}, wiring {wiring}, path-rewrite {path_rewrite}, mechanical {mechanical}, "
            "edit {edit}; whole-file renames {renames}".format(**c)
        )
        for title, rows in (
            ("whole-file renames", self.renames),
            ("mechanical (equal without visibility / crate|super|self qualifiers)", self.mechanical),
            ("moved runs that do not balance (check for a reorder)", self.split_runs),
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
    for f in files:
        if f.status == "R" and f.old and f.new:
            renames.append(f"{f.old} -> {f.new}")
            rename_map[f.old] = f.new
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

    removed_runs = []
    added_runs = []
    for f in files:
        if f.status == "B":
            continue
        for r in f.removed:
            removed_runs.append([x for x in r if x.key])
        for a in f.added:
            added_runs.append([x for x in a if x.key])

    def mech(line):
        s = _QUAL.sub("", line.key)
        return re.sub(r"\s+", " ", _VIS.sub("", s)).strip()

    def mkey(line):
        return mech(line) if (line.path or "").endswith(".rs") else line.key

    # index removed lines; Rust lines match on their mechanical form, so a moved
    # run carries on across a visibility change or a re-spelled path
    index = collections.defaultdict(list)
    rkeys = [[mkey(x) for x in run] for run in removed_runs]
    for ri, run in enumerate(removed_runs):
        for pi, line in enumerate(run):
            index[rkeys[ri][pi]].append((ri, pi))
    used = set()
    moved = 0
    pieces = []
    unmatched_added = []
    mechanical = []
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
                r_line, a_line = removed_runs[ri][pi + j], run[i + j]
                if r_line.key != a_line.key:
                    mechanical.append(f"{a_line.path}:{a_line.lineno}: {r_line.key}  =>  {a_line.key}")
            pieces.append(run[i : i + k])
            moved += k - sum(1 for j in range(k) if removed_runs[ri][pi + j].key != run[i + j].key)
            i += k
    unmatched_removed = [line for ri, run in enumerate(removed_runs) for pi, line in enumerate(run) if (ri, pi) not in used]

    # wiring: Rust lines that are mod/use items in their file
    wiring_cache = {}

    def is_wiring(line: Line, side) -> bool:
        if not line.path or not line.path.endswith(".rs"):
            return False
        key = (side, line.path)
        if key not in wiring_cache:
            try:
                src = (new_source if side == "new" else old_source)(line.path)
                wiring_cache[key] = _wiring_lines(src) if src is not None else set()
            except Exception:  # noqa: BLE001 - a file we cannot read has no wiring
                wiring_cache[key] = set()
        return line.lineno in wiring_cache[key]

    wiring = []
    rest_added, rest_removed = [], []
    for line in unmatched_added:
        (wiring.append(f"+ {line.path}:{line.lineno}: {line.key}") if is_wiring(line, "new") else rest_added.append(line))
    for line in unmatched_removed:
        (wiring.append(f"- {line.path}:{line.lineno}: {line.key}") if is_wiring(line, "old") else rest_removed.append(line))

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

    rs_r = [x for x in rest_removed if (x.path or "").endswith(".rs")]
    rs_a = [x for x in rest_added if (x.path or "").endswith(".rs")]
    mp, left_r, left_a = pair(mech, mech, rs_r, rs_a)
    mechanical += [f"{a.path}:{a.lineno}: {r.key}  =>  {a.key}" for r, a in mp]
    left_r += [x for x in rest_removed if not (x.path or "").endswith(".rs")]
    left_a += [x for x in rest_added if not (x.path or "").endswith(".rs")]
    edits = [f"- {x.path}:{x.lineno}: {x.key}" for x in left_r] + [f"+ {x.path}:{x.lineno}: {x.key}" for x in left_a]
    for f in files:
        if f.status == "B" and not (f.old and f.new and f.old in rename_map):
            edits.append(f"binary {f.old or f.new}")

    split_runs = []
    for piece in pieces:
        if piece and (piece[0].path or "").endswith(".rs") and not _balanced(piece):
            head = piece[0]
            split_runs.append(f"{head.path}:{head.lineno}+{len(piece)}: {head.key[:80]}")

    if edits:
        verdict = "EDIT"
    elif split_runs:
        verdict = "MOVE+SPLIT-RUNS"
    elif mechanical:
        verdict = "MOVE+MECHANICAL"
    else:
        verdict = "MOVE-ONLY"
    counts = {
        "moved": moved,
        "wiring": len(wiring),
        "path_rewrite": len(path_rewrites),
        "mechanical": len(mechanical),
        "edit": len(edits),
        "renames": len(renames),
    }
    return Verdict(commit, subject, verdict, counts, renames, wiring, path_rewrites, mechanical, split_runs, edits)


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
        if v.verdict == "EDIT":
            worst = 1
    for m in merges:
        out.append(f"{m[:12]} MERGE  (not checked: merges are checked by scripts/land)")
    sys.stdout.write("\n".join(out) + "\n")
    return worst
