"""Warn when a single-process `cargo test` would run native Source tests.

The transcode::source_actor tests share plurx-core's process-global native
state (NATIVE_FACTORY's single-ledger slot): in one `cargo test` process 8 of
them always fail, on base and head alike. Focused runs use nextest, one
process per test (`ci-fleet compile submit --units <crate> --units-filter
<filterset>`, or `cargo nextest run`), or leave them to the gate.

The check reads a shell command (lines, `&&`/`;`/`|` lists, `$(…)`, backticks
and `sh -c '…'` strings are all read), finds each `cargo test` in it and works
out, from the static test names of the lib targets it builds, whether its
libtest filters select a `source_actor` test. It is static: a filter is a
substring of the test's path (`--exact`: the whole path), `--skip` removes a
match. A command it cannot read, nested deeper than it reads, or naming a
package it does not know, is a "cannot judge" warning, never an ok.

Limits: it knows `cargo test` (as `cargo`, a path to it, or `$CARGO`), not
cargo subcommands that run tests themselves (`cargo llvm-cov`, `miri`,
`hack`, `watch -x`) nor a command held in another variable (`$x`).

It is not proof of safety. The native slot is contended wherever a test
configures a native root: plurxd's resource_runtime::open_before_cleanup
users (test_runtime.rs, vod/tests/finite_software*, http tests) and
plurx-core's planning_tasks/tests/joined.rs, finite_vod/tests/cleanup.rs and
plan/tests.rs as well. PLAN's rule (plurxd transcode tests in units mode)
governs whatever this check says.
"""

from __future__ import annotations

import fnmatch
import glob
import re
import shlex
import tomllib
from dataclasses import dataclass, field
from pathlib import Path

from .test_count import _targets, count_target

# A module path segment, so it still matches once the split makes transcode a crate root.
NATIVE_SOURCE = "source_actor"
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


def lib_test_names(repo: Path) -> dict[str, list[str]]:
    """Static test names of each workspace package's lib target (none: [])."""
    ws = tomllib.loads((repo / "Cargo.toml").read_text())["workspace"]
    excluded = {str((repo / e).resolve()) for e in ws.get("exclude", [])}
    out = {}
    for pat in ws.get("members", []):
        for m in sorted(glob.glob(str(repo / pat))):
            crate = Path(m).resolve()
            if str(crate) in excluded or not (crate / "Cargo.toml").exists():
                continue
            manifest = tomllib.loads((crate / "Cargo.toml").read_text())
            name = manifest.get("package", {}).get("name", crate.name)
            out[name] = []
            for kind, _, root, _ in _targets(crate, manifest):
                if kind == "lib":
                    out[name] = count_target(root.resolve(), crate)[3]
    return out


def selected(inv: Invocation, names: list[str]) -> list[str]:
    def hit(name: str, pattern: str) -> bool:
        return name == pattern if inv.exact else pattern in name

    picked = [n for n in names if not inv.filters or any(hit(n, f) for f in inv.filters)]
    return [n for n in picked if not any(hit(n, s) for s in inv.skips)]


def _packages(inv: Invocation, libs: dict[str, list[str]]) -> list[str]:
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


def native_source_hits(command: str, libs: dict[str, list[str]]) -> list[tuple[Invocation, str, list[str]]]:
    """Raises Unjudged when it cannot read the command or a package."""
    hits = []
    for inv in parse(command):
        if not inv.lib:
            continue
        for pkg in _packages(inv, libs):
            native = [n for n in libs.get(pkg, ()) if NATIVE_SOURCE in n.split("::")[:-1]]
            chosen = selected(inv, native)
            if chosen:
                hits.append((inv, pkg, chosen))
    return hits


def run(args) -> int:
    command = args.command_string or shlex.join(args.command)
    if not command.strip():
        print("cargo-test-check: give a command (after --) or --command")
        return 2
    try:
        hits = native_source_hits(command, lib_test_names(Path(args.repo)))
    except Unjudged as e:
        print(f"warning: cargo-test-check cannot judge this command: {e}")
        print("Treat it as running native Source tests in one process: use nextest (units mode) or the gate.")
        return 1
    if not hits:
        print(
            "cargo-test-check: no single-process cargo test selects a source_actor test.\n"
            "Not proof of safety: other tests that configure a native root contend for the same slot\n"
            "(see the module docstring and PLAN.md); plurxd transcode tests stay in units mode."
        )
        return 0
    for inv, pkg, chosen in hits:
        print(f"warning: `{inv.text}` runs {len(chosen)} native Source test(s) of {pkg} in one process:")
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
