from pathlib import Path
import os
import shutil
import struct
import subprocess
import tempfile
import unittest
import zipfile

from tests.operations.test_release_manifest import SOURCE, resource_section
from validation.release_pdb import MSF7, verify_pdb_pair


ROOT = Path(__file__).resolve().parents[2]
GUID = bytes(range(16))


def pair(directory: Path, *, guid: bytes = GUID, age: int = 1, name: bytes = b"plurxd.pdb") -> None:
    codeview = b"RSDS" + GUID + struct.pack("<I", 1) + name + b"\0"
    debug = struct.pack("<IIHH4I", 0, 0, 0, 0, 2, len(codeview), 0x101C, 540)
    executable = bytearray(540 + len(codeview)); executable[:2] = b"MZ"
    struct.pack_into("<I", executable, 60, 64)
    executable[64:68] = b"PE\0\0"
    struct.pack_into("<H", executable, 68, 0x8664)
    struct.pack_into("<H", executable, 70, 1)
    struct.pack_into("<H", executable, 84, 240)
    struct.pack_into("<H", executable, 88, 0x20B)
    struct.pack_into("<II", executable, 88 + 160, 0x1000, 28)
    struct.pack_into("<4I", executable, 328 + 8, len(debug + codeview), 0x1000, len(debug + codeview), 512)
    executable[512:540] = debug; executable[540:] = codeview
    # A second section carries the application manifest Windows packaging
    # also verifies (validation/release_manifest.py).
    rsrc = resource_section([SOURCE.read_bytes()], 0x2000)
    struct.pack_into("<I", executable, 88 + 108, 16)  # NumberOfRvaAndSizes
    struct.pack_into("<H", executable, 70, 2)
    struct.pack_into("<II", executable, 88 + 112 + 16, 0x2000, len(rsrc))
    executable.extend(bytes(1024 - len(executable)))
    struct.pack_into("<4I", executable, 368 + 8, len(rsrc), 0x2000, len(rsrc), 1024)
    executable.extend(rsrc)
    (directory / "plurxd.exe").write_bytes(executable)
    pdb = bytearray(512 * 5); pdb[:32] = MSF7
    struct.pack_into("<6I", pdb, 32, 512, 4, 5, 16, 0, 1)
    struct.pack_into("<I", pdb, 512, 2)
    struct.pack_into("<4I", pdb, 1024, 2, 0, 28, 3)
    struct.pack_into("<3I", pdb, 1536, 20000404, 42, age)
    pdb[1548:1564] = guid
    (directory / "plurxd.pdb").write_bytes(pdb)


