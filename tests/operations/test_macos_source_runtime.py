"""Source installs assemble the macOS companion before touching server state."""
import hashlib
import importlib.machinery
import importlib.util
import io
import json
import os
import plistlib
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
SCRIPT = ROOT / "scripts/build-macos-source-runtime"
loader = importlib.machinery.SourceFileLoader("macos_source_runtime", str(SCRIPT))
spec = importlib.util.spec_from_loader(loader.name, loader)
runtime = importlib.util.module_from_spec(spec)
loader.exec_module(runtime)
COMMIT = "0123456789abcdef0123456789abcdef01234567"


class MacosSourceToolchainTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.channel = "9.87.6"
        (self.root / "rust-toolchain.toml").write_text(f'[toolchain]\nchannel = "{self.channel}"\n')
        patch = mock.patch.object(runtime, "ROOT", self.root)
        patch.start()
        self.addCleanup(patch.stop)
        self.rustc = self.root / "toolchain/bin/rustc"
        self.rustup = str(self.root / "cargo/bin/rustup")
        self.lookup = [self.rustup, "which", "--toolchain", self.channel, "rustc"]

    def test_missing_pinned_toolchain_is_installed_then_selected(self):
        with mock.patch.object(runtime, "ensure_rustup", return_value=self.rustup), \
                mock.patch.object(runtime, "output", side_effect=[
                    subprocess.CalledProcessError(1, self.lookup), str(self.rustc), f"rustc {self.channel} (fixture)",
                ]) as output, mock.patch.object(runtime, "run") as run:
            self.assertEqual(runtime.ensure_rust_toolchain(), self.rustc)
        run.assert_called_once_with([
            self.rustup, "toolchain", "install", self.channel, "--profile", "minimal", "--no-self-update",
        ])
        self.assertEqual([call.args[0] for call in output.call_args_list], [self.lookup, self.lookup, [self.rustc, "--version"]])
        for call in output.call_args_list[:2]:
            self.assertEqual(call.kwargs["env"]["RUSTUP_AUTO_INSTALL"], "0")

    def test_installed_pin_needs_no_download_or_homebrew(self):
        with mock.patch.object(runtime, "find_tool", return_value=self.rustup) as find, \
                mock.patch.object(runtime, "output", side_effect=[str(self.rustc), f"rustc {self.channel} (fixture)"]), \
                mock.patch.object(runtime, "run") as run:
            self.assertEqual(runtime.ensure_rust_toolchain(), self.rustc)
        self.assertEqual(find.call_count, 1)
        run.assert_not_called()

    def test_failed_toolchain_install_stops_without_retrying_lookup(self):
        with mock.patch.object(runtime, "ensure_rustup", return_value=self.rustup), \
                mock.patch.object(runtime, "output", side_effect=subprocess.CalledProcessError(1, self.lookup)) as output, \
                mock.patch.object(runtime, "run", side_effect=subprocess.CalledProcessError(1, "install")):
            with self.assertRaises(subprocess.CalledProcessError):
                runtime.ensure_rust_toolchain()
        output.assert_called_once()

    def test_pin_unavailable_after_install_has_actionable_error(self):
        with mock.patch.object(runtime, "ensure_rustup", return_value=self.rustup), \
                mock.patch.object(runtime, "output", side_effect=subprocess.CalledProcessError(1, self.lookup)), \
                mock.patch.object(runtime, "run"):
            with self.assertRaisesRegex(ValueError, f"installed Rust {self.channel} but cannot locate"):
                runtime.ensure_rust_toolchain()

    def test_wrong_compiler_is_rejected(self):
        with mock.patch.object(runtime, "ensure_rustup", return_value=self.rustup), \
                mock.patch.object(runtime, "output", side_effect=[str(self.rustc), "rustc 1.98.0 (fixture)"]), \
                mock.patch.object(runtime, "run") as run:
            with self.assertRaisesRegex(ValueError, "differs from rust-toolchain.toml"):
                runtime.ensure_rust_toolchain()
        run.assert_not_called()

    def test_rustup_in_custom_cargo_home_is_found_without_path_or_brew(self):
        rustup = Path(self.rustup)
        rustup.parent.mkdir(parents=True)
        rustup.write_text("fixture")
        rustup.chmod(0o755)
        with mock.patch.dict(os.environ, {"CARGO_HOME": str(rustup.parent.parent)}), \
                mock.patch.object(runtime.shutil, "which", return_value=None) as which, \
                mock.patch.object(runtime, "run") as run:
            self.assertEqual(runtime.ensure_rustup(), self.rustup)
        which.assert_called_once_with("rustup")
        run.assert_not_called()

    def rustup_formula(self):
        formula = self.root / "brew rustup"
        rustup = formula / "bin/rustup"
        rustup.parent.mkdir(parents=True)
        rustup.write_text("fixture")
        rustup.chmod(0o755)
        return formula

    def test_existing_brew_installs_rustup_without_installing_homebrew(self):
        formula = self.rustup_formula()
        brew = str(self.root / "brew/bin/brew")
        with mock.patch.object(runtime, "find_tool", side_effect=[None, brew]), \
                mock.patch.object(runtime, "output", return_value=str(formula)) as output, \
                mock.patch.object(runtime, "run") as run:
            self.assertEqual(runtime.ensure_rustup(), str(formula / "bin/rustup"))
        run.assert_called_once_with([brew, "install", "rustup"])
        output.assert_called_once_with([brew, "--prefix", "rustup"])

    def test_missing_brew_is_installed_before_rustup(self):
        formula = self.rustup_formula()
        brew = str(self.root / "brew/bin/brew")
        with mock.patch.object(runtime, "find_tool", side_effect=[None, None, brew]) as find, \
                mock.patch.object(runtime, "output", return_value=str(formula)), \
                mock.patch.object(runtime, "run") as run:
            self.assertEqual(runtime.ensure_rustup(), str(formula / "bin/rustup"))
        commands = [call.args[0] for call in run.call_args_list]
        self.assertEqual(len(commands), 3)
        self.assertEqual(commands[0][0], "/usr/bin/curl")
        self.assertEqual(commands[0][-1], "https://raw.githubusercontent.com/Homebrew/install/HEAD/install.sh")
        self.assertEqual(commands[1], ["/bin/bash", commands[0][-2]])
        self.assertEqual(commands[2], [brew, "install", "rustup"])
        for call in find.call_args_list[1:]:
            self.assertEqual(call.args[1], [Path("/opt/homebrew/bin/brew"), Path("/usr/local/bin/brew")])

    def test_failed_homebrew_download_never_executes_installer(self):
        with mock.patch.object(runtime, "find_tool", return_value=None), \
                mock.patch.object(runtime, "run", side_effect=subprocess.CalledProcessError(1, "curl")) as run:
            with self.assertRaises(subprocess.CalledProcessError):
                runtime.ensure_rustup()
        run.assert_called_once()
        self.assertEqual(run.call_args.args[0][0], "/usr/bin/curl")

    def test_build_uses_selected_cargo_and_rustc_even_with_homebrew_first(self):
        args = mock.Mock(output=self.root / "target/runtime")
        with mock.patch.object(runtime.platform, "system", return_value="Darwin"), \
                mock.patch.object(runtime.platform, "machine", return_value="arm64"), \
                mock.patch.object(runtime.shutil, "which", return_value="/usr/bin/swift"), \
                mock.patch.object(runtime, "output", side_effect=[COMMIT, ""]), \
                mock.patch.object(runtime, "ensure_rust_toolchain", return_value=self.rustc) as ensure, \
                mock.patch.dict(os.environ, {"PATH": "/opt/homebrew/bin:/usr/bin"}), \
                mock.patch.object(runtime, "run", side_effect=RuntimeError("stop before actual build")) as run:
            with self.assertRaisesRegex(RuntimeError, "stop before actual build"):
                runtime.build(args)
        ensure.assert_called_once_with()
        self.assertEqual(run.call_args.args[0], [
            self.rustc.parent / "cargo", "build", "--locked", "--release", "-p", "plurx-desktop-control", "--bins",
        ])
        env = run.call_args.kwargs["env"]
        self.assertEqual(env["RUSTC"], str(self.rustc))
        self.assertEqual(env["PATH"], f"{self.rustc.parent}:/opt/homebrew/bin:/usr/bin")


