"""A successful xcodebuild exit alone cannot qualify an empty/skipped UI run."""
import importlib.machinery
import importlib.util
import json
import os
import signal
import subprocess
import sys
import tempfile
import time
from unittest.mock import Mock, patch
from pathlib import Path
import unittest
import re


PATH = Path(__file__).resolve().parents[2] / "scripts/apple-tv-navigation-test"
SPEC = importlib.util.spec_from_loader("tv_navigation_runner", importlib.machinery.SourceFileLoader(
    "tv_navigation_runner", str(PATH)))
RUNNER = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(RUNNER)

from validation import apple_simulator_runtime


class TVNavigationRunnerTests(unittest.TestCase):
    def test_runtime_selection_uses_the_active_sdk(self):
        for platform, sdk in apple_simulator_runtime.SDKS.items():
            current = f"com.apple.CoreSimulator.SimRuntime.{platform}-28-1"
            older = f"com.apple.CoreSimulator.SimRuntime.{platform}-27-2"
            inventory = [
                {"identifier": older, "version": "27.2", "isAvailable": True},
                {"identifier": current + "-special", "version": "28.1", "isAvailable": True},
                {"identifier": current, "version": "28.1", "isAvailable": True},
            ]
            with self.subTest(platform=platform):
                with patch.object(apple_simulator_runtime.subprocess, "check_output",
                                  side_effect=["28.1\n", json.dumps({"runtimes": inventory})]) as command:
                    self.assertEqual(apple_simulator_runtime.current_runtime(platform), current)
                    command.assert_any_call(["xcrun", "--sdk", sdk, "--show-sdk-version"], text=True)
                inventory[-1]["isAvailable"] = False
                with patch.object(apple_simulator_runtime.subprocess, "check_output",
                                  side_effect=["28.1\n", json.dumps({"runtimes": inventory})]):
                    with self.assertRaisesRegex(RuntimeError, f"available {platform} 28.1"):
                        apple_simulator_runtime.current_runtime(platform)

    def test_exported_screenshots_use_portable_distinct_names(self):
        # This real capture name rejected the entire CI evidence upload.
        name = RUNNER.screenshot_name("Down reaches library:filter.png")
        self.assertNotIn(":", name)
        self.assertTrue(name.endswith(".png"))
        self.assertNotEqual(name, RUNNER.screenshot_name("Down reaches library?filter.png"))
        self.assertEqual(RUNNER.screenshot_name("Guide first row.png"), "Guide first row.png")
        for invalid in '<>:"/\\|?*\r\n\x00':
            self.assertNotIn(invalid, RUNNER.screenshot_name("Capture" + invalid + ".png"))

    def test_requires_every_native_journey_to_execute_and_pass(self):
        RUNNER.verify_summary({"passedTests": 2, "failedTests": 0, "skippedTests": 0}, 2)
        for summary in [
            {},
            {"passedTests": 0, "failedTests": 0, "skippedTests": 0},
            {"passedTests": 1, "failedTests": 0, "skippedTests": 1},
            {"passedTests": 2, "failedTests": 1, "skippedTests": 0},
            {"passedTests": 2, "failedTests": 0, "skippedTests": 1},
        ]:
            with self.subTest(summary=summary), self.assertRaises(RuntimeError):
                RUNNER.verify_summary(summary, 2)

    def test_every_fixture_journey_is_required_and_in_the_navigation_scheme(self):
        root = PATH.parents[1]
        found = set()
        classes = set()
        for path in (root / "clients/apple/UITests").glob("TV*NavigationTests.swift"):
            source = path.read_text()
            name = re.search(r"final class (\w+): TVNavigationTestCase", source).group(1)
            classes.add(name)
            found.update(name + "/" + test for test in re.findall(r"func (test\w+)\(", source))
        self.assertEqual(set(RUNNER.REQUIRED), found)
        self.assertEqual(len(RUNNER.REQUIRED), len(found), "No duplicate journey selections")
        project = (root / "clients/apple/project.yml").read_text()
        navigation = project.split("  plurx-tvOS-navigation:")[1].split("  plurx-tvOS-physical:")[0]
        physical = project.split("  plurx-tvOS-physical:")[1].split("  plurx-iOS-library-ui:")[0]
        for name in classes:
            self.assertIn("            - " + name, navigation)
            self.assertIn("            - " + name, physical)


