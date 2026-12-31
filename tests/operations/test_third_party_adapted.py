"""THIRD-PARTY-ADAPTED.toml names every third-party file that plurx changed."""

from __future__ import annotations

import hashlib
import re
import subprocess
import tomllib
import unittest
from collections.abc import Callable
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
MANIFEST = "THIRD-PARTY-ADAPTED.toml"
TREE = re.compile(r"(vendor/[^/]+|\.github/actions/[^/]+(?=/upstream\.json$))(?:/|$)")
SOURCE = (".c", ".cpp", ".glsl", ".h", ".java", ".js", ".kt", ".lua", ".m", ".metal", ".mjs", ".py", ".rs", ".sh", ".swift")
# A file says it is derived by naming its upstream in a comment near the top.
MARKER = re.compile(
    rb"^\W{1,6}(?:Upstream:|(?:Adapted|Backported|Copied|Derived|Ported) from\b).*https?://", re.IGNORECASE | re.MULTILINE
)
COMMIT = re.compile(r"[0-9a-f]{40}")
REQUIRED = {"path", "origin", "upstream_version", "license", "kind", "changes"}
OPTIONAL = {"upstream_commit", "upstream_path", "record", "sha256"}
KINDS = {"adapted", "backport", "own", "patch", "vendored"}
# GPL-only text cannot enter an Apache-2.0 tree. The Linux headers in the
# Raspberry Pi patch offer BSD-3-Clause as well.
LICENSES = {
    "Apache-2.0",
    "LGPL-2.1-or-later",
    "LGPL-2.1-or-later AND ((GPL-2.0-or-later WITH Linux-syscall-note) OR BSD-3-Clause)",
    "MIT",
    "Unlicense",
}


def expected(tracked: list[str], read: Callable[[str], bytes]) -> set[str]:
    """Every path the manifest must name."""
    found = set()
    for path in tracked:
        if path.startswith("docs/"):
            continue
        if tree := TREE.match(path):
            found.add(tree[1])
        elif path.endswith(".patch") or (path.endswith(SOURCE) and MARKER.search(read(path)[:4096])):
            found.add(path)
    return found


def problems(entries: list[dict], tracked: list[str], read: Callable[[str], bytes]) -> list[str]:
    out = []
    names = [entry.get("path", "?") for entry in entries]
    out += [f"{path}: listed twice" for path in sorted({name for name in names if names.count(name) > 1})]
    wanted = expected(tracked, read)
    out += [f"{path}: adapted, but not in {MANIFEST}" for path in sorted(wanted - set(names))]
    files = set(tracked)
    for entry in entries:
        path, kind = entry.get("path", "?"), entry.get("kind")
        fields = set(entry)
        if fields - REQUIRED - OPTIONAL or REQUIRED - fields or not all(isinstance(v, str) and v for v in entry.values()):
            out.append(f"{path}: wrong fields {sorted(fields ^ REQUIRED)}")
            continue
        if kind not in KINDS:
            out.append(f"{path}: unknown kind {kind}")
        if entry["license"] not in LICENSES:
            out.append(f"{path}: licence {entry['license']} is not accepted")
        if "upstream_commit" in entry and not COMMIT.fullmatch(entry["upstream_commit"]):
            out.append(f"{path}: upstream_commit is not a full commit")
        if kind in ("adapted", "backport") and "upstream_commit" not in entry:
            out.append(f"{path}: a {kind} file names the upstream commit it came from")
        if kind == "vendored":
            record = entry.get("record", "")
            if "sha256" in entry or record not in files or not record.startswith(path + "/"):
                out.append(f"{path}: a vendored tree names a record of its changes inside it")
        elif path not in files:
            out.append(f"{path}: no such tracked file")
        elif entry.get("sha256") != (digest := hashlib.sha256(read(path)).hexdigest()):
            out.append(f"{path}: changed; review its entry, then set sha256 = \"{digest}\"")
    return out


class ThirdPartyAdaptedCase(unittest.TestCase):
    ENTRY = {
        "path": "a.patch",
        "origin": "https://example.test/a",
        "upstream_version": "1",
        "upstream_commit": "0" * 40,
        "license": "MIT",
        "kind": "backport",
        "sha256": hashlib.sha256(b"a").hexdigest(),
        "changes": "One.",
    }

    def test_every_adapted_file_is_recorded(self) -> None:
        listed = subprocess.run(["git", "ls-files", "-z"], cwd=ROOT, check=True, text=True, stdout=subprocess.PIPE).stdout
        tracked = [path for path in listed.split("\0") if path and (ROOT / path).is_file()]
        entries = tomllib.loads((ROOT / MANIFEST).read_text(encoding="utf-8"))["adapted"]
        self.assertEqual(problems(entries, tracked, lambda path: (ROOT / path).read_bytes()), [])

    def check(self, entries: list[dict], tracked: dict[str, bytes]) -> str:
        return "\n".join(problems(entries, list(tracked), tracked.__getitem__))

    def test_a_missing_entry_fails(self) -> None:
        self.assertEqual(self.check([self.ENTRY], {"a.patch": b"a"}), "")
        for path, body in (
            ("b.patch", b""),
            ("vendor/new/src/lib.rs", b""),
            (".github/actions/new/upstream.json", b""),
            ("src/new.rs", b"//! Adapted from https://example.test/new.rs\n"),
        ):
            with self.subTest(path=path):
                self.assertIn("not in THIRD-PARTY-ADAPTED.toml", self.check([self.ENTRY], {"a.patch": b"a", path: body}))

    def test_a_wrong_entry_fails(self) -> None:
        for change, said in (
            ({"sha256": "0" * 64}, "changed; review"),
            ({"license": "GPL-3.0-only"}, "is not accepted"),
            ({"upstream_commit": "abc"}, "not a full commit"),
            ({"upstream_commit": None}, "names the upstream commit"),
            ({"path": "gone.patch"}, "no such tracked file"),
            ({"changes": None}, "wrong fields"),
        ):
            with self.subTest(change=change):
                entry = {key: value for key, value in {**self.ENTRY, **change}.items() if value is not None}
                self.assertIn(said, self.check([entry], {"a.patch": b"a"}))


if __name__ == "__main__":
    unittest.main()
