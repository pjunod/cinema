"""Edge-level module census of a Rust crate (plurxd by default).

A *node* is a module path cut to `--depth` segments (default 1: the top-level
modules, the unit census.py used). An *edge* A -> B exists when code in A names
an item of B. Every reference is found from the source text, not by compiling:

* a written path: `crate::B::x::Item`, `super::…` and `self::…` resolved
  against the module the text sits in (inline `mod` blocks included), and
  `$crate::…` in macros. In the crate root a bare `B::…` counts too.
* every leaf of a `use` tree (`use crate::{B::X, C::{Y, Z as W}}`), counted as
  an *import*; each later use of the imported name in the importing block (or
  the rest of the file, for a top-level `use`) counts as a *use site*, and a
  `Name::more` chain after an imported module extends the item it names.
* `use …::*` is counted as a *glob*: its use sites cannot be seen.

`refs` = written paths outside `use` + use sites. `items` = the distinct items
(path below the target module) named by any of them, imports included.
Everything is split into prod and test by `cfg(test)` (rust.py).

Explicit crate-root imports are resolved before constructing module edges.
An alias of a local item follows its target. An alias of an external item is
reported separately. A root definition, unresolved name, or root glob keeps
its edge to the root.

Known limits: names brought in by a glob are not resolved, re-exports below
the root are attributed to the re-exporting module, and a use site shadowed
by a local of the same name still counts.
"""

from __future__ import annotations

import bisect
import collections
import json
import re
import subprocess
import sys
from pathlib import Path

from .rust import ModuleTree, cfg_is_test_only

MEDIA_CORE = ("transcode", "vodserve", "playback_control", "media_sessions", "http", "state")
SCHEMA = 2

_PATH_START = re.compile(r"(?<![\w:$])(\$crate|crate|super|self)(\s*::\s*)")
_USE = re.compile(r"(?<![\w$])use\s+")
_IDENT = re.compile(r"(?:r#)?([A-Za-z_][A-Za-z0-9_]*)")
_SEP = re.compile(r"\s*::\s*")
_WSRE = re.compile(r"\s*")
_ROOT_ITEM = re.compile(
    r"(?<![\w$])(?:fn|struct|enum|trait|type|static(?:\s+mut)?|union|macro_rules!"
    r"|const(?!\s+(?:fn|unsafe|extern|async)\b))\s+(?:r#)?([A-Za-z_]\w*)"
)


def _parse_tree(m: str, i: int):
    """Parse a use tree / path suffix at `i`.

    Returns (leaves, end) where each leaf is (segments, alias) and alias is
    None for a plain path, '*' for a glob, or the imported local name.
    """
    leaves = []
    segs: list = []
    while True:
        i = _WSRE.match(m, i).end()
        if m.startswith("{", i):
            depth_end = _close(m, i)
            inner = m[i + 1 : depth_end - 1]
            for part in _split_top(inner):
                sub, _ = _parse_tree(part, 0)
                for s2, alias in sub:
                    if s2 == ["self"]:
                        leaves.append((list(segs), alias if alias not in (None, "self") else (segs[-1] if segs else None)))
                    else:
                        leaves.append((segs + s2, alias))
            return leaves, depth_end
        if m.startswith("*", i):
            leaves.append((segs, "*"))
            return leaves, i + 1
        mt = _IDENT.match(m, i)
        if not mt:
            break
        segs.append(mt.group(1))
        i = mt.end()
        sep = _SEP.match(m, i)
        if sep and not m.startswith("<", sep.end()):
            i = sep.end()
            continue
        break
    alias = None
    am = re.compile(r"\s+as\s+(?:r#)?([A-Za-z_]\w*)").match(m, i)
    if am:
        alias = am.group(1)
        i = am.end()
    elif segs:
        alias = segs[-1]
    leaves.append((segs, alias))
    return leaves, i


def _close(m: str, i: int) -> int:
    depth = 0
    for j in range(i, len(m)):
        c = m[j]
        if c == "{":
            depth += 1
        elif c == "}":
            depth -= 1
            if depth == 0:
                return j + 1
    return len(m)


