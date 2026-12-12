"""The repository's references to plurxd source by path, and which are stale.

A split slice that moves a file under `crates/plurxd/src`, or a module, must
update every place that names it in the same PR, or the effort gate (or a
test that reads source by path) fails. This finds those places from the
tracked files, by the forms they use. The plurxd crates are the workspace
members whose directory starts with `plurxd` (plurxd, and plurxd-base and the
others the split creates); `crates/<crate>/src` stands for any of them:

* `path`: `crates/<crate>/src/<file, dir, stem, glob or {a,b} pattern>`,
  including Python pathlib joins of literal components rooted at `__file__`;
* `move-origin`: historical `from` paths in validation/moves.toml. Their
  destinations are ordinary paths and must exist;
* `test-id`: `crates/<crate>/src/<file>.rs::<module path>::<test>` (known-red);
* `module-id`: in data and tooling files, a token `a::b::c` whose prefix is a
  module of a plurxd crate (or starts with the crate's name, `plurxd_base::`)
  and whose last segment is defined there (nextest names, filters,
  projections): a test or item named by module path;
* `include`: `include_str!` / `include_bytes!` / `include!` literals in a
  plurxd crate's Rust code, resolved from the file;
* `crate-relative`: `"src/…"` literals in a plurxd crate's Rust code (joined
  to `CARGO_MANIFEST_DIR` at run time);
* `binary-id`: `--bin plurxd`, `bin/plurxd`, `plurxd::bin/plurxd`, and the
  split forms `"--bin", "plurxd"` and `('plurxd', 'bin')`.

A path with `*`, `?`, `[…]` or `{a,b}` is a pattern. It is stale when it
matches nothing, or when one `{…}` alternative matches nothing (the other
alternatives would hide a file that moved away). `--moved` reports a pattern
that covers the moved path ("pattern covers"): it cannot be rewritten in
place, so add the new path or split the pattern.

Each referencing file is classed: `registry` (data: toml/json/yaml/txt/…),
`tooling` (scripts, Makefile, workflows), `rust`, `docs`, or `historical`
(merge errata, archive, changelog and status pages: records of the past that
must not be rewritten). validation/merge-errata.toml is historical: each
entry records a past merge, and 13 were already stale before the split, so a
move does not rewrite it. Registries and tooling list the code that reads
them.

`--check` exits 1 when a registry, tooling or rust reference is stale (names
nothing that exists), ignoring those already stale in `--baseline`.
`--moved OLD=NEW` lists every reference a planned move must rewrite.
"""

from __future__ import annotations

import ast
import bisect
import collections
import glob as globmod
import json
import os
import re
import subprocess
import sys
from pathlib import Path

from .rust import ModuleTree

_PATH = re.compile(r"crates/plurxd(?:-[a-z0-9-]+)?/src(?:/[A-Za-z0-9_.*?{},\[\]\-/]*)?(?:::[A-Za-z_][\w:]*)?")
_SRC_ONLY = re.compile(r"crates/plurxd(?:-[a-z0-9-]+)?/src")
_INCLUDE = re.compile(r'include(?:_str|_bytes)?!\s*\(\s*"([^"]+)"')
_CRATE_REL = re.compile(r'"/?(src/[A-Za-z0-9_./\-]+)"')
_BIN = re.compile(
    r"--bin[ =]plurxd\b|(?:plurxd::)?bin/plurxd\b"
    r"|[\"']--bin[\"']\s*,\s*[\"']plurxd[\"']|[\"']plurxd[\"']\s*,\s*[\"']bin[\"']"
)
_MEMBERS = re.compile(r"(?ms)^\s*members\s*=\s*\[(.*?)\]")
_DEF = re.compile(r"\b(fn|struct|enum|trait|type|const|static|mod|union|macro_rules!)\s+(?:r#)?([A-Za-z_]\w*)")
_OTHER_CRATE = re.compile(r"(?:-p|--package)[ =](?!plurxd\b)[\w-]+|\bplurx[-_](?:core|support|pgs|tray|compat|cluster|desktop|notification|worker)")
_MODID = re.compile(r"(?<![\w:/.])([a-z_][a-z0-9_]*(?:::[a-z_][a-z0-9_]*)+)(?![\w(])")
DATA_SUFFIXES = {".toml", ".json", ".yaml", ".yml", ".txt", ".csv", ".tsv", ".list", ".allow", ".golden"}
CODE_SUFFIXES = {".py", ".sh", ".mjs", ".js", ".ts", ".bash", ".rs"}


