"""Portable layout capture pins host observations, not readiness contracts."""
import copy
from contextlib import redirect_stdout
import io
import json
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import Mock, patch

ROOT = Path(__file__).resolve().parents[2]


class UiReadinessFixtureCase(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.harness = runpy.run_path(str(ROOT / 'scripts/ui-baseline'), run_name='ui_readiness_fixture')

    def response(self, status='met', evidence='Native host observation'):
        # These are the route's actual runtime families; delivery qualification
        # is separate evidence and must never acquire a fixture verdict.
        families = {
            'macos_video_processing': ['effective_encoder', 'sdr_scale', 'hdr10_metal',
                'hlg_metal', 'subtitle_burns', 'deinterlace', 'dolby_vision', 'live_upload'],
            'macos_hevc_output': ['hevc_effective_encoder', 'hevc_sdr', 'hevc_hdr10'],
            'subtitle_cluster_sources': ['local_cache', 'free_space'],
            'subtitle_stored_sources': ['stored_source_local_cache', 'stored_source_free_space'],
            'chapter_thumbnails': ['chapter_thumbs_cache_space'],
            'scrub_previews': ['scrub_previews_colour'],
        }
        items = [{'id': name, 'title': name, 'enabled': False, 'setting': name + '_enabled',
                  'requirements': [{'id': row, 'title': row, 'status': status, 'evidence': evidence}
                                   for row in rows]} for name, rows in families.items()]
        for item, row in [(items[0], 'delivery_qualification'), (items[1], 'hevc_delivery_qualification')]:
            item['requirements'].append({'id': row, 'title': 'Physical qualification',
                'status': 'unobservable', 'evidence': 'Physical display evidence remains required.'})
        return {'observed_at_ms': 1750000000000, 'items': items}

    def normalize(self, value):
        return self.harness['fixture_runtime_readiness'](value)

    def test_host_variants_produce_identical_fixture_input_without_mutating_observations(self):
        mac = self.response('met', 'Apple VideoToolbox; filesystem observation unavailable')
        linux = self.response('unmet', 'Software encoder; Linux statfs capacity observed')
        mac_before, linux_before = copy.deepcopy(mac), copy.deepcopy(linux)
        self.assertEqual(self.normalize(mac), self.normalize(linux))
        self.assertEqual(mac, mac_before)
        self.assertEqual(linux, linux_before)
        for item in self.normalize(mac)['items']:
            for row in item['requirements']:
                if 'qualification' not in row['id']:
                    self.assertEqual(row['status'], 'unknown')
                    self.assertIn('UI layout fixture', row['evidence'])

    def test_physical_qualification_choices_order_and_new_rows_remain_observable(self):
        value = self.response()
        value['future_schema'] = {'keep': True}
        value['items'][0]['enabled'] = True
        value['items'][0]['requirements'][-1].update(status='unmet', evidence='Physical receipt missing')
        new_requirement = {'id': 'future_graph', 'title': 'New runtime observation',
                           'status': 'unmet', 'evidence': 'New fact must remain visible', 'future_field': 3}
        value['items'][0]['requirements'].insert(1, new_requirement)
        new_card = {'id': 'future_card', 'title': 'New card', 'requirements': [
            {'id': 'physical', 'title': 'Device receipt', 'status': 'unmet', 'evidence': 'Not qualified'}]}
        value['items'].insert(1, new_card)
        result = self.normalize(value)
        self.assertEqual(result['observed_at_ms'], value['observed_at_ms'])
        self.assertEqual(result['future_schema'], value['future_schema'])
        self.assertEqual(result['items'][0]['enabled'], True)
        self.assertEqual(result['items'][0]['setting'], value['items'][0]['setting'])
        self.assertEqual(result['items'][0]['requirements'][-1], value['items'][0]['requirements'][-1])
        self.assertEqual(result['items'][0]['requirements'][1], new_requirement)
        self.assertEqual(result['items'][1], new_card)
        self.assertEqual([i['id'] for i in result['items']], [i['id'] for i in value['items']])

    def test_bad_schema_and_missing_known_observations_fail_before_overrides(self):
        variants = []
        value = self.response(); value['observed_at_ms'] = True; variants.append(value)
        value = self.response(); value['items'] = {}; variants.append(value)
        value = self.response(); value['items'][0]['enabled'] = 'false'; variants.append(value)
        value = self.response(); value['items'][0]['requirements'][0]['status'] = 'new-status'; variants.append(value)
        value = self.response(); value['items'][0]['requirements'][0]['evidence'] = None; variants.append(value)
        value = self.response(); value['items'][0]['requirements'].pop(0); variants.append(value)
        value = self.response(); value['items'].append(copy.deepcopy(value['items'][0])); variants.append(value)
        value = self.response(); value['items'][0]['requirements'].append(copy.deepcopy(value['items'][0]['requirements'][0])); variants.append(value)
        for value in variants:
            with self.subTest(value=value), self.assertRaises(self.harness['Fail']):
                self.normalize(value)

    def test_activity_fixture_preserves_observation_age_and_source_deadlines(self):
        frozen = self.harness['FROZEN_EPOCH'] * 1000
        host = frozen + 10_000_000
        stale = host - 40_000
        rows = [
            ('cluster/jobs?state=queued',
             {'observed_at_ms': stale, 'processing': {'nodes': []}},
             {'observed_at_ms': frozen - 40_000, 'processing': {'nodes': []}}),
            ('activity/detail',
             {'workers': {'a': {'observed_at_ms': stale}},
              'analysis': {'now_ms': host, 'source_io_holders': [
                 {'lease_expires_at_ms': host - 2, 'last_phase_at_ms': 0}]}},
             {'workers': {'a': {'observed_at_ms': frozen - 40_000}},
              'analysis': {'now_ms': frozen, 'source_io_holders': [
                 {'lease_expires_at_ms': frozen - 2, 'last_phase_at_ms': 0}]}}),
        ]
        for path, document, expected in rows:
            with self.subTest(path=path), patch('time.time_ns', return_value=host * 1_000_000):
                intercepted = Mock()
                intercepted.request.url = 'http://localhost/api/v1/' + path
                intercepted.fetch.return_value.status = 200
                intercepted.fetch.return_value.json.return_value = document
                problems = []
                self.harness['capture_activity_clock'](intercepted, problems)
                self.assertEqual(problems, [])
                self.assertEqual(json.loads(intercepted.fulfill.call_args.kwargs['body']), expected)

    def test_device_sign_in_polls_do_not_depend_on_the_run(self):
        path, count = self.harness['api_path'], self.harness['counted_api_calls']
        base = '/api/v1/auth/device-sign-ins'
        first = path(f'{base}/50c9dbda-694d-4adf-81ea-f1fe930583cf/poll')
        self.assertEqual(first, f'{base}/<id>/poll')
        self.assertEqual(first, path(f'{base}/89b3f391-0d38-4e70-9c26-f247021a6301/poll'))
        self.assertEqual(path('/api/v1/libraries/3/items'), '/api/v1/libraries/<id>/items')
        self.assertEqual(path(f'{base}/nearby'), f'{base}/nearby')
        once = [f'POST {base}', f'POST {first}', f'GET {base}/nearby']
        slow = once + [f'POST {first}'] * 3 + [f'GET {base}/nearby']
        self.assertEqual(count('auth', {}, once), count('auth', {}, slow))
        # Only the repeating polls: a second request is still a finding.
        self.assertEqual(count('auth', {}, [f'POST {base}'] * 2), {f'POST {base}': 2})

    def test_http_and_json_failures_are_preserved_and_mark_capture_failed(self):
        for status, document in [(503, self.response()), (200, {'items': []})]:
            response = Mock(status=status)
            response.json.return_value = document
            intercepted = Mock()
            intercepted.fetch.return_value = response
            problems = []
            self.harness['capture_runtime_readiness'](intercepted, problems)
            self.assertTrue(problems)
            intercepted.fulfill.assert_called_once_with(response=response)
        response = Mock(status=200)
        response.json.side_effect = ValueError('invalid JSON')
        intercepted = Mock(); intercepted.fetch.return_value = response
        problems = []
        self.harness['capture_runtime_readiness'](intercepted, problems)
        self.assertEqual(problems, ['invalid JSON'])
        intercepted.fulfill.assert_called_once_with(response=response)


    def test_software_seed_targets_observed_node_and_checks_server_acknowledgement(self):
        pin = self.harness['pin_fixture_software_encoder']
        for node in ['mac-fixture', 'linux-fixture']:
            calls = []
            def api(base, path, token, method='GET', body=None):
                calls.append((path, method, body))
                if path == '/system':
                    return {'node_id': node}
                return {'node_id': node, 'preference': 'software', 'restart_required': True}
            with patch.dict(pin.__globals__, {'api': api}):
                pin('http://fixture', 'fixture-token')
            self.assertEqual(calls, [('/system', 'GET', None), ('/system/transcoder', 'PUT',
                {'node_id': node, 'preference': 'software'})])
        bad_replies = [None, {'node_id': 'different-node', 'preference': 'software', 'restart_required': True},
                       {'node_id': 'owned-node', 'preference': 'auto', 'restart_required': False}]
        for reply in bad_replies:
            with patch.dict(pin.__globals__, {'api': Mock(side_effect=[{'node_id': 'owned-node'}, reply])}):
                with self.assertRaises(self.harness['Fail']):
                    pin('http://fixture', 'fixture-token')
        rejected = self.harness['Fail']('HTTP 409: different server node')
        with patch.dict(pin.__globals__, {'api': Mock(side_effect=[{'node_id': 'owned-node'}, rejected])}):
            with self.assertRaisesRegex(self.harness['Fail'], 'HTTP 409'):
                pin('http://fixture', 'fixture-token')

    def test_saved_software_requires_effective_post_restart_observation(self):
        require = self.harness['require_fixture_software_encoder']
        for actual in ['videotoolbox', 'auto', None]:
            with patch.dict(require.__globals__, {'api': Mock(return_value={
                    'content_encoding_applicability': {'selected_encoder': actual}})}):
                with self.assertRaisesRegex(self.harness['Fail'], 'did not become effective'):
                    require('http://fixture', 'fixture-token')
        with patch.dict(require.__globals__, {'api': Mock(return_value={
                'content_encoding_applicability': {'selected_encoder': 'software'}})}):
            require('http://fixture', 'fixture-token')
        with patch.dict(require.__globals__, {'api': Mock(side_effect=self.harness['Fail']('HTTP 503'))}):
            with self.assertRaisesRegex(self.harness['Fail'], 'HTTP 503'):
                require('http://fixture', 'fixture-token')

    def test_external_base_url_never_enters_seed_or_changes_encoder_preference(self):
        main = self.harness['main']
        forbidden = Mock(side_effect=AssertionError('external capture mutated server'))
        empty = {key: {} for key in ['surfaces', 'focus', 'requests', 'dom', 'pixels']}
        empty.update(layouts=[], failures=[])
        with tempfile.TemporaryDirectory() as out, redirect_stdout(io.StringIO()), patch.dict(main.__globals__, {
                'preflight': Mock(), 'discover_routes': Mock(return_value={}),
                'run_capture': Mock(return_value=empty), 'SelfHost': forbidden,
                'pin_fixture_software_encoder': forbidden, 'require_fixture_software_encoder': forbidden}):
            self.assertEqual(main(['--base-url', 'http://external-read-only', '--token', 'fixture-token',
                                   '--out', out]), 0)
        forbidden.assert_not_called()


if __name__ == '__main__':
    unittest.main()
