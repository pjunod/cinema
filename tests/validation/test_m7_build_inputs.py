"""Check workspace build inputs across daemon crate moves."""

from pathlib import Path
import re
import tomllib
import unittest


ROOT = Path(__file__).resolve().parents[2]
STAMP = 'PLURX_M7_SOURCE_SHA256'
PROBE = 'plurx_dv_segment_probe'
# The next literal in concat!(env!(...), "...") or Path::new(env!(...)).join("...").
MANIFEST_PATH = re.compile(
    r'env!\("CARGO_MANIFEST_DIR"\)\s*(?:,|\)\s*\.join\()\s*"([^"]*)"'
)


class M7BuildInputs(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.readers = set()
        cls.probe_users = set()
        cls.paths = []
        cls.members = {}
        for manifest in sorted((ROOT / "crates").glob("*/Cargo.toml")):
            member = manifest.parent
            src = member / "src"
            if not src.is_dir():
                continue
            build = member / "build.rs"
            cls.members[member] = (
                build.read_text() if build.is_file() else "", manifest.read_text()
            )
            for path in src.rglob("*.rs"):
                if not path.is_file():
                    continue
                text = path.read_text()
                if f'env!("{STAMP}")' in text:
                    cls.readers.add(member)
                if PROBE in text:
                    cls.probe_users.add(member)
                for suffix in MANIFEST_PATH.findall(text):
                    if "target" not in suffix.split("/"):
                        cls.paths.append((member, path, suffix))

    def test_every_crate_reading_the_m7_stamp_builds_it_and_no_other(self):
        self.assertIn(ROOT / "crates/plurxd", self.members)
        self.assertEqual(len(self.readers), 1, self.readers)
        for member, (build, manifest) in self.members.items():
            stamps = "m7_source::cargo_directives" in build
            self.assertEqual(member in self.readers, stamps, member)
            if stamps:
                self.assertIn("sha2", tomllib.loads(manifest).get("build-dependencies", {}), member)

    def test_every_crate_naming_the_segment_probe_cfg_declares_it(self):
        self.assertTrue(self.probe_users)
        for member in self.probe_users:
            build, manifest = self.members[member]
            self.assertTrue(
                f"cargo:rustc-check-cfg=cfg({PROBE})" in build or f"cfg({PROBE})" in manifest,
                member,
            )
            self.assertIn(
                f"#![cfg_attr({PROBE}, allow(dead_code))]",
                (member / "src/lib.rs").read_text(),
                member,
            )

    def test_manifest_relative_paths_resolve_from_their_crate(self):
        self.assertTrue(self.paths)
        for member, path, suffix in self.paths:
            target = member / suffix.lstrip("/")
            self.assertTrue(target.exists(), f"{path}: {suffix} resolves to missing {target}")