def _split_top(inner: str):
    parts, depth, start = [], 0, 0
    for j, c in enumerate(inner):
        if c in "{(<":
            depth += 1
        elif c in "})>":
            depth -= 1
        elif c == "," and depth == 0:
            parts.append(inner[start:j])
            start = j + 1
    parts.append(inner[start:])
    return [p for p in parts if p.strip()]


class Census:
    def __init__(self, src: Path, depth: int = 1, root: Path | None = None):
        self.tree = ModuleTree(src, root)
        self.depth = depth
        self.top = {m[0] for m in self.tree.modules if m}
        # edge key (from, to) -> counters
        self.edges = collections.defaultdict(lambda: collections.Counter())
        # (from, to) -> item -> Counter(prod_refs, test_refs, prod_imports, ...)
        self.items = collections.defaultdict(lambda: collections.defaultdict(collections.Counter))
        # (from, alias, external crate) -> counters, excluded from module SCCs
        self.external_root_edges = collections.defaultdict(collections.Counter)
        self.lines = collections.Counter()
        self.test_lines = collections.Counter()
        self.files = collections.Counter()
        self.appstate = collections.defaultdict(collections.Counter)
        self.appstate_files = collections.defaultdict(set)
        self.root_bindings = self._root_bindings()
        for mf in self.tree.files:
            self._scan(mf)

    def node(self, module: tuple) -> str:
        if not module:
            return "<root>"
        return "::".join(module[: self.depth])

    # ------------------------------------------------------------ scanning
    def _root_bindings(self):
        """Collect explicit root names by configuration. None is a local definition."""
        prod, test = collections.defaultdict(set), collections.defaultdict(set)
        for mf in self.tree.files:
            if mf.module:
                continue
            syn = mf.syntax
            masked = syn.masked
            prod_only = [
                item for item in syn.items
                if any(cfg_is_test_only(f"not({cfg})") for cfg in item.cfg)
            ]

            def add(pos, name, origin):
                if mf.test or syn.is_test(pos):
                    test[name].add(origin)
                else:
                    prod[name].add(origin)
                    if not any(item.start <= pos < item.end for item in prod_only):
                        test[name].add(origin)

            for item in _ROOT_ITEM.finditer(masked):
                if syn.scope_end(item.start()) == len(masked):
                    add(item.start(), item.group(1), None)
            for use in _USE.finditer(masked):
                if syn.scope_end(use.start()) != len(masked):
                    continue
                start = use.end()
                leading = _SEP.match(masked, start)
                leaves, _ = _parse_tree(masked, leading.end() if leading else start)
                for segments, alias in leaves:
                    if segments and alias not in (None, "_", "*"):
                        origin = (("::",) if leading else ()) + tuple(segments)
                        add(use.start(), alias, origin)
        return {False: prod, True: test}

    def _resolve_root(self, absolute, test):
        """Return the local path or the crate behind an explicit external alias."""
        bindings = self.root_bindings[test]
        path = absolute
        seen = set()
        while path and path[0] not in self.top:
            name = path[0]
            if name in seen:
                return absolute, None
            origins = bindings.get(name, ())
            if len(origins) != 1 or None in origins:
                break
            seen.add(name)
            (origin,) = origins
            head = origin[0]
            if head == "::":
                return None, origin[1]
            if head in ("crate", "$crate", "self"):
                path = origin[1:] + path[1:]
            elif head in self.top or (head != name and head in bindings):
                path = origin + path[1:]
            else:
                return None, head
        return path, None

    def _absolute(self, mf, pos: int, head: str, segs: list):
        here = mf.module_at(pos)
        if head in ("crate", "$crate"):
            return tuple(segs)
        if head == "self":
            return here + tuple(segs)
        # super: count the chain
        up = 1
        while segs and segs[0] == "super":
            up += 1
            segs = segs[1:]
        if up > len(here):
            return None
        return here[: len(here) - up] + tuple(segs)

    def _record(self, mf, pos: int, absolute, kind: str):
        if absolute is None:
            return
        test = mf.test or mf.syntax.is_test(pos) or mf.scope_test(pos)
        side = "test" if test else "prod"
        src = self.node(mf.module_at(pos))
        resolved, external = self._resolve_root(tuple(absolute), test)
        if external is not None:
            self.external_root_edges[(src, absolute[0], external)][f"{side}_{kind}"] += 1
            return
        target, rest = self.tree.resolve(resolved)
        dst = self.node(target)
        if src == dst:
            return
        self.edges[(src, dst)][f"{side}_{kind}"] += 1
        below = target[self.depth :] if len(target) > self.depth else ()
        # the item is the first segment below a module: `Type`, not `Type::Variant`
        item = "::".join(below + tuple(rest[:1])) or "(module)"
        self.items[(src, dst)][item][f"{side}_{kind}"] += 1

    def _scan(self, mf):
        syn = mf.syntax
        m = syn.masked
        node = self.node(mf.module)
        self.files[node] += 1
        self.lines[node] += syn.line_count()
        self.test_lines[node] += syn.line_count() if mf.test else syn.test_line_count()
        for mt in re.finditer(r"\bAppState\b", m):
            test = mf.test or syn.is_test(mt.start()) or mf.scope_test(mt.start())
            self.appstate[self.node(mf.module_at(mt.start()))]["test" if test else "prod"] += 1
            self.appstate_files[self.node(mf.module_at(mt.start()))].add(self.tree.rel(mf.path))

        use_spans = []
        imported = []  # (local name, absolute path, scope start, scope end)
        for ut in _USE.finditer(m):
            start = ut.end()
            leaves, end = _parse_tree(m, start)
            semi = m.find(";", end)
            use_spans.append((ut.start(), semi + 1 if semi >= 0 else end))
            for segs, alias in leaves:
                if not segs:
                    continue
                head = segs[0]
                here = mf.module_at(ut.start())
                if head in ("crate", "$crate", "self", "super"):
                    absolute = self._absolute(mf, ut.start(), head, segs[1:])
                elif not here and head in self.top:
                    absolute = tuple(segs)
                else:
                    # `use child::x` names a submodule of the current module
                    cand = here + (head,)
                    absolute = tuple(cand) + tuple(segs[1:]) if cand in self.tree.modules else None
                if absolute is None:
                    continue
                if alias == "*":
                    self._record(mf, ut.start(), absolute, "globs")
                    continue
                self._record(mf, ut.start(), absolute, "imports")
                if alias and alias != "_":
                    imported.append((alias, absolute, use_spans[-1][1], syn.scope_end(ut.start())))
        use_starts = [a for a, _ in use_spans]

        def in_use(pos):
            k = bisect.bisect_right(use_starts, pos) - 1
            return k >= 0 and use_spans[k][0] <= pos < use_spans[k][1]

        # written paths outside `use`
        for pt in _PATH_START.finditer(m):
            if in_use(pt.start()):
                continue
            leaves, _ = _parse_tree(m, pt.end())
            for segs, alias in leaves:
                absolute = self._absolute(mf, pt.start(), pt.group(1), segs)
                self._record(mf, pt.start(), absolute, "paths")
        if not mf.module:
            for pt in re.finditer(r"(?<![\w:$])([A-Za-z_]\w*)\s*::\s*", m):
                if pt.group(1) in self.top and not in_use(pt.start()):
                    leaves, _ = _parse_tree(m, pt.start())
                    for segs, _a in leaves:
                        self._record(mf, pt.start(), tuple(segs), "paths")

        # use sites of imported names
        for name, absolute, start, end in imported:
            for nt in re.finditer(r"(?<![\w$])" + re.escape(name) + r"\b", m[start:end]):
                pos = start + nt.start()
                before = m[max(0, pos - 2) : pos]
                if before.endswith("::") or before.endswith(".") or in_use(pos):
                    continue
                tail = _SEP.match(m, pos + len(name))
                full = absolute
                if tail and not m.startswith("<", tail.end()):
                    leaves, _ = _parse_tree(m, tail.end())
                    if leaves and leaves[0][0]:
                        full = tuple(absolute) + tuple(leaves[0][0])
                self._record(mf, pos, full, "uses")

    # ------------------------------------------------------------ results
    def edge_rows(self):
        rows = []
        for (a, b), c in self.edges.items():
            items = self.items[(a, b)]
            prod_items = sorted(i for i, ic in items.items() if any(ic[k] for k in ic if k.startswith("prod_")))
            test_items = sorted(i for i, ic in items.items() if any(ic[k] for k in ic if k.startswith("test_")))
            rows.append(
                {
                    "from": a,
                    "to": b,
                    "prod_refs": c["prod_paths"] + c["prod_uses"],
                    "test_refs": c["test_paths"] + c["test_uses"],
                    "prod_imports": c["prod_imports"],
                    "test_imports": c["test_imports"],
                    "prod_globs": c["prod_globs"],
                    "test_globs": c["test_globs"],
                    "prod_items": len(prod_items),
                    "test_items": len(test_items),
                }
            )
        rows.sort(key=lambda r: (-(r["prod_refs"] + r["prod_imports"]), r["from"], r["to"]))
        return rows

    def graph(self, with_test: bool, without_root: bool = False):
        g = {n: set() for n in self.lines if not (without_root and n == "<root>")}
        for (a, b), c in self.edges.items():
            if without_root and "<root>" in (a, b):
                continue
            prod = any(c[k] for k in c if k.startswith("prod_"))
            test = any(c[k] for k in c if k.startswith("test_"))
            if prod or (with_test and test):
                g.setdefault(a, set()).add(b)
                g.setdefault(b, set())
        return g

    def sccs(self, with_test: bool, without_root: bool = False):
        return _tarjan(self.graph(with_test, without_root))

    def item_table(self, a: str, b: str):
        out = []
        for item, ic in sorted(self.items[(a, b)].items()):
            out.append(
                {
                    "item": item,
                    "prod": ic["prod_paths"] + ic["prod_uses"] + ic["prod_imports"] + ic["prod_globs"],
                    "test": ic["test_paths"] + ic["test_uses"] + ic["test_imports"] + ic["test_globs"],
                }
            )
        out.sort(key=lambda r: (-r["prod"], -r["test"], r["item"]))
        return out

    def to_json(self, commit: str | None = None):
        def scc_block(with_test, without_root=False):
            comps = sorted(self.sccs(with_test, without_root), key=len, reverse=True)
            big = comps[0] if comps else []
            return {
                "largest": {
                    "modules": len(big),
                    "lines": sum(self.lines[x] for x in big),
                    "prod_lines": sum(self.lines[x] - self.test_lines[x] for x in big),
                    "members": sorted(big),
                },
                "other_nontrivial": [sorted(c) for c in comps[1:] if len(c) > 1],
            }

        core = [n for n in MEDIA_CORE if n in self.lines] if self.depth == 1 else []
        return {
            "schema": SCHEMA,
            "commit": commit,
            "src": str(self.tree.src),
            "root": self.tree.rel(self.tree.root),
            "depth": self.depth,
            "totals": {
                "files": len(self.tree.files),
                "modules": len(self.tree.modules),
                "lines": sum(self.lines.values()),
                "test_lines": sum(self.test_lines.values()),
            },
            "nodes": {
                n: {"files": self.files[n], "lines": self.lines[n], "test_lines": self.test_lines[n]}
                for n in sorted(self.lines)
            },
            "scc": {
                "prod": scc_block(False),
                "prod_and_test": scc_block(True),
                "prod_without_root": scc_block(False, True),
            },
            "edges": self.edge_rows(),
            "external_root_edges": [
                {
                    "from": src,
                    "alias": alias,
                    "crate": external,
                    "prod_refs": counts["prod_paths"] + counts["prod_uses"],
                    "prod_imports": counts["prod_imports"],
                    "prod_globs": counts["prod_globs"],
                    "test_refs": counts["test_paths"] + counts["test_uses"],
                    "test_imports": counts["test_imports"],
                    "test_globs": counts["test_globs"],
                }
                for (src, alias, external), counts in sorted(self.external_root_edges.items())
            ],
            "items": {f"{a} -> {b}": self.item_table(a, b) for (a, b) in sorted(self.items)},
            "media_core": core,
            "http_importers": sorted(
                (r for r in self.edge_rows() if r["to"].split("::")[0] == "http" and r["from"].split("::")[0] != "http"),
                key=lambda r: (-(r["prod_refs"] + r["prod_imports"]), r["from"]),
            ),
            "appstate": {
                n: {"prod": c["prod"], "test": c["test"], "files": len(self.appstate_files[n])}
                for n, c in sorted(self.appstate.items(), key=lambda kv: (-kv[1]["prod"], kv[0]))
            },
            "unresolved": [{"file": f, "module": "::".join(m), "tried": c} for f, m, c in self.tree.missing],
        }


