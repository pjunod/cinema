"""Warn when a single-process `cargo test` would run native-root tests.

plurx-core's finite native factory is process-global (NATIVE_FACTORY's
single-ledger slot): every test that configures a native root contends for
it, and in one `cargo test` process they fail together (8 transcode
source_actor tests always do, on base and head alike). Focused runs use
nextest, one process per test (`ci-fleet compile submit --units <crate>
--units-filter <filterset>`, or `cargo nextest run`), or leave them to the
gate.

A test is native-root when its body names a native-root entry point
(`configure_finite_native_root`, `open_before_cleanup`), or a test helper that
does, however deep: helpers are the package's test-only functions (in
`#[cfg(test)]` code), followed by name when the name is defined once in the
package and always as `Type::method` inside an `impl`. Tests under a
`source_actor` module count too. Production functions are not followed: a
test reaches the slot only by configuring a native root itself.

The check reads a shell command (lines, backslash-continued lines, `&&`/`;`/`|`
lists, `VAR=… cargo`, `$CARGO`, `$(…)`, backticks and quoted `sh -c` strings,
up to 4 levels), finds each `cargo test` in it and works out, from the static
test names of the lib targets it builds, whether its libtest filters select a
native-root test. A filter is a substring of the test's path (`--exact`: the
whole path), `--skip` removes a match. A command it cannot read, nested
deeper than it reads, or naming a package it does not know, is a "cannot
judge" warning, never an ok.

Limits: it knows `cargo test` (as `cargo`, a path to it, or `$CARGO`), not
cargo subcommands that run tests themselves (`cargo llvm-cov`, `miri`,
`hack`, `watch -x`) nor a command held in another variable (`$x`). A helper
reached through a trait object, a closure stored elsewhere or a macro, or
named by a name defined more than once and called unqualified (`f()`,
`Self::m()`, `.m()`), is not followed. An ok is not proof of safety; PLAN's units-mode rule governs.
"""

from __future__ import annotations

import collections
import fnmatch
import glob
import re
import shlex
import tomllib
from collections.abc import Mapping
from dataclasses import dataclass, field
from pathlib import Path

from .rust import ModuleTree, _match_close
from .test_count import _targets

# A module path segment, so it still matches once the split makes transcode a crate root.
NATIVE_SOURCE = "source_actor"
# The calls that configure the process-global native root.
NATIVE_ROOT_SEEDS = ("configure_finite_native_root", "open_before_cleanup")
_FN = re.compile(r"\bfn\s+(?:r#)?(\w+)")
_IMPL = re.compile(r"\bimpl\b[^{;]*?\b(\w+)\s*(?:<[^{;]*>)?\s*(?:where[^{]*)?\{")
_PUNCT = "();<>|&\n"
_MAX_DEPTH = 4
_CARGO_VAR = re.compile(r"\$\{?CARGO(?::-[^}]*)?\}?")
# cargo options that take a value (the value is not a test filter).
_CARGO_VALUE = {
    "-p", "--package", "--exclude", "--manifest-path", "--features", "-F", "--target",
    "--target-dir", "-j", "--jobs", "--profile", "--config", "-Z", "--color",
    "--message-format", "--test", "--bench", "--bin", "--example", "--lockfile-path",
}
# Target selections that leave the lib's unit tests out, unless one that keeps
# them (`--lib`, `--tests`, `--benches`, `--all-targets`: the lib is a test and
# bench target) is given too.
_CARGO_TARGET_ONLY = {"--test", "--bench", "--bin", "--bins", "--example", "--examples", "--doc"}
_CARGO_KEEPS_LIB = {"--lib", "--tests", "--benches", "--all-targets"}
# libtest options that take a value.
_LIBTEST_VALUE = {"--skip", "--test-threads", "--format", "--logfile", "-Z", "--color", "--report-time"}


@dataclass
class Invocation:
    packages: list[str] = field(default_factory=list)
    workspace: bool = False
    lib: bool = True
    filters: list[str] = field(default_factory=list)
    skips: list[str] = field(default_factory=list)
    exact: bool = False
    text: str = ""


class Unjudged(Exception):
    """The check cannot read the command, or does not know a package it names."""