def git(repo: Path, *args) -> str:
    return subprocess.run(["git", "-C", str(repo), *args], capture_output=True, text=True, check=True).stdout


def classify_file(rel: str) -> str:
    name = rel.rsplit("/", 1)[-1]
    if (
        rel == "validation/merge-errata.toml"
        or rel.startswith(("docs/archive/", "status.d/", "docs/status/"))
        or name.startswith(("CHANGELOG", "STATUS"))
        or "/archive/" in rel
    ):
        return "historical"
    suffix = Path(name).suffix
    if suffix == ".md" or rel.startswith("docs/"):
        return "docs"
    if suffix == ".rs":
        return "rust"
    if suffix in DATA_SUFFIXES:
        return "registry"
    return "tooling"


def _expand_braces(pattern: str):
    m = re.search(r"\{([^{}]*)\}", pattern)
    if not m:
        return [pattern]
    out = []
    for alt in m.group(1).split(","):
        out += _expand_braces(pattern[: m.start()] + alt + pattern[m.end() :])
    return out


def is_pattern(rel: str) -> bool:
    return any(c in rel for c in "*?[{")


def _glob_re(pattern: str):
    """A path glob as a regex: `**` crosses directories, `*` and `?` do not."""
    out, i, n = [], 0, len(pattern)
    while i < n:
        c = pattern[i]
        if pattern.startswith("**/", i):
            out.append("(?:.*/)?")
            i += 3
        elif pattern.startswith("**", i):
            out.append(".*")
            i += 2
        elif c == "*":
            out.append("[^/]*")
            i += 1
        elif c == "?":
            out.append("[^/]")
            i += 1
        elif c == "[":
            j = pattern.find("]", i + 1)
            if j < 0:
                out.append(re.escape(c))
                i += 1
            else:
                out.append("[" + pattern[i + 1 : j].replace("!", "^", 1) + "]")
                i = j + 1
        else:
            out.append(re.escape(c))
            i += 1
    return re.compile("".join(out) + r"(?:/.*)?$")


def covers(entry: str, path: str) -> bool:
    """Does a path entry (a file, a directory, a stem, a glob or a {a,b} pattern) cover `path`?"""
    entry = entry.rstrip("/")
    for alt in _expand_braces(entry):
        if is_pattern(alt):
            if _glob_re(alt).match(path):
                return True
        elif path == alt or path.startswith(alt + "/") or path == alt + ".rs":
            return True
    return False


def crate_roots(repo: Path):
    """(crate directory, crate name) of every workspace member whose directory starts with plurxd."""
    out = []
    try:
        text = (repo / "Cargo.toml").read_text()
    except OSError:
        text = ""
    m = _MEMBERS.search(text)
    members = re.findall(r'"([^"]+)"', m.group(1)) if m else []
    for member in members:
        for d in sorted(globmod.glob(str(repo / member))) if is_pattern(member) else [str(repo / member)]:
            rel = str(Path(d).relative_to(repo))
            if Path(rel).name.startswith("plurxd") and (repo / rel / "src").is_dir():
                out.append((rel, Path(rel).name.replace("-", "_")))
    if not out and (repo / "crates/plurxd/src").is_dir():
        out.append(("crates/plurxd", "plurxd"))
    return out