class TVNavigationResumeTests(unittest.TestCase):
    def test_pending_selection_is_exact_complement_of_retained_originals(self):
        required = ['Suite/testOne', 'Suite/testTwo']
        plan = {'current_commit': 'head', 'current_run': 4,
                'tv_cases': {'required_tests': required, 'passes': {'Suite/testOne': {'test': 'Suite/testOne'}},
                             'pending': ['Suite/testTwo']}}
        with tempfile.TemporaryDirectory() as directory, patch.object(RUNNER, 'REQUIRED', required), \
                patch.dict(os.environ, {'GITHUB_RUN_ID': '4'}):
            path = Path(directory) / 'plan.json'
            path.write_text(json.dumps(plan))
            self.assertEqual(RUNNER.resume_selection(path, 'head')[0], ['Suite/testTwo'])
            plan['tv_cases']['pending'] = required
            path.write_text(json.dumps(plan))
            with self.assertRaises(RuntimeError):
                RUNNER.resume_selection(path, 'head')

    def test_failed_execution_exports_own_cases_and_checks_final_source(self):
        selected = ['Suite/testOne', 'Suite/testTwo']
        log = ("Test Case '-[plurx_tvOSUITests.Suite testOne]' started.\n"
               "Test Case '-[plurx_tvOSUITests.Suite testOne]' passed (1.234 seconds).\n"
               "Test Case '-[plurx_tvOSUITests.Suite testTwo]' started.\n"
               "Test Case '-[plurx_tvOSUITests.Suite testTwo]' failed (2.345 seconds).\n")
        summary = {'passedTests': 1, 'failedTests': 1, 'skippedTests': 0}
        snapshot = ('head', False, 'digest')
        for final in (snapshot, ('head', True, 'changed')):
            with self.subTest(final=final), tempfile.TemporaryDirectory() as directory:
                output = Path(directory) / 'result'
                def command(*args, **kwargs):
                    if args[:2] == ('xcodebuild', 'test'):
                        kwargs['stdout'].write(log)
                        bundle = output / 'navigation.xcresult'
                        bundle.mkdir()
                        (bundle / 'Info.plist').write_text('placeholder')
                        raise subprocess.CalledProcessError(65, args)
                    return subprocess.CompletedProcess(args, 0, stdout='device' if args[:3] == ('xcrun', 'simctl', 'create') else '')
                with patch.object(RUNNER, 'REQUIRED', selected), \
                        patch.object(RUNNER, 'source_snapshot', side_effect=[snapshot, final]), \
                        patch.object(RUNNER, 'current_runtime', return_value='resolved-tvos-sdk'), \
                        patch.object(RUNNER, 'run', side_effect=command), \
                        patch.object(RUNNER.subprocess, 'run', return_value=subprocess.CompletedProcess([], 0, stdout=json.dumps(summary))), \
                        patch.dict(os.environ, {}, clear=True), \
                        patch.object(RUNNER.sys, 'argv', ['runner', '--output', str(output)]):
                    self.assertEqual(RUNNER.main(), 1)
                receipt = json.loads((output / 'receipt.json').read_text())
                self.assertEqual(receipt['runtime'], 'resolved-tvos-sdk')
                self.assertEqual(receipt['source_unchanged'], final == snapshot)
                self.assertEqual(receipt['case_results'], {'Suite/testOne': 'passed', 'Suite/testTwo': 'failed'}
                                 if final == snapshot else {})


    def test_resume_receipt_preserves_simulator_setup_failure(self):
        required = ['Suite/testOne']
        plan = {'current_commit': 'head', 'current_run': 4,
                'tv_cases': {'required_tests': required, 'passes': {}, 'pending': required}}
        with tempfile.TemporaryDirectory() as directory:
            path, output = Path(directory) / 'plan.json', Path(directory) / 'result'
            path.write_text(json.dumps(plan))
            with patch.object(RUNNER, 'REQUIRED', required), \
                    patch.object(RUNNER, 'source_snapshot', return_value=('head', False, 'digest')), \
                    patch.object(RUNNER, 'current_runtime', side_effect=RuntimeError('Current tvOS runtime unavailable')), \
                    patch.dict(os.environ, {'GITHUB_RUN_ID': '4', 'PLURX_TV_NAVIGATION_PLAN': str(path)}), \
                    patch.object(RUNNER.sys, 'argv', ['runner', '--output', str(output)]):
                self.assertEqual(RUNNER.main(), 1)
            receipt = json.loads((output / 'receipt.json').read_text())
            self.assertEqual(receipt['error'], 'Current tvOS runtime unavailable')
            self.assertFalse(receipt['native_suite_complete'])

    def test_complete_retained_union_executes_no_native_case(self):
        required = ['Suite/testOne']
        retained = {'Suite/testOne': {'test': 'Suite/testOne'}}
        plan = {'current_commit': 'head', 'current_run': 4,
                'tv_cases': {'required_tests': required, 'passes': retained, 'pending': []}}
        with tempfile.TemporaryDirectory() as directory:
            path, output = Path(directory) / 'plan.json', Path(directory) / 'result'
            path.write_text(json.dumps(plan))
            with patch.object(RUNNER, 'REQUIRED', required), \
                    patch.object(RUNNER, 'source_snapshot', return_value=('head', False, 'digest')), \
                    patch.object(RUNNER, 'current_runtime', return_value='resolved-tvos-sdk'), \
                    patch.object(RUNNER, 'run', return_value=subprocess.CompletedProcess([], 0, stdout='Xcode')) as command, \
                    patch.dict(os.environ, {'GITHUB_RUN_ID': '4', 'PLURX_TV_NAVIGATION_PLAN': str(path)}), \
                    patch.object(RUNNER.sys, 'argv', ['runner', '--output', str(output)]):
                self.assertEqual(RUNNER.main(), 0)
                command.assert_called_once_with('xcodebuild', '-version', capture_output=True)
            receipt = json.loads((output / 'receipt.json').read_text())
            self.assertTrue(receipt['native_suite_complete'])
            self.assertEqual(receipt['suite_passes'], retained)
            self.assertEqual(receipt['case_results'], {})
            self.assertNotIn('command', receipt)