def _tarjan(g):
    sys.setrecursionlimit(max(10000, sys.getrecursionlimit()))
    index, low, stack, on, out = {}, {}, [], set(), []
    counter = [0]

    def visit(v):
        index[v] = low[v] = counter[0]
        counter[0] += 1
        stack.append(v)
        on.add(v)
        for w in sorted(g.get(v, ())):
            if w not in index:
                visit(w)
                low[v] = min(low[v], low[w])
            elif w in on:
                low[v] = min(low[v], index[w])
        if low[v] == index[v]:
            comp = []
            while True:
                w = stack.pop()
                on.discard(w)
                comp.append(w)
                if w == v:
                    break
            out.append(comp)

    for v in sorted(g):
        if v not in index:
            visit(v)
    return out


# ------------------------------------------------------------------ reports


def markdown(data: dict, item_limit: int = 0) -> str:
    t = data["totals"]
    L = []
    L.append(f"# plurxd edge-level census ({data['commit'] or 'working tree'})\n")
    L.append(
        f"Root `{data['root']}`, node depth {data['depth']}. {t['files']} compiled files "
        f"({t['lines']:,} lines, {t['test_lines']:,} of them test-only), {t['modules']} modules.\n"
    )
    L.append("Generated by `scripts/plurxd-split census`; definitions in `scripts/plurxd_split/census.py`.\n")
    L.append(
        "Local module edges follow explicit root aliases to their targets. "
        "References through external root aliases appear in `external_root_edges` in census.json.\n"
    )
    for key, label in (
        ("prod", "production edges only"),
        ("prod_and_test", "production + test edges"),
        ("prod_without_root", "production edges, crate root left out (census.py's view)"),
    ):
        s = data["scc"][key]
        b = s["largest"]
        L.append(f"## Largest SCC, {label}\n")
        L.append(f"{b['modules']} modules, {b['lines']:,} lines ({b['prod_lines']:,} outside cfg(test)).\n")
        L.append("Members: " + ", ".join(f"`{x}`" for x in b["members"]) + "\n")
        if s["other_nontrivial"]:
            L.append("Other cycles: " + "; ".join(", ".join(c) for c in s["other_nontrivial"]) + "\n")
    only_test = sorted(set(data["scc"]["prod_and_test"]["largest"]["members"]) - set(data["scc"]["prod"]["largest"]["members"]))
    L.append(f"In the SCC only through test edges: {', '.join(only_test) or 'none'}\n")
    core = data["media_core"]
    if core:
        edges = {(r["from"], r["to"]): r for r in data["edges"]}
        L.append("## Media core: production refs / distinct items (row imports column)\n")
        L.append("| from \\ to | " + " | ".join(core) + " |")
        L.append("|---" * (len(core) + 1) + "|")
        for a in core:
            cells = []
            for b in core:
                r = edges.get((a, b))
                cells.append("·" if a == b else (f"{r['prod_refs']}/{r['prod_items']}" if r and (r["prod_refs"] or r["prod_items"]) else ""))
            L.append(f"| **{a}** | " + " | ".join(cells) + " |")
        L.append("\nTest-only: same table for cfg(test) code.\n")
        L.append("| from \\ to | " + " | ".join(core) + " |")
        L.append("|---" * (len(core) + 1) + "|")
        for a in core:
            cells = []
            for b in core:
                r = edges.get((a, b))
                cells.append("·" if a == b else (f"{r['test_refs']}/{r['test_items']}" if r and (r["test_refs"] or r["test_items"]) else ""))
            L.append(f"| **{a}** | " + " | ".join(cells) + " |")
        L.append("\n## Media core item lists\n")
        L.append("Per edge, every item named (prod count / test count; counts are refs + imports).\n")
        for a in core:
            for b in core:
                key = f"{a} -> {b}"
                rows = data["items"].get(key)
                if a == b or not rows:
                    continue
                r = edges[(a, b)]
                L.append(f"### {a} -> {b} — prod {r['prod_refs']} refs / {r['prod_items']} items; test {r['test_refs']} / {r['test_items']}\n")
                shown = rows if not item_limit else rows[:item_limit]
                L.append("| item | prod | test |\n|---|---:|---:|")
                for it in shown:
                    L.append(f"| `{it['item']}` | {it['prod']} | {it['test']} |")
                if len(shown) < len(rows):
                    L.append(f"| … {len(rows) - len(shown)} more in census.json | | |")
                L.append("")
    L.append("## Modules that import http\n")
    L.append("| module | prod refs | prod items | prod imports | test refs | test items |\n|---|---:|---:|---:|---:|---:|")
    agg = collections.defaultdict(collections.Counter)
    for r in data["http_importers"]:
        k = r["from"]
        for f in ("prod_refs", "prod_items", "prod_imports", "test_refs", "test_items"):
            agg[k][f] += r[f]
    for k, c in sorted(agg.items(), key=lambda kv: (-(kv[1]["prod_refs"] + kv[1]["prod_imports"]), kv[0])):
        L.append(f"| {k} | {c['prod_refs']} | {c['prod_items']} | {c['prod_imports']} | {c['test_refs']} | {c['test_items']} |")
    L.append("\n## Modules that name AppState\n")
    L.append("| module | prod mentions | test mentions | files |\n|---|---:|---:|---:|")
    for k, c in data["appstate"].items():
        L.append(f"| {k} | {c['prod']} | {c['test']} | {c['files']} |")
    if data["unresolved"]:
        L.append("\n## Unresolved module or include declarations\n")
        for u in data["unresolved"]:
            L.append(f"- {u['file']}: {u['module']} tried {u['tried']}")
    return "\n".join(L) + "\n"