class Index:
    def __init__(self, repo: Path):
        self.repo = repo
        root = repo.resolve()
        self.crates = crate_roots(root)
        self.trees = {}  # crate name -> ModuleTree
        self.names = collections.defaultdict(set)  # (crate, module tuple) -> names defined directly in it
        self.file_fns = collections.defaultdict(list)  # repo-relative file -> [(fn name, module)]
        self.file_modules = collections.defaultdict(set)  # repo-relative file -> modules it holds
        self.top = collections.defaultdict(set)  # first module segment -> crates that have it
        for cdir, crate in self.crates:
            tree = ModuleTree(root / cdir / "src")
            self.trees[crate] = tree
            owner = {}
            for mf in tree.files:
                rel = str(mf.path.relative_to(root)) if mf.path.is_relative_to(root) else str(mf.path)
                for mt in _DEF.finditer(mf.syntax.masked):
                    mod = mf.module_at(mt.start())
                    self.names[(crate, mod)].add(mt.group(2))
                    if mt.group(1) == "fn":
                        self.file_fns[rel].append((mt.group(2), mod))
                self.file_modules[rel].add(mf.module)
                self.file_modules[rel].update(m for _, _, m, _ in mf.scopes)
                for m in [mf.module] + [m for _, _, m, _ in mf.scopes]:
                    owner.setdefault(m, rel)
            for m in tree.modules:  # a module declared by `mod x;` in a file counts for that file too
                if m and m[:-1] in owner:
                    self.file_modules[owner[m[:-1]]].add(m)
                if m:
                    self.top[m[0]].add(crate)
        self._sorted_names = {}

    def path_exists(self, rel: str) -> bool:
        return not self.dead_alternatives(rel)

    def dead_alternatives(self, rel: str):
        """The alternatives of a path entry that match nothing (all of them, for a plain path)."""
        rel = rel.rstrip("/")
        dead = []
        for alt in _expand_braces(rel):
            if is_pattern(alt):
                ok = bool(globmod.glob(str(self.repo / alt), recursive=True))
            else:
                p = self.repo / alt
                ok = p.exists() or Path(str(p) + ".rs").exists()
            if not ok:
                dead.append(alt)
        return dead

    def _resolve(self, parts: tuple):
        """(crate, module, rest) for the longest module the path names in any plurxd crate."""
        if parts and parts[0] in self.trees:
            crate = parts[0]
            module, rest = self.trees[crate].resolve(parts[1:])
            return crate, module, rest
        best = (None, (), parts)
        for crate in sorted(self.top.get(parts[0], ())) if parts else ():
            module, rest = self.trees[crate].resolve(parts)
            if len(module) > len(best[1]):
                best = (crate, module, rest)
        return best

    def id_exists(self, parts: tuple) -> bool:
        """A module path, or a module path + a name defined in it or below it
        (re-exports), or a prefix of such a name (a nextest filter), in any
        plurxd crate that has the module."""
        crates = [parts[0]] if parts and parts[0] in self.trees else sorted(self.top.get(parts[0], ())) if parts else []
        for crate in crates:
            p = parts[1:] if parts[0] == crate else parts
            module, rest = self.trees[crate].resolve(p)
            if not module:
                continue
            if not rest:
                return True
            names = self._names_below(crate, module)
            if len(rest) > 1:
                if rest[0] in names:  # Type::method
                    return True
                continue
            k = bisect.bisect_left(names, rest[0])
            if k < len(names) and names[k].startswith(rest[0]):
                return True
        return False

    def _names_below(self, crate: str, module: tuple):
        key = (crate, module)
        if key not in self._sorted_names:
            n = len(module)
            self._sorted_names[key] = sorted(
                {x for (c, m), names in self.names.items() if c == crate and m[:n] == module for x in names}
            )
        return self._sorted_names[key]

    def test_id_exists(self, path: str, suffix: str) -> bool:
        """`file.rs::[module::]name`: a fn `name` in that file whose module ends with the given segments."""
        parts = suffix.split("::")
        if any(m[-len(parts) :] == tuple(parts) for m in self.file_modules.get(path, ())):
            return True  # `file.rs::module::path`: the file holds that module
        name, mods = parts[-1], tuple(parts[:-1])
        for fn, mod in self.file_fns.get(path, ()):
            if fn == name and (not mods or mod[-len(mods) :] == mods):
                return True
        return False

    def module_id(self, token: str):
        """(parts) when `token` names a plurxd module path + item, else None."""
        parts = tuple(token.split("::"))
        if len(parts) < 2 or (parts[0] not in self.top and parts[0] not in self.trees):
            return None
        crate, module, rest = self._resolve(parts)
        if crate is None or len(module) < 1 or len(rest) > 1:
            return None
        return parts

    def crate_dir_of(self, rel: str):
        for cdir, _crate in self.crates:
            if rel.startswith(cdir + "/"):
                return cdir
        return None


