"""Trust, input compatibility, and bounded native artifact retention."""
import copy
import io
import hashlib
import json
from pathlib import Path
import unittest
from unittest.mock import patch
import urllib.request
import zipfile

from validation import native_receipts as native
from validation.python_unit_receipts import ReceiptError


class NativeReceiptTests(unittest.TestCase):
    def test_original_exact_suite_and_clean_snapshot_required(self):
        receipt = {'schema': 1, 'source_sha': 'a' * 40, 'source_dirty': False,
            'source_tree_sha256': 'digest', 'required_tests': ['Suite/testOne'],
            'selected_tests': ['Suite/testOne'], 'status': 'passed',
            'native_suite_complete': True, 'xcode': native.XCODE, 'runtime': native.RUNTIME,
            'test_summary': {'passedTests': 1, 'failedTests': 0, 'skippedTests': 0},
            'command': ['xcodebuild', 'test', '-only-testing:plurx-tvOSUITests/Suite/testOne']}
        with patch.object(native, 'required_tests', return_value=['Suite/testOne']), \
                patch.object(native, 'full_source_digest', return_value='digest'):
            native.verify_tv(receipt, 'a' * 40)
            for key, value in [('source_dirty', True), ('status', 'failed'),
                    ('source_sha', 'b' * 40), ('source_tree_sha256', 'wrong'),
                    ('selected_tests', []), ('required_tests', ['Other/test']),
                    ('native_suite_complete', False),
                    ('runtime', 'com.apple.CoreSimulator.SimRuntime.tvOS-26-5'), ('xcode', 'other'),
                    ('xcode', 'Xcode 27.1\nBuild version 27A9275'),
                    ('test_summary', {'passedTests': 1, 'failedTests': 0, 'skippedTests': 1}),
                    ('command', ['xcodebuild', 'test'])]:
                with self.subTest(key=key), self.assertRaises(ReceiptError):
                    native.verify_tv({**receipt, key: value}, 'a' * 40)

    def test_the_retired_xcode_27_1_pin_is_neither_the_toolchain_nor_the_route(self):
        # The standby moved to Xcode 27.2 on 2026-10-30. A receipt or a job from
        # the 27.1 pin must not be adopted, and the receipt and routing pins
        # must move together.
        self.assertEqual(native.XCODE, 'Xcode 27.2\nBuild version 27B52')
        self.assertEqual(native.RUNS_ON[-1], 'xcode-27.2')
        self.assertNotIn('xcode-27.1', native.RUNS_ON)
        self.assertEqual(native.RUNS_ON[:-1], ['self-hosted', 'macOS', 'ARM64', 'lab', 'apple'])

    def test_archive_crc_duplicates_traversal_and_expansion_rejected(self):
        def archive(names):
            stream = io.BytesIO()
            with zipfile.ZipFile(stream, 'w', zipfile.ZIP_STORED) as output:
                for name, data in names:
                    output.writestr(name, data)
            stream.seek(0)
            return stream
        self.assertEqual(native.archive_member(archive([('receipt.json', b'{}')]), 'receipt.json'), b'{}')
        for names in [[('../receipt.json', b'{}')], [('receipt.json', b'{}'), ('/bad', b'')],
                [('receipt.json', b'{}'), ('receipt.json', b'{}')]]:
            with self.subTest(names=names), self.assertRaises(ReceiptError):
                native.archive_member(archive(names), 'receipt.json')
        with patch.object(native, 'MAX_EXPANDED', 1), self.assertRaises(ReceiptError):
            native.archive_member(archive([('receipt.json', b'{}')]), 'receipt.json')
        stream = archive([('receipt.json', b'{"field":1}')])
        corrupt = stream.getvalue().replace(b'{"field":1}', b'{"field":2}')
        with self.assertRaises(zipfile.BadZipFile):
            native.archive_member(io.BytesIO(corrupt), 'receipt.json')

    def test_redirect_drops_auth_even_on_same_origin(self):
        request = urllib.request.Request('https://forge.invalid/a', headers={
            'Authorization': 'token secret', 'Cookie': 'secret'})
        redirected = native.PublicRedirect().redirect_request(
            request, None, 302, '', {}, 'https://forge.invalid/b?signature=example')
        self.assertIsNone(redirected.get_header('Authorization'))
        self.assertIsNone(redirected.get_header('Cookie'))
        with self.assertRaises(ReceiptError):
            native.PublicRedirect().redirect_request(request, None, 302, '', {}, 'file:///etc/passwd')

    def test_legacy_native_producer_is_exact_and_cannot_hide_failed_commands(self):
        with patch.object(native, 'git', side_effect=['  apple_compile:\n    fake: true\n', '  apple_compile:\n    different: true\n']):
            with self.assertRaises(ReceiptError):
                native.producer('a' * 40, 'b' * 40)
        with self.assertRaises(ReceiptError):
            native.native_block('  other_job:\n    run: make apple-tv-navigation-test\n')

    def test_unchanged_input_proof_is_per_family(self):
        with patch.object(native, 'build_specs'), patch.object(native, 'regular_inputs'), \
                patch.object(native, 'input_digest', side_effect=['same', 'same']) as digest:
            self.assertTrue(native.unchanged('old', 'new', 'tv_navigation'))
            self.assertIn('tests/contracts/native-api.json', digest.call_args.args[1]['inputs'])
        with patch.object(native, 'build_specs'), patch.object(native, 'regular_inputs'), \
                patch.object(native, 'input_digest', side_effect=['old', 'new']):
            self.assertFalse(native.unchanged('old', 'new', 'desktop_macos'))

    def test_failed_origin_and_changed_inputs_never_download_or_adopt(self):
        artifact = {'id': 1, 'run_id': 1, 'name': 'tv-navigation-1-1'}
        with patch.object(native, 'origin', side_effect=ReceiptError('failed original job')), \
                patch.object(native, 'download') as download:
            self.assertEqual(native.adopt(None, {}, 'current', 2, [artifact]), {})
            download.assert_not_called()
        with patch.object(native, 'origin', return_value={'commit': 'old'}), \
                patch.object(native, 'unchanged', return_value=False), \
                patch.object(native, 'download') as download:
            self.assertEqual(native.adopt(None, {}, 'current', 2, [artifact]), {})
            download.assert_not_called()

    def test_desktop_requires_nonempty_xctest_pass(self):
        native.verify_desktop(b"Test Suite 'All tests' passed\nExecuted 61 tests, with 0 failures (0 unexpected)")
        for log in [b'0 tests passed', b"Test Suite 'All tests' passed\nExecuted 0 tests, with 0 failures (0 unexpected)",
                    b"Test Suite 'All tests' passed\nExecuted 61 tests, with 0 failures (0 unexpected)\nTest Case 'x' failed"]:
            with self.subTest(log=log), self.assertRaises(ReceiptError):
                native.verify_desktop(log)

    def test_origin_rejects_non_pr_runs_and_invalid_pr_numbers(self):
        artifact = {'id': 3, 'name': 'tv-navigation-10-1', 'run_id': 10, 'expired': False}
        for event, payload, reason in [
            ('workflow_dispatch', {'inputs': {}, 'ref': 'effort/example'}, 'Origin run is not a pull request'),
            ('pull_request_target', {'number': 12}, 'Origin run is not a pull request'),
            ('pull_request', {}, 'Origin PR event lacks an integer pull request number'),
            ('pull_request', {'number': '12'}, 'Origin PR event lacks an integer pull request number'),
            ('pull_request', {'number': True}, 'Origin PR event lacks an integer pull request number'),
            ('pull_request', [], 'Origin PR event lacks an integer pull request number'),
        ]:
            class API:
                def get(self, path):
                    return {'id': 10, 'repository': {'id': 1}, 'event': event,
                            'event_payload': json.dumps(payload)}

            with self.subTest(event=event, payload=payload), self.assertRaisesRegex(ReceiptError, reason):
                native.origin(API(), artifact, {'repository': 1, 'pr': 13}, 'current', 20)

    def test_origin_api_binds_ready_event_job_publication_and_merge_ancestry(self):
        commit = 'a' * 40
        event = {'number': 12}
        run = {'id': 10, 'repository': {'id': 1}, 'event': 'pull_request',
               'event_payload': json.dumps(event), 'commit_sha': commit}
        pull = {'merged': True, 'state': 'closed', 'head': {'sha': commit, 'repo': {'id': 1}},
                'base': {'repo': {'id': 1}, 'ref': 'main'}, 'merge_commit_sha': 'b' * 40}
        job = {'id': 8, 'run_id': 10, 'repo_id': 1, 'attempt': 1, 'status': 'success',
               'name': native.JOB, 'runs_on': native.RUNS_ON}
        artifact = {'id': 3, 'name': 'tv-navigation-10-1', 'run_id': 10, 'expired': False}
        log = (commit + ':refs/remotes/pull/12/head\nArtifact tv-navigation-10-1 has been successfully uploaded!\n' + native.XCODE).encode()
        class API:
            def get(self, path):
                return copy.deepcopy(pull if '/pulls/' in path else run)
            def pages(self, path):
                return [copy.deepcopy(job)]
            def bytes(self, path):
                return log
        with patch.object(native, 'bind_event') as bind, \
                patch.object(native, 'commit_available', return_value=True), \
                patch.object(native, 'producer'), \
                patch.object(native.subprocess, 'run') as command:
            command.return_value.returncode = 0
            record = native.origin(API(), artifact, {'repository': 1, 'pr': 13}, 'current', 20)
            self.assertEqual(record['commit'], commit)
            bind.assert_called_once_with(run, {'repository': 1, 'pr': 12})
            self.assertEqual(command.call_count, 2)
            job['status'] = 'failure'
            self.assertEqual(native.origin(API(), artifact, {'repository': 1, 'pr': 13},
                                           'current', 20, tv_cases=True)['job'], 8)
            job['status'] = 'success'
            for key, value in [('status', 'failure'), ('attempt', 2), ('repo_id', 2), ('runs_on', [])]:
                saved = job[key]
                job[key] = value
                with self.subTest(key=key), self.assertRaises(ReceiptError):
                    native.origin(API(), artifact, {'repository': 1, 'pr': 13}, 'current', 20)
                job[key] = saved
            pull['merged'] = False
            with self.assertRaises(ReceiptError):
                native.origin(API(), artifact, {'repository': 1, 'pr': 13}, 'current', 20)
            pull['merged'] = True
            command.return_value.returncode = 1
            with self.assertRaises(ReceiptError):
                native.origin(API(), artifact, {'repository': 1, 'pr': 13}, 'current', 20)

    def test_closure_binds_file_additions_removals_and_modes(self):
        from validation import main_preflight_adoption as preflight
        original = '100644 blob ' + 'a' * 40 + '\tclients/apple/Test.swift\0'
        cases = [original + '100644 blob ' + 'b' * 40 + '\tclients/apple/New.swift\0',
                 '', original.replace('100644', '100755')]
        for index, changed in enumerate(cases):
            old, new = f'old-{index}', f'new-{index}'
            with self.subTest(changed=changed), patch.object(native, 'build_specs'), \
                    patch.object(native, 'regular_inputs'), patch.object(preflight, '_TREE_CACHE', {}), \
                    patch.object(preflight, '_DIGEST_CACHE', {}), \
                    patch.object(preflight, 'git', side_effect=[original, changed]):
                self.assertFalse(native.unchanged(old, new, 'tv_navigation'))

    def test_large_artifact_download_is_bounded_and_stays_local(self):
        from pathlib import Path
        import tempfile
        class API:
            root, token = 'https://forge.invalid/api/v1/repos/owner/repo', 'secret'
        class Response(io.BytesIO):
            pass
        class Opener:
            def open(self, request, timeout):
                return Response(b'x' * 9)
        with tempfile.TemporaryDirectory() as directory, \
                patch.object(native, 'REPORT', Path(directory) / 'receipt.json'), \
                patch.object(native, 'MAX_ARCHIVE', 8), \
                patch.object(native.urllib.request, 'build_opener', return_value=Opener()):
            with self.assertRaises(ReceiptError):
                native.download(API(), {'id': 1, 'size_in_bytes': 9})
            with self.assertRaises(ReceiptError):
                native.download(API(), {'id': 1, 'size_in_bytes': 8})

    def test_build_specs_reject_quoted_scalar_package_and_script_extensions(self):
        original = b'sources:\n  - path: Sources\n'
        digest = hashlib.sha256(original).hexdigest()
        for family in native.FAMILY_SPECS:
            with self.subTest(family=family), patch.dict(native.BUILD_SPECS,
                    {path: digest for path in native.FAMILY_SPECS[family] if path != 'Makefile'}), \
                    patch.object(native, 'FAMILY_SPECS', {
                        family: [path for path in native.FAMILY_SPECS[family] if path != 'Makefile']}):
                with patch.object(native.subprocess, 'check_output', return_value=original):
                    native.build_specs('origin', family)
                for extension in [b'  - path: "../../extra/F.swift"\n',
                        b'sources: [../../extra/F.swift]\n', b'packages: {Extra: ../Extra}\n',
                        b'preBuildScripts: [{script: cat ../../extra/file}]\n']:
                    with self.subTest(extension=extension), \
                            patch.object(native.subprocess, 'check_output', return_value=original + extension), \
                            self.assertRaises(ReceiptError):
                        native.build_specs('origin', family)

    def test_equal_symlink_and_gitlink_inputs_cannot_supply_unchanged_proof(self):
        for family, path in [('tv_navigation', 'tests/contracts/native-api.json'),
                             ('desktop_macos', 'clients/server-tray/macos/Resources'),
                             ('tv_navigation', 'clients/apple'), ('desktop_macos', 'clients')]:
            for mode, kind in [('120000', 'blob'), ('160000', 'commit')]:
                tree = f'{mode} {kind} ' + 'a' * 40 + '\t' + path + '\0'
                for unsafe_source in ('origin', 'current', 'both'):
                    def source_tree(*args):
                        return tree if unsafe_source == 'both' or args[-1] == unsafe_source else ''
                    with self.subTest(family=family, path=path, mode=mode, source=unsafe_source), \
                            patch.object(native, 'build_specs'), \
                            patch.object(native, 'git', side_effect=source_tree), \
                            patch.object(native, 'input_digest', return_value='equal') as digest, \
                            self.assertRaises(ReceiptError):
                        native.unchanged('origin', 'current', family)
                    digest.assert_not_called()

    def test_bounded_discovery_retains_candidates_at_page_limit_and_api_failure(self):
        native_artifact = {'id': 1, 'run_id': 10, 'name': 'tv-navigation-10-1', 'expired': False}
        other = {'id': 2, 'run_id': 11, 'name': 'unrelated-journal', 'expired': False}
        class API:
            def __init__(self, failure=False):
                self.calls, self.failure = [], failure
            def get(self, path, query):
                self.calls.append((path, query))
                if query['page'] == 1:
                    return [native_artifact] + [other] * 49
                if self.failure:
                    raise ReceiptError('page unavailable')
                return [other] * 50  # More than 1,000 unrelated retained artifacts.
        for failure, expected_calls in [(False, native.MAX_ARTIFACT_PAGES), (True, 2)]:
            api = API(failure)
            with self.subTest(failure=failure):
                self.assertEqual(native.native_artifacts(api, 20), [native_artifact])
                self.assertEqual(len(api.calls), expected_calls)
                self.assertTrue(all(path == '/actions/artifacts' and query['limit'] == 50
                                    for path, query in api.calls))

    def test_discovery_caps_deduplicates_and_ignores_ineligible_metadata(self):
        eligible = [{'id': i, 'run_id': i, 'name': f'tv-navigation-{i}-1', 'expired': False}
                    for i in range(1, native.MAX_CANDIDATES + 1)]
        class API:
            calls = 0
            def get(self, path, query):
                self.calls += 1
                return [eligible[0], {'id': 30, 'run_id': 'bad', 'name': 'tv-navigation-30-1'},
                        {**eligible[0], 'id': 31, 'expired': True},
                        {**eligible[0], 'id': 32, 'run_id': 100}, *eligible]
        api = API()
        self.assertEqual(native.native_artifacts(api, 100), eligible)
        self.assertEqual(api.calls, 1)

    def test_original_pass_adopts_build_and_test_operations_with_original_provenance(self):
        for family, name, operations in [
                ('tv_navigation', 'tv-navigation-10-1', ['make apple-build', 'make apple-tv-navigation-test']),
                ('desktop_macos', 'desktop-macos-check-10-1', ['make desktop-macos-check'])]:
            artifact = {'id': 3, 'run_id': 10, 'name': name}
            origin = {'commit': 'original', 'run': 10, 'job': 8, 'artifact': 3,
                      'environment_contract': {}}
            with self.subTest(family=family), patch.object(native, 'origin', return_value=origin), \
                    patch.object(native, 'unchanged', return_value=True), \
                    patch.object(native, 'download', return_value=io.BytesIO()), \
                    patch.object(native, 'archive_member', return_value=b'{}'), \
                    patch.object(native, 'verify_tv'), patch.object(native, 'verify_desktop'), \
                    patch.object(native, 'input_digest', return_value='inputs'):
                record = native.adopt(None, {}, 'current', 20, [artifact])[family]
                self.assertEqual(record['operations'], operations)
                self.assertEqual(record['commit'], 'original')
                self.assertEqual(record['run'], 10)
                self.assertEqual(record['disposition'], 'adopted')
                self.assertNotIn('status', record)


