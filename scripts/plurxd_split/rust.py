"""Just enough of Rust's syntax to measure a crate without compiling it.

Three things, each built on the one before:

* `mask(text)` blanks comments and the insides of string and char literals,
  keeping every offset and newline, so brace matching and path searches never
  see code that is only quoted.
* `FileSyntax` finds a file's attributes, the item each one is attached to, the
  spans that only compile under `cfg(test)` (a test-only `cfg` or a `#[test]`
  function), its brace blocks and its inline `mod x { … }` scopes.
* `ModuleTree` walks the crate from its root (`lib.rs`, else `main.rs`) the way
  rustc does: `mod x;` resolves to `x.rs` or `x/mod.rs` beside a mod-rs file and
  under `<stem>/` beside any other, `#[path = "…"]` is relative to the declaring
  file's directory (and to the inline modules around the declaration), and a
  file loaded through `#[path]` is a mod-rs file for its own children. So
  `vod/session.rs`, mounted by `#[path]` from `vodserve.rs`, is the module
  `vodserve::session`, and a test-only `mod` makes its whole subtree test code.

The `cfg` predicates other than `test` are not evaluated: code under
`cfg(unix)` counts as production code, `cfg(any(test, …))` too (it can compile
without `test`), and `cfg(all(test, …))` / `cfg(not(not(test)))` as test code.
"""

from __future__ import annotations

import bisect
import dataclasses
import os
import re
from pathlib import Path

_SPECIAL = re.compile(r'/[/*]|"|\'|(?<![A-Za-z0-9_])[bc]?r#*"')


def mask(text: str, literals: list | None = None) -> str:
    """Return `text` with comments and literal contents blanked; same length.

    `literals`, when given, receives the (start, end) of every string
    literal's contents (plain and raw strings)."""
    out = list(text)
    n = len(text)

    def blank(a: int, b: int) -> None:
        for k in range(a, min(b, n)):
            if out[k] != "\n":
                out[k] = " "

    i = 0
    while True:
        mt = _SPECIAL.search(text, i)
        if not mt:
            break
        i = mt.start()
        tok = mt.group()
        if tok == "//":
            j = text.find("\n", i)
            j = n if j < 0 else j
            blank(i, j)
            i = j
        elif tok == "/*":
            depth, j = 1, i + 2
            while j < n and depth:
                if text.startswith("/*", j):
                    depth, j = depth + 1, j + 2
                elif text.startswith("*/", j):
                    depth, j = depth - 1, j + 2
                else:
                    j += 1
            blank(i, j)
            i = j
        elif tok == '"':
            j = i + 1
            while j < n and text[j] != '"':
                j += 2 if text[j] == "\\" else 1
            blank(i + 1, j)
            if literals is not None:
                literals.append((i + 1, j))
            i = j + 1
        elif tok == "'":
            if i + 1 < n and text[i + 1] == "\\":
                j = text.find("'", i + 3)
                j = n if j < 0 else j
                blank(i + 1, j)
                i = j + 1
            elif i + 2 < n and text[i + 2] == "'" and text[i + 1] != "\n":
                blank(i + 1, i + 2)
                i += 3
            else:
                i += 1  # a lifetime or label
        else:  # raw string
            hashes = tok[tok.index("r") + 1 : -1]
            close = '"' + hashes
            end = text.find(close, mt.end())
            end = n if end < 0 else end
            blank(mt.end(), end)
            if literals is not None:
                literals.append((mt.end(), end))
            i = end + len(close)
    return "".join(out)


# ---------------------------------------------------------------- cfg logic

_TOKEN = re.compile(r"\s*([A-Za-z_][A-Za-z0-9_]*|\(|\)|,|=|\"[^\"]*\")")


def _parse_cfg(pred: str):
    """Parse a cfg predicate into nested tuples: ('any'|'all'|'not', [..]) or atom str."""
    tokens = _TOKEN.findall(pred)
    pos = 0

    def node():
        nonlocal pos
        if pos >= len(tokens):
            return "?"
        name = tokens[pos]
        pos += 1
        if pos < len(tokens) and tokens[pos] == "(" and name in ("any", "all", "not"):
            pos += 1
            kids = []
            while pos < len(tokens) and tokens[pos] != ")":
                if tokens[pos] == ",":
                    pos += 1
                    continue
                kids.append(node())
            pos += 1
            return (name, kids)
        if pos < len(tokens) and tokens[pos] == "=":
            pos += 2  # key = "value"
            return f"{name}=?"
        return name

    return node()


def _eval_without_test(tree):
    """Kleene value of the predicate with `test` false and every other atom unknown."""
    if isinstance(tree, str):
        return False if tree == "test" else None
    op, kids = tree
    vals = [_eval_without_test(k) for k in kids]
    if op == "not":
        v = vals[0] if vals else None
        return None if v is None else not v
    if op == "all":
        if any(v is False for v in vals):
            return False
        return True if all(v is True for v in vals) else None
    if any(v is True for v in vals):  # any
        return True
    return False if all(v is False for v in vals) else None