def _python_paths(text: str, repo: Path, rel: str):
    """Yield repository-relative pathlib joins without executing Python.

    Recognize module-level paths derived from Path(__file__), with literal
    components and simple aliases. Unknown values are left to the literal scan.
    """
    try:
        tree = ast.parse(text, filename=rel)
    except SyntaxError:
        return

    source = repo / rel
    bindings = {}

    def path(expr):
        match expr:
            case ast.Name(id=name):
                return bindings.get(name)
            case ast.Call(func=func, args=[ast.Name(id="__file__")], keywords=[]) if (
                isinstance(func, ast.Name) and func.id == "Path"
                or isinstance(func, ast.Attribute) and func.attr == "Path"
                and isinstance(func.value, ast.Name) and func.value.id == "pathlib"
            ):
                return source
            case ast.Attribute(value=base, attr="parent"):
                value = path(base)
                return value.parent if value is not None else None
            case ast.Subscript(value=ast.Attribute(value=base, attr="parents"), slice=ast.Constant(value=index)) if type(index) is int:
                value = path(base)
                if value is not None and 0 <= index < len(value.parents):
                    return value.parents[index]
            case ast.Call(func=ast.Attribute(value=base, attr="resolve"), args=[], keywords=[]):
                return path(base)
            case ast.BinOp(left=base, op=ast.Div(), right=ast.Constant(value=str(part))):
                value = path(base)
                if value is not None and not Path(part).is_absolute():
                    return value / part
            case ast.Call(func=ast.Attribute(value=base, attr="joinpath"), args=parts, keywords=[]):
                value = path(base)
                if value is not None and all(
                    isinstance(p, ast.Constant) and isinstance(p.value, str)
                    and not Path(p.value).is_absolute() for p in parts
                ):
                    return value.joinpath(*(p.value for p in parts))
        return None

    def joins(node):
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef, ast.Lambda)):
            return
        if isinstance(node, (ast.BinOp, ast.Call)):
            value = path(node)
            if value is not None:
                normalized = Path(os.path.normpath(value))
                if normalized.is_relative_to(repo):
                    token = normalized.relative_to(repo).as_posix()
                    if "::" not in token and _PATH.fullmatch(token):
                        yield node.lineno, node.end_lineno, token
                        return  # the components belong to this path
        for child in ast.iter_child_nodes(node):
            yield from joins(child)

    def writes(node):
        if isinstance(node, (ast.FunctionDef, ast.AsyncFunctionDef, ast.ClassDef, ast.Lambda)):
            return
        if isinstance(node, ast.Name) and isinstance(node.ctx, (ast.Store, ast.Del)):
            yield node.id
        for child in ast.iter_child_nodes(node):
            yield from writes(child)

    for stmt in tree.body:
        # A conditional update makes a previous static binding ambiguous.
        if not isinstance(stmt, (ast.Assign, ast.AnnAssign)):
            for name in writes(stmt):
                bindings.pop(name, None)
        yield from joins(stmt)
        match stmt:
            case ast.Assign(targets=targets, value=expr):
                pass
            case ast.AnnAssign(target=target, value=expr) if expr is not None:
                targets = [target]
            case _:
                continue
        value = path(expr)
        for target in targets:
            if isinstance(target, ast.Name):
                bindings[target.id] = value