class NativeSpecBoundaryTests(unittest.TestCase):
    def test_only_the_positive_numeric_build_counter_preserves_the_reviewed_shape(self):
        root = Path(__file__).resolve().parents[2]
        path = 'clients/apple/project.yml'
        original = (root / path).read_bytes()
        bumped = native.APPLE_BUILD_COUNTER.sub(rb'\g<1>99999\g<2>', original)
        self.assertNotEqual(original, bumped)
        self.assertTrue(native.reviewed_build_spec(path, original))
        self.assertTrue(native.reviewed_build_spec(path, bumped))
        for extra in (b'\n  - path: "../../extra/F.swift"\n',
                      b'\npreBuildScripts: [{script: cat ../../extra/file}]\n',
                      b'\n    CURRENT_PROJECT_VERSION: "2"\n'):
            self.assertFalse(native.reviewed_build_spec(path, bumped + extra))
        for counter in (b'0', b'-1', b'1.2', b'abc'):
            invalid = native.APPLE_BUILD_COUNTER.sub(lambda m: m[1] + counter + m[2], original)
            self.assertFalse(native.reviewed_build_spec(path, invalid))

    def test_build_counter_changes_still_refuse_cross_build_case_credit(self):
        specs = native.FAMILY_SPECS['tv_navigation']
        project = 'clients/apple/project.yml'
        def tree(*args):
            source = args[-1]
            return ''.join('100644 blob ' + ('b' if source == 'current' and path == project else 'a') * 40
                           + '\t' + path + '\0' for path in specs)
        with patch.object(native, 'regular_inputs'), patch.object(native, 'git', side_effect=tree):
            with self.assertRaisesRegex(ReceiptError, 'Native input changed outside reviewed transitions:'):
                native.case_input_compatibility('original', 'current')


