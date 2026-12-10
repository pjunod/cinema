"""The repository's references to plurxd source by path, and which are stale.

A split slice that moves a file under `crates/plurxd/src`, or a module, must
update every place that names it in the same PR, or the effort gate (or a
test that reads source by path) fails. This finds those places from the
tracked files, by the forms they use:

* `path`: `crates/plurxd/src/<file, dir, stem or glob>` anywhere;
* `test-id`: `crates/plurxd/src/<file>.rs::<module path>::<test>` (known-red);
* `module-id`: in data and tooling files, a token `a::b::c` whose prefix is a
  plurxd module and whose last segment is a function there (nextest names,
  filters, projections): a test or item named by module path;
* `include`: `include_str!` / `include_bytes!` / `include!` literals in
  crates/plurxd Rust code, resolved from the file;
* `crate-relative`: `"src/…"` literals in crates/plurxd Rust code (joined to
  `CARGO_MANIFEST_DIR` at run time);
* `binary-id`: `--bin plurxd`, `bin/plurxd`, `plurxd::bin/plurxd` (S0's).

Each referencing file is classed: `registry` (data: toml/json/yaml/txt/…),
`tooling` (scripts, Makefile, workflows), `rust`, `docs`, or `historical`
(merge errata, archive, changelog and status pages: records of the past that
must not be rewritten). Registries and tooling list the code that reads them.

`--check` exits 1 when a registry, tooling or rust reference is stale (names
nothing that exists), ignoring those already stale in `--baseline`.
`--moved OLD=NEW` lists every reference a planned move must rewrite.
"""

from __future__ import annotations

import bisect
import collections
import glob as globmod
import json
import re
import subprocess
import sys
from pathlib import Path

from .rust import ModuleTree

SRC_PREFIX = "crates/plurxd/src/"
_PATH = re.compile(r"crates/plurxd/src(?:/[A-Za-z0-9_.*{},\[\]\-/]*)?(?:::[A-Za-z_][\w:]*)?")
_INCLUDE = re.compile(r'include(?:_str|_bytes)?!\s*\(\s*"([^"]+)"')
_CRATE_REL = re.compile(r'"/?(src/[A-Za-z0-9_./\-]+)"')
_BIN = re.compile(r"--bin[ =]plurxd\b|(?:plurxd::)?bin/plurxd\b")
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


class Index:
    def __init__(self, repo: Path):
        self.repo = repo
        self.tree = ModuleTree(repo / "crates/plurxd/src")
        self.names = collections.defaultdict(set)  # module tuple -> names defined directly in it
        self.file_fns = collections.defaultdict(list)  # repo-relative file -> [(fn name, module)]
        for mf in self.tree.files:
            rel = str(mf.path.relative_to(repo.resolve())) if mf.path.is_relative_to(repo.resolve()) else str(mf.path)
            for mt in _DEF.finditer(mf.syntax.masked):
                mod = mf.module_at(mt.start())
                self.names[mod].add(mt.group(2))
                if mt.group(1) == "fn":
                    self.file_fns[rel].append((mt.group(2), mod))
        self.file_modules = collections.defaultdict(set)  # repo-relative file -> modules it holds
        for mf in self.tree.files:
            rel = str(mf.path.relative_to(repo.resolve())) if mf.path.is_relative_to(repo.resolve()) else str(mf.path)
            self.file_modules[rel].add(mf.module)
            self.file_modules[rel].update(m for _, _, m, _ in mf.scopes)
        owner = {}
        for rel, mods in self.file_modules.items():
            for m in mods:
                owner.setdefault(m, rel)
        for m in self.tree.modules:  # a module declared by `mod x;` in a file counts for that file too
            if m and m[:-1] in owner:
                self.file_modules[owner[m[:-1]]].add(m)
        self._sorted_names = {}
        self.top = {m[0] for m in self.tree.modules if m}

    def path_exists(self, rel: str) -> bool:
        rel = rel.rstrip("/")
        if any(c in rel for c in "*?[{"):
            return any(globmod.glob(str(self.repo / p), recursive=True) for p in _expand_braces(rel))
        p = self.repo / rel
        return p.exists() or Path(str(p) + ".rs").exists()

    def id_exists(self, parts: tuple) -> bool:
        """A module path, or a module path + a name defined in it or below it
        (re-exports), or a prefix of such a name (a nextest filter)."""
        module, rest = self.tree.resolve(parts)
        if not module:
            return False
        if not rest:
            return True
        if len(rest) > 1:
            return rest[0] in self._names_below(module)  # Type::method
        names = self._names_below(module)
        k = bisect.bisect_left(names, rest[0])
        return k < len(names) and names[k].startswith(rest[0])

    def _names_below(self, module: tuple):
        if module not in self._sorted_names:
            n = len(module)
            self._sorted_names[module] = sorted({x for m, names in self.names.items() if m[:n] == module for x in names})
        return self._sorted_names[module]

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
        if parts[0] not in self.top or len(parts) < 2:
            return None
        module, rest = self.tree.resolve(parts)
        if len(module) < 1 or len(rest) > 1:
            return None
        return parts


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
        in_plurxd_rust = rel.startswith("crates/plurxd/") and rel.endswith(".rs")
        lines = None

        def lineno(pos):
            nonlocal lines
            if lines is None:
                lines = [m.start() for m in re.finditer("\n", text)]
            return bisect.bisect_left(lines, pos) + 1

        if "crates/plurxd/src" in text:
            for mt in _PATH.finditer(text):
                tok = mt.group().rstrip(".,:;)`'\"")
                if "::" in tok:
                    path, _, mod = tok.partition("::")
                    ok = idx.test_id_exists(path, mod)
                    refs.append((rel, lineno(mt.start()), cls, "test-id", tok, ok))
                else:
                    refs.append((rel, lineno(mt.start()), cls, "path", tok, idx.path_exists(tok) if tok != "crates/plurxd/src" else True))
        if in_plurxd_rust:
            for mt in _INCLUDE.finditer(text):
                target = (p.parent / mt.group(1)).resolve()
                try:
                    shown = str(target.relative_to(repo))
                except ValueError:
                    shown = str(target)
                refs.append((rel, lineno(mt.start()), cls, "include", shown, target.exists()))
            for mt in _CRATE_REL.finditer(text):
                target = repo / "crates/plurxd" / mt.group(1)
                refs.append((rel, lineno(mt.start()), cls, "crate-relative", "crates/plurxd/" + mt.group(1), target.exists() or bool(globmod.glob(str(target)))))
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