ASKED = b"2027-01-01 12:31:27.1-0500 plurx[%d:9] [Default] XCTPerformOnMainRunLoop[not MT]: about to CFRunLoopPerform\n"
ANSWERED = b"2027-01-01 12:31:27.1-0500 plurx[%d:1] [Default] XCTPerformOnMainRunLoop[MT]: inside CFRunLoopPerform\n"
IN_APP = "/Users/ci/Library/Developer/CoreSimulator/Devices/DEVICE/data/Containers/Bundle/Application/A/plurx.app/plurx"


class FrozenAppTests(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.root = Path(scratch.name)
        self.folder = self.root / "app-evidence"
        self.log = (self.root / "navigation.xcresult/Staging/1_Test/Diagnostics/Bundle Action-Iteration-1/Session"
                    / "StandardOutputAndStandardError-tv.plurx.app.txt")
        self.log.parent.mkdir(parents=True)
        self.command, self.samples = IN_APP, []

        def sample(command, **_):
            self.samples.append(int(command[1]))
            Path(command[command.index("-file") + 1]).write_text("Call graph")
            return Mock(poll=lambda: 0, returncode=0)

        for patcher in (
                patch.object(RUNNER.subprocess, "run", side_effect=lambda command, **_:
                             subprocess.CompletedProcess(command, 0, stdout=self.command)),
                patch.object(RUNNER.subprocess, "Popen", side_effect=sample)):
            patcher.start()
            self.addCleanup(patcher.stop)
        self.watcher = RUNNER.FreezeWatcher(self.root / "navigation.xcresult", "DEVICE", self.folder)
        self.addCleanup(lambda: self.watcher.log and self.watcher.log.close())

    def write(self, *lines):
        with self.log.open("ab") as log:
            log.writelines(lines)

    def test_a_frozen_app_is_sampled_while_it_is_still_frozen(self):
        self.write(ASKED % 7, ANSWERED % 7, ASKED % 7)
        for now in range(100, 106):
            self.watcher.step(now)
        self.assertEqual(self.samples, [], "An app that is only slow is left alone")
        # Others keep writing, and the test framework asks again: still frozen.
        self.write(b"2027-01-01 plurx[7:5] [hls] reload\n", ASKED % 7)
        for now in range(106, 180):
            self.watcher.step(now)
        self.assertEqual(self.samples, [7, 7], "Twice for one freeze, however long it lasts")
        self.assertEqual(sorted(path.name for path in self.folder.iterdir()),
                         ["app-freeze-1-pid7-after-6s.sample.txt", "app-freeze-2-pid7-after-20s.sample.txt"])
        self.write(ANSWERED % 7, ASKED % 7)
        for now in range(180, 187):
            self.watcher.step(now)
        self.assertEqual(self.samples, [7, 7, 7], "The next freeze counts from its own start")

    def test_an_app_that_answers_is_never_touched(self):
        for now in range(100, 400, 5):
            self.write(ASKED % 7, ANSWERED % 7, ASKED % 7)
            self.watcher.step(now)
            self.write(ANSWERED % 7)
            self.watcher.step(now + 4)
        self.assertEqual(self.samples, [])
        RUNNER.subprocess.run.assert_not_called()

    def test_a_line_read_in_two_halves_is_still_one_line(self):
        for cut in range(1, len(ASKED % 7)):
            watch = RUNNER.MainThreadWatch()
            watch.feed((ASKED % 7)[:cut], 1)
            watch.feed((ASKED % 7)[cut:], 2)
            self.assertEqual((watch.pid, watch.since), (7, 2))

    def test_only_the_app_on_this_simulator_is_sampled(self):
        self.write(ASKED % 7)
        for self.command in ("", "/usr/bin/other", IN_APP.replace("DEVICE", "ANOTHER"),
                             IN_APP.replace("plurx.app", "plurx-tvOSUITests-Runner.app")):
            self.watcher.sampled = (None, 0)
            self.watcher.step(100)
            self.watcher.step(110)
        self.assertEqual(self.samples, [])

    def test_samples_are_capped_in_number_and_size(self):
        self.watcher.start()
        with patch.object(RUNNER, "MAX_SAMPLES", 2), patch.object(RUNNER, "MAX_EVIDENCE", 4):
            for _ in range(2):
                self.watcher.sample(7, 6)
            self.watcher.join(10)
        self.assertFalse(self.watcher.is_alive())
        self.assertEqual({path.stat().st_size for path in self.folder.iterdir()}, {4})

    def test_a_broken_watcher_stops_quietly_and_a_healthy_one_stops_at_once(self):
        with patch.object(self.watcher, "step", side_effect=OSError("gone")):
            self.watcher.start()
            self.watcher.join(10)
        self.assertEqual(self.watcher.notes, ["freeze watcher stopped: OSError('gone')"])
        other = RUNNER.FreezeWatcher(self.root / "navigation.xcresult", "DEVICE", self.folder)
        other.start()
        began = time.monotonic()
        other.stop()
        self.assertFalse(other.is_alive())
        self.assertLess(time.monotonic() - began, 5)

    def test_evidence_lands_where_the_diagnostics_upload_looks(self):
        self.assertIn('output / "screenshots" / "app-evidence"', PATH.read_text())
        for name in ("main-fast-lane.yml", "ci.yml"):
            upload = (PATH.parents[1] / ".forgejo/workflows" / name).read_text().split(
                "- name: Preserve short-lived TV diagnostics", 1)[1].split("if-no-files-found", 1)[0]
            self.assertRegex(upload, r"(?m)/screenshots$")


class WatcherLifetimeTests(unittest.TestCase):
    def test_the_watcher_ends_with_a_cancelled_script(self):
        code = ("import importlib.machinery, importlib.util, pathlib, sys, time\n"
                "loader = importlib.machinery.SourceFileLoader('runner', sys.argv[1])\n"
                "runner = importlib.util.module_from_spec(importlib.util.spec_from_loader('runner', loader))\n"
                "sys.dont_write_bytecode = True\n"
                "loader.exec_module(runner)\n"
                "runner.FreezeWatcher(pathlib.Path(sys.argv[2]), 'D', pathlib.Path(sys.argv[2])).start()\n"
                "print('ready', flush=True)\n"
                "if sys.argv[3] == 'wait': time.sleep(60)\n")
        for mode, stop, expected in (("wait", signal.SIGTERM, -signal.SIGTERM), ("wait", signal.SIGKILL, -signal.SIGKILL),
                                     ("exit", None, 0)):
            with self.subTest(mode=mode, stop=stop), tempfile.TemporaryDirectory() as directory, \
                    subprocess.Popen([sys.executable, "-c", code, str(PATH), directory, mode],
                                     stdout=subprocess.PIPE, text=True) as script:
                self.assertEqual(script.stdout.readline(), "ready\n")
                if stop:
                    script.send_signal(stop)
                self.assertEqual(script.wait(10), expected)


class CrashReportTests(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.source, self.folder = Path(scratch.name) / "reports", Path(scratch.name) / "app-evidence"
        self.source.mkdir()

    def report(self, name="plurx-2026-12-31-175932.ips", bundle="tv.plurx.app", device="DEVICE", age=0):
        path = self.source / name
        path.write_text(json.dumps({"bundleID": bundle, "bug_type": "309"}) + "\n"
                        + json.dumps({"coalitionName": "com.apple.CoreSimulator.SimDevice." + device}))
        os.utime(path, (1000 - age, 1000 - age))
        return path

    def test_only_this_runs_reports_of_the_app_are_copied(self):
        self.report()
        self.report("plurx-2026-12-31-100000.ips", age=500)
        self.report("plurx-2026-12-31-175933.ips", device="ANOTHER")
        self.report("plurx-2026-12-31-175934.ips", bundle="tv.plurx.other")
        self.report("plurx-tvOSUITests-Runner-2026-12-31-175935.ips")
        self.report("Mail-2026-12-31-175936.ips")
        outside = self.source.parent / "private.ips"
        self.report().replace(outside)
        self.report()
        (self.source / "plurx-2026-12-31-175937.ips").symlink_to(outside)
        (self.source / "plurx-2026-12-31-175938.ips").write_text("not a report")
        self.assertEqual(RUNNER.crash_reports("DEVICE", 900, self.folder, source=self.source),
                         ["plurx-2026-12-31-175932.ips"])
        self.assertEqual([path.name for path in self.folder.iterdir()], ["plurx-2026-12-31-175932.ips"])

    def test_reports_are_capped_and_a_missing_folder_is_no_error(self):
        for second in range(9):
            self.report(f"plurx-2026-12-31-17593{second}.ips")
        self.assertEqual(len(RUNNER.crash_reports("DEVICE", 900, self.folder, source=self.source)), RUNNER.MAX_REPORTS)
        self.assertEqual(RUNNER.crash_reports("DEVICE", 900, self.folder, source=self.source / "none"), [])

    def test_the_run_waits_for_a_report_only_when_the_app_died(self):
        # The failure texts of run 23776 and of an ordinary failed assertion.
        for text, wait in (("Failed to get matching snapshot: Lost connection to the application (pid 5956).", 20),
                           ("XCTAssertTrue failed - Encore full-screen controls hide", 0)):
            with self.subTest(text=text), patch.object(RUNNER, "crash_reports", return_value=["report"]) as look:
                watcher = Mock(notes=["sample"])
                self.assertEqual(RUNNER.app_evidence(watcher, "DEVICE", 1, self.folder,
                                                     {"testFailures": [{"failureText": text}]}), ["sample", "report"])
                self.assertEqual(look.call_args.kwargs, {"wait": wait})
                watcher.stop.assert_called_once_with()

    def test_an_error_while_collecting_is_only_noted(self):
        with patch.object(RUNNER, "crash_reports", side_effect=OSError("disk full")):
            self.assertEqual(RUNNER.app_evidence(Mock(notes=[]), "DEVICE", 1, self.folder, {}),
                             ["evidence incomplete: OSError('disk full')"])


class EvidenceNeverDecidesTests(unittest.TestCase):
    def test_the_result_is_the_same_with_and_without_evidence(self):
        required, snapshot = ["Suite/testOne"], ("head", False, "digest")
        for outcome, code in (("passed", 0), ("failed", 1)):
            log = ("Test Case '-[plurx_tvOSUITests.Suite testOne]' started.\n"
                   f"Test Case '-[plurx_tvOSUITests.Suite testOne]' {outcome} (1.234 seconds).\n")
            summary = json.dumps({"passedTests": int(not code), "failedTests": code, "skippedTests": 0})
            receipts = []
            for start, reports in ((None, []), (None, ["report.ips"]), (None, OSError("unreadable")),
                                   (RuntimeError("can't start new thread"), [])):
                with self.subTest(outcome=outcome, start=start, reports=reports), \
                        tempfile.TemporaryDirectory() as directory:
                    output = Path(directory) / "result"

                    def command(*args, **kwargs):
                        if args[:2] == ("xcodebuild", "test"):
                            kwargs["stdout"].write(log)
                            (output / "navigation.xcresult").mkdir()
                            (output / "navigation.xcresult/Info.plist").write_text("placeholder")
                            if code:
                                raise subprocess.CalledProcessError(65, args)
                        said = "device" if "create" in args else summary if "xcresulttool" in args else ""
                        return subprocess.CompletedProcess(args, 0, stdout=said)
                    with patch.object(RUNNER, "REQUIRED", required), \
                            patch.object(RUNNER, "source_snapshot", return_value=snapshot), \
                            patch.object(RUNNER, "current_runtime", return_value="runtime"), \
                            patch.object(RUNNER, "run", side_effect=command), \
                            patch.object(RUNNER.subprocess, "run", return_value=subprocess.CompletedProcess([], 0, stdout=summary)), \
                            patch.object(RUNNER.FreezeWatcher, "start", side_effect=start), \
                            patch.object(RUNNER, "crash_reports", side_effect=[reports]), \
                            patch.dict(os.environ, {}, clear=True), \
                            patch.object(RUNNER.sys, "argv", ["runner", "--output", str(output)]):
                        self.assertEqual(RUNNER.main(), code)
                    receipt = json.loads((output / "receipt.json").read_text())
                    self.assertEqual("app_evidence" in receipt, bool(reports))
                    receipts.append({key: receipt[key] for key in ("status", "case_results", "native_suite_complete")})
            self.assertTrue(all(receipt == receipts[0] for receipt in receipts), receipts)
