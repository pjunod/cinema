"""The `cfg(test)` helpers one subsystem's code uses from another's.

A helper is anything that compiles only under `cfg(test)` (rust.py's test
spans and test-only files): a free item (fn, struct, enum, const, static,
type, trait, macro), or an associated function in a test-only `impl` block or
marked test-only inside an ordinary one (`AppState::for_test()`).

Uses come from the census scan (written paths, imports, use sites) at full
depth, so `Type::helper` is seen, plus a name search for test-only associated
functions called as methods (`.helper(`) and for test-only macros
(`helper!`), in the code of other subsystems. A method name that is also
defined outside test code is not searched (`new`, `clone`, …): it would match
production calls.

Moving a helper's subsystem into another crate breaks every other subsystem
that uses it (a `cfg(test)` item is not compiled into a dependency's test
build), so each needs a home both sides can see, such as a test-support crate
or a `test-support` feature.
"""

from __future__ import annotations

import collections
import json
import re
import sys
from pathlib import Path

from .census import Census
from .rust import _match_close

_DEF = re.compile(
    r"(?<![\w$])(?:pub\s*(?:\([^)]*\))?\s*)?(?:(?:async|unsafe|const|extern\s*(?:\"[^\"]*\")?)\s+)*"
    r"(fn|struct|enum|trait|type|const|static|union|macro_rules!)\s+(?:r#)?([A-Za-z_]\w*)"
)
_IMPL = re.compile(r"(?<![\w$])impl\b")
_CALL = re.compile(r"\.\s*([A-Za-z_]\w*)\s*(?:::<[^>]*>)?\s*\(")


def _impl_type(header: str):
    """The self type's last path segment of an `impl … {` header."""
    h = re.sub(r"<[^<>]*>", "", re.sub(r"<[^<>]*>", "", re.sub(r"<[^<>]*>", "", header)))
    h = h.split(" where ")[0]
    if re.search(r"\bfor\b", h):
        h = re.split(r"\bfor\b", h)[-1]
    names = re.findall(r"[A-Za-z_]\w*", h.replace("impl", " ", 1))
    return names[-1] if names else None


class _FullCensus(Census):
    """Census that also keeps each reference's full target and position."""

    def __init__(self, src, root=None):
        self.full = collections.defaultdict(collections.Counter)
        self.full_files = collections.defaultdict(lambda: collections.defaultdict(set))
        super().__init__(src, depth=1, root=root)

    def _record(self, mf, pos, absolute, kind):
        super()._record(mf, pos, absolute, kind)
        if absolute is None:
            return
        target, rest = self.tree.resolve(tuple(absolute))
        src = self.node(mf.module_at(pos))
        if src == self.node(target) or not rest:
            return
        test = mf.test or mf.syntax.is_test(pos) or mf.scope_test(pos)
        key = (target, tuple(rest[:2]))
        self.full[key][src] += 1
        self.full_files[key][src].add(f"{self.tree.rel(mf.path)}:{mf.syntax.line_of(pos)}" + ("" if test else " (prod)"))