def summarize(refs, repo: Path, with_readers=True):
    per = collections.defaultdict(lambda: {"class": "", "kinds": collections.Counter(), "stale": []})
    for rel, line, cls, kind, tok, ok in refs:
        e = per[rel]
        e["class"] = cls
        e["kinds"][kind] += 1
        if not ok:
            e["stale"].append({"line": line, "kind": kind, "ref": tok})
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
    """References a move from OLD to NEW must rewrite: file paths, or module paths (a::b)."""
    out = []
    for rel, line, cls, kind, tok, ok in refs:
        if cls == "historical":
            continue
        for old, new in pairs:
            if kind in ("path", "test-id", "include", "crate-relative") and "/" in old:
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
    return out


def run(args) -> int:
    repo = Path(args.repo)
    refs, _ = scan(repo)
    if args.moved:
        pairs = [tuple(m.split("=", 1)) for m in args.moved]
        rows = moved(refs, pairs)
        for rel, line, cls, kind, tok, new in rows:
            print(f"{rel}:{line}\t{cls}\t{kind}\t{tok}\t-> {new}")
        print(f"{len(rows)} references to rewrite", file=sys.stderr)
        return 0
    data = summarize(refs, repo, with_readers=not args.check)
    if args.out:
        out = Path(args.out)
        out.mkdir(parents=True, exist_ok=True)
        (out / "registries.json").write_text(json.dumps(data, indent=1, sort_keys=True) + "\n")
        (out / "registries.md").write_text(markdown(data))
    if args.check:
        base = set()
        if args.baseline:
            b = json.loads(Path(args.baseline).read_text())
            base = {(f, s["ref"]) for f, e in b["registry_files"].items() for s in e["stale"]}
        bad = [
            (f, s)
            for f, e in data["registry_files"].items()
            if e["class"] in ("registry", "tooling", "rust")
            for s in e["stale"]
            if (f, s["ref"]) not in base
        ]
        for f, s in bad:
            print(f"stale: {f}:{s['line']} ({s['kind']}) {s['ref']}")
        print(f"{len(bad)} stale enforced references" + (f" beyond the baseline's {len(base)}" if args.baseline else ""))
        return 1 if bad else 0
    if not args.out:
        sys.stdout.write(markdown(data))
    else:
        print(f"wrote {args.out}/registries.json, registries.md: {data['refs']} refs in {data['files']} files, {data['stale']} stale")
    return 0