def _split_commands(command: str, depth: int = 0) -> list[list[str]]:
    """Simple commands, one per line or list element; the insides of `$(…)`,
    backticks and quoted `sh -c` strings are read as commands of their own."""
    if depth > _MAX_DEPTH:
        raise Unjudged(f"the command nests shell strings deeper than {_MAX_DEPTH} levels")
    # A backslash-newline continues the line; it must not end the command.
    text = command.replace("\\\n", " ").replace("`", "\n")
    lexer = shlex.shlex(text, posix=True, punctuation_chars=_PUNCT)
    lexer.whitespace = " \t\r"
    lexer.whitespace_split = True
    try:
        tokens = list(lexer)
    except ValueError as e:
        raise Unjudged(f"cannot read the command: {e}") from None
    out, cur = [], []
    for tok in tokens + ["\n"]:
        if tok and set(tok) <= set(_PUNCT):
            if cur:
                out.append(cur)
            cur = []
        else:
            cur.append(tok)
    for words in list(out):
        for w in words:
            if "cargo" in w.lower() and any(c.isspace() for c in w):
                out += _split_commands(w, depth + 1)
    return out


def parse(command: str) -> list[Invocation]:
    """Each single-process `cargo test` in the command (nextest is not one)."""
    found = []
    for words in _split_commands(command):
        for i, w in enumerate(words):
            if ("=" not in w and Path(w).name == "cargo") or _CARGO_VAR.fullmatch(w):
                inv = _invocation(words, i)
                if inv is not None:
                    found.append(inv)
    return found


def _invocation(words: list[str], i: int) -> Invocation | None:
    rest = words[i + 1 :]
    while rest and (rest[0].startswith("+") or (rest[0].startswith("-") and rest[0] != "--")):
        rest = rest[2:] if rest[0] in ("-Z", "--config", "--color", "-C") else rest[1:]
    if not rest or rest[0] not in ("test", "t"):
        return None
    inv = Invocation(text=shlex.join(words[i:]))
    args, libtest = rest[1:], []
    if "--" in args:
        k = args.index("--")
        args, libtest = args[:k], args[k + 1 :]
    targeted, wants_lib = False, False
    n = 0
    while n < len(args):
        a = args[n]
        key, _, inline = a.partition("=")
        if a.startswith("-p") and len(a) > 2 and not a.startswith("--"):
            inv.packages.append(a[2:])
        elif key in ("-p", "--package"):
            inv.packages.append(inline or (args[n + 1] if n + 1 < len(args) else ""))
            n += 0 if inline else 1
        elif a in ("--workspace", "--all"):
            inv.workspace = True
        elif a in _CARGO_KEEPS_LIB:
            wants_lib = True
        elif key in _CARGO_TARGET_ONLY:
            targeted = True
            n += 1 if (key in _CARGO_VALUE and not inline) else 0
        elif key in _CARGO_VALUE:
            n += 0 if inline else 1
        elif a.startswith("-"):
            pass
        else:
            inv.filters.append(a)
        n += 1
    inv.lib = wants_lib or not targeted
    n = 0
    while n < len(libtest):
        a = libtest[n]
        key, _, inline = a.partition("=")
        if a == "--exact":
            inv.exact = True
        elif key == "--skip":
            inv.skips.append(inline or (libtest[n + 1] if n + 1 < len(libtest) else ""))
            n += 0 if inline else 1
        elif key in _LIBTEST_VALUE:
            n += 0 if inline else 1
        elif not a.startswith("-"):
            inv.filters.append(a)
        n += 1
    return inv


def _functions(crate: Path, root: Path):
    """Every function with a body in the lib target: (name, impl type, body, test-only scope, test name or None)."""
    tree = ModuleTree(root.parent, root, bins=False, manifest_dir=crate)
    out = []
    for mf in tree.files:
        syn, s = mf.syntax, mf.syntax.masked
        impls = [(m.end() - 1, _match_close(s, m.end() - 1), m.group(1)) for m in _IMPL.finditer(s)]
        test_fns = set()
        for it in syn.items:
            if it.test_fn:
                m = _FN.search(s, it.start)
                if m:
                    test_fns.add(m.start())
        for m in _FN.finditer(s):
            k = m.end()
            while k < len(s) and s[k] not in "{;":
                k += 1
            if k >= len(s) or s[k] == ";":
                continue
            pos = m.start()
            owner = None
            for a, b, ty in impls:
                if a < pos < b:
                    owner = ty
            test_name = "::".join(mf.module_at(pos) + (m.group(1),)) if pos in test_fns else None
            scope = mf.test or syn.is_test(pos) or mf.scope_test(pos)
            out.append((m.group(1), owner, s[k : _match_close(s, k)], scope, test_name))
    return out