class MacosSourceVariantTests(unittest.TestCase):
    def test_the_installed_agent_environment_chooses_the_daemon_build(self):
        with tempfile.TemporaryDirectory() as scratch:
            home = Path(scratch)
            self.assertEqual(runtime.plurxd_features(home), [])
            cluster = home / "Volumes/x/plurx"
            cluster.mkdir(parents=True)
            (cluster / "storage-mode.json").write_text('{"mode": "cluster"}')
            agent = home / "Library/LaunchAgents/com.plurx.plurxd.plist"
            agent.parent.mkdir(parents=True)
            agent.write_bytes(plistlib.dumps({"Label": "com.plurx.plurxd",
                                              "EnvironmentVariables": {"PLURX_DATA_DIR": str(cluster)}}))
            with mock.patch.dict(os.environ, {"PLURXD_VARIANT": ""}):
                self.assertEqual(runtime.plurxd_features(home), ["--features", "cluster"])


class MacosSourceRuntimeTests(unittest.TestCase):
    def test_source_closure_attests_native_identity_and_complete_files(self):
        with tempfile.TemporaryDirectory() as work:
            package = Path(work)
            for name in ["runtime/plurxd", "runtime/ffmpeg", "runtime/ffprobe", "runtime/plurx-source-parser.wasm",
                         "runtime/subtitle-engine/subtitle-engine.json", "Plurx Server.app/Contents/MacOS/plurx-control"]:
                path = package / name
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes(name.encode())
            runtime.seal(package, "0.7.0", COMMIT, "arm64")
            self.assertEqual(json.loads((package / "source-install-v1.json").read_text()),
                             {"schema_version": 1, "source_commit": COMMIT, "architecture": "arm64"})
            release = json.loads((package / "release.json").read_text())
            self.assertEqual(release["architecture"], "arm64")
            closure = json.loads((package / "runtime-closure-v1.json").read_text())
            expected = {str(path.relative_to(package)) for path in package.rglob("*") if path.is_file()} - {"runtime-closure-v1.json"}
            self.assertEqual({entry["path"] for entry in closure["files"]}, expected)
            for entry in closure["files"]:
                self.assertEqual(entry["sha256"], hashlib.sha256((package / entry["path"]).read_bytes()).hexdigest())

    def test_source_closure_refuses_symlinks(self):
        with tempfile.TemporaryDirectory() as work:
            package = Path(work)
            (package / "outside").symlink_to("/tmp")
            with self.assertRaisesRegex(ValueError, "link"):
                runtime.seal(package, "0.7.0", COMMIT, "amd64")

    def test_prebuilt_source_must_match_exact_commit(self):
        with tempfile.TemporaryDirectory() as work:
            binary = Path(work) / "plurxd"
            binary.write_text("fixture")
            binary.chmod(0o755)
            for wrong in ["unknown", COMMIT[:7], "f" * 40]:
                with self.subTest(identity=wrong), mock.patch.object(runtime, "output", return_value=wrong):
                    with self.assertRaisesRegex(ValueError, "differs"):
                        runtime.verify_identity(binary, COMMIT)
            with mock.patch.object(runtime, "output", return_value=COMMIT) as invocation:
                runtime.verify_identity(binary, COMMIT)
                self.assertEqual(invocation.call_args.args[0], [binary, "--source-commit"])

    def test_prebuilt_daemon_symlink_is_rejected_before_execution(self):
        with tempfile.TemporaryDirectory() as work:
            binary = Path(work) / "plurxd"
            binary.symlink_to(sys.executable)
            with mock.patch.object(runtime, "output") as invocation:
                with self.assertRaisesRegex(ValueError, "regular"):
                    runtime.verify_identity(binary, COMMIT)
                invocation.assert_not_called()

    def test_pinned_media_extraction_refuses_traversal_and_links(self):
        with tempfile.TemporaryDirectory() as work:
            for name, kind in [("../escape", tarfile.REGTYPE), ("ffmpeg", tarfile.SYMTYPE)]:
                archive = Path(work) / "media.tar"
                with tarfile.open(archive, "w") as destination:
                    member = tarfile.TarInfo(name)
                    member.type = kind
                    destination.addfile(member, io.BytesIO())
                with self.assertRaisesRegex(ValueError, "unsafe"):
                    runtime.unpack_media(archive, Path(work) / "extract")
                self.assertFalse((Path(work).parent / "escape").exists())

    def test_dry_run_never_builds_or_creates_output(self):
        with tempfile.TemporaryDirectory() as work:
            destination = Path(work) / "runtime"
            result = subprocess.run([sys.executable, SCRIPT, "--output", destination, "--dry-run"], capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertIn("native Rust controllers and Swift tray", result.stdout)
            self.assertFalse(destination.exists())


class MacosSourceInstallerRoutingTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory()
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name).resolve()
        (self.root / "deploy").mkdir()
        (self.root / "scripts").mkdir()
        (self.root / "bin").mkdir()
        (self.root / "home").mkdir()
        # Replace only the external GUI-launch boundary with a fixture tool.
        installer = (ROOT / "deploy/install").read_text().replace("/usr/bin/open", str(self.root / "bin/open"))
        (self.root / "deploy/install").write_text(installer)
        self.log = self.root / "calls"
        self.env = {**os.environ, "HOME": str(self.root / "home"),
                    "PATH": str(self.root / "bin") + os.pathsep + os.environ["PATH"], "SOURCE_TEST_LOG": str(self.log)}
        self.executable("id", '#!/bin/sh\ncase "$1" in -u) echo 501;; -g) echo 20;; esac\n')
        # The fixture host is a Mac, and Macs are Apple Silicon only.
        self.executable("uname", '#!/bin/sh\ncase "$1" in -m) echo arm64;; *) exec /usr/bin/uname "$@";; esac\n')
        self.executable("launchctl", '#!/bin/sh\necho "launchctl $*" >> "$SOURCE_TEST_LOG"\nexit 113\n')
        self.executable("curl", '#!/bin/sh\necho ready\n')
        builder = self.root / "scripts/build-macos-source-runtime"
        builder.write_text('''import os, pathlib, sys
with open(os.environ["SOURCE_TEST_LOG"], "a") as stream: stream.write("build-complete\\n")
package = pathlib.Path(sys.argv[sys.argv.index("--output") + 1])
(package / "control").mkdir(parents=True)
control = package / "control/plurx-control"
control.write_text('#!/bin/sh\\ncase "$*" in status) printf \\'{"result":{"service_state":"%s"}}\\\\n\\' "${SOURCE_TEST_SERVICE_STATE:-stopped}"; exit 0;; *--preflight*) echo "preflight $*" >> "$SOURCE_TEST_LOG"; [ ! -e "$HOME/Applications/Plurx Server.app" ]; exit $?;; esac\\necho "bootstrap $*" >> "$SOURCE_TEST_LOG"\\nif [ "${SOURCE_TEST_BOOTSTRAP_FAIL:-0}" = 1 ]; then [ "${SOURCE_TEST_PARTIAL:-0}" != 1 ] || mkdir -p "$HOME/Library/Application Support/plurx/runtime"; exit 1; fi\\nmkdir -p "$HOME/Library/Application Support/plurx"\\necho \\'{"browser_origin":"http://127.0.0.1:32400"}\\' > "$HOME/Library/Application Support/plurx/installation.json"\\n')
control.chmod(0o755)
''')

    def executable(self, name, text):
        path = self.root / "bin" / name
        path.write_text(text)
        path.chmod(0o755)

    def run_mode(self, mode, *arguments):
        return subprocess.run(["bash", self.root / "deploy/install", mode, *arguments], env=self.env, capture_output=True, text=True)

    def install(self, *arguments):
        return self.run_mode("macos", *arguments)

    def calls(self):
        return self.log.read_text() if self.log.exists() else ""

    def test_default_stages_companion_before_native_bootstrap(self):
        result = self.install()
        self.assertEqual(result.returncode, 0, result.stderr)
        calls = self.calls()
        self.assertLess(calls.index("build-complete"), calls.index("bootstrap"))
        self.assertIn("bootstrap bootstrap macos-source --package", calls)
        self.assertNotIn("kickstart", calls)
        self.assertNotIn("bootout", calls)
        self.assertIn("open it from the GUI login", result.stdout)

    def test_gui_source_install_opens_stable_app_after_successful_bootstrap(self):
        self.executable("launchctl", '#!/bin/sh\necho "launchctl $*" >> "$SOURCE_TEST_LOG"\n[ "$2" = gui/501 ] && exit 0\nexit 113\n')
        self.executable("open", '#!/bin/sh\necho "open $*" >> "$SOURCE_TEST_LOG"\n')
        result = self.install()
        self.assertEqual(result.returncode, 0, result.stderr)
        calls = self.calls()
        self.assertLess(calls.index("bootstrap bootstrap"), calls.index("open "))
        self.assertIn("open " + str(self.root / "home/Applications/Plurx Server.app"), calls)

    def test_build_failure_keeps_running_service_untouched(self):
        (self.root / "scripts/build-macos-source-runtime").write_text("raise SystemExit(1)\n")
        result = self.install()
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(self.calls(), "")

    def legacy_running_fixture(self):
        agents = self.root / "home/Library/LaunchAgents"
        agents.mkdir(parents=True)
        binary = self.root / "legacy-bin/plurxd"
        binary.parent.mkdir()
        binary.write_text("#!/bin/sh\nexit 0\n")
        binary.chmod(0o755)
        with (agents / "com.plurx.plurxd.plist").open("wb") as stream:
            plistlib.dump({"Label": "com.plurx.plurxd", "ProgramArguments": [str(binary), "run"]}, stream)
        self.executable("launchctl", '''#!/bin/sh
echo "launchctl $*" >> "$SOURCE_TEST_LOG"
case "$1 $2" in
  "print-disabled gui/501") echo '{}'; exit 0 ;;
  "kill SIGTERM") touch "$HOME/stopped"; exit 0 ;;
  "kickstart gui/501/com.plurx.plurxd") rm -f "$HOME/stopped"; exit 0 ;;
  "print gui/501/com.plurx.plurxd")
    echo "program = ''' + str(binary) + '''"
    [ -f "$HOME/stopped" ] || { echo 'pid = 4242'; exit 0; }
    echo 'state = not running'; exit 0 ;;
esac
exit 113
''')
        return binary

    def test_running_legacy_exits_before_bootstrap_and_starts_only_after_success(self):
        self.legacy_running_fixture()
        result = self.install()
        self.assertEqual(result.returncode, 0, result.stderr)
        calls = self.calls()
        self.assertLess(calls.index("preflight"), calls.index("kill SIGTERM"))
        self.assertLess(calls.index("build-complete"), calls.index("kill SIGTERM"))
        self.assertLess(calls.index("kill SIGTERM"), calls.index("bootstrap bootstrap"))
        self.assertLess(calls.index("bootstrap bootstrap"), calls.index("bootstrap start"))
        self.assertNotIn("bootout", calls)
        self.assertNotIn("SIGKILL", calls)
        intent = next((self.root / "target").glob("*-migration/intent.json"))
        self.assertEqual(json.loads(intent.read_text())["phase"], "complete")

    def test_existing_stable_app_refuses_before_legacy_signal_or_bootout(self):
        self.legacy_running_fixture()
        app = self.root / "home/Applications/Plurx Server.app"
        app.mkdir(parents=True)
        result = self.install()
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn("kill SIGTERM", self.calls())
        self.assertNotIn("bootout", self.calls())
        self.assertFalse((self.root / "home/stopped").exists())

    def test_pre_promotion_failure_recovers_unchanged_legacy_running_policy(self):
        self.legacy_running_fixture()
        self.env["SOURCE_TEST_BOOTSTRAP_FAIL"] = "1"
        result = self.install()
        self.assertNotEqual(result.returncode, 0)
        calls = self.calls()
        self.assertLess(calls.index("kill SIGTERM"), calls.index("kickstart"))
        self.assertFalse((self.root / "home/stopped").exists())
        self.assertIn("verified unchanged legacy installation recovered", result.stdout)
        intent = next((self.root / "target").glob("*-migration/intent.json"))
        self.assertEqual(json.loads(intent.read_text())["phase"], "recovered")

    def test_partial_native_promotion_holds_instead_of_restarting_legacy(self):
        self.legacy_running_fixture()
        self.env.update({"SOURCE_TEST_BOOTSTRAP_FAIL": "1", "SOURCE_TEST_PARTIAL": "1"})
        result = self.install()
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn("kickstart", self.calls())
        self.assertIn("Recovery required", result.stdout)
        self.assertTrue((self.root / "home/stopped").exists())
        intent = next((self.root / "target").glob("*-migration/intent.json"))
        self.assertEqual(json.loads(intent.read_text())["phase"], "recovery_required")

    def test_default_custom_prefix_refuses_before_build_or_service_mutation(self):
        result = self.install("--prefix", str(self.root / "prefix"))
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("--server-only for custom service prefixes", result.stderr)
        self.assertEqual(self.calls(), "")

    def test_source_installer_dry_run_does_not_build_or_bootstrap(self):
        result = self.install("--dry-run")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("build-macos-source-runtime", result.stdout)
        self.assertIn("bootstrap macos-source", result.stdout)
        self.assertEqual(self.calls(), "")
        self.assertFalse((self.root / "target").exists())

    def mock_gui(self):
        self.executable("uname", '#!/bin/sh\ncase "$1" in -s) echo Darwin;; -m) echo arm64;; esac\n')
        self.executable("launchctl", '#!/bin/sh\necho "launchctl $*" >> "$SOURCE_TEST_LOG"\n[ "$2" = gui/501 ] && exit 0\nexit 113\n')
        self.executable("open", '#!/bin/sh\necho "open $*" >> "$SOURCE_TEST_LOG"\n')

    def test_gui_binary_install_adds_companion_without_starting_fresh_server(self):
        self.mock_gui()
        result = self.run_mode("binary")
        self.assertEqual(result.returncode, 0, result.stderr)
        calls = self.calls()
        self.assertIn("build-complete", calls)
        self.assertRegex(calls, r"bootstrap bootstrap macos-source --package .* --no-start")
        self.assertNotIn("bootstrap start", calls)
        self.assertIn("Plurx installed successfully.", result.stdout)
        self.assertIn("The server is stopped.", result.stdout)
        self.assertIn("open " + str(self.root / "home/Applications/Plurx Server.app"), calls)

    def test_managed_source_upgrade_requests_start_and_waits_for_readiness(self):
        record = self.root / "home/Library/Application Support/plurx/installation.json"
        record.parent.mkdir(parents=True)
        record.write_text('{"browser_origin":"http://127.0.0.1:32400"}')

        result = self.install()

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertRegex(self.calls(), r"bootstrap bootstrap macos-source --package .* --start")
        self.assertNotIn("bootstrap start", self.calls())
        self.assertIn("waiting for http://127.0.0.1:32400/readyz", result.stdout)
        self.assertNotIn("The server is stopped.", result.stdout)

    def test_managed_stopped_upgrade_reports_success_and_offers_start(self):
        record = self.root / "home/Library/Application Support/plurx/installation.json"
        record.parent.mkdir(parents=True)
        record.write_text('{"browser_origin":"http://127.0.0.1:32400"}')

        result = self.install("--no-start")

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Plurx installed successfully.", result.stdout)
        self.assertIn("The server is stopped.", result.stdout)
        self.assertIn("plurx-control start", result.stdout)
        self.assertRegex(self.calls(), r"bootstrap bootstrap macos-source --package .* --no-start")
        self.assertNotIn("bootstrap start", self.calls())
        self.assertNotIn("waiting for http", result.stdout)

    def test_managed_upgrade_reports_latest_service_state(self):
        record = self.root / "home/Library/Application Support/plurx/installation.json"
        record.parent.mkdir(parents=True)
        record.write_text('{"browser_origin":"http://127.0.0.1:32400"}')
        self.env["SOURCE_TEST_SERVICE_STATE"] = "running"

        self.mock_gui()
        result = self.run_mode("binary")

        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("Plurx installed successfully.", result.stdout)
        self.assertNotIn("The server is stopped.", result.stdout)

    def test_gui_binary_install_preserves_existing_managed_running_policy(self):
        self.mock_gui()
        record = self.root / "home/Library/Application Support/plurx/installation.json"
        record.parent.mkdir(parents=True)
        record.write_text('{"browser_origin":"http://127.0.0.1:32400"}')
        self.executable("launchctl", '#!/bin/sh\necho "launchctl $*" >> "$SOURCE_TEST_LOG"\ncase "$2" in gui/501) exit 0;; gui/501/com.plurx.plurxd) echo "pid = 4242"; exit 0;; esac\nexit 113\n')
        result = self.run_mode("binary")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("--no-start", self.calls())
        self.assertNotIn("kill SIGTERM", self.calls())
        self.assertNotIn("startup set", self.calls())

    def test_native_macos_uninstall_refuses_before_touching_legacy_prefix_binary(self):
        record = self.root / "home/Library/Application Support/plurx/installation.json"
        record.parent.mkdir(parents=True)
        record.write_text("{}")
        prefix = self.root / "other-prefix"
        daemon = prefix / "bin/plurxd"
        daemon.parent.mkdir(parents=True)
        daemon.write_text("unrelated-prefix-daemon")
        result = self.install("--uninstall", "--prefix", str(prefix))
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("no files changed", result.stderr)
        self.assertEqual(daemon.read_text(), "unrelated-prefix-daemon")
        self.assertEqual(self.calls(), "")

    def test_native_macos_uninstall_hands_off_to_the_installed_control_tool(self):
        support = self.root / "home/Library/Application Support/plurx"
        record = support / "installation.json"
        record.parent.mkdir(parents=True)
        record.write_text("{}")
        control = support / "runtime/control/plurx-control"
        control.parent.mkdir(parents=True)
        control.write_text('#!/bin/sh\necho "plurx-control $*" >> "$SOURCE_TEST_LOG"\n')
        control.chmod(0o755)
        prefix = self.root / "other-prefix"
        daemon = prefix / "bin/plurxd"
        daemon.parent.mkdir(parents=True)
        daemon.write_text("unrelated-prefix-daemon")
        result = self.install("--uninstall", "--prefix", str(prefix))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(self.calls().strip(), "plurx-control uninstall --confirm-interruption")
        self.assertIn("kept ~/Library/Application Support/plurx", result.stdout)
        self.assertEqual(daemon.read_text(), "unrelated-prefix-daemon")

    def test_native_linux_uninstall_refuses_before_service_or_prefix_mutation(self):
        destination = self.root / "linux-root"
        record = destination / "etc/plurx/installation.json"
        record.parent.mkdir(parents=True)
        record.write_text("{}")
        daemon = self.root / "unrelated-prefix/bin/plurxd"
        daemon.parent.mkdir(parents=True)
        daemon.write_text("unrelated-prefix-daemon")
        self.env["DESTDIR"] = str(destination)
        result = self.run_mode("linux", "--uninstall", "--prefix", str(daemon.parent.parent))
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("apt or dnf", result.stderr)
        self.assertIn("no files or services changed", result.stderr)
        self.assertEqual(daemon.read_text(), "unrelated-prefix-daemon")
        self.assertTrue(record.exists())
        self.assertEqual(self.calls(), "")

    def test_verified_linux_gui_install_routes_to_complete_native_helper(self):
        helper = self.root / "scripts/install-linux-source-runtime"
        helper.write_text('''import os, sys
with open(os.environ["SOURCE_TEST_LOG"], "a") as stream:
    stream.write("linux-helper " + " ".join(sys.argv[1:]) + "\\n")
''')
        result = self.run_mode("linux", "--binary", "/fixture/plurxd")
        self.assertEqual(result.returncode, 0, result.stderr)
        calls = self.calls()
        self.assertIn("linux-helper --eligible-session", calls)
        self.assertIn("linux-helper --binary /fixture/plurxd", calls)
        self.assertNotIn("launchctl", calls)

    def test_verified_linux_gui_binary_install_requests_fresh_server_stopped(self):
        self.executable("uname", '#!/bin/sh\necho Linux\n')
        helper = self.root / "scripts/install-linux-source-runtime"
        helper.write_text('''import os, sys
with open(os.environ["SOURCE_TEST_LOG"], "a") as stream:
    stream.write("linux-helper " + " ".join(sys.argv[1:]) + "\\n")
''')
        result = self.run_mode("binary")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("linux-helper --no-start", self.calls())

    def test_headless_linux_keeps_daemon_only_install_and_never_builds_gui(self):
        helper = self.root / "scripts/install-linux-source-runtime"
        helper.write_text('''import os, sys
with open(os.environ["SOURCE_TEST_LOG"], "a") as stream:
    stream.write("linux-helper " + " ".join(sys.argv[1:]) + "\\n")
raise SystemExit(1)
''')
        for tool in ["ffmpeg", "ffprobe"]:
            self.executable(tool, "#!/bin/sh\nexit 0\n")
        daemon = self.root / "plurxd"
        daemon.write_text("#!/bin/sh\nexit 0\n")
        daemon.chmod(0o755)
        result = self.run_mode("linux", "--binary", str(daemon), "--dry-run")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("would wait for http://127.0.0.1:32400/readyz", result.stdout)
        self.assertEqual(self.calls().strip(), "linux-helper --eligible-session")
        self.assertNotIn("build-complete", self.calls())

    def test_explicit_server_only_route_keeps_custom_prefix_without_companion(self):
        daemon = self.root / "plurxd"
        daemon.write_text("#!/bin/sh\nexit 0\n")
        daemon.chmod(0o755)
        parser = self.root / "parser.wasm"
        parser.write_bytes(b"\0asm\1\0\0\0")
        result = self.install("--server-only", "--binary", str(daemon), "--prefix", str(self.root / "prefix"), "--source-parser", str(parser), "--dry-run")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertNotIn("build-macos-source-runtime", result.stdout)
        self.assertNotIn("macos-source", result.stdout)
        self.assertIn("would install Jellyfin FFmpeg", result.stdout)
        self.assertNotIn("build-complete", self.calls())


if __name__ == "__main__":
    unittest.main()
