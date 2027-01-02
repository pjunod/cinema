"""Only actual, applicable target-qualified passes can skip a Rust body."""
from validation import mirror_guard, recipe_pins
from hashlib import sha256
import json
from types import SimpleNamespace
import unittest
from unittest.mock import patch

from validation import python_unit_receipts as receipts
from validation import workspace_rust_continuation as proof
from validation import workspace_rust_execute as execute
from validation import workspace_rust_outcomes as native


class WorkspaceRustContinuationTests(unittest.TestCase):
    def original(self, text):
        return (native.COMMAND + '\n' + text).encode()

    def test_stderr_headers_and_interrupted_targets_do_not_exchange_successes(self):
        raw = self.original('''   Running unittests src/lib.rs (target/debug/deps/core-0123456789abcdef)
running 1 test
   Running unittests src/main.rs (target/debug/deps/daemon-0123456789abcdef)
test same ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s
running 3 tests
test same ... FAILED
thread 'decode::cancelling_idet' (28055) has overflowed its stack
fatal runtime error: stack overflow, aborting
''')
        rows = native.workspace_targets(raw)
        self.assertEqual(rows['core@src/lib.rs']['outcomes'], {'same':'pass'})
        self.assertEqual(rows['daemon@src/main.rs']['outcomes'], {'same':'fail'})
        self.assertFalse(rows['daemon@src/main.rs']['complete'])
        self.assertEqual(rows['daemon@src/main.rs']['interrupted_test'],'decode::cancelling_idet')
        with self.assertRaises(receipts.ReceiptError):
            native.workspace_targets(raw.replace(b'1 passed;', b'2 passed;'))

    def test_duplicate_or_unframed_outcomes_cannot_inflate_a_prior_pass(self):
        raw = self.original('''   Running unittests src/lib.rs (target/debug/deps/core-0123456789abcdef)
running 2 tests
test same ... ok
test same ... ok
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s''')
        with self.assertRaises(receipts.ReceiptError):
            native.workspace_targets(raw)
        with self.assertRaises(receipts.ReceiptError):
            native.workspace_targets(self.original('running 1 test\ntest x ... ok'))

    def test_failed_jobs_can_keep_closed_targets_before_an_unfinished_final_target(self):
        raw = self.original('''   Running unittests src/lib.rs (target/debug/deps/core-0123456789abcdef)
running 1 test
test closed ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s
   Running unittests src/main.rs (target/debug/deps/daemon-0123456789abcdef)
running 4 tests
test partial ... ok
test broken ... FAILED
test deliberately_skipped ... ignored
''')
        with self.assertRaises(receipts.ReceiptError):
            native.workspace_targets(raw)
        rows = native.workspace_targets(raw, allow_unfinished_final_target=True)
        self.assertEqual(rows['core@src/lib.rs']['outcomes'], {'closed': 'pass'})
        self.assertEqual(rows['daemon@src/main.rs']['outcomes'], {'broken': 'fail'})
        self.assertFalse(rows['daemon@src/main.rs']['complete'])
        pending = b'   Running unittests src/bin.rs (target/debug/deps/later-0123456789abcdef)\n'
        for invalid in (raw[:-1], raw + b'test truncated ...\n',
                        raw.replace(b'running 4 tests\n', b'running 3 tests\n'),
                        raw.replace(b'test partial ... ok\n', pending + b'test partial ... ok\n'),
                        raw.replace(b'1 passed;', b'2 passed;')):
            with self.assertRaises(receipts.ReceiptError):
                native.workspace_targets(invalid, allow_unfinished_final_target=True)

    def test_reviewed_changes_require_every_path_and_exact_prior_byte_identity(self):
        row = {'prior':'a'*40,'changes':{'widget.rs':{'before':proof.retention.digest(b'old'),
            'after':proof.retention.digest(b'new'),'affected':['bin@src/lib.rs::a'],'reason':'logic repaired'}}}
        targets = {'bin@src/lib.rs':{'outcomes':{'a':'pass','b':'fail'}}}
        with patch.object(proof.retention,'changed',return_value={'widget.rs'}), \
             patch.object(proof.retention,'git_bytes',side_effect=lambda rev,path: b'old' if rev=='a'*40 else b'new'):
            self.assertEqual(proof.check_changes(row,'b'*40,targets),{'bin@src/lib.rs::a'})
            row['changes']['widget.rs']['before'] = '0'*64
            with self.assertRaises(receipts.ReceiptError):
                proof.check_changes(row,'b'*40,targets)
            row['changes'] = {}
            with self.assertRaises(receipts.ReceiptError):
                proof.check_changes(row,'b'*40,targets)

    def test_exact_selection_preserves_prefix_siblings_and_fails_when_retained_id_disappears(self):
        remain, selector = execute.exact_selection({'group::one','group::one_long','fresh'}, {'group::one'})
        self.assertEqual(remain,{'group::one_long','fresh'})
        self.assertEqual(selector,['--exact','--skip','group::one'])
        with self.assertRaises(RuntimeError):
            execute.exact_selection({'group::one_long'},{'group::one'})

    def test_disappeared_failed_and_ignored_invalidated_bodies_cannot_close_the_target(self):
        proof = {'observed':{'daemon':['green','red','affected']},'must_pass':{'daemon':['red','affected']}}
        with self.assertRaises(RuntimeError):
            execute.verify_observed(proof,'daemon',{'green','affected'},set())
        with self.assertRaises(RuntimeError):
            execute.verify_observed(proof,'daemon',{'green','red','affected'},{'affected'})
        execute.verify_observed(proof,'daemon',{'green','red','affected'},set())

    def test_changed_native_environment_or_global_compiler_flags_cannot_reuse_passes(self):
        from pathlib import Path
        current = mirror_guard.read_file('.forgejo/workflows/ci.yml')
        proof.check_workflow_environment(current,proof.CURRENT_JOB)
        for changed in (current.replace('CARGO_TERM_COLOR: always','CARGO_TERM_COLOR: always\n  RUSTFLAGS: -Copt-level=3'),
                        current.replace('RUST_TEST_THREADS: "2"','RUST_TEST_THREADS: "4"'),
                        current.replace('      RUST_MIN_STACK: "8388608"\n', ''),
                        current.replace('RUST_MIN_STACK: "8388608"', 'RUST_MIN_STACK: "16777216"'),
                        current.replace('--memory 14g', '--memory 15g'),
                        current.replace('--cpus 4', '--cpus 5')):
            with self.assertRaises(receipts.ReceiptError):
                proof.check_workflow_environment(changed,proof.CURRENT_JOB)

    def test_coverage_qualification_cannot_supply_native_passes(self):
        for enabled in (True, 'true'):
            with self.subTest(enabled=enabled), self.assertRaisesRegex(receipts.ReceiptError, 'Coverage qualification'):
                proof.authenticate_native_inputs(None, {'measure_coverage': enabled}, {}, 13, 'a' * 40)

    def test_workspace_executor_requires_the_authenticated_job_stack(self):
        candidate = 'a' * 40
        env = {'RUST_TEST_THREADS': '2', 'CARGO_BUILD_JOBS': '1', 'RUST_MIN_STACK': '8388608'}
        selected = SimpleNamespace(read_text=lambda: json.dumps({'candidate': candidate}))
        with patch.object(execute, 'SELECTION', selected), \
                patch.object(execute.sys, 'argv', ['workspace-rust']), \
                patch.object(execute.sys, 'platform', 'linux'), \
                patch.object(execute.os, 'geteuid', return_value=0), \
                patch.object(execute.os, 'uname', return_value=SimpleNamespace(machine='x86_64')), \
                patch.object(execute.subprocess, 'check_output', return_value=candidate), \
                patch('validation.qualification_unit_continuation.require_unmodified_cargo_environment',
                      side_effect=RuntimeError('checking Cargo environment')) as check_cargo:
            with patch.dict(execute.os.environ, env, clear=True):
                with self.assertRaisesRegex(RuntimeError, 'checking Cargo environment'):
                    execute.main()
                check_cargo.assert_called_once()
                for stack in ('', '16777216'):
                    with patch.dict(execute.os.environ, {'RUST_MIN_STACK': stack}):
                        with self.assertRaisesRegex(RuntimeError, 'runtime or frozen source differs'):
                            execute.main()
                check_cargo.assert_called_once()

    def test_reviewed_current_native_job_is_a_historical_source_with_no_adopted_inputs(self):
        original = '7069cc0684b6c669023a901cfd0f767bcb3cf11e'
        source = '5ca3abcb0259b401b7da3716c41f6026e2b95415'
        original_workflow = proof.retention.git_bytes(original, '.github/workflows/ci.yml').decode()
        workflow = proof.retention.git_bytes(source, '.github/workflows/ci.yml').decode()
        proof.check_workflow_environment(original_workflow, proof.HISTORICAL_JOBS)
        proof.check_workflow_environment(workflow, proof.HISTORICAL_JOBS)
        with self.assertRaises(receipts.ReceiptError):
            proof.check_workflow_environment(workflow, proof.ORIGINAL_JOB)
        proof.require_native_inputs({})
        for key in ('retained_units_sha256', 'retained_units_attachment_id',
                    'retained_units_attachment_uuid', 'workspace_rust_evidence'):
            with self.subTest(key=key), self.assertRaises(receipts.ReceiptError):
                proof.require_native_inputs({key: 'previous'})
        for changed in (workflow.replace('RUST_TEST_THREADS: "2"', 'RUST_TEST_THREADS: "4"'),
                        workflow.replace('run: make ci-rust-gate', 'run: make rust-check'),
                        workflow + '\ndefaults:\n  run:\n    shell: bash\n',
                        workflow + '\nenv:\n  CARGO_TERM_COLOR: never\n',
                        workflow + '\n"env":\n  CARGO_TERM_COLOR: never\n',
                        workflow + '\n  check:\n    runs-on: [self-hosted, Linux, X64]\n',
                        workflow + '\n  "check":\n    runs-on: [self-hosted, Linux, X64]\n',
                        workflow + '\n  <<: *other_jobs\n'):
            with self.subTest(change=changed[-80:]), self.assertRaises(receipts.ReceiptError):
                proof.check_workflow_environment(changed, proof.HISTORICAL_JOBS)

    def test_historical_promotion_accepts_only_authenticated_android_retention(self):
        api = object()
        prior, old_base, current_base = 'a' * 40, 'b' * 40, 'c' * 40
        binding = {'schema': 1, 'pull_request': 2011, 'base_sha': current_base,
                   'head_ref': 'effort/subtitles'}
        inputs = {'retained_units_sha256': 'd' * 64, 'retained_units_attachment_id': '191',
                  'retained_units_attachment_uuid': '00000000-0000-0000-0000-000000000001',
                  'promotion_base_sha': old_base}
        android = {'version': 1, 'source_commit': prior, 'base_sha': old_base,
                   'repository': 13, 'pr': 2011, 'branch': 'effort/subtitles', 'windows_waiver': None,
                   'lanes': {'android_device': [], 'android_jvm': []}}
        with patch.object(proof.subprocess, 'run') as git, \
             patch.object(proof.retention, 'attachment_bytes', return_value=json.dumps(android).encode()) as fetch, \
             patch.object(proof.retention, 'verify_attachment_attestation') as attest, \
             patch.object(proof.retention, 'validate') as validate:
            git.return_value.returncode = 0
            proof.authenticate_native_inputs(api, inputs, binding, 13, prior)
            self.assertEqual(git.call_args.args[0],
                             ['git', 'merge-base', '--is-ancestor', old_base, current_base])
            fetch.assert_called_once_with(api, 2011, 191, inputs['retained_units_attachment_uuid'],
                                          inputs['retained_units_sha256'])
            attest.assert_called_once_with(api, 13, 2011, inputs['retained_units_sha256'],
                                           191, inputs['retained_units_attachment_uuid'])
            validate.assert_called_once_with(android, prior)
            with self.assertRaises(receipts.ReceiptError):
                proof.authenticate_native_inputs(api, dict(inputs, workspace_rust_evidence='other'),
                                                 binding, 13, prior)
            for invalid in (dict(android, lanes={'rust': []}), dict(android, base_sha=current_base),
                            dict(android, source_commit=current_base)):
                fetch.return_value = json.dumps(invalid).encode()
                with self.assertRaises(receipts.ReceiptError):
                    proof.authenticate_native_inputs(api, inputs, binding, 13, prior)
            attest.side_effect = receipts.ReceiptError('unattested proof')
            with self.assertRaisesRegex(receipts.ReceiptError, 'unattested proof'):
                proof.authenticate_native_inputs(api, inputs, binding, 13, prior)

    def test_reviewed_historical_jobs_do_not_relax_current_admission(self):
        from pathlib import Path
        current = mirror_guard.read_file('.forgejo/workflows/ci.yml')
        self.assertEqual(proof.HISTORICAL_JOBS, (proof.ORIGINAL_JOB, proof.PRE_NONVOTER_JOB, proof.NONVOTER_JOB, proof.CGROUP_PARSE_JOB, proof.TIMEOUT_180_JOB, proof.IMAGE_6A989B4D_JOB, proof.STACK_8M_JOB, proof.ROOT_STEP_RETIRED_JOB, proof.CURRENT_JOB))
        self.assertEqual(len(set(proof.HISTORICAL_JOBS)), 9)
        for identity in proof.HISTORICAL_JOBS:
            with self.subTest(identity=identity), patch.object(proof.retention, 'digest', return_value=identity):
                proof.check_workflow_environment(current, proof.HISTORICAL_JOBS)
                if identity != proof.CURRENT_JOB:
                    with self.assertRaises(receipts.ReceiptError):
                        proof.check_workflow_environment(current, proof.CURRENT_JOB)
        with patch.object(proof.retention, 'digest', return_value='f' * 64):
            with self.assertRaises(receipts.ReceiptError):
                proof.check_workflow_environment(current, proof.HISTORICAL_JOBS)

    def on_current_image(self, projected):
        """An older recipe's projection, with only the reviewed CI image move applied."""
        self.assertEqual(proof.ci_images(projected), {proof.BASELINE_IMAGE})
        return projected.replace(proof.BASELINE_IMAGE, proof.CI_IMAGE)

    def test_a_pinned_workflow_runs_on_the_reviewed_image_and_no_other(self):
        current = mirror_guard.read_file('.forgejo/workflows/ci.yml', binary=True)
        self.assertEqual(proof.ci_images(proof.selected_preflight_projection(current)), {proof.CI_IMAGE})
        with patch.object(proof, 'pinned_workflow', return_value=True):
            for other in (current.replace(proof.CI_IMAGE, proof.BASELINE_IMAGE),
                          current.replace(proof.CI_IMAGE, proof.BASELINE_IMAGE, 1)):
                with self.assertRaisesRegex(receipts.ReceiptError, 'reviewed CI image'):
                    proof.selected_preflight_projection(other)
        old = proof.selected_preflight_projection(self.closed_table_workflow()).decode()
        proof.check_workflow_environment(old, proof.HISTORICAL_JOBS)
        with self.assertRaises(receipts.ReceiptError):
            proof.check_workflow_environment(old, proof.CURRENT_JOB)
        proof.require_same_image(current, current)
        with self.assertRaisesRegex(receipts.ReceiptError, 'another CI image'):
            proof.require_same_image(old.encode(), current)

    def assert_independent_change(self, current, changed):
        """No receipt relies on that job: same recipe now, and never by the closed table."""
        self.assertNotEqual(current, changed)
        self.assertEqual(proof.selected_preflight_projection(changed),
                         proof.selected_preflight_projection(current))
        with patch.object(proof, 'pinned_workflow', return_value=False), \
                self.assertRaisesRegex(receipts.ReceiptError, 'Unreviewed ordinary source-gate'):
            proof.selected_preflight_projection(changed)

    def test_reviewed_docker_volume_ownership_workflow_preserves_the_pinned_recipe(self):
        previous = proof.retention.git_bytes(
            '7ee9ddfec4a2c882e3f843425bf5769662135f1e', '.github/workflows/ci.yml',
        )
        current = mirror_guard.read_file('.forgejo/workflows/ci.yml', binary=True)
        self.assertEqual(proof.selected_preflight_projection(current),
                         self.on_current_image(proof.selected_preflight_projection(previous)))
        guard = b'/(?:var/lib/docker|docker)/volumes/'
        self.assertEqual(recipe_pins.workflow_slices(current)['check'].count(guard), 1)
        with self.assertRaisesRegex(receipts.ReceiptError, 'Unreviewed ordinary source-gate'):
            proof.selected_preflight_projection(
                current.replace(guard, b'/(?:var/lib/docker|another-disk)/volumes/', 1),
            )

    def closed_table_workflow(self):
        """A landed ci.yml the closed table lists. The checkout's own need not be there."""
        return proof.retention.git_bytes('04be0f86e7aca51d39acda2d9a40e896fc1e7ee6', '.forgejo/workflows/ci.yml')

    def test_exact_cluster_doctest_step_reuses_only_a_reviewed_workflow(self):
        raw = self.closed_table_workflow()
        explicit = proof.EXPLICIT_CLUSTER_DOCTEST_STEP
        implicit = explicit.replace(proof.CLUSTER_DOCTEST_FEATURE, b'', 1)
        self.assertEqual(raw.count(explicit), 1)
        known = dict(proof.COVERAGE_WORKFLOW_BASES)
        known.pop(sha256(mirror_guard.historical_recipe(raw)).hexdigest(), None)

        # The closed table's own path, which commits before per-job pins still take.
        with patch.object(proof, 'COVERAGE_WORKFLOW_BASES', known), \
                patch.object(proof, 'pinned_workflow', return_value=False):
            self.assertEqual(
                proof.continuation_preflight_recipe(raw),
                proof.continuation_preflight_recipe(raw.replace(explicit, implicit, 1)),
            )

            wrong_step = explicit.replace(b'Run the non-coverage Rust qualification checks', b'Run other checks')
            unrelated_change = raw + b'\n# Extra unreviewed workflow content\n'
            for variant in (raw.replace(explicit, wrong_step, 1), raw + explicit, unrelated_change):
                with self.subTest(size=len(variant)), self.assertRaisesRegex(
                    receipts.ReceiptError, 'Unreviewed ordinary source-gate continuation workflow',
                ):
                    proof.continuation_preflight_recipe(variant)

    def test_full_rust_fixture_storage_preserves_only_the_reviewed_fallback(self):
        current = mirror_guard.read_file('.forgejo/workflows/ci.yml', binary=True)
        landed = self.closed_table_workflow()
        self.assertNotIn(b'Prepare durable storage for Rust fixtures',
                         proof.without_full_rust_fixture_storage(landed))
        with patch.object(proof, 'pinned_workflow', return_value=False):
            self.assertEqual(proof.selected_preflight_projection(landed),
                             proof.selected_preflight_projection(proof.without_full_rust_fixture_storage(landed)))
        changed = current.replace(b'TMPDIR: ${{ steps.rust-fixture-storage.outputs.path }}',
                                  b'TMPDIR: /tmp', 1)
        with self.assertRaisesRegex(receipts.ReceiptError, 'Unreviewed ordinary source-gate'):
            proof.selected_preflight_projection(changed)

    def test_web_budget_projection_preserves_reviewed_preflight(self):
        previous = proof.retention.git_bytes(
            '07ec6898e42ce829c513b05e618b38e9cdff58fd', '.forgejo/workflows/ci.yml',
        )
        current = mirror_guard.read_file('.forgejo/workflows/ci.yml', binary=True)
        self.assertEqual(proof.selected_preflight_projection(current),
                         self.on_current_image(proof.selected_preflight_projection(previous)))
        web = proof.job_body(current, 'web_layout', 'vod_web')
        deadline = b'    timeout-minutes: 75\n'
        self.assertIn(deadline, web)
        self.assert_independent_change(
            current, current.replace(web, web.replace(deadline, b'    timeout-minutes: 76\n'), 1))

    def test_vod_browser_deadline_preserves_reviewed_preflight(self):
        current = mirror_guard.read_file('.forgejo/workflows/ci.yml', binary=True)
        previous = proof.retention.git_bytes(
            'a111ad64e8513f86e3dcd4c8bde674526e4d7724', '.forgejo/workflows/ci.yml',
        )
        self.assertEqual(proof.selected_preflight_projection(current),
                         self.on_current_image(proof.selected_preflight_projection(previous)))
        vod = proof.job_body(current, 'vod_web', 'android_jvm')
        deadline = b'    timeout-minutes: 60\n'
        self.assertIn(deadline, vod)
        self.assert_independent_change(
            current, current.replace(vod, vod.replace(deadline, b'    timeout-minutes: 61\n'), 1))

    def test_official_daemon_fixture_preserves_reviewed_preflight(self):
        current = mirror_guard.read_file('.forgejo/workflows/ci.yml', binary=True)
        previous = proof.retention.git_bytes(
            '9acc2cbbb3e9f7168353691a84a9ab7cb61266f9', '.forgejo/workflows/ci.yml',
        )
        self.assertEqual(proof.selected_preflight_projection(current),
                         self.on_current_image(proof.selected_preflight_projection(previous)))
        # The unit fan-out now runs these fixtures, for full runs only.
        units = proof.job_body(current, 'rust_units', 'check')
        self.assertIn(b'      adopt: false\n', units)
        changed = units.replace(b'      adopt: false\n', b'      adopt: true\n')
        with self.assertRaisesRegex(receipts.ReceiptError, 'Unreviewed ordinary source-gate'):
            proof.selected_preflight_projection(current.replace(units, changed, 1))

    def test_official_wal_budget_preserves_reviewed_preflight(self):
        current = mirror_guard.read_file('.forgejo/workflows/ci.yml', binary=True)
        previous = proof.retention.git_bytes(
            '3ae585a00ff857198e8964655a60c2cb1b6cd756', '.forgejo/workflows/ci.yml',
        )
        self.assertEqual(proof.selected_preflight_projection(current),
                         self.on_current_image(proof.selected_preflight_projection(previous)))
        wal = proof.job_body(current, 'cluster_wal', 'cluster_daemon')
        self.assertIn(b'    timeout-minutes: 120\n', wal)
        changed = wal.replace(b'    timeout-minutes: 120\n', b'    timeout-minutes: 121\n')
        self.assert_independent_change(current, current.replace(wal, changed, 1))

    def test_official_daemon_shards_preserve_reviewed_preflight(self):
        current = mirror_guard.read_file('.forgejo/workflows/ci.yml', binary=True)
        previous = proof.retention.git_bytes(
            'aba57eaac85214531f6477d45b441e58b1ef9217', '.forgejo/workflows/ci.yml',
        )
        self.assertEqual(proof.selected_preflight_projection(current),
                         self.on_current_image(proof.selected_preflight_projection(previous)))
        self.assertEqual(current.count(b'      scope: workspace\n'), 1)
        changed = current.replace(b'      scope: workspace\n', b'      scope: selected\n')
        with self.assertRaisesRegex(receipts.ReceiptError, 'Unreviewed ordinary source-gate'):
            proof.selected_preflight_projection(changed)

    def test_release_cluster_resources_preserve_reviewed_preflight(self):
        current = mirror_guard.read_file('.forgejo/workflows/ci.yml', binary=True)
        previous = proof.retention.git_bytes(
            'c43d4bdc652dd59ec94b2b5927cadc100a08fc0b', '.forgejo/workflows/ci.yml',
        )
        self.assertEqual(proof.selected_preflight_projection(current),
                         self.on_current_image(proof.selected_preflight_projection(previous)))
        wal = proof.job_body(current, 'cluster_wal', 'cluster_daemon')
        daemon = proof.job_body(current, 'cluster_daemon', 'web_layout')
        covered = daemon.split(b'Run real-daemon contracts with coverage', 1)[1]
        for job, original, altered in (
            (covered, b'RUST_MIN_STACK: "8388608"', b'RUST_MIN_STACK: "8388609"'),
            (wal, b'export TMPDIR="$wal_scratch"', b'export TMPDIR=/tmp'),
            (daemon, b'timeout-minutes: 75', b'timeout-minutes: 76'),
        ):
            self.assertEqual(job.count(original), 1)
            self.assert_independent_change(
                current, current.replace(job, job.replace(original, altered, 1), 1))

    def test_apk_retention_preserves_reviewed_preflight(self):
        path = '.forgejo/workflows/ci.yml'
        before = proof.retention.git_bytes('0f2c51078801934fc751ecf5d202a12691ffe753', path)
        marker = b'          name: android-tv-instrumentation-apks\n'
        prefix, upload, rest = before.partition(marker)
        self.assertTrue(upload)
        step, boundary, tail = rest.partition(b'\n  android_device:')
        self.assertEqual(step.count(b'retention-days: 1\n'), 1)
        after = prefix + upload + step.replace(b'retention-days: 1\n', b'retention-days: 2\n') + boundary + tail
        self.assertEqual(proof.selected_preflight_projection(after),
                         proof.selected_preflight_projection(before))

    def test_combined_structure_gate_and_playback_info_workflow_is_only_both_reviewed_changes(self):
        import hashlib
        path = '.forgejo/workflows/ci.yml'
        structure_gate = proof.retention.git_bytes('6629fde4e941b0533441e1c8fdee798e4d8b3cb3', path)
        combined = proof.retention.git_bytes('d5ba77b36bd052124b160daf77758ceb205ab0e9', path)
        digest = lambda raw: hashlib.sha256(mirror_guard.historical_recipe(raw)).hexdigest()
        self.assertEqual(digest(combined), proof.PLAYBACK_INFO_ON_STRUCTURE_GATE_WORKFLOW_SHA256)
        self.assertIn(digest(structure_gate), proof.COVERAGE_WORKFLOW_BASES)
        step = (b"      - name: Test Playback info's keyboard, strip and docking path over real playback\n"
                b'        run: make playback-info-browser-check\n')
        self.assertEqual(combined.count(step), 1)
        # Removing Playback info's one step restores #2548's reviewed workflow byte for byte.
        self.assertEqual(combined.replace(step, b'', 1), structure_gate)
        self.assertEqual(proof.selected_preflight_projection(combined),
                         proof.selected_preflight_projection(structure_gate))

    def test_root_layout_projection_is_one_way_and_matches_main_lane_workflows(self):
        import glob
        # The projection maps moved paths onto the reviewed spelling. No live
        # workflow may use a reviewed (pre-move) spelling itself, or a revert
        # to the old path would hash as reviewed.
        for path in sorted(glob.glob('.forgejo/workflows/*.yml')):
            raw = mirror_guard.read_file(path, binary=True)
            for moved, reviewed in mirror_guard._ROOT_LAYOUT_PATHS:
                with self.subTest(path=path, reviewed=reviewed):
                    self.assertNotIn(reviewed, raw.replace(moved, b''))
        # Each pair names a path that a live workflow uses.
        workflows = b''.join(mirror_guard.read_file(path, binary=True)
                             for path in glob.glob('.forgejo/workflows/*.yml'))
        for moved, _ in mirror_guard._ROOT_LAYOUT_PATHS:
            self.assertIn(moved, workflows)

    def test_playback_info_browser_step_preserves_reviewed_preflight(self):
        current = mirror_guard.read_file('.forgejo/workflows/ci.yml', binary=True)
        previous = proof.retention.git_bytes(
            '3777c76db4e97f665e905c8fcd04012ae2b5056f', '.forgejo/workflows/ci.yml',
        )
        # The earlier reviewed workflow stays adoptable beside the new one.
        self.assertEqual(proof.selected_preflight_projection(current),
                         self.on_current_image(proof.selected_preflight_projection(previous)))
        web = proof.job_body(current, 'web_layout', 'vod_web')
        step = (b"      - name: Test Playback info's keyboard, strip and docking path over real playback\n"
                b'        run: make playback-info-browser-check\n')
        self.assertEqual(current.count(step), 1)
        self.assertIn(step, web)
        for original, altered in (
            (b'        run: make playback-info-browser-check\n',
             b'        run: make playback-info-browser-check || true\n'),
            (step, step + b'      - name: Unreviewed browser step\n        run: make web-unit-check\n'),
        ):
            self.assertEqual(web.count(original), 1)
            self.assert_independent_change(
                current, current.replace(web, web.replace(original, altered, 1), 1))

    def test_promotion_partitions_preserve_reviewed_preflight(self):
        current = mirror_guard.read_file('.forgejo/workflows/ci.yml', binary=True)
        previous = proof.retention.git_bytes(
            'ce77e3f151f60692f9cba6a1a08c5cbb49d648a8', '.forgejo/workflows/ci.yml',
        )
        # The projection itself pins the reviewed check job digest
        # ('Unreviewed official Rust partition job'), so equal projections
        # mean the partition change left the selected recipe untouched.
        self.assertEqual(proof.selected_preflight_projection(current),
                         self.on_current_image(proof.selected_preflight_projection(previous)))
        marker = b'{ [ "$mode" = promotion ] && [ -z "$WORKSPACE_RUST_EVIDENCE" ]; }'
        self.assertIn(marker, current)
        changed = current.replace(marker, b'{ [ "$mode" = promotion ]; }')
        with self.assertRaisesRegex(receipts.ReceiptError, 'Unreviewed ordinary source-gate'):
            proof.selected_preflight_projection(changed)

    def test_coverage_toolchain_pin_is_outside_the_continued_recipe(self):
        raw = mirror_guard.read_file('.forgejo/workflows/ci.yml', binary=True)
        proof.selected_preflight_projection(raw)
        before, coverage = raw.split(b'\n  rust_coverage:\n', 1)
        action = b'uses: ./.github/actions/rust-toolchain\n'
        setup = coverage.split(b'      - id: cargo-cache', 1)[0]
        self.assertEqual(setup.count(action), 1)
        changed = coverage.replace(action, action + b'        with:\n          components: llvm-tools-preview\n', 1)
        # A coverage run never supplies native passes (authenticate_native_inputs).
        self.assert_independent_change(raw, before + b'\n  rust_coverage:\n' + changed)

    def test_daemon_recovery_projection_keeps_fixture_inputs_and_rejects_recipe_drift(self):
        raw = mirror_guard.read_file('.forgejo/workflows/ci.yml', binary=True)
        projected = proof.selected_preflight_projection(raw)
        baseline = proof.retention.git_bytes(
            proof.DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE, '.github/workflows/ci.yml',
        )
        fixture = proof.job_body(baseline, 'cluster_daemon', 'web_layout')
        self.assertIn(b'TMPDIR="$scratch" make cluster-daemon-check', fixture)
        self.assertEqual(proof.job_body(projected, 'cluster_daemon', 'web_layout'), self.on_current_image(fixture))

        instrumented = proof.job_body(raw, 'cluster_daemon', 'web_layout').split(
            b'      - name: Run real-daemon contracts with coverage\n', 1,
        )[1]
        self.assertIn(b'export TMPDIR="$scratch"\n', instrumented)
        self.assertIn(b"stat -f -c '%t %T' -- \"$scratch\"", instrumented)

        for old, new in (
            (b'TMPDIR="$scratch" make cluster-daemon-check\n', b'make cluster-daemon-check\n'),
            (b'export TMPDIR="$scratch"\n', b'export TMPDIR="$RUNNER_TEMP"\n'),
        ):
            self.assertEqual(raw.count(old), 1)
            with self.subTest(old=old):
                self.assert_independent_change(raw, raw.replace(old, new, 1))
        old = b'      CARGO_BUILD_JOBS: "1"\n      RUST_TEST_THREADS: "2"\n'
        self.assertEqual(raw.count(old), 1)
        with self.assertRaises(receipts.ReceiptError):
            proof.selected_preflight_projection(raw.replace(old, old.replace(b'"2"', b'"4"'), 1))

        for invalid_baseline in (None, b'changed coverage-off recipe'):
            with self.subTest(baseline=invalid_baseline), patch.object(
                proof.retention, 'git_bytes', return_value=invalid_baseline,
            ), self.assertRaisesRegex(receipts.ReceiptError, 'Reviewed uninstrumented coverage baseline'):
                proof.selected_preflight_projection(raw)