def native_tests(crate: Path, root: Path) -> list[str]:
    """The lib's tests that configure a native root, directly or through test helpers, or sit under source_actor."""
    fns = _functions(crate, root)
    defined = collections.Counter(name for name, *_ in fns)
    markers = set(NATIVE_ROOT_SEEDS)
    grew = True
    while grew:
        grew = False
        rx = re.compile(r"\b(?:" + "|".join(map(re.escape, sorted(markers, key=len, reverse=True))) + r")\b")
        for name, owner, body, scope, test_name in fns:
            if test_name or not scope:
                continue
            keys = ([name] if defined[name] == 1 else []) + ([f"{owner}::{name}"] if owner else [])
            keys = [k for k in keys if k not in markers]
            if keys and rx.search(body):
                markers.update(keys)
                grew = True
    rx = re.compile(r"\b(?:" + "|".join(map(re.escape, sorted(markers, key=len, reverse=True))) + r")\b")
    return sorted(
        t for _, _, body, _, t in fns if t and (NATIVE_SOURCE in t.split("::")[:-1] or rx.search(body))
    )


class NativeLibTests(Mapping):
    """Workspace packages; each one's native-root lib tests, worked out when first asked for."""

    def __init__(self, repo: Path):
        ws = tomllib.loads((repo / "Cargo.toml").read_text())["workspace"]
        excluded = {str((repo / e).resolve()) for e in ws.get("exclude", [])}
        self._packages, self._cache = {}, {}
        for pat in ws.get("members", []):
            for m in sorted(glob.glob(str(repo / pat))):
                crate = Path(m).resolve()
                if str(crate) in excluded or not (crate / "Cargo.toml").exists():
                    continue
                manifest = tomllib.loads((crate / "Cargo.toml").read_text())
                self._packages[manifest.get("package", {}).get("name", crate.name)] = (crate, manifest)

    def __getitem__(self, pkg: str) -> list[str]:
        if pkg not in self._cache:
            crate, manifest = self._packages[pkg]
            libs = [root for kind, _, root, _ in _targets(crate, manifest) if kind == "lib"]
            self._cache[pkg] = native_tests(crate, libs[0].resolve()) if libs else []
        return self._cache[pkg]

    def __iter__(self):
        return iter(self._packages)

    def __len__(self):
        return len(self._packages)


def selected(inv: Invocation, names: list[str]) -> list[str]:
    def hit(name: str, pattern: str) -> bool:
        return name == pattern if inv.exact else pattern in name

    picked = [n for n in names if not inv.filters or any(hit(n, f) for f in inv.filters)]
    return [n for n in picked if not any(hit(n, s) for s in inv.skips)]


def _packages(inv: Invocation, libs: Mapping[str, list[str]]) -> list[str]:
    if inv.workspace or not inv.packages:
        return list(libs)
    out = []
    for spec in inv.packages:
        name = spec.split("@", 1)[0]
        matched = fnmatch.filter(libs, name) if any(c in name for c in "*?[") else [name] if name in libs else []
        if not matched:
            raise Unjudged(f"`{inv.text}` names package {spec!r}, which is not a workspace member")
        out += matched
    return out


def native_source_hits(command: str, libs: Mapping[str, list[str]]) -> list[tuple[Invocation, str, list[str]]]:
    """Raises Unjudged when it cannot read the command or a package."""
    hits = []
    for inv in parse(command):
        if not inv.lib:
            continue
        for pkg in _packages(inv, libs):
            chosen = selected(inv, libs[pkg])
            if chosen:
                hits.append((inv, pkg, chosen))
    return hits


def run(args) -> int:
    command = args.command_string or shlex.join(args.command)
    if not command.strip():
        print("cargo-test-check: give a command (after --) or --command")
        return 2
    try:
        hits = native_source_hits(command, NativeLibTests(Path(args.repo)))
    except Unjudged as e:
        print(f"warning: cargo-test-check cannot judge this command: {e}")
        print("Treat it as running native-root tests in one process: use nextest (units mode) or the gate.")
        return 1
    if not hits:
        print(
            "cargo-test-check: no single-process cargo test selects a native-root test.\n"
            "Not proof of safety: a helper the static closure misses (see the module docstring) can\n"
            "still reach the slot; PLAN.md's units-mode rule governs."
        )
        return 0
    for inv, pkg, chosen in hits:
        print(f"warning: `{inv.text}` runs {len(chosen)} native-root test(s) of {pkg} in one process:")
        for name in chosen[:5]:
            print(f"  {name}")
        if len(chosen) > 5:
            print(f"  … and {len(chosen) - 5} more")
    print(
        "These share process-global native state and fail together in one process (8 always do).\n"
        "Run them with nextest: `ci-fleet compile submit --units <crate> --units-filter <filterset>`\n"
        "(or `cargo nextest run`), or leave them to the gate. See PLAN.md, 'Focused Rust tests run in units mode'."
    )
    return 1