class NativeCaseReceiptTests(unittest.TestCase):
    def test_current_case_specs_match_reviewed_boundary_and_refuse_extensions(self):
        root = Path(__file__).resolve().parents[2]
        specs = [*native.FAMILY_SPECS['tv_navigation'], native.CASE_TRANSCRIPT]
        source = {path: (root / path).read_bytes() for path in specs}
        tree = ''.join('100644 blob ' + 'a' * 40 + '\t' + path + '\0' for path in specs)
        extended_path = 'clients/apple/project.yml'
        extension = b''

        def show(command, timeout):
            self.assertEqual(command[:2], ['git', 'show'])
            self.assertEqual(len(command), 3)
            self.assertEqual(timeout, 10)
            commit, path = command[2].split(':', 1)
            self.assertIn(commit, ('original', 'current'))
            self.assertIn(path, specs)
            return source[path] + (extension if path == extended_path else b'')

        with patch.object(native, 'regular_inputs'), \
                patch.object(native, 'git', return_value=tree), \
                patch.object(native.subprocess, 'check_output', side_effect=show):
            self.assertEqual(native.case_input_compatibility('original', 'current'), set())
            # Equal inputs still need the independently reviewed build boundary.
            for extended_path, extension in [
                    ('clients/apple/project.yml', b'\n  - path: "../../extra/F.swift"\n'),
                    ('clients/apple/project.yml', b'\npackages: {Extra: ../Extra}\n'),
                    ('clients/apple/project.yml', b'\npreBuildScripts: [{script: cat ../../extra/file}]\n'),
                    ('Makefile', b'\napple-tv-navigation-test:\n\t@echo unreviewed\n'),
                    ('scripts/apple-tv-navigation-test', b'\nREQUIRED.append("Unreviewed/testJourney")\n')]:
                with self.subTest(path=extended_path, extension=extension), self.assertRaisesRegex(
                        ReceiptError, '^Unreviewed native build specification: ' + extended_path.replace('.', '[.]') + '$'):
                    native.case_input_compatibility('original', 'current')
            extended_path, extension = native.CASE_TRANSCRIPT, b'\n# unreviewed parser change\n'
            with self.assertRaisesRegex(ReceiptError, 'Unreviewed native transcript parser'):
                native.case_input_compatibility('original', 'current')

    def receipt(self):
        selected = ['Suite/testOne', 'Suite/testTwo']
        return {'schema': 2, 'source_sha': 'a' * 40, 'source_dirty': False,
            'source_tree_sha256': 'digest', 'required_tests': selected, 'selected_tests': selected,
            'status': 'failed', 'xcode': native.XCODE, 'runtime': native.RUNTIME,
            'source_unchanged': True,
            'finished_source': {'sha': 'a' * 40, 'dirty': False, 'tree_sha256': 'digest'},
            'command': ['xcodebuild', 'test', *['-only-testing:plurx-tvOSUITests/' + test for test in selected]],
            'test_summary': {'passedTests': 1, 'failedTests': 1, 'skippedTests': 0},
            'case_results': {'Suite/testOne': 'passed', 'Suite/testTwo': 'failed'}}

    def log(self):
        return ("Test Case '-[plurx_tvOSUITests.Suite testOne]' started.\n"
                "Test Case '-[plurx_tvOSUITests.Suite testOne]' passed (1.234 seconds).\n"
                "Test Case '-[plurx_tvOSUITests.Suite testTwo]' started.\n"
                "Test Case '-[plurx_tvOSUITests.Suite testTwo]' failed (2.345 seconds).\n")

    def test_failed_suite_retains_only_own_named_passes(self):
        receipt = self.receipt()
        receipt['suite_passes'] = {'Suite/testTwo': {'forged': True}}
        with patch.object(native, 'required_tests', return_value=receipt['required_tests']), \
                patch.object(native, 'full_source_digest', return_value='digest'):
            self.assertEqual(native.verify_tv_cases(receipt, self.log(), 'a' * 40), {'Suite/testOne'})
            for field, value in [('source_unchanged', False),
                    ('test_summary', {'passedTests': 2, 'failedTests': 0, 'skippedTests': 0}),
                    ('case_results', {'Suite/testOne': 'passed', 'Suite/testTwo': 'passed'})]:
                with self.subTest(field=field), self.assertRaises(ReceiptError):
                    native.verify_tv_cases({**receipt, field: value}, self.log(), 'a' * 40)

    def test_case_parser_rejects_duplicate_unstarted_and_unknown_events(self):
        selected = self.receipt()['selected_tests']
        for log in [self.log() + self.log(), self.log().split('\n', 1)[1],
                    self.log().replace('testOne', 'testUnexpected'),
                    self.log().replace('passed (1.234 seconds).', 'passed without a native duration')]:
            with self.subTest(log=log[:100]), self.assertRaises(ReceiptError):
                native.case_outcomes(log, selected)

    def test_named_xctest_timeout_retains_only_reconciled_passes(self):
        receipt = self.receipt()
        restart = 'Restarting after unexpected exit, crash, or test timeout; summary will include totals from previous launches.'
        timeout = (
            "exceeded execution time allowance of 3 minutes. The test may have hung; "
            "check Xcode's test report for additional diagnostics. If the test requires additional time, "
            "use -[XCTestCase executionTimeAllowance] or one of xcodebuild's command-line overrides."
        )
        log = self.log().replace('failed (2.345 seconds).', timeout) + restart + '\n'
        failure = {'targetName': 'plurx-tvOSUITests', 'testIdentifierString': 'Suite/testTwo()',
                   'failureText': 'Test exceeded execution time allowance of 3 minutes'}
        receipt['test_summary']['testFailures'] = [failure]
        with patch.object(native, 'required_tests', return_value=receipt['required_tests']), \
                patch.object(native, 'full_source_digest', return_value='digest'):
            self.assertEqual(native.verify_tv_cases(receipt, log, 'a' * 40), {'Suite/testOne'})
            for broken in (log.replace(restart, ''), restart + '\n' + log, log + self.log()):
                with self.subTest(log=broken), self.assertRaises(ReceiptError):
                    native.verify_tv_cases(receipt, broken, 'a' * 40)
            for changes in ({'testIdentifierString': 'Suite/testOne()'},
                            {'failureText': 'Test exceeded execution time allowance of 4 minutes'},
                            {'targetName': 'other'}):
                wrong = {**receipt['test_summary'], 'testFailures': [{**failure, **changes}]}
                with self.subTest(changes=changes), self.assertRaises(ReceiptError):
                    native.verify_tv_cases({**receipt, 'test_summary': wrong}, log, 'a' * 40)
            legacy = {**receipt, 'case_results': {}, 'error': 'Native named outcomes and result summary disagree'}
            producer = b'pinned pre-timeout producer'
            with patch.object(native, 'CASE_PRE_TIMEOUT_RUNNER_SHA256', hashlib.sha256(producer).hexdigest()), \
                    patch.object(native.subprocess, 'check_output', return_value=producer) as show:
                self.assertEqual(native.verify_tv_cases(legacy, log, 'a' * 40), {'Suite/testOne'})
                show.return_value = b'different producer'
                with self.assertRaises(ReceiptError):
                    native.verify_tv_cases(legacy, log, 'a' * 40)
            with patch.object(native.subprocess, 'check_output', return_value=producer), \
                    patch.dict(native.BUILD_SPECS, {'scripts/apple-tv-navigation-test': hashlib.sha256(producer).hexdigest()}):
                with self.assertRaisesRegex(ReceiptError, 'Legacy native receipt cannot prove a named timeout'):
                    native.verify_tv_cases({**receipt, 'schema': 1}, log, 'a' * 40)

    def test_named_runner_termination_retains_only_reconciled_passes(self):
        receipt = self.receipt()
        restart = 'Restarting after unexpected exit, crash, or test timeout; summary will include totals from previous launches.'
        log = self.log().rsplit('\n', 2)[0] + '\n' + restart + '\n'
        failure = {'targetName': 'plurx-tvOSUITests', 'testIdentifierString': 'Suite/testTwo()',
                   'failureText': 'Test crashed with signal term.'}
        receipt['test_summary']['testFailures'] = [failure]
        with patch.object(native, 'required_tests', return_value=receipt['required_tests']), \
                patch.object(native, 'full_source_digest', return_value='digest'):
            self.assertEqual(native.verify_tv_cases(receipt, log, 'a' * 40), {'Suite/testOne'})
            for broken in (log.replace(restart, ''), restart + '\n' + log, log + self.log()):
                with self.subTest(log=broken), self.assertRaises(ReceiptError):
                    native.verify_tv_cases(receipt, broken, 'a' * 40)
            other_signal = {**failure, 'failureText': 'Test crashed with signal kill.'}
            for failures in ([], [failure, failure], [{**failure, 'targetName': 'other'}],
                             [{**failure, 'testIdentifierString': 'Suite/testOne()'}],
                             [other_signal], [failure, other_signal], [other_signal, failure]):
                with self.subTest(failures=failures), self.assertRaises(ReceiptError):
                    wrong = {**receipt['test_summary'], 'testFailures': failures}
                    native.verify_tv_cases({**receipt, 'test_summary': wrong}, log, 'a' * 40)

            legacy = {**receipt, 'case_results': {}, 'error': 'Native named outcomes and result summary disagree'}
            runner, old_parser = b'pinned runner', b'pinned parser before termination support'
            with patch.object(native, 'CASE_RUNNER_SHA256', hashlib.sha256(runner).hexdigest()), \
                    patch.object(native, 'CASE_TIMEOUT_TRANSCRIPT_SHA256', hashlib.sha256(old_parser).hexdigest()), \
                    patch.object(native.subprocess, 'check_output', side_effect=[runner, old_parser, runner, b'new parser']):
                self.assertEqual(native.verify_tv_cases(legacy, log, 'a' * 40), {'Suite/testOne'})
                with self.assertRaisesRegex(ReceiptError, 'Unsupported producer'):
                    native.verify_tv_cases(legacy, log, 'a' * 40)

    def test_legacy_failed_source_requires_the_exact_reviewed_full_producer(self):
        receipt = self.receipt()
        receipt['schema'] = 1
        producer = b'reviewed producer'
        with patch.object(native, 'required_tests', return_value=receipt['required_tests']), \
                patch.object(native, 'full_source_digest', return_value='digest'), \
                patch.object(native.subprocess, 'check_output', return_value=producer), \
                patch.dict(native.BUILD_SPECS, {'scripts/apple-tv-navigation-test': hashlib.sha256(producer).hexdigest()}):
            self.assertEqual(native.verify_tv_cases(receipt, self.log(), 'a' * 40), {'Suite/testOne'})
            receipt['source_tree_sha256'] = 'wrong'
            with self.assertRaises(ReceiptError):
                native.verify_tv_cases(receipt, self.log(), 'a' * 40)

    def test_fixture_compatibility_accepts_only_the_exact_reviewed_byte_pair(self):
        path = 'clients/apple/UITests/TVNavigationTestCase.swift'
        old, new = b'old fixture', b'reviewed fixture'
        pair = (hashlib.sha256(old).hexdigest(), hashlib.sha256(new).hexdigest())
        trees = [f'100644 blob {oid}\t{path}\0' for oid in ('a' * 40, 'b' * 40)]
        with patch.object(native, 'regular_inputs'), \
                patch.object(native, 'FAMILY_SPECS', {'tv_navigation': []}), \
                patch.object(native, 'FIXTURE_TRANSITIONS',
                             {path: {pair: native.HISTORICAL_FIXTURE_INVALIDATIONS}}):
            with patch.object(native, 'git', side_effect=trees), \
                    patch.object(native.subprocess, 'check_output', side_effect=[old, new]):
                self.assertEqual(native.case_input_compatibility('old', 'new'),
                                 native.HISTORICAL_FIXTURE_INVALIDATIONS)
            with patch.object(native, 'git', side_effect=trees), \
                    patch.object(native.subprocess, 'check_output', side_effect=[old, new + b' extra']), \
                    self.assertRaises(ReceiptError):
                native.case_input_compatibility('old', 'new')
            with patch.object(native, 'git', side_effect=[trees[0], trees[1].replace('100644', '100755')]), \
                    self.assertRaises(ReceiptError):
                native.case_input_compatibility('old', 'new')

    def test_navigation_cases_accept_only_the_reviewed_make_help_transition(self):
        before = b'reviewed previous Makefile'
        after = b'reviewed current Makefile'
        pair = tuple(hashlib.sha256(data).hexdigest() for data in (before, after))
        trees = [f'100644 blob {oid}\tMakefile\0' for oid in ('a' * 40, 'b' * 40)]

        def show(command, timeout):
            revision, path = command[-1].split(':', 1)
            self.assertEqual(path, 'Makefile')
            return versions[revision]

        with patch.object(native, 'regular_inputs'), \
                patch.object(native, 'FAMILY_SPECS', {'tv_navigation': ['Makefile']}), \
                patch.object(native, 'CASE_MAKEFILE_TRANSITION', pair), \
                patch.object(native, 'reviewed_build_spec', side_effect=lambda path, data: data == after), \
                patch.object(native.subprocess, 'check_output', side_effect=show):
            versions = {'old': before, 'new': after}
            with patch.object(native, 'git', side_effect=trees):
                self.assertEqual(native.case_input_compatibility('old', 'new'), set())
            with patch.object(native, 'git', side_effect=list(reversed(trees))), self.assertRaises(ReceiptError):
                native.case_input_compatibility('new', 'old')
            with patch.object(native, 'git', return_value=trees[0]), self.assertRaises(ReceiptError):
                native.case_input_compatibility('old', 'old')
            versions['new'] += b'\nunreviewed recipe'
            with patch.object(native, 'git', side_effect=trees), self.assertRaises(ReceiptError):
                native.case_input_compatibility('old', 'new')

    def test_fixture_transitions_invalidate_only_their_affected_journeys(self):
        shared = 'clients/apple/UITests/TVSharedPlaybackNavigationTests.swift'
        historical = 'clients/apple/UITests/TVNavigationTestCase.swift'
        meridian = 'clients/apple/Tests/MeridianTests.swift'
        timeline = 'clients/apple/UITests/TVPlaybackNavigationTests.swift'
        affected = {
            shared: {'TVSharedPlaybackNavigationTests/testSharedPlaybackRevealQualityReportAndBackRetainSession'},
            historical: native.HISTORICAL_FIXTURE_INVALIDATIONS,
            meridian: set(),
            timeline: {'TVPlaybackNavigationTests/testLocalMovieTimelineHoldKeepsPreviewMovingUntilRelease'},
        }
        for path, journeys in affected.items():
            self.assertEqual(list(native.FIXTURE_TRANSITIONS[path].values()), [journeys], path)

        def contents(path, revision):
            return f'{path} {revision}'.encode()

        approved = {
            path: {(hashlib.sha256(contents(path, 'old')).hexdigest(),
                    hashlib.sha256(contents(path, 'new')).hexdigest()): journeys}
            for path, journeys in affected.items()
        }
        for changed in ({shared}, {meridian}, {timeline}, set(affected)):
            def tree(*args):
                return ''.join(
                    f"100644 blob {('b' if args[-1] == 'new' and path in changed else 'a') * 40}\t{path}\0"
                    for path in affected
                )

            def show(command, timeout):
                revision, path = command[-1].split(':', 1)
                return contents(path, revision)

            with self.subTest(changed=changed), patch.object(native, 'regular_inputs'), \
                    patch.object(native, 'FAMILY_SPECS', {'tv_navigation': []}), \
                    patch.object(native, 'FIXTURE_TRANSITIONS', approved), \
                    patch.object(native, 'git', side_effect=tree), \
                    patch.object(native.subprocess, 'check_output', side_effect=show):
                self.assertEqual(native.case_input_compatibility('old', 'new'),
                                 set().union(*(affected[path] for path in changed)))

    def test_live_navigation_transitions_keep_distinct_evidence_requirements(self):
        path = 'clients/apple/UITests/TVLiveNavigationTests.swift'
        historical = ('464293ad77eaabb18cd3e53eddfb0e99a44b8e8da20b07bfe1a83e209f373873',
                      'ee78be532ccdd614ec4acd108b4191345b817f065d332de6ffa68cd768956846')
        guide = ('94f6780e4f74ca7d54d055e4941667310f97d4399448613522fea91eb99de064',
                 '262c0ce08352fa66582aeaa926f6cb47e8dae7311e904004677ca1c7e76e1371')
        transitions = native.FIXTURE_TRANSITIONS[path]
        self.assertEqual(transitions[historical], native.HISTORICAL_FIXTURE_INVALIDATIONS)
        self.assertEqual(transitions[guide],
                         {'TVLiveNavigationTests/testGuide77ChannelsKeepsNativeFocusVisibleAndResponsive'})
        self.assertNotIn((historical[0], guide[1]), transitions)

    def test_local_resume_plan_requires_reauthenticated_original_records(self):
        plan = {'scope': {'pr': 1}, 'current_commit': 'current', 'current_run': 2,
                'tv_cases': {'passes': {'Suite/testOne': {'forged': True}}, 'pending': []}}
        with patch.object(native, 'api_context', return_value=(None, {'pr': 1}, 'current', 2)), \
                patch.object(native, 'safe_storage'), patch.object(native, 'REPORT') as report, \
                patch.object(native, 'native_artifacts', return_value=[]), \
                patch.object(native, 'adopt_tv_cases', return_value={'passes': {}, 'pending': ['Suite/testOne']}):
            report.read_bytes.return_value = json.dumps(plan).encode()
            with self.assertRaises(ReceiptError):
                native.main(['--verify-tv-plan'])


    def test_resume_verifies_each_exact_origin_once_without_new_discovery(self):
        sources = {'Suite/testOne': {'artifact': 7}, 'Suite/testTwo': {'artifact': 7},
                   'Suite/testThree': {'artifact': 9}}
        cases = {'required_tests': list(sources), 'passes': sources, 'pending': []}
        plan = {'scope': {'pr': 1}, 'current_commit': 'current', 'current_run': 2, 'tv_cases': cases}
        class API:
            def __init__(self):
                self.paths = []
            def get(self, path):
                self.paths.append(path)
                return {'id': int(path.rsplit('/', 1)[1])}
        api = API()
        with patch.object(native, 'api_context', return_value=(api, {'pr': 1}, 'current', 2)), \
                patch.object(native, 'safe_storage'), patch.object(native, 'REPORT') as report, \
                patch.object(native, 'native_artifacts', side_effect=AssertionError('No new discovery')), \
                patch.object(native, 'adopt_tv_cases', return_value=cases) as adopt:
            report.read_bytes.return_value = json.dumps(plan).encode()
            native.main(['--verify-tv-plan'])
            self.assertEqual(api.paths, ['/actions/artifacts/7', '/actions/artifacts/9'])
            self.assertEqual(adopt.call_args.args[-1], [{'id': 7}, {'id': 9}])
            adopt.return_value = {**cases, 'passes': {}}
            with self.assertRaises(ReceiptError):
                native.main(['--verify-tv-plan'])

    def test_exact_origin_lookup_rejects_wrong_identity_and_missing_artifacts(self):
        cases = {'required_tests': ['Suite/testOne'], 'passes': {'Suite/testOne': {'artifact': 7}}}
        class API:
            def get(self, path):
                return {'id': 8}
        with self.assertRaises(ReceiptError):
            native.planned_artifacts(API(), cases)
        with patch.object(API, 'get', side_effect=ReceiptError('Missing original artifact')), \
                self.assertRaises(ReceiptError):
            native.planned_artifacts(API(), cases)
        with patch.object(API, 'get', side_effect=AssertionError('Empty plan needs no lookup')):
            self.assertEqual(native.planned_artifacts(API(), {'required_tests': [], 'passes': {}}), [])