def edges_tsv(data: dict) -> str:
    cols = ["from", "to", "prod_refs", "prod_items", "prod_imports", "prod_globs", "test_refs", "test_items", "test_imports", "test_globs"]
    return "\n".join(["\t".join(cols)] + ["\t".join(str(r[c]) for c in cols) for r in data["edges"]]) + "\n"


def compare(old: dict, new: dict) -> str:
    """The delta a split PR reports: SCC, media-core edges and items, http/AppState."""
    L = [f"# Census delta {old.get('commit') or 'baseline'} -> {new.get('commit') or 'working tree'}\n"]
    if old.get("depth") != new.get("depth"):
        L.append(f"WARNING: depth differs ({old.get('depth')} vs {new.get('depth')}); compare like with like.\n")
    if old.get("schema") != new.get("schema"):
        L.append("WARNING: census schemas differ; deltas may include changes in root alias resolution.\n")
    for key in ("prod", "prod_and_test", "prod_without_root"):
        if key not in old["scc"] or key not in new["scc"]:
            continue
        a, b = old["scc"][key]["largest"], new["scc"][key]["largest"]
        L.append(
            f"- largest SCC ({key}): {a['modules']} -> {b['modules']} modules "
            f"({b['modules'] - a['modules']:+d}), {a['lines']:,} -> {b['lines']:,} lines ({b['lines'] - a['lines']:+,d})"
        )
        left = sorted(set(a["members"]) - set(b["members"]))
        joined = sorted(set(b["members"]) - set(a["members"]))
        if left:
            L.append(f"  - left the SCC: {', '.join(left)}")
        if joined:
            L.append(f"  - joined the SCC: {', '.join(joined)}")
    oe = {(r["from"], r["to"]): r for r in old["edges"]}
    ne = {(r["from"], r["to"]): r for r in new["edges"]}

    def live(r):
        return r and (r["prod_refs"] or r["prod_imports"] or r["prod_globs"])

    gone = sorted(k for k in oe if live(oe[k]) and not live(ne.get(k)))
    born = sorted(k for k in ne if live(ne[k]) and not live(oe.get(k)))
    L.append(f"- production edges: {sum(1 for r in oe.values() if live(r))} -> {sum(1 for r in ne.values() if live(r))}")
    if gone:
        L.append("  - removed: " + ", ".join(f"{a}->{b}" for a, b in gone))
    if born:
        L.append("  - added: " + ", ".join(f"{a}->{b}" for a, b in born))
    core = new.get("media_core") or old.get("media_core") or []
    rows = []
    for a in core:
        for b in core:
            if a == b:
                continue
            o, n = oe.get((a, b)), ne.get((a, b))
            op, oi = (o["prod_refs"], o["prod_items"]) if o else (0, 0)
            np_, ni = (n["prod_refs"], n["prod_items"]) if n else (0, 0)
            if (op, oi) != (np_, ni):
                oitems = {r["item"] for r in old["items"].get(f"{a} -> {b}", []) if r["prod"]}
                nitems = {r["item"] for r in new["items"].get(f"{a} -> {b}", []) if r["prod"]}
                rows.append((a, b, op, oi, np_, ni, sorted(oitems - nitems), sorted(nitems - oitems)))
    if rows:
        L.append("\n## Media-core production edges that changed (refs/items)\n")
        for a, b, op, oi, np_, ni, gone_i, new_i in rows:
            L.append(f"- {a} -> {b}: {op}/{oi} -> {np_}/{ni}")
            if gone_i:
                L.append("  - no longer named: " + ", ".join(f"`{x}`" for x in gone_i))
            if new_i:
                L.append("  - newly named: " + ", ".join(f"`{x}`" for x in new_i))
    else:
        L.append("- media-core production edges: unchanged")

    def http_from(d):
        c = collections.Counter()
        for r in d["http_importers"]:
            c[r["from"]] += r["prod_refs"] + r["prod_imports"]
        return c

    oh, nh = http_from(old), http_from(new)
    L.append(f"- modules importing http (prod): {sum(1 for v in oh.values() if v)} -> {sum(1 for v in nh.values() if v)}")
    for k in sorted(set(oh) | set(nh)):
        if oh[k] != nh[k]:
            L.append(f"  - {k}: {oh[k]} -> {nh[k]}")
    oa = {k: v["prod"] for k, v in old["appstate"].items()}
    na = {k: v["prod"] for k, v in new["appstate"].items()}
    L.append(f"- AppState prod mentions: {sum(oa.values())} -> {sum(na.values())}")
    for k in sorted(set(oa) | set(na)):
        if oa.get(k, 0) != na.get(k, 0):
            L.append(f"  - {k}: {oa.get(k, 0)} -> {na.get(k, 0)}")
    return "\n".join(L) + "\n"


