"""A TV focus regression must fail promotion and preserve its native evidence."""
from validation import mirror_guard
from pathlib import Path
import re
import tomllib
import unittest

from tests.validation.test_rust_units import main_promotion_gate


ROOT = Path(__file__).resolve().parents[2]


def job(path, name):
    text = (ROOT / path).read_text()
    return re.split(r"\n  [a-z_]+:\n", text.split(f"\n  {name}:\n", 1)[1])[0]


class AppleTVNavigationGateTests(unittest.TestCase):
    def test_native_navigation_failure_blocks_both_promotion_paths(self):
        for path, apple, gate in (
            (".forgejo/workflows/main-fast-lane.yml", "apple_compile", "promotion_gate"),
            (".forgejo/workflows/ci.yml", "apple", "pr_gate"),
        ):
            with self.subTest(path=path):
                workflow = (ROOT / path).read_text()
                apple_job = job(path, apple)
                step = apple_job.split("- name: Require native TV navigation journeys", 1)[1].split("- name:", 1)[0]
                self.assertIn("run: make apple-tv-navigation-test", step)
                self.assertNotIn("continue-on-error", apple_job)
                # This job also serves the native macOS tray. Mobile TV
                # journeys execute unless verified compatible native evidence
                # is retained. Builds share that proof; promotion still depends
                # on this current job, or on the lookup that stood it down.
                expected_guard = "needs.scope.outputs.apple == 'true'"
                if path == ".forgejo/workflows/ci.yml":
                    expected_guard += (" && needs.scope.outputs.retain_apple != 'true'"
                                       " && needs.preflight.outputs.apple_native_retained != 'true'")
                else:
                    expected_guard += " && steps.native_receipts.outputs.tv_navigation != 'true'"
                    self.assertIn("run: python3 -m validation.native_receipts", apple_job)
                    self.assertIn("run: python3 -m validation.native_receipts --verify-tv-plan", apple_job)
                    self.assertIn("PLURX_TV_NAVIGATION_PLAN: .main-preflight-receipts/native/receipt.json", step)
                    build = apple_job.split("- name: Compile iOS and tvOS without running simulator tests", 1)[1].split("- name:", 1)[0]
                    self.assertEqual(re.findall(r"^        if: (.+)$", build, re.MULTILINE), [expected_guard])
                    self.assertIn("run: make apple-build", build)
                    tools = apple_job.split("- name: Verify the pinned Apple toolchain", 1)[1].split("- name:", 1)[0]
                    self.assertNotIn("if:", tools)
                    mobile_tools = apple_job.split("- name: Verify the pinned mobile Apple toolchain", 1)[1].split("- name:", 1)[0]
                    self.assertEqual(re.findall(r"^        if: (.+)$", mobile_tools, re.MULTILINE), ["needs.scope.outputs.apple == 'true'"])
                    self.assertIn('test "$(xcodegen --version)" = "Version: 2.46.0"', mobile_tools)
                    self.assertIn("path: .main-preflight-receipts/native/receipt.json", apple_job)
                    self.assertIn("name: native-adoption-${{ github.run_id }}-${{ github.run_attempt }}", apple_job)
                self.assertEqual(
                    re.findall(r"^        if: (.+)$", step, re.MULTILINE),
                    [expected_guard],
                )
                self.assertIn("PLURX_TV_NAVIGATION_OUTPUT:", step)
                self.assertIn("- " + apple, job(path, gate))
                self.assertIn("needs." + apple + ".result", workflow)

    def test_failed_navigation_retains_results_and_screenshots(self):
        for path, apple in (
            (".forgejo/workflows/main-fast-lane.yml", "apple_compile"),
            (".forgejo/workflows/ci.yml", "apple"),
        ):
            with self.subTest(path=path):
                step = job(path, apple).split("- name: Preserve TV navigation evidence including failures", 1)[1].split("- name:", 1)[0]
                self.assertIn("if: always()", step)
                self.assertIn("if-no-files-found: error", step)
                self.assertIn("${{ runner.temp }}/tv-navigation-${{ github.run_id }}-${{ github.run_attempt }}/receipt.json", step)

    def test_tv_diagnostics_expire_before_reusable_receipts(self):
        for path, apple in (
            (".forgejo/workflows/main-fast-lane.yml", "apple_compile"),
            (".forgejo/workflows/ci.yml", "apple"),
        ):
            with self.subTest(path=path):
                step = job(path, apple).split("- name: Preserve TV navigation evidence including failures", 1)[1].split("- name:", 1)[0]
                self.assertRegex(step, r"retention-days:\s*14\b")

                diagnostics = job(path, apple).split("- name: Preserve short-lived TV diagnostics", 1)[1].split("- name:", 1)[0]
                self.assertEqual(re.search(r"if: .*", step)[0], re.search(r"if: .*", diagnostics)[0])
                self.assertIn("name: tv-diagnostics-", diagnostics)
                self.assertRegex(diagnostics, r"retention-days:\s*3\b")
                for item in ("screenshots", "navigation.xcresult"):
                    self.assertIn("/" + item, diagnostics)
                    self.assertNotIn("/" + item, step)
                self.assertIn("/xcodebuild.log", step)

    def test_tv_evidence_from_before_the_retention_cut_stays_adoptable(self):
        """Native receipts accept an earlier producer only by digest; the 90-day
        block differs from today's in retention alone, so it must be accepted."""
        import hashlib
        from validation import native_receipts

        block = native_receipts.native_block(mirror_guard.read_file(ROOT / ".forgejo/workflows/main-fast-lane.yml"))
        # Undo the Linux lookup first: the producer that always took the Mac.
        lookup = (("needs: [scope, structure, apple_receipts]", "needs: [scope, structure]"),
                  ("structural gate passed. `!=`: a lookup that\n"
                   "    # failed, was cancelled or said nothing runs this job, and it checks the\n"
                   "    # receipts again itself before it executes anything.\n", "structural gate passed.\n"),
                  (" &&\n      (needs.apple_receipts.result != 'success' || "
                   "needs.apple_receipts.outputs.all_adopted != 'true')\n", "\n"))
        for now, earlier in lookup:
            self.assertEqual(block.count(now), 1)
            block = block.replace(now, earlier)
        self.assertEqual(hashlib.sha256(block.encode()).hexdigest(), native_receipts.UNCONDITIONAL_JOB_SHA256)
        start = block.index("          # Reuse needs")
        end = block.index("          retention-days: 3\n", start) + len("          retention-days: 3\n")
        block = block[:start] + """          path: ${{ runner.temp }}/tv-navigation-${{ github.run_id }}-${{ github.run_attempt }}
          if-no-files-found: error
          # About 300 MB per run. Held 90 days, they reached 29 GB on the forge's
          # disk and kept growing; 14 is the server default every other evidence
          # artifact uses. Native receipts adopt journeys from the last 14 days.
          retention-days: 14
""" + block[end:]
        self.assertEqual(hashlib.sha256(block.encode()).hexdigest(), native_receipts.COMBINED_TV_JOB_SHA256)
        # Undo the structural gate first: the producer that waited on preflight.
        gate = (("needs: [scope, structure]", "needs: [scope, preflight]"),
                ("# Requested lane only, once the structural gate passed.",
                 "# Requested lane only: its preflight ran and passed."),
                ("needs.structure.result == 'success'", "needs.preflight.result == 'success'"))
        for now, earlier in gate:
            self.assertEqual(block.count(now), 1)
            block = block.replace(now, earlier)
        self.assertEqual(hashlib.sha256(block.encode()).hexdigest(), native_receipts.PREFLIGHT_GATED_JOB_SHA256)
        start = block.index("          # About 300 MB per run.")
        comment = block[start:block.index("          retention-days: 14\n", start)]
        before = block.replace(comment + "          retention-days: 14\n", "          retention-days: 90\n")
        self.assertNotEqual(before, block)
        self.assertEqual(hashlib.sha256(before.encode()).hexdigest(), native_receipts.RETENTION90_JOB_SHA256)

    def test_earlier_qualification_jobs_are_accepted_by_their_reviewed_digest(self):
        """Undo each change to ci.yml's Apple job; every step must be reviewed."""
        import hashlib
        from validation import native_receipts

        block = native_receipts.native_block(
            mirror_guard.read_file(ROOT / ".forgejo/workflows/ci.yml"), job="apple")

        def cut(text, start, end):
            self.assertEqual(text.count(start), 1, start)
            at = text.index(start)
            return text[:at] + text[text.index(end, at):]
        # Before the job checked receipts.
        block = cut(block, "          # Earlier passes are compared", "      - name: Verify the pinned Apple toolchain\n")
        block = cut(block, "      # Only the TV journeys and the server tray",
                    "      - name: Build and test native macOS server tray\n")
        block = cut(block, "      - name: Reauthenticate original", "      - name: Require native TV navigation journeys\n")
        block = cut(block, "          PLURX_TV_NAVIGATION_PLAN:", "        run: make apple-tv-navigation-test\n")
        block = cut(block, "      # Last, so it holds", "      - name: Delete the run's simulators\n")
        block = cut(block, "          if [ \"${{ steps.native_receipts", "            make desktop-macos-check")
        tray = ("            make desktop-macos-check > target/validation/desktop-macos-check.log 2>&1\n"
                "            echo \"Native macOS server tray build and unit checks passed.\"\n          fi\n")
        self.assertEqual(block.count(tray), 1)
        block = block.replace(tray, tray.replace("          fi\n", "").replace("            ", "          "))
        # Before screenshots were uploaded separately.
        start = block.index("          # Reuse needs")
        end = block.index("          retention-days: 3\n", start) + len("          retention-days: 3\n")
        combined = block[:start] + """          path: ${{ runner.temp }}/tv-navigation-${{ github.run_id }}-${{ github.run_attempt }}
          if-no-files-found: error
          # About 300 MB per run. Held 90 days, they reached 29 GB on the forge's
          # disk and kept growing; 14 is the server default every other evidence
          # artifact uses. Native receipts adopt journeys from the last 14 days.
          retention-days: 14
""" + block[end:]
        # Before two Apple jobs could share the runner.
        limit = "    # Full mobile units precede"
        exclusive = combined.replace(limit, "    concurrency:\n      group: plurx-apple-silicon-heavy\n"
                                            "      cancel-in-progress: false\n" + limit)
        self.assertEqual(tuple(hashlib.sha256(text.encode()).hexdigest() for text in (block, combined, exclusive)),
                         native_receipts.CI_JOB_SHA256)

    def test_the_mac_is_taken_only_for_apple_work_that_was_not_adopted(self):
        """Follow one run through the lookup's verdict, the Apple job's condition
        and the promotion gate, all read from the workflow itself."""
        lane = ".forgejo/workflows/main-fast-lane.yml"
        verdict = re.search(r"(?m)^      all_adopted: \$\{\{ (.+) \}\}$", job(lane, "apple_receipts"))[1]
        condition = " ".join(re.search(r"(?m)^    if: >-\n((?:      .*\n)+)", job(lane, "apple_compile"))[1].split())

        def evaluate(expression, values):
            expression = expression.replace("!cancelled()", "True")
            expression = re.sub(r"([a-z_]+(?:\.[a-z_]+)+) (==|!=) '([^']*)'",
                                lambda m: str((values.get(m[1], "") == m[3]) == (m[2] == "==")), expression)
            expression = expression.replace("&&", " and ").replace("||", " or ")
            self.assertRegex(expression, r"^(?:[ ()]|True|False|and|or|'true'|'false')+$")
            return eval(expression, {"__builtins__": {}}, {})

        def run(apple, desktop, lookup="success", tv="false", tray="false", mac="success",
                check="success", upload="success", said=None):
            scope = {"needs.scope.result": "success", "needs.structure.result": "success",
                     "needs.scope.outputs.lane_requested": "true", "github.server_url": "https://forge.invalid",
                     "needs.scope.outputs.apple": apple, "needs.scope.outputs.desktop_macos": desktop}
            adopted = evaluate(verdict, {**scope, "steps.native_receipts.outcome": check,
                                         "steps.provenance.outcome": upload, **(said or {}),
                                         "steps.native_receipts.outputs.tv_navigation": tv,
                                         "steps.native_receipts.outputs.desktop_macos": tray})
            takes_mac = evaluate(condition, {**scope, "needs.apple_receipts.result": lookup,
                                             "needs.apple_receipts.outputs.all_adopted": adopted})
            gate = main_promotion_gate(APPLE_REQUIRED=apple, DESKTOP_MACOS_REQUIRED=desktop,
                                       APPLE_RECEIPTS_RESULT=lookup, APPLE_ALL_ADOPTED=adopted,
                                       APPLE_RESULT=mac if takes_mac else "skipped")
            return bool(takes_mac), gate.returncode == 0

        full = (("true", "false", "true", "false"), ("false", "true", "false", "true"), ("true", "true", "true", "true"))
        short = (("true", "false", "false", "false"), ("true", "false", "", ""), ("true", "false", "false", "true"),
                 ("false", "true", "true", "false"), ("false", "true", "", ""), ("true", "true", "true", "false"),
                 ("true", "true", "false", "true"), ("true", "true", "false", "false"))
        for apple, desktop, tv, tray in full:
            with self.subTest("everything due was adopted", apple=apple, desktop=desktop):
                self.assertEqual(run(apple, desktop, tv=tv, tray=tray), (False, True))
        for apple, desktop, tv, tray in short:
            with self.subTest("partial or no adoption", apple=apple, desktop=desktop, tv=tv, tray=tray):
                self.assertEqual(run(apple, desktop, tv=tv, tray=tray), (True, True))
                for mac in ("failure", "cancelled", "skipped"):
                    self.assertEqual(run(apple, desktop, tv=tv, tray=tray, mac=mac), (True, False), mac)
        # What a lookup that did not pass said is worth nothing.
        for lookup in ("failure", "cancelled", "skipped", ""):
            for apple, desktop, tv, tray in full + short:
                with self.subTest("lookup did not pass", lookup=lookup, apple=apple, desktop=desktop, tv=tv, tray=tray):
                    self.assertEqual(run(apple, desktop, lookup=lookup, tv=tv, tray=tray), (True, True))
        # Nor what it said when its own check or its provenance failed.
        for apple, desktop, tv, tray in full:
            for failed in ({"check": "failure"}, {"check": "cancelled"}, {"upload": "failure"}, {"upload": "skipped"}):
                with self.subTest(failed=failed, apple=apple, desktop=desktop):
                    self.assertEqual(run(apple, desktop, tv=tv, tray=tray, **failed), (True, True))
        # A scope the lookup cannot read is due, never settled.
        for missing in ("needs.scope.outputs.apple", "needs.scope.outputs.desktop_macos"):
            self.assertEqual(run("true", "true", tv=str(missing.endswith("macos")).lower(),
                                 tray=str(missing.endswith("apple")).lower(), said={missing: ""}), (True, True))
        self.assertEqual(run("false", "false", lookup="skipped"), (False, True))

    def test_the_gate_checks_a_skipped_apple_job_itself(self):
        for lookup, adopted, accepted in (
                ("success", "true", True), ("success", "false", False), ("success", "", False),
                ("failure", "true", False), ("cancelled", "true", False), ("skipped", "true", False),
                (None, None, False)):
            for apple, desktop in (("true", "false"), ("false", "true"), ("true", "true")):
                with self.subTest(lookup=lookup, adopted=adopted, apple=apple, desktop=desktop):
                    result = main_promotion_gate(APPLE_REQUIRED=apple, DESKTOP_MACOS_REQUIRED=desktop,
                                                 APPLE_RESULT="skipped", APPLE_RECEIPTS_RESULT=lookup,
                                                 APPLE_ALL_ADOPTED=adopted)
                    self.assertEqual(result.returncode == 0, accepted, result.stdout + result.stderr)
        for unknown in ({"APPLE_REQUIRED": ""}, {"DESKTOP_MACOS_REQUIRED": None}, {"APPLE_REQUIRED": "TRUE"}):
            self.assertNotEqual(main_promotion_gate(APPLE_RECEIPTS_RESULT="success", APPLE_ALL_ADOPTED="true",
                                                    **unknown).returncode, 0, unknown)
        gate = job(".forgejo/workflows/main-fast-lane.yml", "promotion_gate")
        self.assertIn("      - apple_receipts\n", gate)
        for line in ("APPLE_REQUIRED: ${{ needs.scope.outputs.apple }}",
                     "DESKTOP_MACOS_REQUIRED: ${{ needs.scope.outputs.desktop_macos }}",
                     "APPLE_RECEIPTS_RESULT: ${{ needs.apple_receipts.result }}",
                     "APPLE_ALL_ADOPTED: ${{ needs.apple_receipts.outputs.all_adopted }}"):
            self.assertIn(line, gate)

    def test_the_lookup_needs_no_mac_and_keeps_its_provenance(self):
        lane = ".forgejo/workflows/main-fast-lane.yml"
        lookup = job(lane, "apple_receipts")
        self.assertIn("runs-on: [self-hosted, Linux, X64, lab, general]", lookup)
        self.assertIn("run: python3 -m validation.native_receipts\n", lookup)
        self.assertIn("    needs: [scope, structure]\n", lookup)
        self.assertIn("fetch-depth: 0", lookup)
        # It starts for exactly the work the Apple job would start for.
        def condition(text):
            return " ".join(re.search(r"(?m)^    if: >-\n((?:      .*\n)+)", text)[1].split())
        stands_down = (" && (needs.apple_receipts.result != 'success' || "
                       "needs.apple_receipts.outputs.all_adopted != 'true')")
        self.assertIn(stands_down, condition(job(lane, "apple_compile")))
        self.assertEqual(condition(job(lane, "apple_compile")).replace(stands_down, ""), condition(lookup))
        # A tolerated failure keeps a batch green; the verdict reads its outcome.
        check = lookup.split("- name: Authenticate compatible original native test receipts", 1)[1].split("- name:", 1)[0]
        self.assertIn("        id: native_receipts\n", check)
        self.assertNotIn("        if:", check)
        self.assertEqual(lookup.count("continue-on-error: true"), 2)
        upload = lookup.split("- name: Preserve native adoption provenance", 1)[1].split("- name:", 1)[0]
        self.assertIn("path: .main-preflight-receipts/native/receipt.json", upload)
        self.assertIn("if-no-files-found: error", upload)
        self.assertIn("        id: provenance\n        if: always()\n        continue-on-error: true\n", upload)
        # Both jobs can publish in one run, so their artifacts need two names.
        name = "name: native-adoption-lookup-${{ github.run_id }}-${{ github.run_attempt }}"
        self.assertIn(name, upload)
        self.assertNotIn(name, job(lane, "apple_compile"))
        # The Apple job still decides for itself before it executes anything.
        apple = job(lane, "apple_compile")
        self.assertLess(apple.index("run: python3 -m validation.native_receipts\n"), apple.index("make desktop-macos-check"))
        self.assertNotIn("needs.apple_receipts", apple.split("    steps:\n", 1)[1])

    def test_a_comment_above_the_next_job_is_not_the_apple_jobs(self):
        from validation import native_receipts

        workflow = mirror_guard.read_file(ROOT / ".forgejo/workflows/main-fast-lane.yml")
        block = native_receipts.native_block(workflow)
        raw = native_receipts.native_block(workflow, raw=True)
        for note, same in (("  # About the next job.\n", True), ("    continue-on-error: true\n", False)):
            changed = workflow.replace(raw, raw.rstrip("\n") + "\n\n" + note)
            self.assertNotEqual(changed, workflow)
            self.assertEqual(native_receipts.native_block(changed) == block, same)

    def test_apple_jobs_keep_derived_data_local_and_preserve_build_contracts(self):
        for path, apple, command, budget in (
            (".forgejo/workflows/main-fast-lane.yml", "apple_compile", "apple-build", 120),
            (".forgejo/workflows/effort-ci.yml", "apple_compile", "apple-build", 45),
            (".forgejo/workflows/ci.yml", "apple", "apple-test", 120),
        ):
            with self.subTest(path=path):
                apple_job = job(path, apple)
                for step in re.split(r"\n      - ", apple_job):
                    if re.search(r"uses:.*?/cache(?:/(?:restore|save))?@", step):
                        self.assertNotIn("DerivedData", step, "whole build state must stay in its job root")
                self.assertNotIn("path: clients/apple/build/DerivedData", apple_job)
                self.assertIn("run: make " + command, apple_job)
                self.assertIn('grep -Fxq "Xcode 27.2"', apple_job)
                self.assertIn('grep -Fxq "Build version 27B52"', apple_job)
                self.assertRegex(apple_job, rf"(?m)^    timeout-minutes: {budget}$")
                # Forgejo has no job-level concurrency group, so none claims one.
                self.assertNotIn("concurrency:", apple_job)
        build = (ROOT / "Makefile").read_text().split("apple-build:", 1)[1].split(".PHONY:", 1)[0]
        for platform in ("iOS", "tvOS"):
            # A generic simulator destination builds x86_64 too, for Intel Macs
            # nothing here runs on; each compile builds the arm64 slice alone.
            self.assertIn('-destination "generic/platform=' + platform + ' Simulator" \\\n'
                          '\t  ARCHS=arm64 \\\n', build)
        self.assertEqual(build.count("ARCHS=arm64"), 2)
        for override in ("x86_64", "EXCLUDED_ARCHS", "ONLY_ACTIVE_ARCH"):
            self.assertNotIn(override, build)

    def test_fast_apple_jobs_run_independently_with_isolated_native_owners(self):
        fast = job(".forgejo/workflows/main-fast-lane.yml", "apple_compile")
        self.assertNotIn("concurrency:", fast)
        self.assertIn("runs-on: [self-hosted, macOS, ARM64, lab, apple, xcode-27.2]", fast)
        workflow = (ROOT / ".forgejo/workflows/main-fast-lane.yml").read_text()
        self.assertIn("group: main-fast-lane-${{ github.event.pull_request.number }}", workflow)
        self.assertIn("${{ runner.temp }}/tv-navigation-${{ github.run_id }}-${{ github.run_attempt }}/receipt.json", fast)
        runner = (ROOT / "scripts/apple-tv-navigation-test").read_text()
        self.assertIn('device = run("xcrun", "simctl", "create",', runner)
        self.assertIn('"-destination", f"id={device}"', runner)
        self.assertIn('"-derivedDataPath", str(derived)', runner)
        self.assertIn('"-parallel-testing-enabled", "NO"', runner)
        for operation in ("shutdown", "delete"):
            self.assertIn('["xcrun", "simctl", "' + operation + '", device]', runner)
        # Full units still use shared named destinations and Lima packaging
        # shares the laptop with them. The job-level group that was meant to
        # keep them apart never ordered anything on Forgejo (the full Apple
        # job and the arm64 package row started in the same second in every
        # run examined), so the full workflow no longer names it.
        for name in ("apple", "package_smoke", "android_device"):
            self.assertNotIn("concurrency:", job(".forgejo/workflows/ci.yml", name))

    def test_full_apple_budget_covers_units_and_required_native_journeys(self):
        full = job(".forgejo/workflows/ci.yml", "apple")
        fast = job(".forgejo/workflows/main-fast-lane.yml", "apple_compile")
        def budget(section):
            return int(re.search(r"(?m)^    timeout-minutes: ([0-9]+)$", section).group(1))
        self.assertGreaterEqual(budget(full), budget(fast))
        self.assertIn("run: make apple-test", full)
        for section in (full, fast):
            self.assertIn("run: make apple-tv-navigation-test", section)
        runner = (ROOT / "scripts/apple-tv-navigation-test").read_text()
        for flag, seconds in (("-default-test-execution-time-allowance", 180),
                              ("-maximum-test-execution-time-allowance", 240)):
            self.assertRegex(runner, re.escape('"' + flag + '"') + r'\s*,\s*"' + str(seconds) + '"')

    def test_affected_apple_catalog_requires_native_journeys(self):
        catalog = tomllib.loads((ROOT / "validation/points.toml").read_text())
        apple = next(point for point in catalog["points"] if point["id"] == "apple.client")
        self.assertIn("apple-tv-navigation", apple["checks"])
        check = next(check for check in catalog["checks"] if check["id"] == "apple-tv-navigation")
        self.assertEqual(check["command"], "make apple-tv-navigation-test")
        self.assertEqual(check["missing"], "fail")
        self.assertTrue({"ci", "full"}.issubset(check["profiles"]))
        makefile = (ROOT / "Makefile").read_text()
        target = makefile.split("apple-tv-navigation-test:", 1)[1].split(".PHONY:", 1)[0]
        self.assertIn("python3 scripts/apple-tv-navigation-test", target)
        self.assertNotIn("--only-testing", target)


if __name__ == "__main__":
    unittest.main()
