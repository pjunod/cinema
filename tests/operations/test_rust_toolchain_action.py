"""The toolchain action: no network when the pin is installed, an install when it is not."""
import os
from pathlib import Path
import re
import subprocess
import tempfile
import textwrap
import tomllib
import unittest

ROOT = Path(__file__).resolve().parents[2]
ACTION = ROOT / ".github/actions/rust-toolchain"
CHANNEL = tomllib.loads((ROOT / "rust-toolchain.toml").read_text())["toolchain"]["channel"]
HOST = "x86_64-unknown-linux-gnu"
# Fleet policies have trusted the WAL backstop by its file digest, so it moves separately.
UPSTREAM = {"cluster-wal-backstop.yml"}

# A rustup whose installation is the files under $STATE. Only `toolchain
# install` needs the network; it is down for the first $OUTAGES calls.
RUSTUP = r"""#!/usr/bin/env bash
set -eu
echo "$*" >> "$STATE/calls"
case "$1 $2" in
  "toolchain list") cat "$STATE/toolchains" ;;
  "component list")
    [ -s "$STATE/toolchains" ] || { echo "asked about an absent toolchain" >&2; exit 9; }
    cat "$STATE/components" ;;
  "toolchain install")
    channel=$3
    count=$(($(cat "$STATE/installs") + 1)); echo "$count" > "$STATE/installs"
    [ "$count" -gt "$OUTAGES" ] || { echo "tunnel error: unsuccessful" >&2; exit 1; }
    echo "$channel-HOST (active, default)" > "$STATE/toolchains"
    printf '%s\n' cargo-HOST rust-std-HOST rustc-HOST >> "$STATE/components"
    while [ $# -gt 0 ]; do
      case "$1" in
        --component) echo "${2%-preview}-HOST" >> "$STATE/components" ;;
        --target) echo "rust-std-$2" >> "$STATE/components" ;;
      esac
      shift
    done ;;
  "default "*) ;;
  *) echo "unexpected rustup $*" >&2; exit 9 ;;
esac
""".replace("HOST", HOST)
PROXY = r"""#!/usr/bin/env bash
[ "$RUSTUP_AUTO_INSTALL" = 0 ] || { echo "would download" >&2; exit 9; }
[ "$1" = "+CHANNEL" ] && [ -s "$STATE/toolchains" ] && echo "NAME CHANNEL (fixture)"
""".replace("CHANNEL", CHANNEL)


class RustToolchainActionTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.state = Path(temporary.name)
        self.bin = self.state / "bin"
        self.bin.mkdir()
        for name in ("toolchains", "components", "calls", "env", "path"):
            (self.state / name).write_text("")
        (self.state / "installs").write_text("0\n")
        self.write_rustup(self.bin)
        # Nothing but rustup may reach the network, and only to install.
        self.tool(self.bin / "curl", '#!/bin/sh\necho "curl $*" >> "$STATE/calls"\nexit 7\n')

    def tool(self, path, text):
        path.write_text(text)
        path.chmod(0o755)

    def write_rustup(self, directory):
        self.tool(directory / "rustup", RUSTUP)
        for name in ("rustc", "cargo"):
            self.tool(directory / name, PROXY.replace("NAME", name))

    def preinstall(self, *components, toolchain=CHANNEL):
        (self.state / "toolchains").write_text(f"{toolchain}-{HOST} (active, default)\n")
        names = ("cargo", "rust-std", "rustc", *components)
        (self.state / "components").write_text("".join(f"{name}-{HOST}\n" for name in names))

    def run_setup(self, *, outages=0, command=None, cwd=ROOT, **environment):
        return subprocess.run(
            command or ["bash", str(ACTION / "setup.sh")], cwd=cwd, capture_output=True, text=True, timeout=60,
            env={"PATH": f"{self.bin}:/usr/bin:/bin", "HOME": str(self.state), "TMPDIR": str(self.state),
                 "STATE": str(self.state), "OUTAGES": str(outages), "RUST_TOOLCHAIN_RETRY_DELAY": "0",
                 "GITHUB_ENV": str(self.state / "env"), "GITHUB_PATH": str(self.state / "path"),
                 **environment})

    def calls(self):
        return (self.state / "calls").read_text().splitlines()

    def installs(self):
        return [call for call in self.calls() if call.startswith(("toolchain install", "curl"))]

    def test_an_installed_toolchain_needs_no_network(self):
        self.preinstall("rustfmt", "clippy", "llvm-tools")
        result = self.run_setup(outages=99, RUST_COMPONENTS="llvm-tools-preview, clippy", RUST_TARGETS=HOST)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.installs(), [])
        self.assertIn("nothing to download", result.stdout)
        self.assertEqual(self.calls()[-1], f"default {CHANNEL}")

    def test_a_missing_toolchain_is_installed_through_a_short_outage(self):
        result = self.run_setup(outages=2)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.installs(), 3 * [
            f"toolchain install {CHANNEL} --profile minimal --no-self-update"
            " --component rustfmt --component clippy"])

    def test_only_what_the_pin_and_the_job_ask_for_counts_as_installed(self):
        cases = {
            "another release": (("rustfmt", "clippy"), CHANNEL + "0", {}),
            "a pinned component": (("rustfmt",), CHANNEL, {}),
            "a requested component": (("rustfmt", "clippy"), CHANNEL, {"RUST_COMPONENTS": "llvm-tools-preview"}),
            "a requested target": (("rustfmt", "clippy"), CHANNEL, {"RUST_TARGETS": "aarch64-apple-darwin"}),
        }
        for name, (components, toolchain, asked) in cases.items():
            with self.subTest(missing=name):
                (self.state / "calls").write_text("")
                self.preinstall(*components, toolchain=toolchain)
                result = self.run_setup(**asked)
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(len(self.installs()), 1)

    def test_a_lasting_outage_fails_after_a_bounded_number_of_attempts(self):
        result = self.run_setup(outages=99)
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(len(self.installs()), 4)
        self.assertIn("::error::install_toolchain failed 4 times", result.stderr)

    def test_later_steps_get_the_cargo_environment(self):
        self.preinstall("rustfmt", "clippy")
        self.assertEqual(self.run_setup().returncode, 0)
        self.assertEqual((self.state / "env").read_text().splitlines(),
                         [f"CARGO_HOME={self.state}/.cargo", "CARGO_INCREMENTAL=0", "CARGO_TERM_COLOR=always"])
        (self.state / "env").write_text("")
        self.assertEqual(self.run_setup(CARGO_HOME="/cache/cargo", CARGO_INCREMENTAL="1",
                                        CARGO_TERM_COLOR="never").returncode, 0)
        self.assertEqual((self.state / "env").read_text(), "CARGO_HOME=/cache/cargo\n")

    def test_a_rustup_outside_the_path_is_found_and_put_on_it(self):
        home = self.state / ".cargo/bin"
        home.mkdir(parents=True)
        for name in ("rustup", "rustc", "cargo"):
            (self.bin / name).rename(home / name)
        self.preinstall("rustfmt", "clippy")
        result = self.run_setup()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.installs(), [])
        self.assertEqual((self.state / "path").read_text(), f"{home}\n")

    def test_a_host_without_rustup_gets_the_checked_installer(self):
        for name in ("rustup", "rustc", "cargo"):
            (self.bin / name).unlink()
        home = self.state / ".cargo/bin"
        home.mkdir(parents=True)
        fixture = self.state / "fixture"
        fixture.mkdir()
        self.write_rustup(fixture)
        self.tool(self.bin / "uname", '#!/bin/sh\n[ "$1" = -s ] && echo Linux || echo x86_64\n')
        self.tool(self.state / "init", f'#!/bin/sh\ncp "{fixture}"/* "{home}/"\n')
        self.tool(self.bin / "curl", '#!/bin/sh\necho "curl $*" >> "$STATE/calls"\n'
                  'while [ "$1" != --output ]; do shift; done\ncp "$STATE/init" "$2"\n')
        check = '#!/bin/sh\ncat > "$STATE/checked"\nexit %d\n'
        self.tool(self.bin / "sha256sum", check % 1)
        self.assertNotEqual(self.run_setup().returncode, 0)
        self.assertFalse((home / "rustup").exists(), "an installer that fails its checksum ran")

        (self.state / "calls").write_text("")
        self.tool(self.bin / "sha256sum", check % 0)
        result = self.run_setup()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(len(self.installs()), 2)
        gate = (ROOT / "docker/Dockerfile.rust-gate").read_text()
        url = re.search(r"https://static\.rust-lang\.org/\S+/rustup-init", self.installs()[0])[0]
        self.assertIn(url, gate)
        self.assertIn((self.state / "checked").read_text().split()[0], gate)

    def test_every_job_uses_the_action(self):
        for path in sorted((ROOT / ".forgejo/workflows").glob("*.yml")):
            self.assertEqual("dtolnay/rust-toolchain" in path.read_text(), path.name in UPSTREAM, path.name)

    def test_lanes_that_build_a_submitted_commit_accept_one_without_the_action(self):
        older = self.state / "older"
        older.mkdir()
        for name in ("compile.yml", "uncapped-lane.yml"):
            text = (ROOT / ".forgejo/workflows" / name).read_text()
            self.assertNotIn("uses: ./.github/actions/rust-toolchain", text, name)
            step = text.split("      - name: Select the pinned Rust toolchain\n", 1)[1].split("\n      - ", 1)[0]
            script = textwrap.dedent(step.split("        run: |\n", 1)[1])
            for present, source in ((True, ROOT), (True, older), (False, older)):
                with self.subTest(workflow=name, installed=present, source=source.name):
                    for record in ("toolchains", "components", "calls", "env"):
                        (self.state / record).write_text("")
                    if present:
                        self.preinstall("rustfmt", "clippy")
                    result = self.run_setup(command=["bash", "-e", "-c", script], cwd=source,
                                            CARGO_TERM_COLOR="never")
                    self.assertEqual(result.returncode, 0, result.stderr)
                    self.assertEqual(len(self.installs()), 0 if present else 1)
                    # These workflows choose their own colour setting.
                    environment = (self.state / "env").read_text()
                    self.assertIn("CARGO_INCREMENTAL=0\n", environment)
                    self.assertNotIn("CARGO_TERM_COLOR", environment)

    def test_a_pin_this_cannot_read_is_an_error(self):
        for pin in (f'channel = "{CHANNEL}"\ncomponents = [\n  "clippy",\n]\n',
                    'channel = "stable"\ncomponents = ["clippy"]\n'):
            (self.state / "rust-toolchain.toml").write_text("[toolchain]\n" + pin)
            self.preinstall("rustfmt", "clippy")
            self.assertNotEqual(self.run_setup(cwd=self.state).returncode, 0, pin)

    def test_the_sparse_store_shard_checks_out_the_action(self):
        shard = (ROOT / ".forgejo/workflows/store-shards.yml").read_text().split("\n  shard:\n", 1)[1]
        self.assertIn("          sparse-checkout: |\n            validation\n"
                      "            .github/actions/rust-toolchain\n", shard.split("uses: ./.github", 1)[0])


if __name__ == "__main__":
    unittest.main()
