"""Collect LLVM line records from the binaries in successful CI test invocations."""

import argparse
import hashlib
import json
import os
from collections.abc import Mapping
from pathlib import Path
import posixpath
import re
import subprocess
import sys


def digest(path: str) -> str:
    with Path(path).open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def capture(work: Path, arguments: list[str]) -> int:
    if arguments[:1] != ["test"] or any(arg.startswith("--message-format") for arg in arguments):
        raise ValueError("coverage capture requires Cargo test arguments without a message format")
    env = dict(os.environ)
    flags = env.get("CARGO_ENCODED_RUSTFLAGS")
    if flags is None:
        values = env.get("RUSTFLAGS", "").split()
    else:
        values = flags.split("\x1f") if flags else []
    env["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join([*values, "-Cinstrument-coverage", "--cfg=coverage"])
    env["LLVM_PROFILE_FILE"] = str(work / "%p-%m.profraw")

    workspace = Path.cwd().resolve() / "crates"
    objects = set()
    build_succeeded = False
    command = ["cargo", "test", "--message-format=json-render-diagnostics", *arguments[1:]]
    # Cargo keeps inherited descriptors: validation.job_scratch's lock is one.
    with subprocess.Popen(command, env=env, stdout=subprocess.PIPE, text=True, close_fds=False) as cargo:
        assert cargo.stdout is not None
        for line in cargo.stdout:
            try:
                message = json.loads(line) if line.startswith("{") else None
            except json.JSONDecodeError:
                message = None
            if not isinstance(message, dict):
                print(line, end="", flush=True)
                continue
            match message.get("reason"):
                case "compiler-artifact":
                    manifest = Path(message["manifest_path"])
                    if manifest.is_relative_to(workspace):
                        if message["executable"]:
                            objects.add(message["executable"])
                        objects.update(path for path in message["filenames"] if path.endswith(".so"))
                case "build-finished":
                    build_succeeded = message["success"]
                case "compiler-message":
                    rendered = message["message"].get("rendered")
                    if rendered:
                        print(rendered, end="", file=sys.stderr, flush=True)
                case "build-script-executed":
                    pass
                case _:
                    print(line, end="", flush=True)
        status = cargo.wait()
    if status:
        return status
    if not build_succeeded or not objects:
        raise ValueError("successful Cargo test did not provide a complete artifact stream")
    inventory = {path: digest(path) for path in sorted(objects)}
    with (work / "objects.jsonl").open("a", encoding="utf-8") as manifest:
        manifest.write(json.dumps(inventory) + "\n")
    return 0


def llvm_tools(compiler_receipt: Path | None) -> Path:
    version = subprocess.check_output(["rustc", "-Vv"], text=True)
    if compiler_receipt and compiler_receipt.read_text(encoding="utf-8") != version:
        raise ValueError("the coverage reporter's compiler differs from the test binary's compiler")
    host = next(line.removeprefix("host: ") for line in version.splitlines() if line.startswith("host: "))
    sysroot = subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip()
    return Path(sysroot, "lib", "rustlib", host, "bin")


def ignore_regex(source_root: Path, environ: Mapping[str, str]) -> str:
    """Exclude test paths and the dependencies this build actually compiled.

    Dependency sources live where Cargo and rustup put them, which CI moves
    into shared caches (for example `<cache>/cargo-home`). Like the main
    coverage run's `default_ignore`, anchor on those real homes rather than on
    a guessed `~/.cargo` spelling: every other path outside the source root
    must still be refused by `export`.
    """
    home = Path(environ.get("HOME") or Path.home())
    cargo_home = Path(environ.get("CARGO_HOME") or home / ".cargo")
    rustup_home = Path(environ.get("RUSTUP_HOME") or home / ".rustup")
    root = re.escape(str(source_root))
    parts = [
        r"^/rustc/", rf"^{root}(/.*)?/(tests|examples|benches)/",
        rf"^{root}(/.*)?/(tests\.rs|[0-9a-zA-Z_-]+[_-]tests\.rs)$",
        rf"^{root}/(target[^/]*|crates/plurx-cluster-check)(/|$)",
        "^" + re.escape(str(cargo_home)) + r"/(registry|git)/",
        "^" + re.escape(str(rustup_home / "toolchains")) + r"($|/)",
    ]
    target = environ.get("CARGO_TARGET_DIR")
    if target:
        parts.append("^" + re.escape(str(Path(target))) + r"($|/)")
    return "|".join(parts)


def export(args: argparse.Namespace) -> None:
    work = args.work.resolve(strict=True)
    manifest = work / "objects.jsonl"
    objects = {str(path.resolve(strict=True)) for path in args.object}
    if manifest.exists():
        inventory = {}
        for line in manifest.read_text(encoding="utf-8").splitlines():
            for path, expected in json.loads(line).items():
                if inventory.setdefault(path, expected) != expected:
                    raise ValueError(f"Cargo replaced a coverage object between test invocations: {path}")
        for path, expected in inventory.items():
            if digest(path) != expected:
                raise ValueError(f"Cargo coverage object changed before export: {path}")
            objects.add(path)
    if not objects:
        raise ValueError("no test binary was recorded or supplied for coverage export")
    profiles = sorted(work.glob("*.profraw"))
    if not profiles:
        raise ValueError("the test job produced no coverage profiles")
    llvm = llvm_tools(args.rustc_vv)
    profile_list = work / "profiles.txt"
    with profile_list.open("x", encoding="utf-8") as output:
        for path in profiles:
            print(path, file=output)
    profdata = work / "coverage.profdata"
    subprocess.run([llvm / "llvm-profdata", "merge", "-sparse", "-failure-mode=any",
                    "-f", profile_list, "-o", profdata], check=True)

    ignore = ignore_regex(args.source_root, os.environ)
    # The union reads line records only. Function records repeat once per
    # monomorphized instantiation, so the crate split multiplied them past the
    # profile bound without adding a single line identity.
    command = [llvm / "llvm-cov", "export", "-format=lcov", "-skip-functions",
               f"-instr-profile={profdata}", "-ignore-filename-regex", ignore]
    for path in sorted(objects):
        command.extend(["-object", path])
    exported = work / "export.lcov"
    with exported.open("x", encoding="utf-8") as output:
        subprocess.run(command, stdout=output, check=True)
    args.output.parent.mkdir(parents=True, exist_ok=True)
    root_prefix = str(args.source_root).rstrip("/") + "/"
    records = 0
    with exported.open(encoding="utf-8") as source, args.output.open("x", encoding="utf-8") as output:
        try:
            for line in source:
                if line.startswith("SF:"):
                    filename = posixpath.normpath(line[3:].rstrip("\n"))
                    if filename.startswith("/"):
                        if not filename.startswith(root_prefix):
                            raise ValueError(f"LLVM reported a file outside the source: {filename}")
                        filename = filename[len(root_prefix):]
                    line = f"SF:{filename}\n"
                    records += 1
                output.write(line)
            if not records:
                raise ValueError("LLVM produced no coverage records")
        except BaseException:
            args.output.unlink()
            raise


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="action", required=True)
    run = commands.add_parser("capture")
    run.add_argument("--work", type=Path, required=True)
    run.add_argument("arguments", nargs=argparse.REMAINDER)
    report = commands.add_parser("export")
    report.add_argument("--work", type=Path, required=True)
    report.add_argument("--object", type=Path, action="append", default=[])
    report.add_argument("--source-root", type=Path, default=Path.cwd().resolve())
    report.add_argument("--rustc-vv", type=Path)
    report.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    if args.action == "capture":
        arguments = args.arguments
        if arguments[:1] == ["--"]:
            arguments = arguments[1:]
        return capture(args.work.resolve(strict=True), arguments)
    export(args)
    return 0


if __name__ == "__main__":
    sys.exit(main())