def cfg_is_test_only(pred: str) -> bool:
    """True when the predicate cannot hold unless `test` is set."""
    return _eval_without_test(_parse_cfg(pred)) is False


# ---------------------------------------------------------------- file syntax

_ATTR_START = re.compile(r"#\s*(!?)\s*\[")
_TEST_ATTR = re.compile(r"^\s*(?:tokio\s*::\s*)?test\b|^\s*(?:rstest|test_case)\b")
_BRACE_ITEM = re.compile(
    r"(?:pub\s*(?:\([^)]*\))?\s*)?"
    r"(?:(?:async|unsafe|const|default|extern\s*(?:\"[^\"]*\")?)\s+)*"
    r"(fn|mod|impl|trait|struct|enum|union|macro_rules\s*!|extern\b)"
)
_SEMI_ITEM = re.compile(r"(?:pub\s*(?:\([^)]*\))?\s*)?(?:type|const|static|use|let|extern\s+crate)\b")
_MACRO_BRACE = re.compile(r"(?:[A-Za-z_][\w:]*)\s*!\s*(?:[A-Za-z_]\w*\s*)?\{")
_MOD_DECL = re.compile(
    r"(?<![\w$])(?:pub\s*(?:\([^)]*\))?\s*)?mod\s+(?:r#)?([A-Za-z_][A-Za-z0-9_]*)\s*([;{])"
)
_WS = re.compile(r"\s*")
_INCLUDE = re.compile(r"(?<![\w$])include!\s*\(")


@dataclasses.dataclass
class Attr:
    start: int
    end: int  # one past the closing ]
    inner: bool
    body: str  # masked text between [ and ]
    raw: str  # original text between [ and ]


@dataclasses.dataclass
class Item:
    attrs: list
    start: int  # first character of the item after its attributes
    end: int  # one past the item's last character
    test: bool  # test-only: a test-only cfg or a test attribute
    test_fn: bool  # carries #[test] / #[tokio::test]
    cfg: list  # every cfg predicate on it


def _match_close(masked: str, i: int) -> int:
    """Index one past the bracket that closes the one at `i`."""
    depth = 0
    n = len(masked)
    while i < n:
        c = masked[i]
        if c in "([{":
            depth += 1
        elif c in ")]}":
            depth -= 1
            if depth == 0:
                return i + 1
        i += 1
    return n


def _item_end(masked: str, start: int) -> int:
    n = len(masked)
    brace_item = bool(_BRACE_ITEM.match(masked, start)) or bool(_MACRO_BRACE.match(masked, start))
    # `type X = Map<A, B>;`: commas inside generics are not item ends
    semi_only = bool(_SEMI_ITEM.match(masked, start))
    if masked.startswith("{", start):
        return _match_close(masked, start)
    depth = 0
    i = start
    while i < n:
        c = masked[i]
        if c in "([{":
            if c == "{" and depth == 0 and brace_item:
                return _match_close(masked, i)
            depth += 1
        elif c in ")]}":
            if depth == 0:
                return i
            depth -= 1
        elif depth == 0 and (c == ";" or (c == "," and not brace_item and not semi_only)):
            return i + 1
        i += 1
    return n