def scan(repo: Path):
    repo = repo.resolve()
    idx = Index(repo)
    files = git(repo, "ls-files", "-z").split("\0")
    refs = []
    for rel in files:
        if not rel:
            continue
        p = repo / rel
        if not p.is_file() or p.suffix in {".mp4", ".mkv", ".png", ".jpg", ".webp", ".ico", ".gz", ".zip", ".nal", ".bin"}:
            continue
        try:
            text = p.read_text()
        except (UnicodeDecodeError, OSError):
            continue
        cls = classify_file(rel)
        crate_dir = idx.crate_dir_of(rel) if rel.endswith(".rs") else None
        lines = None

        def lineno(pos):
            nonlocal lines
            if lines is None:
                lines = [m.start() for m in re.finditer("\n", text)]
            return bisect.bisect_left(lines, pos) + 1

        literal_paths = set()
        if "crates/plurxd" in text:
            for mt in _PATH.finditer(text):
                tok = mt.group().rstrip(".,:;)`'\"")
                if "::" in tok:
                    path, _, mod = tok.partition("::")
                    ok = idx.test_id_exists(path, mod)
                    refs.append((rel, lineno(mt.start()), cls, "test-id", tok, ok))
                else:
                    line = lineno(mt.start())
                    literal_paths.add((line, tok))
                    ok = True if _SRC_ONLY.fullmatch(tok) else idx.path_exists(tok)
                    kind = "path"
                    if rel == "validation/moves.toml":
                        # A move preserves the spelling that corrective commits
                        # used. Only the destination points into today's tree.
                        prefix = text[text.rfind("\n", 0, mt.start()) + 1:mt.start()]
                        if re.fullmatch(r"""\s*from\s*=\s*["']""", prefix):
                            kind = "move-origin"
                    refs.append((rel, line, cls, kind, tok, ok))
        if p.suffix == ".py" and "crates" in text and "plurxd" in text:
            for line, end, tok in _python_paths(text, repo, rel):
                if not any((n, tok) in literal_paths for n in range(line, end + 1)):
                    ok = True if _SRC_ONLY.fullmatch(tok) else idx.path_exists(tok)
                    refs.append((rel, line, cls, "path", tok, ok))
        if crate_dir:
            for mt in _INCLUDE.finditer(text):
                target = (p.parent / mt.group(1)).resolve()
                try:
                    shown = str(target.relative_to(repo))
                except ValueError:
                    shown = str(target)
                refs.append((rel, lineno(mt.start()), cls, "include", shown, target.exists()))
            for mt in _CRATE_REL.finditer(text):
                target = repo / crate_dir / mt.group(1)
                ok = target.exists() or bool(globmod.glob(str(target)))
                refs.append((rel, lineno(mt.start()), cls, "crate-relative", crate_dir + "/" + mt.group(1), ok))
        if "plurxd" in text:
            for mt in _BIN.finditer(text):
                refs.append((rel, lineno(mt.start()), cls, "binary-id", mt.group(), True))
        modid_file = cls == "registry" or (cls == "tooling" and (p.suffix in {".py", ".sh", ".yml", ".yaml"} or p.suffix == "" or p.name == "Makefile"))
        if modid_file and "::" in text:
            for mt in _MODID.finditer(text):
                line_start = text.rfind("\n", 0, mt.start()) + 1
                line_end = text.find("\n", mt.start())
                if _OTHER_CRATE.search(text[line_start : line_end if line_end >= 0 else len(text)]):
                    continue  # `cargo test -p plurx-core cluster::…` names another crate's module
                parts = idx.module_id(mt.group(1))
                if parts:
                    refs.append((rel, lineno(mt.start()), cls, "module-id", mt.group(1), idx.id_exists(parts)))
    return refs, idx


_CODE_SUFFIX = {".py", ".sh", ".rs", ".mjs", ".js", ".cjs", ".yml", ".yaml", ".bash"}
_TOKEN = re.compile(r"[A-Za-z0-9_.\-/]*[A-Za-z0-9_\-]")


def readers(repo: Path, rels):
    """Code that names each data file: by path, else by file name, else by its directory."""
    by_last = collections.defaultdict(list)  # last path component -> [(token, file)]
    for f in git(repo, "ls-files", "-z").split("\0"):
        p = repo / f
        if not f or not (p.suffix in _CODE_SUFFIX or f == "Makefile" or (f.startswith("scripts/") and not p.suffix)):
            continue
        try:
            text = p.read_text()
        except (UnicodeDecodeError, OSError):
            continue
        for tok in set(_TOKEN.findall(text)):
            by_last[tok.rstrip("/").rsplit("/", 1)[-1]].append((tok, f))
    out = {}
    for rel in rels:
        name = rel.rsplit("/", 1)[-1]
        d = rel.rsplit("/", 1)[0] if "/" in rel else ""
        cands = by_last.get(name, [])
        hits = {f for tok, f in cands if tok.endswith(rel)} or {f for tok, f in cands}
        if not hits and d:
            hits = {f for tok, f in by_last.get(d.rsplit("/", 1)[-1], []) if tok.rstrip("/").endswith(d) or "/" not in tok}
        out[rel] = sorted(h for h in hits if h != rel)
    return out