def inventory(src: Path, root: Path | None = None):
    c = _FullCensus(src, root)
    tree = c.tree
    free = {}  # (module, name) -> def
    assoc = {}  # (type, name) -> def
    prod_names = set()  # associated fn names defined outside test code
    prod_free = set()  # (module, name) defined outside test code (cfg variants)
    prod_assoc = set()  # (type, name) defined outside test code
    prod_calls = set()  # names called as methods somewhere in production code
    for mf in tree.files:
        syn = mf.syntax
        m = syn.masked

        def test_at(pos):
            return mf.test or syn.is_test(pos) or mf.scope_test(pos)

        impls = []
        for it in _IMPL.finditer(m):
            brace = m.find("{", it.end())
            semi = m.find(";", it.end())
            if brace < 0 or (0 <= semi < brace):
                continue
            ty = _impl_type(m[it.start() : brace])
            if ty:
                impls.append((it.start(), _match_close(m, brace), ty, test_at(it.start())))
        for dt in _DEF.finditer(m):
            pos = dt.start(1)
            kind, name = dt.group(1), dt.group(2)
            inside = [i for i in impls if i[0] < pos < i[1]]
            inside.sort(key=lambda i: i[0])
            vis = "pub(crate)" if "pub(crate)" in dt.group(0) else ("pub" if dt.group(0).lstrip().startswith("pub") else "private")
            where = f"{tree.rel(mf.path)}:{syn.line_of(pos)}"
            node = c.node(mf.module_at(pos))
            if inside and kind in ("fn", "const", "type"):
                ty = inside[-1][2]
                if test_at(pos):
                    assoc.setdefault((ty, name), {"kind": "assoc " + kind, "type": ty, "name": name, "node": node, "module": "::".join(mf.module_at(pos)), "where": where, "vis": vis})
                else:
                    prod_names.add(name)
                    prod_assoc.add((ty, name))
                continue
            key = (mf.module_at(pos), name)
            if test_at(pos):
                free.setdefault(key, {"kind": kind.rstrip("!"), "name": name, "node": node, "module": "::".join(key[0]), "where": where, "vis": vis})
            else:
                prod_free.add(key)
        for mt in _CALL.finditer(m):
            if not test_at(mt.start()):
                prod_calls.add(mt.group(1))
    for key in list(free):
        if key in prod_free:  # a cfg(test) and a cfg(not(test)) variant: not a test-only item
            del free[key]
    for key in list(assoc):
        if key in prod_assoc:
            del assoc[key]

    users = collections.defaultdict(lambda: collections.defaultdict(collections.Counter))  # helper id -> node -> Counter
    sites = collections.defaultdict(lambda: collections.defaultdict(set))
    for (target, rest), per in c.full.items():
        name = rest[0]
        hid = None
        if (target, name) in free:
            hid = ("free", target, name)
        elif len(rest) > 1 and (name, rest[1]) in assoc:
            hid = ("assoc", name, rest[1])
        if hid is None:
            continue
        owner = free[(target, name)]["node"] if hid[0] == "free" else assoc[(name, rest[1])]["node"]
        for node, n in per.items():
            if node != owner:
                users[hid][node]["path"] += n
                sites[hid][node] |= c.full_files[(target, rest)][node]
    # method calls and macro calls by name, in other subsystems
    # A test-only method cannot be called from production code, so a name that
    # production code calls as a method belongs to some other type (std's
    # `expect`, `is_ok`, …) and would only match noise.
    searched = {k: v for k, v in assoc.items() if v["kind"] == "assoc fn" and k[1] not in prod_names and k[1] not in prod_calls}
    macros = {k: v for k, v in free.items() if v["kind"] == "macro_rules"}
    if searched or macros:
        meth = re.compile(r"\.\s*(" + "|".join(sorted({re.escape(k[1]) for k in searched}) or ["$^"]) + r")\s*(?:::<[^>]*>)?\s*\(")
        mac = re.compile(r"(?<![\w$])(" + "|".join(sorted({re.escape(k[1]) for k in macros}) or ["$^"]) + r")!")
        by_name = collections.defaultdict(list)
        for k, v in searched.items():
            by_name[k[1]].append(k)
        for mf in tree.files:
            syn = mf.syntax
            for rx, table, tag in ((meth, by_name, "method"), (mac, None, "macro")):
                for mt in rx.finditer(syn.masked):
                    pos = mt.start(1)
                    node = c.node(mf.module_at(pos))
                    test = mf.test or syn.is_test(pos) or mf.scope_test(pos)
                    site = f"{tree.rel(mf.path)}:{syn.line_of(pos)}" + ("" if test else " (prod)")
                    if tag == "method":
                        keys = table[mt.group(1)]
                        if len(keys) != 1:
                            continue  # ambiguous name: two types define it
                        k = keys[0]
                        if assoc[k]["node"] == node:
                            continue
                        hid = ("assoc", k[0], k[1])
                    else:
                        cands = [k for k in macros if k[1] == mt.group(1)]
                        if len(cands) != 1 or macros[cands[0]]["node"] == node:
                            continue
                        hid = ("free", cands[0][0], cands[0][1])
                    users[hid][node][tag] += 1
                    sites[hid][node].add(site)
    rows = []
    for hid, per in users.items():
        d = free[(hid[1], hid[2])] if hid[0] == "free" else assoc[(hid[1], hid[2])]
        label = f"{d['module']}::{d['name']}" if hid[0] == "free" else f"{d['module']}::{d['type']}::{d['name']}"
        rows.append(
            {
                "helper": label,
                "kind": d["kind"],
                "visibility": d["vis"],
                "defined_in": d["node"],
                "where": d["where"],
                "used_by": {n: sum(cnt.values()) for n, cnt in sorted(per.items())},
                "sites": {n: sorted(s)[:20] for n, s in sorted(sites[hid].items())},
                "prod_sites": sum(1 for s in sites[hid].values() for x in s if x.endswith("(prod)")),
            }
        )
    rows.sort(key=lambda r: (-len(r["used_by"]), -sum(r["used_by"].values()), r["helper"]))
    pairs = collections.Counter()
    for r in rows:
        for n, k in r["used_by"].items():
            pairs[(r["defined_in"], n)] += 1
    return {
        "schema": 1,
        "test_only_items": len(free) + len(assoc),
        "test_only_pub_crate_fns": sum(1 for d in list(free.values()) + list(assoc.values()) if d["kind"] in ("fn", "assoc fn") and d["vis"] == "pub(crate)"),
        "cross_subsystem_helpers": len(rows),
        "pairs": [{"defined_in": a, "used_by": b, "helpers": n} for (a, b), n in pairs.most_common()],
        "helpers": rows,
    }