class FileSyntax:
    """Attributes, items, test spans, brace blocks and inline modules of one file."""

    def __init__(self, text: str):
        self.text = text
        self.literals: list = []  # (start, end) of every string literal's contents
        self.masked = mask(text, self.literals)
        self._newlines = [m.start() for m in re.finditer("\n", text)]
        self.attrs = self._attributes()
        self.items = self._items()
        self.file_test = any(
            a.inner and _attr_cfg(a) is not None and cfg_is_test_only(_attr_cfg(a)) for a in self.attrs
        )
        spans = sorted((it.start if not it.attrs else it.attrs[0].start, it.end) for it in self.items if it.test)
        self.test_spans = _merge(spans)
        self._test_starts = [s for s, _ in self.test_spans]
        self.blocks = self._blocks()

    # -- lines
    def line_of(self, pos: int) -> int:
        return bisect.bisect_left(self._newlines, pos) + 1

    def line_count(self) -> int:
        return len(self._newlines) + (0 if self.text.endswith("\n") or not self.text else 1)

    def test_line_count(self) -> int:
        if self.file_test:
            return self.line_count()
        lines = set()
        for a, b in self.test_spans:
            lines.update(range(self.line_of(a), self.line_of(max(a, b - 1)) + 1))
        return len(lines)

    def is_test(self, pos: int) -> bool:
        if self.file_test:
            return True
        k = bisect.bisect_right(self._test_starts, pos) - 1
        return k >= 0 and self.test_spans[k][0] <= pos < self.test_spans[k][1]

    # -- parsing
    def _attributes(self):
        out = []
        m = self.masked
        for mt in _ATTR_START.finditer(m):
            open_ = mt.end() - 1
            close = _match_close(m, open_)
            out.append(Attr(mt.start(), close, mt.group(1) == "!", m[open_ + 1 : close - 1], self.text[open_ + 1 : close - 1]))
        # drop attributes nested inside another (e.g. inside a macro's attribute args)
        kept, last_end = [], -1
        for a in out:
            if a.start >= last_end:
                kept.append(a)
                last_end = a.end
        return kept

    def _items(self):
        items = []
        m = self.masked
        group: list = []
        for a in self.attrs:
            if a.inner:
                continue
            if group and _WS.match(m, group[-1].end).end() == a.start:
                group.append(a)
                continue
            if group:
                items.append(self._make_item(group))
            group = [a]
        if group:
            items.append(self._make_item(group))
        return items

    def _make_item(self, attrs):
        m = self.masked
        start = _WS.match(m, attrs[-1].end).end()
        end = _item_end(m, start)
        cfgs = [c for c in (_attr_cfg(a) for a in attrs) if c is not None]
        test_fn = any(_TEST_ATTR.match(a.body) for a in attrs)
        test = test_fn or any(cfg_is_test_only(c) for c in cfgs)
        return Item(list(attrs), start, end, test, test_fn, cfgs)

    def _blocks(self):
        pairs = []
        stack = []
        for mt in re.finditer(r"[{}]", self.masked):
            i = mt.start()
            if mt.group() == "{":
                stack.append(i)
            elif stack:
                pairs.append((stack.pop(), i + 1))
        pairs.sort()
        return pairs

    def scope_end(self, pos: int) -> int:
        """End of the innermost brace block containing `pos` (file end at top level)."""
        best = len(self.masked)
        k = bisect.bisect_right(self.blocks, (pos, len(self.masked) + 1))
        # walk back over blocks that open before pos; the innermost containing one
        # is the latest-opening block whose close is past pos.
        for j in range(k - 1, -1, -1):
            o, c = self.blocks[j]
            if c > pos:
                return c - 1
        return best

    def mod_decls(self):
        """Every `mod` declaration: (name, start, end, inline, item-or-None)."""
        by_start = {it.start: it for it in self.items}
        out = []
        for mt in _MOD_DECL.finditer(self.masked):
            inline = mt.group(2) == "{"
            end = _match_close(self.masked, mt.end() - 1) if inline else mt.end()
            out.append((mt.group(1), mt.start(), end, inline, by_start.get(mt.start())))
        return out


def _attr_cfg(a: Attr):
    mt = re.match(r"\s*cfg\s*\((.*)\)\s*$", a.body, re.S)
    return mt.group(1) if mt else None


def _attr_path(it):
    if it is None:
        return None
    for a in it.attrs:
        mt = re.match(r'\s*path\s*=\s*"(.*)"\s*$', a.raw, re.S)
        if mt:
            return mt.group(1)
    return None


def _merge(spans):
    out = []
    for a, b in spans:
        if out and a <= out[-1][1]:
            out[-1] = (out[-1][0], max(out[-1][1], b))
        else:
            out.append((a, b))
    return out


# ---------------------------------------------------------------- module tree


@dataclasses.dataclass
class ModFile:
    path: Path  # absolute
    module: tuple  # module path below the crate root, () for the root
    test: bool  # only compiled under cfg(test)
    via_path: bool  # loaded through #[path]
    included: bool  # pulled in by include!() into the includer's module
    cfg: list  # cfg predicates on its declaration chain (not test)
    syntax: FileSyntax
    scopes: list  # (start, end, module tuple, test) of inline modules, outermost first

    def scope_test(self, pos: int) -> bool:
        return any(a <= pos < b and t for a, b, _, t in self.scopes)

    def module_at(self, pos: int) -> tuple:
        mod = self.module
        for a, b, m, _ in self.scopes:
            if a <= pos < b and len(m) > len(mod):
                mod = m
        return mod


