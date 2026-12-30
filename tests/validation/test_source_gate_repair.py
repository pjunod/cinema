"""Closed source-gate repair custody and exact execution framing."""

import copy
import io
import json
import unittest
from unittest import mock
import zipfile

from validation import paperwork_continuation as paperwork
from validation import source_gate_repair as repair
from validation.python_unit_receipts import ReceiptError

SOURCE = 'a' * 40
BASE = 'b' * 40
CURRENT = 'c' * 40


class GateRepairCase(unittest.TestCase):
    def test_default_manual_workflow_still_admits_exact_old_and_current_recipes(self):
        from validation import source_gate_landing as landing

        original = b'previous independently reviewed workflow'
        current = b'current independently reviewed workflow'
        with mock.patch.object(landing, 'WORKFLOW_SHA256', repair.retention.digest(original)), \
             mock.patch.object(repair, 'WORKFLOW_SHA256', repair.retention.digest(current)):
            landing.require_manual_workflow(original)
            landing.require_manual_workflow(current)
            with self.assertRaises(ReceiptError):
                landing.require_manual_workflow(current + b'\nunreviewed step')

    def test_android_instrumentation_refuses_a_changed_emulator_action(self):
        from validation import native_makefile_compatibility

        old = (b'name: ci\non:\n  workflow_dispatch:\n    inputs:\n'
               b'env:\n  CARGO_TERM_COLOR: always\nconcurrency:\n'
               b'jobs:\n  android_apks:\n    if: starts\n'
               b'  android_device:\n    if: starts\n')
        header = (b'      predecessor_run:\n        type: string\n'
                  b'        description: "Earlier interrupted source gate identified in the live PR enrollment"\n'
                  b'        required: false\n        default: ""\n')
        current = old.replace(b'env:\n', header + b'env:\n', 1).replace(
            b'    if: starts\n', b"    if: starts && needs.preflight.outputs.android_device_retained != 'true'\n")
        makefile = b'# CI pre-pulls the image\nrecipe: target\n.PHONY: android-instrumentation\n'

        def source(revision, path):
            if path == '.github/workflows/ci.yml':
                return old if revision == SOURCE else current
            return makefile if path == 'Makefile' else b'reviewed embedded reader'

        with mock.patch.object(repair, 'WORKFLOW_SHA256', repair.retention.digest(current)), \
             mock.patch.object(repair.retention, 'git_bytes', side_effect=source), \
             mock.patch.object(native_makefile_compatibility, 'native_makefile_digest', return_value='makefile'), \
             mock.patch.object(repair.retention, 'android_device_tree', return_value='original') as tree:
            self.assertEqual(repair.android_device_source_projection(SOURCE, CURRENT)
                             ['.github/actions/android-emulator-ready'], 'original')
            tree.side_effect = lambda revision, path: ('foreign emulator action'
                if revision == CURRENT and path == '.github/actions/android-emulator-ready' else 'original')
            with self.assertRaises(ReceiptError):
                repair.android_device_source_projection(SOURCE, CURRENT)

    def test_android_compile_lint_retains_only_completed_tasks_before_the_metadata_failure(self):
        lines = [
            SOURCE,
            'Digest: sha256:' + 'd' * 64,
            repair.ANDROID_COMPILE_ARGV,
            *repair.ANDROID_COMPILE_TASKS,
            'BUILD SUCCESSFUL in 1m 15s',
            'File "/usr/lib/python3.10/runpy.py", line 196, in _run_module_as_main',
            "ids = verify_adopted(Path.cwd(), proof['command_units']['android_jvm'])",
            'import tomllib',
            repair.ANDROID_VERIFY_ERROR,
            '🏁  Job failed',
        ]
        raw = '\n'.join(lines).encode()
        self.assertEqual(repair.android_compile_lint(raw, SOURCE)['test_bodies'], 0)
        for match, replacement in (
            (SOURCE, BASE),
            (repair.ANDROID_COMPILE_TASKS[-1], repair.ANDROID_COMPILE_TASKS[-1] + ' SKIPPED'),
            ('BUILD SUCCESSFUL in 1m 15s', 'BUILD FAILED in 1m 15s'),
            (repair.ANDROID_VERIFY_ERROR, 'ModuleNotFoundError: No module named something_else'),
            ('import tomllib', '> Task :app:testDebugUnitTest\nimport tomllib'),
        ):
            with self.subTest(match=match), self.assertRaises(ReceiptError):
                repair.android_compile_lint(raw.replace(match.encode(), replacement.encode()), SOURCE)

    def test_compiled_snapshot_refuses_traversal_and_changed_original_bytes(self):
        def snapshot(path, raw):
            data = io.BytesIO()
            with zipfile.ZipFile(data, 'w') as archive:
                archive.writestr('classes/' + path, raw)
                archive.writestr(repair.ROSTER_JAR, b'actual runtime fixture')
            return data.getvalue()

        name = "fixture/Test$test's method$1.class"
        actual = b'actual class bytes'
        hashed = {name: repair.retention.digest(actual)}
        self.assertEqual(repair.compiled_members(snapshot(name, actual), hashed)[0], {name: actual})
        with self.assertRaises(ReceiptError):
            repair.compiled_members(snapshot(name, b'different class'), hashed)
        foreign = '../Outside.class'
        with self.assertRaises(ReceiptError):
            repair.compiled_members(snapshot(foreign, actual), {foreign: repair.retention.digest(actual)})

    def test_predecessor_is_an_earlier_actual_manual_gate_for_this_pr_head_base_and_branch(self):
        event = {'ref': 'refs/heads/codex/repair', 'inputs': {
            'promotion_pr': '17', 'promotion_head_sha': SOURCE, 'promotion_base_sha': BASE}}
        original = {'id': 4, 'workflow_id': 'ci.yml', 'status': 'failure', 'repository': {'id': 6},
                    'trigger_event': 'workflow_dispatch', 'commit_sha': SOURCE, 'prettyref': 'codex/repair',
                    'event_payload': json.dumps(event)}
        binding = {'head_ref': 'codex/repair', 'head_sha': CURRENT, 'base_sha': BASE, 'pull_request': 17}
        value = {'predecessor_run': 4}
        api = mock.Mock()
        api.get.return_value = original
        reviewed = {'run': 4, 'head': SOURCE, 'base': BASE}
        with mock.patch.object(repair, 'PREDECESSOR', reviewed):
            new_base = 'e' * 40
            binding['base_sha'] = new_base
            _, old, _ = repair.prior_run(api, value, binding, 6, current_run=5)
            self.assertEqual((old['head_sha'], old['base_sha']), (SOURCE, BASE))
            with self.assertRaises(ReceiptError):
                repair.prior_run(api, value, binding, 6, current_run=4)
            for key in event['inputs']:
                changed = copy.deepcopy(event)
                changed['inputs'][key] = 'foreign'
                api.get.return_value = {**original, 'event_payload': json.dumps(changed)}
                with self.subTest(input=key), self.assertRaises(ReceiptError):
                    repair.prior_run(api, value, binding, 6, current_run=5)

    def test_python_projection_keeps_only_applicable_positive_old_methods(self):
        from validation import main_python_continuation as main

        old = {'head_sha': SOURCE}
        binding = {'head_sha': CURRENT}
        same, changed, imported, new = ('case.Case.test_' + x for x in ('same','changed','imported','new'))
        older = {'commit': 'f' * 40, 'run': 2}
        successes = {'direct_passes': ['validation:' + changed, 'validation:' + imported],
                     'retained_passes': {'validation:' + same: older}}
        old_inventory = {'validation': [same, changed, imported], 'operations': []}
        inventory = {'validation': [same, changed, imported, new], 'operations': []}
        with mock.patch.object(main, 'origin_impacts', return_value={'validation:' + imported}), \
             mock.patch.object(repair.receipts, 'SourceApplicability') as applicability:
            applicability.return_value.matches.side_effect = lambda key, _: key == 'validation:' + same
            retained, due = repair.python_selection(old, binding, successes, old_inventory, inventory, {})
            self.assertEqual(retained, {'validation:' + same: older})
            self.assertEqual(due, ['validation:' + changed, 'validation:' + imported, 'validation:' + new])
            with self.assertRaises(ReceiptError):
                repair.python_selection(old, binding, {**successes, 'direct_passes': []}, old_inventory, inventory, {})

    def test_current_repair_framing_requires_every_selected_positive_once(self):
        selected = 'test_source_gate_repair.GateRepairCase.test_case'
        first = repair.canonical({'kind': 'validation', 'ids': [selected]}).decode()
        second = repair.canonical({'kind': 'operations', 'ids': []}).decode()
        raw = '\n'.join((
            'SOURCE-GATE-REPAIR-TESTS-BEGIN ' + first, 'test_case (' + selected + ') ... ok',
            'Ran 1 test in 0.01s', 'OK', 'SOURCE-GATE-REPAIR-TESTS-END ' + first,
            'SOURCE-GATE-REPAIR-TESTS-BEGIN ' + second, 'SOURCE-GATE-REPAIR-TESTS-END ' + second,
        )).encode()
        due = ['validation:' + selected]
        self.assertEqual(repair.current_repair_tests(raw, due), due)
        with self.assertRaises(ReceiptError):
            repair.current_repair_tests(raw.replace(b'... ok', b'... skipped'), due)
        with self.assertRaises(ReceiptError):
            repair.current_repair_tests(raw[:-5], due)
        nested = raw.replace(second.encode(), b'[' * 100000 + b']' * 100000)
        with self.assertRaises(ReceiptError):
            repair.current_repair_tests(nested, due)
        with self.assertRaises(ReceiptError):
            repair.current_repair_tests(raw + b'\n\xe2\x82', due)

    def test_formal_source_tolerates_only_the_fast_lane_receipt_on_the_exact_tree(self):
        tree = mock.Mock(returncode=0, stdout='d' * 40 + '\n')
        dirty = {'commit': SOURCE, 'dirty': True, 'tree': 'd' * 40,
                 'dirty_paths': [repair.FAST_LANE_PYTHON_RECEIPT],
                 'untracked_paths': [repair.FAST_LANE_PYTHON_RECEIPT],
                 'governed_dirty_paths': [], 'governed_dirty_sha256': {}}
        with mock.patch.object(repair.subprocess, 'run', return_value=tree):
            self.assertTrue(repair.formal_source_clean({'dirty': False}, SOURCE))
            self.assertTrue(repair.formal_source_clean(dirty, SOURCE))
            for change in ({'tree': 'e' * 40},
                           {'dirty_paths': [repair.FAST_LANE_PYTHON_RECEIPT, 'crates/x.rs']},
                           {'untracked_paths': []},
                           {'dirty_paths': ['formal/durable-jobs/mapping.json'],
                            'untracked_paths': ['formal/durable-jobs/mapping.json']},
                           {'governed_dirty_paths': ['formal/durable-jobs/model.tla']},
                           {'governed_dirty_sha256': {'x': '0' * 64}}):
                with self.subTest(change=change):
                    self.assertFalse(repair.formal_source_clean({**dirty, **change}, SOURCE))
        with mock.patch.object(repair.subprocess, 'run', return_value=mock.Mock(returncode=128, stdout='')):
            self.assertFalse(repair.formal_source_clean(dirty, SOURCE))

    def test_repair_enrollment_is_closed_and_cannot_use_the_ordinary_python_descriptor(self):
        snapshot = {'sha256': '1' * 64, 'attachment_id': 3, 'attachment_uuid': 'proof-id'}
        value = {'version': 2, 'pr': 17, 'base': BASE, 'head': CURRENT,
                 'predecessor_run': 4, 'android_snapshot': snapshot, 'python_impact': snapshot,
                 'workspace_rust_evidence': snapshot}
        self.assertEqual(paperwork.enrollment(paperwork.PREFIX + json.dumps(value)), value)
        for field in ('predecessor_run', 'android_snapshot', 'python_impact', 'workspace_rust_evidence'):
            with self.subTest(field=field), self.assertRaises(ReceiptError):
                paperwork.enrollment(paperwork.PREFIX + json.dumps({k: v for k, v in value.items() if k != field}))
        with self.assertRaises(ReceiptError):
            paperwork.enrollment(paperwork.PREFIX + json.dumps({**value, 'python_unit_evidence': snapshot}))


    def test_dispatched_continuation_refuses_an_extra_provider_or_different_rust_descriptor(self):
        descriptor = {'sha256': 'a' * 64, 'attachment_id': 2, 'attachment_uuid': 'artifact'}
        binding = {'pull_request': 17, 'head_sha': CURRENT, 'base_sha': BASE}
        value = {'predecessor_run': 4, 'workspace_rust_evidence': descriptor}
        inputs = {'promotion_pr': '17', 'promotion_head_sha': CURRENT, 'promotion_base_sha': BASE,
                  'predecessor_run': '4', 'workspace_rust_evidence': json.dumps(descriptor),
                  'python_unit_evidence': ''}
        repair.dispatch_inputs(inputs, binding, value)
        for field, replacement in (('predecessor_run', ''), ('python_unit_evidence', 'another provider'),
                                   ('workspace_rust_evidence', json.dumps({**descriptor, 'attachment_id': 7}))):
            with self.subTest(field=field), self.assertRaises(ReceiptError):
                repair.dispatch_inputs({**inputs, field: replacement}, binding, value)


    def test_only_the_named_bounded_fixture_diagnostic_recovers_a_split_predecessor_result(self):
        identity = ('test_nextest_shard_continuation.NextestShardContinuationTests.'
                    'test_pidfd_capability_refuses_enosys_before_any_body')
        prefix = f"{identity.rsplit('.', 1)[1]} ({identity}) ... "
        raw = (prefix + 'Nextest kernel: 7.3.0-test\nok\n').encode()
        self.assertEqual(repair.predecessor_python_lines(raw), (prefix + 'ok\n').encode())
        ambiguous = raw.replace(b'\nok', b'\ntest_foreign (case.Case.test_foreign) ... ok\nok')
        self.assertEqual(repair.predecessor_python_lines(ambiguous), ambiguous)
        with self.assertRaises(ReceiptError):
            repair.predecessor_python_lines(raw + raw)

    def test_wal_exact_and_grouped_commands_bind_each_actual_count_and_name(self):
        recipes = [
            '$(CARGO) test --locked -p fixture --lib sample::tests::exact -- --exact',
            'PLURX_EXPECT_TEST_COUNT=2 $(CARGO) test --locked -p fixture --lib watch_tests',
        ]
        raw = ('running 1 test\n'
               'test sample::tests::exact ... ok\n'
               'test result: ok. 1 passed; 0 failed; 0 ignored; 2 filtered out; finished in 0.01s\n'
               'running 2 tests\n'
               'test cache::watch_tests::first ... ok\n'
               'test cache::watch_tests::second ... ok\n'
               'test result: ok. 2 passed; 0 failed; 0 ignored; 1 filtered out; finished in 0.02s\n').encode()
        self.assertEqual(repair.wal_coverage(raw, recipes), [
            {'selector': 'sample::tests::exact', 'passed': ['sample::tests::exact']},
            {'selector': 'watch_tests', 'passed': ['cache::watch_tests::first', 'cache::watch_tests::second']},
        ])
        for modified in (raw.replace(b'watch_tests::second', b'other::second'),
                         raw.replace(b'2 passed; 0 failed', b'1 passed; 0 failed'),
                         raw + b'test result: ok. 1 passed; 0 failed; 0 ignored;\n'):
            with self.subTest(raw=modified), self.assertRaises(ReceiptError):
                repair.wal_coverage(modified, recipes)

    def test_formal_source_rebind_accepts_only_the_exact_reviewed_projection(self):
        path, (before, after) = next(iter(repair.FORMAL_SOURCE_REFINEMENTS['durable-jobs'].items()))
        document = {'input_sha256': {path: before}}
        with mock.patch.object(repair.retention, 'git_bytes', return_value=b'actual renamed panic message'), \
             mock.patch.object(repair.retention, 'digest', return_value=after) as digest:
            self.assertEqual(repair.formal_input_projection('durable-jobs', document, CURRENT),
                             ({path: after}, {path: (before, after)}))
            digest.return_value = 'f' * 64
            with self.assertRaises(ReceiptError):
                repair.formal_input_projection('durable-jobs', document, CURRENT)

    def test_repair_event_reads_only_the_dispatched_branch(self):
        from validation import qualification

        repo = {'id': 1, 'full_name': 'owner/repo'}
        workflow = b'reviewed workflow'
        documents = {
            '': repo, '/pulls/42': {'head': {'ref': 'codex/work'}, 'body': ''},
            '/actions/runs/10': {'id': 10, 'repository': repo, 'workflow_id': repair.WORKFLOW, 'status': 'running',
                                 'trigger_event': 'workflow_dispatch', 'commit_sha': CURRENT,
                                 'prettyref': 'codex/work', 'event_payload': json.dumps(
                                     {'ref': 'refs/heads/codex/work', 'inputs': {}})},
            '/branches/main': {'name': 'main', 'commit': {'id': BASE}},
            '/branches/codex%2Fwork': {'name': 'codex/work', 'commit': {'id': CURRENT}}}
        api = mock.Mock()
        api.get.side_effect = lambda path, query=None: documents[path]
        api.pages.side_effect = ReceiptError('Evidence pagination limit reached')
        value = {'version': 2, 'pr': 42, 'head': CURRENT, 'base': BASE}
        with mock.patch.object(paperwork, 'enrollment', return_value=value), \
             mock.patch.object(paperwork, 'git', return_value=CURRENT), \
             mock.patch.object(paperwork, 'ancestor', return_value=True), \
             mock.patch.object(repair.retention, 'git_bytes', return_value=workflow), \
             mock.patch.object(repair.mirror_guard, 'historical_recipe', side_effect=lambda raw: raw), \
             mock.patch.object(repair, 'WORKFLOW_SHA256', repair.retention.digest(workflow)), \
             mock.patch.object(qualification, 'manual_binding', return_value={'schema': 2}), \
             mock.patch.object(repair, 'dispatch_inputs'):
            event = lambda: repair.repair_event(repair.CachedReadAPI(api), 42, CURRENT, BASE, '.', 10, {'running'})
            self.assertEqual(event()[2], {'schema': 2})
            documents['/branches/codex%2Fwork']['commit']['id'] = SOURCE
            with self.assertRaisesRegex(ReceiptError, 'current main differs'):
                event()

    def test_evidence_cache_preserves_values_and_refreshes_main(self):
        class API:
            def __init__(self):
                self.calls = 0

            def get(self, path, query=None):
                self.calls += 1
                return {'values': [self.calls]}

        origin = API()
        cached = repair.CachedReadAPI(origin)
        first = cached.get('/actions/runs/1')
        first['values'].append('mutated')
        self.assertEqual(cached.get('/actions/runs/1'), {'values': [1]})
        self.assertEqual(origin.calls, 1)
        self.assertEqual(cached.get('/branches/main'), {'values': [2]})
        self.assertEqual(cached.get('/branches/main'), {'values': [3]})
