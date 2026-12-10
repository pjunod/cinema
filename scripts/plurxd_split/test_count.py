"""Count the tests each workspace crate compiles, without building anything.

The effort gate does not run the unit suites, so a split PR proves it lost no
test by this count: the workspace-wide total must not drop, while tests may
move between crates.

For every member of the workspace `Cargo.toml`, every cargo target is walked
through rust.ModuleTree, so a file mounted by `#[path]` or `include!` counts
where it compiles, once per target that compiles it:

* lib `src/lib.rs`; bins `src/main.rs`, `src/bin/*.rs`, `[[bin]]`;
* `tests/*.rs` and `tests/*/main.rs` (autotests), and `[[test]]`;
* benches and examples the same way.

A test is a function carrying `#[test]` or `#[tokio::test…]`; `#[rstest]` and
`#[test_case]` are counted apart, as are `#[ignore]`d tests, tests written
inside a `macro_rules!` body (one per expansion at run time, one here), and
targets with `required-features` (they only run with those features).
"""

from __future__ import annotations

import collections
import glob
import json
import re
import sys
import tomllib
from pathlib import Path

from .rust import ModuleTree, _match_close

_MACRO = re.compile(r"macro_rules!\s*\w+\s*([{(\[])")


def _targets(crate: Path, manifest: dict):
    out = []
    pkg = manifest.get("package", {})
    explicit = {}
    lib = manifest.get("lib", {})
    if (crate / lib.get("path", "src/lib.rs")).exists():
        out.append(("lib", lib.get("name", "lib"), crate / lib.get("path", "src/lib.rs"), []))
    for kind, section, auto_key, auto in (
        ("bin", "bin", "autobins", [("src/main.rs", pkg.get("name", "main"))] + [(f"src/bin/{p.name}", p.stem) for p in sorted((crate / "src/bin").glob("*.rs"))]),
        ("test", "test", "autotests", _auto(crate, "tests")),
        ("bench", "bench", "autobenches", _auto(crate, "benches")),
        ("example", "example", "autoexamples", _auto(crate, "examples")),
    ):
        seen = set()
        for t in manifest.get(section, []):
            name = t.get("name")
            path = t.get("path") or {
                "bin": f"src/bin/{name}.rs" if not (crate / "src/main.rs").exists() or name != pkg.get("name") else "src/main.rs",
                "test": f"tests/{name}.rs",
                "bench": f"benches/{name}.rs",
                "example": f"examples/{name}.rs",
            }[kind]
            if not (crate / path).exists() and (crate / path.replace(".rs", "/main.rs")).exists():
                path = path.replace(".rs", "/main.rs")
            seen.add(str((crate / path).resolve()))
            explicit[(kind, name)] = True
            out.append((kind, name, crate / path, list(t.get("required-features", []))))
        if pkg.get(auto_key, True) is not False:
            for path, name in auto:
                p = (crate / path).resolve()
                if p.exists() and str(p) not in seen:
                    out.append((kind, name, crate / path, []))
    return out


def _auto(crate: Path, folder: str):
    d = crate / folder
    out = []
    if d.is_dir():
        for p in sorted(d.iterdir()):
            if p.suffix == ".rs":
                out.append((f"{folder}/{p.name}", p.stem))
            elif p.is_dir() and (p / "main.rs").exists():
                out.append((f"{folder}/{p.name}/main.rs", p.name))
    return out


