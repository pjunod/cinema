"""One missing packing case gets pinned bytes; no default or global install."""
import io
import json
import os
import sys
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch
import warnings
import zipfile
from validation import selected_python_dependencies as d
from validation import native_python_execute as native
from validation import python_unit_receipts as r


class SelectedPythonDependencyTests(unittest.TestCase):
    def plan(self):
        return {'source_commit': 'a' * 40, 'comparison': {'base_sha': 'b' * 40, 'merge_target': 'b' * 40},
                'suites': {'operations': {'uncovered': [d.CASE.split(':', 1)[1]]}}}

    def test_only_the_exact_uncovered_packing_source_requests_numpy(self):
        raw = b'reviewed packing test'
        with patch.object(d.retention, 'git_bytes', return_value=raw), \
                patch.object(d, 'TEST_SHA256', d.retention.digest(raw)):
            self.assertEqual(d.requirements(self.plan(), 'a' * 40), d.PROFILE)
            legacy = self.plan(); legacy.pop('comparison')
            self.assertIsNone(d.requirements(legacy, 'a' * 40))
            covered = self.plan(); covered['suites']['operations']['uncovered'] = []
            self.assertIsNone(d.requirements(covered, 'a' * 40))
        with patch.object(d.retention, 'git_bytes', return_value=b'changed source'):
            with self.assertRaises(r.ReceiptError):
                d.requirements(self.plan(), 'a' * 40)

    def wheel(self, names):
        output = io.BytesIO()
        with warnings.catch_warnings():
            warnings.simplefilter('ignore', UserWarning)
            with zipfile.ZipFile(output, 'w') as archive:
                for name in names:
                    archive.writestr(name, b'fixture')
        return output.getvalue()

    def test_pinned_wheel_refuses_corruption_escape_and_duplicate_members(self):
        names = [f'numpy/file_{index}.py' for index in range(876)]
        raw = self.wheel(names)
        hashes = {name: d.retention.digest(b'fixture') for name in names}
        profile = {**d.PROFILE, 'wheel_sha256': d.retention.digest(raw),
                   'tree_sha256': d.retention.digest(json.dumps(hashes, sort_keys=True, separators=(',', ':')).encode())}
        with patch.object(d, 'SIZE', len(raw)), patch.object(d, 'PROFILE', profile):
            self.assertEqual(set(d.archive_files(raw)), set(names))
            with self.assertRaises(r.ReceiptError):
                d.archive_files(raw[:-1] + b'x')
        for names, message in ((['../escape'], 'Unsafe'), (['numpy/a.py', 'numpy/a.py'], 'Repeated')):
            changed = self.wheel(names)
            with patch.object(d, 'SIZE', len(changed)), \
                    patch.dict(d.PROFILE, wheel_sha256=d.retention.digest(changed)), \
                    self.assertRaisesRegex(r.ReceiptError, message):
                d.archive_files(changed)

    def test_the_image_wheel_replaces_the_download_and_is_still_verified(self):
        with tempfile.TemporaryDirectory() as root:
            wheel = Path(root) / 'numpy.whl'
            response = io.BytesIO(b'downloaded')
            with patch.object(d, 'IMAGE_WHEEL', wheel), \
                    patch.object(d.urllib.request, 'build_opener') as opener:
                opener.return_value.open.return_value = response
                self.assertEqual(d.wheel_bytes(), b'downloaded')
                opener.return_value.open.assert_called_once_with(d.URL, timeout=60)
                opener.reset_mock()
                wheel.write_bytes(b'corrupt image copy')
                self.assertEqual(d.wheel_bytes(), b'corrupt image copy')
                opener.assert_not_called()
                # A bad image copy fails; it never falls back to the network.
                with patch.object(d, 'host_profile'), \
                        patch.object(d, 'STAGING', Path(root) / 'staging'), \
                        self.assertRaisesRegex(r.ReceiptError, 'differs from the official pin'):
                    d.stage(d.PROFILE, {})
                opener.assert_not_called()

    def test_runtime_identity_rejects_wrong_profile_interpreter_and_package(self):
        value = {'profile': dict(d.PROFILE), 'root': '/owned/selected-python-numpy-fixture',
                 'python_sha256': 'a' * 64, 'python_version': '3.12.12', 'python_implementation': 'cpython',
                 'platform': 'linux', 'machine': 'x86_64', 'numpy_version': '2.2.6',
                 'numpy_file': 'numpy/__init__.py', 'tree_sha256': d.PROFILE['tree_sha256'], 'openblas_threads': 1}
        d.validate_runtime(value, d.PROFILE)
        for changed in (None, {**value, 'machine': 'aarch64'}, {**value, 'numpy_version': 'unbound'},
                        {**value, 'python_version': '3.15.0'}, {**value, 'tree_sha256': 'b' * 64},
                        {**value, 'numpy_file': '../foreign.py'}):
            with self.subTest(value=changed), self.assertRaises(r.ReceiptError):
                d.validate_runtime(changed, d.PROFILE)
        with self.assertRaises(r.ReceiptError):
            d.validate_runtime(value, None)
        d.validate_runtime(None, None)

    def test_missing_dependency_eligibility_refuses_before_any_selection_is_published_or_run(self):
        plan = {**self.plan(), 'dependency_profile': d.PROFILE}
        env = {'GITHUB_SHA': 'a' * 40, 'PROMOTION_BINDING': '{}', 'PYTHON_UNIT_EVIDENCE': '{}'}
        with patch.dict(os.environ, env), patch.object(native.subprocess, 'check_output', return_value='a' * 40), \
                patch.object(native.retention, 'runner_api'), patch.object(native, 'prepare', return_value=plan), \
                patch.object(d, 'stage', side_effect=r.ReceiptError('ineligible import')) as stage, \
                patch.object(native.receipts, 'atomic_json') as publish, patch.object(native, 'run_selection') as run:
            with self.assertRaisesRegex(r.ReceiptError, 'ineligible import'):
                native.main('prepare')
        stage.assert_called_once(); publish.assert_not_called(); run.assert_not_called()


    def effort_execute(self, *, retained=False, missing=False, corrupt=False,
                       change_after=False, child_outcome="pass"):
        events = []
        prior = {'commit': 'b' * 40, 'run': 9}
        journal = {'applicability_commit': 'a' * 40, 'commit': 'a' * 40,
                   'run': 10, 'complete': False, 'passes': {d.CASE: prior} if retained else {}}
        case_id = d.CASE.split(':', 1)[1]
        _, class_name, method = case_id.split('.')
        ordinary = (tuple(sys.path), sys.modules.get('numpy'), os.environ.get('OPENBLAS_NUM_THREADS'),
                    sys.dont_write_bytecode)

        class Case(unittest.TestCase):
            def __init__(self, name):
                super().__init__()
                self.name = name

            def id(self):
                return self.name

            def runTest(self):
                current = (tuple(sys.path), sys.modules.get('numpy'), os.environ.get('OPENBLAS_NUM_THREADS'),
                           sys.dont_write_bytecode)
                self.assertEqual(current, ordinary)
                events.append(self.name)

        inventory = {'validation': [Case('policy')],
                     'operations': [Case('before'), Case(case_id), Case('after')]}
        with tempfile.TemporaryDirectory() as root:
            root = Path(root)
            source = root / 'test_codec_hdr_cvvdp.py'
            source.write_text(f"""
import os
import unittest
class {class_name}(unittest.TestCase):
    def {method}(self):
        self.assertNotIn('FORGEJO_TOKEN', os.environ)
        self.assertNotIn('ACTIONS_RUNTIME_TOKEN', os.environ)
        self.assertEqual(os.environ['OPENBLAS_NUM_THREADS'], '1')
        import numpy
        self.assertEqual(numpy.__version__, '2.2.6')
        if {child_outcome!r} == 'skip':
            self.skipTest('synthetic child skip')
        self.assertNotEqual({child_outcome!r}, 'fail')
""")
            (root / 'numpy').mkdir()
            (root / 'numpy/__init__.py').write_text("__version__ = '2.2.6'\n")
            verify = [root, r.ReceiptError('Dependency changed after execution') if change_after else root]
            path = root / 'receipt.json'
            with (patch.object(r, 'SourceApplicability'),
                  patch.object(r, 'discover', side_effect=inventory.__getitem__),
                  patch.object(d, 'TEST_SOURCE', source),
                  patch.object(d, 'TEST_SHA256', d.retention.digest(source.read_bytes())),
                  patch.object(d.retention, 'git_bytes', return_value=source.read_bytes()),
                  patch.object(d, 'stage', return_value=None if missing else {'fixture': True},
                               side_effect=r.ReceiptError('corrupt wheel') if corrupt else None) as stage,
                  patch.object(d, 'validate_runtime', side_effect=lambda runtime, _: r.require(
                      runtime is not None, 'missing fixture runtime')),
                  patch.object(d, 'verify_staged', side_effect=verify) as recheck,
                  patch.dict(os.environ, {'FORGEJO_TOKEN': 'test-fixture', 'ACTIONS_RUNTIME_TOKEN': 'test-fixture'}),
                  patch('sys.stdout', new=io.StringIO()),
                  patch('sys.stderr', new=io.StringIO())):
                if change_after or corrupt:
                    with self.assertRaises(r.ReceiptError):
                        r.execute(journal, path)
                else:
                    self.assertEqual(r.execute(journal, path), int(missing or child_outcome != 'pass'))
                if path.exists():
                    self.assertEqual(json.loads(path.read_bytes()), journal)
                return events, journal, (stage.call_count, recheck.call_count)

    def test_effort_executor_isolates_only_the_uncovered_control(self):
        events, journal, calls = self.effort_execute()
        self.assertEqual(calls, (1, 2))
        self.assertEqual(events, ['policy', 'before', 'after'])
        self.assertEqual(journal['passes'][d.CASE], {'commit': 'a' * 40, 'run': 10})
        events, journal, calls = self.effort_execute(retained=True)
        self.assertEqual(calls, (0, 0))
        self.assertEqual(events, ['policy', 'before', 'after'])
        self.assertEqual(journal['passes'][d.CASE], {'commit': 'b' * 40, 'run': 9})

    def test_effort_executor_refuses_missing_corrupt_skipped_or_failing_control(self):
        cases = [{'missing': True}, {'corrupt': True}, {'child_outcome': 'skip'}, {'child_outcome': 'fail'}]
        for options in cases:
            with self.subTest(options=options):
                events, journal, _ = self.effort_execute(**options)
                self.assertNotIn(d.CASE.split(':', 1)[1], events)
                self.assertNotIn(d.CASE, journal['passes'])

    def test_effort_executor_rechecks_before_recording_the_control(self):
        events, journal, calls = self.effort_execute(change_after=True)
        self.assertEqual(events, ['policy', 'before'])
        self.assertEqual(calls, (1, 2))
        self.assertFalse(journal['complete'])
        self.assertNotIn(d.CASE, journal['passes'])
        self.assertIn('operations:before', journal['passes'])