class ModuleTree:
    """Every file the crate compiles, with its module path and test status."""

    def __init__(self, src: Path, root: Path | None = None, bins: bool = True, manifest_dir: Path | None = None):
        """`bins`: also walk `src/bin/*.rs` (a census of the crate's source; not
        for counting one cargo target). `manifest_dir`: what
        `env!("CARGO_MANIFEST_DIR")` is (default: the parent of `src`)."""
        self.src = Path(src).resolve()
        self.manifest_dir = Path(manifest_dir).resolve() if manifest_dir is not None else self.src.parent
        if root is None:
            root = self.src / "lib.rs" if (self.src / "lib.rs").exists() else self.src / "main.rs"
        self.root = Path(root).resolve()
        self.files: list = []  # ModFile, one per compiled copy (include! may repeat a file)
        self._mounted: dict = {}  # Path -> module, for files reached through `mod`
        self.modules: set = {()}  # every module path, inline modules included
        self.missing: list = []  # (declaring file, module, candidates)
        self.duplicates: list = []  # files mounted twice
        self._walk(self.root, (), True, False, False, [])
        if bins and (self.src / "bin").is_dir():
            for f in sorted((self.src / "bin").glob("*.rs")):
                self._walk(f.resolve(), ("<bin:" + f.stem + ">",), True, False, False, [])
                self.modules.add(("<bin:" + f.stem + ">",))

    def _walk(self, path: Path, module: tuple, modrs: bool, test: bool, via_path: bool, cfg: list):
        if path in self._mounted:
            self.duplicates.append((str(path), module, self._mounted[path]))
            return
        self._mounted[path] = module
        self._load(path, module, modrs, test, via_path, cfg, False)

    def _load(self, path: Path, module: tuple, modrs: bool, test: bool, via_path: bool, cfg: list, included: bool):
        text = path.read_text(errors="replace")
        syn = FileSyntax(text)
        test = test or syn.file_test
        mf = ModFile(path, module, test, via_path, included, list(cfg), syn, [])
        self.files.append(mf)
        self.modules.add(module)
        decls = syn.mod_decls()
        inline = [(name, a, b, it) for name, a, b, is_inline, it in decls if is_inline]
        for name, a, b, is_inline, it in decls:
            # inline modules around this declaration, outermost first
            around = [(n2, a2, b2, it2) for n2, a2, b2, it2 in inline if a2 < a and b <= b2]
            around.sort(key=lambda t: t[1])
            sub = tuple(n for n, *_ in around)
            mod = module + sub + (name,)
            item_test = it is not None and it.test
            parent_test = test or any(t[3] is not None and t[3].test for t in around)
            cfgs = list(cfg) + [c for t in around if t[3] is not None for c in t[3].cfg] + (it.cfg if it else [])
            cfgs = [c for c in cfgs if not cfg_is_test_only(c)]
            if is_inline:
                mf.scopes.append((a, b, mod, parent_test or item_test))
                self.modules.add(mod)
                continue
            base = path.parent if modrs else path.parent / path.stem
            for n in sub:
                base = base / n
            explicit = _attr_path(it)
            if explicit is not None:
                pdir = path.parent if not sub else base
                cands = [(pdir / explicit)]
                child_modrs, child_via = True, True
            else:
                cands = [base / f"{name}.rs", base / name / "mod.rs"]
                child_via = False
            found = next((c for c in cands if c.exists()), None)
            if found is None:
                self.missing.append((str(path), mod, [str(c) for c in cands]))
                continue
            if explicit is None:
                child_modrs = found.name == "mod.rs"
            self._walk(found.resolve(), mod, child_modrs, parent_test or item_test, child_via, cfgs)
        mf.scopes.sort(key=lambda s: (s[0], -s[1]))
        for mt in _INCLUDE.finditer(syn.masked):
            close = _match_close(syn.masked, mt.end() - 1)
            arg = syn.text[mt.end() : close - 1]
            lit = re.fullmatch(r'\s*"([^"]*)"\s*,?\s*', arg)
            env = re.fullmatch(
                r'\s*concat!\s*\(\s*env!\s*\(\s*"CARGO_MANIFEST_DIR"\s*\)\s*,\s*"([^"]*)"\s*,?\s*\)\s*,?\s*', arg
            )
            if lit:
                target = path.parent / lit.group(1)
            elif env:
                target = Path(str(self.manifest_dir) + env.group(1))
            else:
                self.missing.append((str(path), module, ["include!(" + " ".join(arg.split()) + ")"]))
                continue
            if not target.exists():
                self.missing.append((str(path), module, [str(target)]))
                continue
            pos = mt.start()
            self._load(
                target.resolve(), mf.module_at(pos), True, test or syn.is_test(pos) or mf.scope_test(pos), via_path, cfg, True
            )

    def unreached(self):
        """`.rs` files under src that no `mod` declaration reaches."""
        seen = {f.path for f in self.files}
        out = []
        for r, _, fs in os.walk(self.src):
            for f in fs:
                p = (Path(r) / f).resolve()
                if f.endswith(".rs") and p not in seen:
                    out.append(p)
        return sorted(out)

    def rel(self, p: Path) -> str:
        try:
            return str(Path(p).relative_to(self.src))
        except ValueError:
            return os.path.relpath(p, self.src)

    def resolve(self, parts: tuple):
        """Split an absolute path into (longest known module, rest)."""
        for k in range(len(parts), -1, -1):
            if parts[:k] in self.modules:
                return parts[:k], parts[k:]
        return (), parts