def count_target(root: Path):
    tree = ModuleTree(root.parent, root)
    c = collections.Counter()
    per_file = collections.Counter()
    for mf in tree.files:
        syn = mf.syntax
        macro_spans = []
        for mt in _MACRO.finditer(syn.masked):
            macro_spans.append((mt.start(), _match_close(syn.masked, mt.end() - 1)))
        for it in syn.items:
            if not it.test_fn:
                continue
            bodies = [a.body.strip() for a in it.attrs]
            kind = "test" if any(re.match(r"(?:tokio\s*::\s*)?test\b", b) for b in bodies) else "other_harness"
            c[kind] += 1
            if kind == "test" and any(re.match(r"tokio\s*::\s*test\b", b) for b in bodies):
                c["tokio"] += 1
            if any(re.match(r"ignore\b", b) for b in bodies):
                c["ignored"] += 1
            if any(a <= it.start < b for a, b in macro_spans):
                c["in_macro"] += 1
            per_file[tree.rel(mf.path)] += 1 if kind == "test" else 0
    c["files"] = len(tree.files)
    return c, per_file, tree


def workspace_counts(repo: Path):
    ws = tomllib.loads((repo / "Cargo.toml").read_text())["workspace"]
    members = []
    for pat in ws.get("members", []):
        members += sorted(glob.glob(str(repo / pat)))
    excluded = {str((repo / e).resolve()) for e in ws.get("exclude", [])}
    crates = {}
    for m in members:
        crate = Path(m).resolve()
        if str(crate) in excluded or not (crate / "Cargo.toml").exists():
            continue
        manifest = tomllib.loads((crate / "Cargo.toml").read_text())
        name = manifest.get("package", {}).get("name", crate.name)
        rows = []
        for kind, tname, root, feats in _targets(crate, manifest):
            c, per_file, tree = count_target(root.resolve())
            rows.append(
                {
                    "kind": kind,
                    "name": tname,
                    "root": str(root.resolve().relative_to(repo.resolve())),
                    "required_features": feats,
                    "tests": c["test"],
                    "tokio": c["tokio"],
                    "other_harness": c["other_harness"],
                    "ignored": c["ignored"],
                    "in_macro": c["in_macro"],
                    "files": c["files"],
                    "unresolved": len(tree.missing),
                }
            )
        crates[name] = {"path": str(crate.relative_to(repo.resolve())), "targets": rows, "tests": sum(r["tests"] for r in rows)}
    total = sum(c["tests"] for c in crates.values())
    return {"schema": 1, "total": total, "crates": crates}


def table(data: dict) -> str:
    L = [f"# Static test count — workspace total {data['total']}\n"]
    L.append("| crate | target | tests | tokio | ignored | in macro | other harness | required features |")
    L.append("|---|---|---:|---:|---:|---:|---:|---|")
    for name, c in sorted(data["crates"].items()):
        for r in c["targets"]:
            if r["tests"] or r["other_harness"]:
                L.append(
                    f"| {name} | {r['kind']} {r['name']} | {r['tests']} | {r['tokio']} | {r['ignored']} | {r['in_macro']} | "
                    f"{r['other_harness']} | {', '.join(r['required_features'])} |"
                )
        L.append(f"| **{name}** | **all** | **{c['tests']}** | | | | | |")
    return "\n".join(L) + "\n"


def compare(old: dict, new: dict):
    L = [f"workspace tests: {old['total']} -> {new['total']} ({new['total'] - old['total']:+d})"]
    for name in sorted(set(old["crates"]) | set(new["crates"])):
        o = old["crates"].get(name, {}).get("tests", 0)
        n = new["crates"].get(name, {}).get("tests", 0)
        if o != n:
            L.append(f"  {name}: {o} -> {n} ({n - o:+d})")
    return "\n".join(L) + "\n", new["total"] < old["total"]


def run(args) -> int:
    repo = Path(args.repo)
    data = workspace_counts(repo)
    if args.out:
        Path(args.out).write_text(json.dumps(data, indent=1, sort_keys=True) + "\n")
    if args.compare:
        text, dropped = compare(json.loads(Path(args.compare).read_text()), data)
        sys.stdout.write(text)
        if dropped:
            sys.stdout.write("FAIL: the workspace-wide test count dropped\n")
            return 1
        return 0
    sys.stdout.write(json.dumps(data, indent=1, sort_keys=True) + "\n" if args.json else table(data))
    return 0
