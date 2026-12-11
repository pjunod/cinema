"""Warn when a single-process `cargo test` would run native Source tests.

The transcode::source_actor tests share plurx-core's process-global native
state (NATIVE_FACTORY's single-ledger slot): in one `cargo test` process 8 of
them always fail, on base and head alike. Focused runs use nextest, one
process per test (`ci-fleet compile submit --units <crate> --units-filter
<filterset>`, or `cargo nextest run`), or leave them to the gate.

The check reads a shell command, finds each `cargo test` in it and works out,
from the static test names of the lib targets it builds, whether its libtest
filters select a native Source test. It is static: a filter is a substring
of the test's path (`--exact`: the whole path), `--skip` removes a match.
"""

from __future__ import annotations

import glob
import shlex
import tomllib
from dataclasses import dataclass, field
from pathlib import Path

from .test_count import _targets, count_target

# A module path segment, so it still matches once the split makes transcode a crate root.
NATIVE_SOURCE = "source_actor"
_SEPARATORS = {"&&", "||", ";", "|", "&"}
# cargo options that take a value (the value is not a test filter).
_CARGO_VALUE = {
    "-p", "--package", "--exclude", "--manifest-path", "--features", "-F", "--target",
    "--target-dir", "-j", "--jobs", "--profile", "--config", "-Z", "--color",
    "--message-format", "--test", "--bench", "--bin", "--example", "--lockfile-path",
}
_CARGO_TARGET_ONLY = {"--test", "--tests", "--bench", "--benches", "--bin", "--bins", "--example", "--examples", "--doc"}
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


def _split_commands(command: str) -> list[list[str]]:
    lexer = shlex.shlex(command, posix=True, punctuation_chars=";&|")
    lexer.whitespace_split = True
    out, cur = [], []
    for tok in lexer:
        if tok in _SEPARATORS:
            if cur:
                out.append(cur)
            cur = []
        else:
            cur.append(tok)
    if cur:
        out.append(cur)
    return out


def parse(command: str) -> list[Invocation]:
    """Each single-process `cargo test` in the command (nextest is not one)."""
    found = []
    for words in _split_commands(command):
        try:
            i = next(n for n, w in enumerate(words) if Path(w).name == "cargo")
        except StopIteration:
            continue
        rest = words[i + 1 :]
        while rest and (rest[0].startswith("+") or (rest[0].startswith("-") and rest[0] != "--")):
            rest = rest[2:] if rest[0] in ("-Z", "--config", "--color") else rest[1:]
        if not rest or rest[0] not in ("test", "t"):
            continue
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
            elif a == "--lib":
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
        found.append(inv)
    return found


def lib_test_names(repo: Path) -> dict[str, list[str]]:
    """Static test names of each workspace package's lib target."""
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
            for kind, _, root, _ in _targets(crate, manifest):
                if kind == "lib":
                    out[name] = count_target(root.resolve(), crate)[3]
    return out


def selected(inv: Invocation, names: list[str]) -> list[str]:
    def hit(name: str, pattern: str) -> bool:
        return name == pattern if inv.exact else pattern in name

    picked = [n for n in names if not inv.filters or any(hit(n, f) for f in inv.filters)]
    return [n for n in picked if not any(hit(n, s) for s in inv.skips)]


def native_source_hits(command: str, libs: dict[str, list[str]]) -> list[tuple[Invocation, str, list[str]]]:
    hits = []
    for inv in parse(command):
        if not inv.lib:
            continue
        packages = list(libs) if (inv.workspace or not inv.packages) else inv.packages
        for pkg in packages:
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
    hits = native_source_hits(command, lib_test_names(Path(args.repo)))
    if not hits:
        print("cargo-test-check: ok (no single-process cargo test selects a native Source test)")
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