def git_commit(path: Path):
    try:
        out = subprocess.run(["git", "-C", str(path), "rev-parse", "HEAD"], capture_output=True, text=True, check=True)
        dirty = subprocess.run(["git", "-C", str(path), "status", "--porcelain", "--", "."], capture_output=True, text=True).stdout
        return out.stdout.strip() + ("+dirty" if dirty.strip() else "")
    except (OSError, subprocess.CalledProcessError):
        return None


def run(args) -> int:
    src = Path(args.src)
    old = json.loads(Path(args.compare).read_text()) if args.compare else None
    if old is not None and old.get("depth") != args.depth:
        print(
            f"census --compare: the baseline was taken at --depth {old.get('depth')}, this run is --depth {args.depth}; "
            "nodes differ, so the delta would be wrong. Rerun with the baseline's depth.",
            file=sys.stderr,
        )
        return 2
    census = Census(src, depth=args.depth)
    data = census.to_json(git_commit(src))
    out = Path(args.out) if args.out else None
    if out:
        out.mkdir(parents=True, exist_ok=True)
        (out / "census.json").write_text(json.dumps(data, indent=1, sort_keys=True) + "\n")
        (out / "census.md").write_text(markdown(data, args.item_limit))
        (out / "edges.tsv").write_text(edges_tsv(data))
    if old is not None:
        delta = compare(old, data)
        if out:
            (out / "delta.md").write_text(delta)
        sys.stdout.write(delta)
    elif not out:
        sys.stdout.write(markdown(data, args.item_limit))
    else:
        b = data["scc"]["prod"]["largest"]
        print(f"wrote {out}/census.json, census.md, edges.tsv; prod SCC {b['modules']} modules, {b['lines']:,} lines")
    return 0