def markdown(data, commit=None) -> str:
    L = [f"# cfg(test) helpers used across plurxd subsystems ({commit or 'working tree'})\n"]
    L.append(
        f"{data['test_only_items']} test-only items ({data['test_only_pub_crate_fns']} `pub(crate)` fns); "
        f"{data['cross_subsystem_helpers']} are used from another top-level module. Generated by "
        "`scripts/plurxd-split test-support`; definitions in `scripts/plurxd_split/test_support.py`.\n"
    )
    L.append("## Which subsystem's tests lean on which\n")
    L.append("| defined in | used by | helpers |\n|---|---|---:|")
    for p in data["pairs"]:
        L.append(f"| {p['defined_in']} | {p['used_by']} | {p['helpers']} |")
    L.append("\n## Helpers\n")
    L.append("| helper | kind | defined at | used by (refs) |\n|---|---|---|---|")
    for r in data["helpers"]:
        used = ", ".join(f"{n} {k}" for n, k in r["used_by"].items())
        flag = " **(named from prod code)**" if r["prod_sites"] else ""
        L.append(f"| `{r['helper']}` | {r['visibility']} {r['kind']} | `{r['where']}` | {used}{flag} |")
    return "\n".join(L) + "\n"


def run(args) -> int:
    from .census import git_commit

    data = inventory(Path(args.src))
    commit = git_commit(Path(args.src))
    data["commit"] = commit
    if args.out:
        out = Path(args.out)
        out.mkdir(parents=True, exist_ok=True)
        (out / "test-support.json").write_text(json.dumps(data, indent=1, sort_keys=True) + "\n")
        (out / "test-support.md").write_text(markdown(data, commit))
        print(f"wrote {out}/test-support.json, test-support.md: {data['cross_subsystem_helpers']} cross-subsystem helpers")
    else:
        sys.stdout.write(markdown(data, commit))
    return 0