class PdbPairCase(unittest.TestCase):
    def test_every_stream_block_map_is_bounded_before_identity_acceptance(self):
        with tempfile.TemporaryDirectory() as raw:
            root = Path(raw)
            cases = ((3, 0, 28, 512, 3, 999999),  # later stream outside file
                     (3, 0, 28, 512, 3),          # later stream map truncated
                     (2, 0, 513, 3, 999999),      # later identity block outside file
                     (2, 0, 513, 3))             # later identity map truncated
            for directory in cases:
                pair(root)
                path = root / "plurxd.pdb"; data = bytearray(path.read_bytes())
                struct.pack_into("<I", data, 44, len(directory) * 4)
                struct.pack_into(f"<{len(directory)}I", data, 1024, *directory)
                path.write_bytes(data)
                with self.subTest(directory=directory), self.assertRaisesRegex(ValueError, "block map|block exceeds"):
                    verify_pdb_pair(root / "plurxd.exe", path)
            # A genuine multi-block identity stream with a valid later map remains accepted.
            pair(root); path = root / "plurxd.pdb"; data = bytearray(path.read_bytes())
            struct.pack_into("<I", data, 44, 20)
            struct.pack_into("<5I", data, 1024, 2, 0, 513, 3, 4)
            path.write_bytes(data)
            self.assertEqual(verify_pdb_pair(root / "plurxd.exe", path), "plurxd.pdb")

    def test_windows_archive_does_not_label_another_machine_as_x86_64(self):
        with tempfile.TemporaryDirectory() as raw:
            root = Path(raw); pair(root)
            path = root / "plurxd.exe"; data = bytearray(path.read_bytes())
            struct.pack_into("<H", data, 68, 0xAA64); path.write_bytes(data)
            with self.assertRaisesRegex(ValueError, "machine"):
                verify_pdb_pair(path, root / "plurxd.pdb")

    def test_codeview_basename_is_retained_even_when_the_build_output_was_renamed(self):
        with tempfile.TemporaryDirectory() as raw:
            root = Path(raw); pair(root, name=b"plurxd-012345abcdef.pdb")
            self.assertEqual(verify_pdb_pair(root / "plurxd.exe", root / "plurxd.pdb"),
                             "plurxd-012345abcdef.pdb")
            pair(root, name=b"unrelated.pdb")
            with self.assertRaisesRegex(ValueError, "unrelated"):
                verify_pdb_pair(root / "plurxd.exe", root / "plurxd.pdb")

    def test_codeview_guid_and_age_must_match_the_retained_pdb(self):
        with tempfile.TemporaryDirectory() as raw:
            root = Path(raw); pair(root)
            verify_pdb_pair(root / "plurxd.exe", root / "plurxd.pdb")
            for guid, age in ((bytes(reversed(GUID)), 1), (GUID, 2)):
                pair(root, guid=guid, age=age)
                with self.assertRaisesRegex(ValueError, "GUID or age"):
                    verify_pdb_pair(root / "plurxd.exe", root / "plurxd.pdb")

    def test_missing_symlink_and_torn_pdb_fail_closed(self):
        with tempfile.TemporaryDirectory() as raw:
            root = Path(raw); pair(root)
            (root / "plurxd.pdb").unlink()
            with self.assertRaises(ValueError):
                verify_pdb_pair(root / "plurxd.exe", root / "plurxd.pdb")
            pair(root); (root / "other").write_bytes((root / "plurxd.pdb").read_bytes())
            (root / "plurxd.pdb").unlink(); (root / "plurxd.pdb").symlink_to(root / "other")
            with self.assertRaises(ValueError):
                verify_pdb_pair(root / "plurxd.exe", root / "plurxd.pdb")
            (root / "plurxd.pdb").unlink(); (root / "plurxd.pdb").write_bytes(b"torn")
            with self.assertRaises(ValueError):
                verify_pdb_pair(root / "plurxd.exe", root / "plurxd.pdb")

    def test_windows_archive_retains_the_verified_pair_and_refuses_missing_pdb(self):
        with tempfile.TemporaryDirectory() as raw:
            root = Path(raw)
            (root / "scripts").mkdir(); (root / "validation").mkdir()
            (root / "deploy/windows").mkdir(parents=True)
            shutil.copy2(ROOT / "scripts/package-windows", root / "scripts/package-windows")
            shutil.copy2(ROOT / "validation/release_pdb.py", root / "validation/release_pdb.py")
            shutil.copy2(ROOT / "validation/release_manifest.py", root / "validation/release_manifest.py")
            (root / "crates/plurxd").mkdir(parents=True)
            shutil.copy2(SOURCE, root / "crates/plurxd/plurxd.manifest")
            (root / "validation/__init__.py").touch()
            (root / "deploy/plurx.example.toml").write_text("# own fixture\n")
            (root / "deploy/windows/README.md").write_text("own fixture\n")
            release = root / "build/x86_64-pc-windows-msvc/release"; release.mkdir(parents=True)
            pair(release)
            # Minimal preflight hosts have Python (required by verification),
            # not Info-ZIP. A hostile executable proves packaging does not
            # accidentally rely on a developer machine's installed `zip`.
            tools = root / "tools"; tools.mkdir()
            zip_command = tools / "zip"
            zip_command.write_text("#!/bin/sh\necho unexpected external zip >&2\nexit 127\n")
            zip_command.chmod(0o755)
            environment = {**os.environ, "CARGO_TARGET_DIR": str(root / "build"),
                           "PATH": str(tools) + os.pathsep + os.environ.get("PATH", os.defpath)}
            command = [str(root / "scripts/package-windows")]
            subprocess.run(command, env=environment, check=True, capture_output=True)
            archive = root / "target/windows-package/plurxd-windows-x86_64.zip"
            with zipfile.ZipFile(archive) as zipped:
                names = set(zipped.namelist())
                self.assertIn("plurx-windows-x86_64/plurxd.exe", names)
                self.assertIn("plurx-windows-x86_64/plurxd.pdb", names)
                self.assertEqual(zipped.read("plurx-windows-x86_64/plurxd.exe"),
                                 (release / "plurxd.exe").read_bytes())
                self.assertEqual(zipped.read("plurx-windows-x86_64/plurxd.pdb"),
                                 (release / "plurxd.pdb").read_bytes())
            (release / "plurxd.pdb").unlink()
            result = subprocess.run(command, env=environment, capture_output=True)
            self.assertNotEqual(result.returncode, 0)


if __name__ == "__main__":
    unittest.main()
