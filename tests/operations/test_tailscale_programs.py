"""Every Cinema package carries the same pinned Tailscale release."""
import importlib.machinery
import importlib.util
import io
import json
from pathlib import Path
import re
import subprocess
import tarfile
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]


def tool():
    loader = importlib.machinery.SourceFileLoader("tailscale_programs", str(ROOT / "scripts/tailscale-programs"))
    module = importlib.util.module_from_spec(importlib.util.spec_from_loader(loader.name, loader))
    loader.exec_module(module)
    return module


def archive(path, names):
    with tarfile.open(path, "w:gz") as target:
        for name in names:
            info = tarfile.TarInfo(name)
            info.size = 2
            target.addfile(info, io.BytesIO(b"ok"))


def originals(patch):
    """The files a patch starts from, as far as its hunks show them."""
    files, lines, line = {}, None, 0
    for text in patch.splitlines():
        if text.startswith("--- a/"):
            lines, line = files.setdefault(text[6:].split("\t")[0], []), 0
        elif text.startswith("@@"):
            start = int(re.match(r"@@ -(\d+)", text)[1])
            lines.extend(f"// line {n}" for n in range(line + 1, start))
            line = start - 1
        elif not text.startswith("+") and lines is not None:
            lines.append(text[1:])
            line += 1
    return {name: "\n".join(content) + "\n" for name, content in files.items()}


class TailscaleProgramsTest(unittest.TestCase):
    def test_image_packages_and_notices_name_one_version(self):
        version = json.loads((ROOT / "deploy/packaging/tailscale.json").read_text())["version"]
        images = re.findall(r"--from=tailscale/tailscale:v([0-9.]+)@sha256:", (ROOT / "Dockerfile").read_text())
        self.assertEqual(images, [version])
        self.assertIn(f"`tailscale` and `tailscaled` {version} programs", (ROOT / "THIRD-PARTY-NOTICES.md").read_text())

    def test_release_packages_receive_the_programs(self):
        workflow = (ROOT / ".github/workflows/github-release.yml").read_text()
        self.assertEqual(workflow.count('--tailscale-dir "$RUNNER_TEMP/tailscale"'), 2)
        for platform in ("linux", "macos"):
            self.assertIn(f"scripts/tailscale-programs --platform {platform} ", workflow)

    def test_only_the_two_programs_leave_an_archive(self):
        with tempfile.TemporaryDirectory() as directory:
            directory = Path(directory)
            archive(directory / "good.tgz", ["ts/tailscale", "ts/tailscaled", "ts/systemd/tailscaled.service"])
            (directory / "out").mkdir()
            tool().programs_from(directory / "good.tgz", directory / "out")
            self.assertEqual(sorted(p.name for p in (directory / "out").iterdir()), ["tailscale", "tailscaled"])
            for names in (["ts/tailscale"], ["a/tailscale", "b/tailscale", "a/tailscaled"], ["../x/tailscale", "ts/tailscaled"]):
                archive(directory / "bad.tgz", names)
                with self.assertRaises(ValueError):
                    tool().programs_from(directory / "bad.tgz", directory / "out")

    def test_a_download_that_differs_from_its_pin_is_refused(self):
        with tempfile.TemporaryDirectory() as directory:
            source, target = Path(directory) / "source", Path(directory) / "target"
            source.write_bytes(b"changed")
            with self.assertRaises(ValueError):
                tool().fetch(source.as_uri(), "0" * 64, target)
            self.assertFalse(target.exists())

    def test_the_wifi_patch_applies_exactly_or_stops_the_build(self):
        patch = (ROOT / "deploy/packaging/tailscale-gvisor-wifi.patch").read_text()
        with tempfile.TemporaryDirectory() as directory:
            directory = Path(directory)
            for file, hunks in originals(patch).items():
                (directory / file).parent.mkdir(parents=True, exist_ok=True)
                (directory / file).write_text(hunks)
            tool().patched(directory)
            tcp = directory / "pkg/tcpip/transport/tcp"
            self.assertIn("c.undoSpuriousRTO()", (tcp / "snd.go").read_text())
            self.assertIn("c.checkDelayExit(", (tcp / "cubic.go").read_text())
            # A source the patch does not fit, here because it already has it.
            with self.assertRaises(subprocess.CalledProcessError):
                tool().patched(directory)


if __name__ == "__main__":
    unittest.main()