def summarize(refs, repo: Path, with_readers=True, idx=None):
    per = collections.defaultdict(lambda: {"class": "", "kinds": collections.Counter(), "stale": []})
    for rel, line, cls, kind, tok, ok in refs:
        e = per[rel]
        e["class"] = cls
        e["kinds"][kind] += 1
        if not ok:
            entry = {"line": line, "kind": kind, "ref": tok}
            if idx is not None and kind == "path" and is_pattern(tok):
                entry["dead"] = idx.dead_alternatives(tok)  # what matches nothing, for the baseline
            e["stale"].append(entry)
    rd = readers(repo, [r for r, e in per.items() if e["class"] in ("registry",)]) if with_readers else {}
    files = {}
    for rel, e in sorted(per.items()):
        files[rel] = {
            "class": e["class"],
            "refs": dict(e["kinds"]),
            "total": sum(e["kinds"].values()),
            "stale": e["stale"],
            "readers": rd.get(rel, []),
        }
    by_class = collections.Counter()
    for f in files.values():
        by_class[f["class"]] += f["total"]
    return {
        "schema": 1,
        "commit": git(repo, "rev-parse", "HEAD").strip(),
        "refs": len(refs),
        "files": len(files),
        "by_class": dict(by_class),
        "by_kind": dict(collections.Counter(r[3] for r in refs)),
        "stale": sum(len(f["stale"]) for f in files.values()),
        "registry_files": files,
    }


def markdown(data) -> str:
    L = [f"# Path-keyed references to plurxd source ({data['commit'][:12]})\n"]
    L.append(f"{data['refs']} references in {data['files']} files. By class: {data['by_class']}. By kind: {data['by_kind']}.\n")
    L.append("Generated by `scripts/plurxd-split registries`. A move must update every enforced (registry, tooling, rust) reference to what it moves in the same PR; `--moved OLD=NEW` lists them.\n")
    L.append("## Registries (data files) and the code that reads them\n")
    L.append("| file | refs | kinds | stale | read by |\n|---|---:|---|---:|---|")
    rows = [(f, e) for f, e in data["registry_files"].items() if e["class"] == "registry"]
    for f, e in sorted(rows, key=lambda kv: -kv[1]["total"]):
        rd = ", ".join(e["readers"][:4]) + (f" (+{len(e['readers']) - 4})" if len(e["readers"]) > 4 else "")
        L.append(f"| `{f}` | {e['total']} | {', '.join(f'{k} {v}' for k, v in sorted(e['refs'].items()))} | {len(e['stale'])} | {rd or '**none found**'} |")
    for cls in ("tooling", "rust", "docs", "historical"):
        rows = [(f, e) for f, e in data["registry_files"].items() if e["class"] == cls]
        if not rows:
            continue
        L.append(f"\n## {cls}: {len(rows)} files, {sum(e['total'] for _, e in rows)} refs\n")
        L.append("| file | refs | kinds | stale |\n|---|---:|---|---:|")
        for f, e in sorted(rows, key=lambda kv: -kv[1]["total"]):
            L.append(f"| `{f}` | {e['total']} | {', '.join(f'{k} {v}' for k, v in sorted(e['refs'].items()))} | {len(e['stale'])} |")
    stale = [(f, s) for f, e in data["registry_files"].items() for s in e["stale"]]
    if stale:
        L.append(f"\n## Stale references ({len(stale)})\n")
        for f, s in stale:
            L.append(f"- `{f}:{s['line']}` ({data['registry_files'][f]['class']}, {s['kind']}): `{s['ref']}`")
    return "\n".join(L) + "\n"


def _rewrite(tok: str, old: str, new: str):
    old, new = old.rstrip("/"), new.rstrip("/")
    forms = [(old, new, ("", "/", "::"))]
    if old.endswith(".rs") and new.endswith(".rs"):
        forms.append((old[:-3], new[:-3], ("", "::")))  # the stem `…/transcode` names the module
    for o, n, tails in forms:
        for tail in tails:
            if (tail == "" and tok == o) or (tail and tok.startswith(o + tail)):
                return n + tok[len(o) :]
    return None


