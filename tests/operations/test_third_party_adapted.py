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
SELF = "tests/operations/test_third_party_adapted.py"
TREE = re.compile(r"(vendor/[^/]+|\.github/actions/[^/]+(?=/upstream\.json$))(?:/|$)")
# A file says it is derived by naming its upstream near the top: a link on the
# same line, or FFmpeg and its like by name.
MARKER = re.compile(
    rb"(?:^\W{1,6}Upstream:|\b(?:adapted|backported|copied|derived|ported) from\b)"
    rb".*?(?:https?://|\b(?:FFmpeg|jellyfin-ffmpeg|libplacebo|mpv|libbluray|libass|moby|Kodi) )",
    re.IGNORECASE | re.MULTILINE,
)
ADAPTED_COMMIT = re.compile(rb"(?:adapted|backported|cherry picked) from (?:\w+ )*commit [0-9a-f]{12}", re.IGNORECASE)
VERSION = re.compile(rb'^version = "([^"]+)"', re.MULTILINE)
COMMIT = re.compile(r"[0-9a-f]{40}")
REQUIRED = {"path", "origin", "upstream_version", "license", "kind", "changes"}
OPTIONAL = {"upstream_commit", "upstream_path", "record", "sha256"}
KINDS = {"adapted", "backport", "own", "patch", "vendored"}
LICENSES = {"Apache-2.0", "LGPL-2.1-or-later", "MIT", "Unlicense"}
# One patch for the separately built GPL FFmpeg carries GPL-2.0-only headers.
# No other file may.
LICENSE_EXCEPTIONS = {
    "deploy/pi-runtime-assets/jellyfin-8.1.3-rpi.patch": "LGPL-2.1-or-later AND GPL-2.0-only AND "
    "((GPL-2.0-or-later WITH Linux-syscall-note) OR BSD-3-Clause) AND MIT AND BSD-3-Clause",
}


def expected(tracked: list[str], read: Callable[[str], bytes]) -> set[str]:
    """Every path the manifest must name."""
    found = set()
    for path in tracked:
        if path.startswith("docs/") or path.endswith(".md") or path in (MANIFEST, SELF):
            continue
        if tree := TREE.match(path):
            found.add(tree[1])
        elif path.endswith((".patch", ".diff")) or MARKER.search(read(path)[:4096]):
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
        if entry["license"] not in LICENSES and entry["license"] != LICENSE_EXCEPTIONS.get(path):
            out.append(f"{path}: licence {entry['license']} is not accepted")
        if "upstream_commit" in entry and not COMMIT.fullmatch(entry["upstream_commit"]):
            out.append(f"{path}: upstream_commit is not a full commit")
        if kind in ("adapted", "backport") and "upstream_commit" not in entry:
            out.append(f"{path}: a {kind} file names the upstream commit it came from")
        if (kind == "own") != (entry["origin"] == "plurx"):
            out.append(f"{path}: only plurx's own text has kind own and origin plurx")
        if kind == "vendored":
            cargo = f"{path}/Cargo.toml"
            if cargo in files and (found := VERSION.search(read(cargo))) and found[1].decode() != entry["upstream_version"]:
                out.append(f"{path}: Cargo.toml says version {found[1].decode()}")
            record = entry.get("record", "")
            if "sha256" in entry or record not in files or not record.startswith(path + "/"):
                out.append(f"{path}: a vendored tree names a record of its changes inside it")
        elif path not in files:
            out.append(f"{path}: no such tracked file")
        elif kind not in ("adapted", "backport") and ADAPTED_COMMIT.search(read(path)):
            out.append(f"{path}: names an upstream commit, so it is a backport")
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
            ("b.diff", b""),
            ("src/new.rs", b"//! Adapted from https://example.test/new.rs\n"),
            ("src/new.json", b'{"comment": "Adapted from https://example.test/new.json"}'),
            ("scripts/new", b"#!/bin/sh\n# This script is derived from https://example.test/new\n"),
            ("src/new.c", b"// Adapted from FFmpeg libavcodec/new.c\n"),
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
            ({"kind": "own", "upstream_commit": None}, "only plurx's own"),
            ({"license": "GPL-2.0-only"}, "is not accepted"),
        ):
            with self.subTest(change=change):
                entry = {key: value for key, value in {**self.ENTRY, **change}.items() if value is not None}
                self.assertIn(said, self.check([entry], {"a.patch": b"a"}))

    def test_a_backport_or_version_cannot_be_mislabelled(self) -> None:
        body = b"Adapted from FFmpeg commit 0123456789abcdef\n"
        entry = {**self.ENTRY, "kind": "patch", "sha256": hashlib.sha256(body).hexdigest()}
        self.assertIn("so it is a backport", self.check([entry], {"a.patch": body}))
        tree = {"path": "vendor/x", "origin": "https://example.test/x", "upstream_version": "2", "license": "MIT",
                "kind": "vendored", "record": "vendor/x/P.md", "changes": "One."}
        files = {"vendor/x/P.md": b"", "vendor/x/Cargo.toml": b'[package]\nversion = "1"\n'}
        self.assertEqual(self.check([tree], files), "vendor/x: Cargo.toml says version 1")


if __name__ == "__main__":
    unittest.main()