def moved(refs, pairs):
    """References a move from OLD to NEW must rewrite: file paths, or module paths (a::b).

    A bare `crates/<crate>/src` entry covers every file; it is not listed, and
    `moved.whole_src` counts them."""
    out = []
    whole_src = [0]
    for rel, line, cls, kind, tok, ok in refs:
        if cls == "historical":
            continue
        for old, new in pairs:
            if kind == "path" and _SRC_ONLY.fullmatch(tok.rstrip("/")):
                hit = None  # the whole src tree: counted apart, not listed (it covers every move)
                if covers(tok, old):
                    whole_src[0] += 1
            elif kind == "path" and "/" in old and (is_pattern(tok) or _rewrite(tok, old, new) is None) and covers(tok, old):
                # a pattern, or a directory above the moved path: it cannot follow by a rewrite
                hit = f"pattern covers {old}: make it cover {new} too, or split the entry"
            elif kind in ("path", "test-id", "include", "crate-relative") and "/" in old:
                hit = _rewrite(tok, old, new)
            elif kind in ("module-id", "test-id") and "/" not in old:
                mod = tok.split("::", 1)[1] if kind == "test-id" else tok
                hit = None
                if mod == old or mod.startswith(old + "::"):
                    hit = tok[: len(tok) - len(mod)] + new + mod[len(old) :]
            else:
                hit = None
            if hit is not None:
                out.append((rel, line, cls, kind, tok, hit))
    moved.whole_src = whole_src[0]
    return out


def run(args) -> int:
    repo = Path(args.repo)
    refs, idx = scan(repo)
    if args.moved:
        pairs = [tuple(m.split("=", 1)) for m in args.moved]
        rows = moved(refs, pairs)
        for rel, line, cls, kind, tok, new in rows:
            print(f"{rel}:{line}\t{cls}\t{kind}\t{tok}\t-> {new}")
        print(
            f"{len(rows)} references to rewrite; {moved.whole_src} more name the whole src tree (not listed)",
            file=sys.stderr,
        )
        return 0
    data = summarize(refs, repo, with_readers=not args.check, idx=idx)
    if args.out:
        out = Path(args.out)
        out.mkdir(parents=True, exist_ok=True)
        (out / "registries.json").write_text(json.dumps(data, indent=1, sort_keys=True) + "\n")
        (out / "registries.md").write_text(markdown(data))
    if args.check:
        # the baseline is keyed by (file, entry), and for a pattern by each alternative that
        # matches nothing: a second alternative dying in an already-stale pattern still fails
        base, base_dead = set(), set()
        if args.baseline:
            b = json.loads(Path(args.baseline).read_text())
            for f, e in b["registry_files"].items():
                for s in e["stale"]:
                    if s["kind"] == "move-origin":
                        continue  # a historical name cannot excuse a broken destination
                    if "dead" in s:
                        base_dead.update((f, s["ref"], d) for d in s["dead"])
                    else:
                        base.add((f, s["ref"]))
        bad = []
        for f, e in data["registry_files"].items():
            if e["class"] not in ("registry", "tooling", "rust"):
                continue
            for s in e["stale"]:
                if s["kind"] == "move-origin" or (f, s["ref"]) in base:
                    continue
                new_dead = [d for d in s.get("dead", []) if (f, s["ref"], d) not in base_dead]
                if "dead" in s and not new_dead:
                    continue
                bad.append((f, s, new_dead))
        for f, s, dead in bad:
            print(f"stale: {f}:{s['line']} ({s['kind']}) {s['ref']}" + (f"  [matches nothing: {', '.join(dead)}]" if dead else ""))
        n_base = len(base) + len(base_dead)
        print(f"{len(bad)} stale enforced references" + (f" beyond the baseline's {n_base}" if args.baseline else ""))
        return 1 if bad else 0
    if not args.out:
        sys.stdout.write(markdown(data))
    else:
        print(f"wrote {args.out}/registries.json, registries.md: {data['refs']} refs in {data['files']} files, {data['stale']} stale")
    return 0
