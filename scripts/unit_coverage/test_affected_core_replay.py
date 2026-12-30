import hashlib
import importlib.util
import json
from pathlib import Path
import sys
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location('affected_core_replay', Path(__file__).with_name('affected_core_replay.py'))
replay = importlib.util.module_from_spec(spec)
sys.modules[replay.__name__] = replay
spec.loader.exec_module(replay)


CLUSTER_LIBRARIES = ('plurxd-playback', 'plurxd-media-core', 'plurxd-app', 'plurxd-http')


class ReplayTests(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix='affected-core-tests-')
        self.addCleanup(self.temporary.cleanup)
        self.root = Path(self.temporary.name)
        self.source = self.root / 'source'
        self.campaign = self.root / 'campaign'
        self.expanded = self.campaign / 'expanded-1'
        self.expanded.mkdir(parents=True)
        self.metadata = {'workspace_root': str(self.source), 'packages': [
            {'id': name, 'name': name, 'manifest_path': str(self.source / 'crates' / name / 'Cargo.toml')}
            for name in ('plurx-core', 'plurxd', *CLUSTER_LIBRARIES)]}
        (self.campaign / 'test-exit-status.txt').write_text('0\n')
        self.before = self.artifacts(False)
        self.after = self.artifacts(True)
        self.write_messages(self.campaign / 'artifacts.jsonl', self.before)
        self.write_messages(self.expanded / 'artifacts.jsonl', self.after)
        for directory, name in ((self.campaign / 'objects-default', 'default-core'),
                                (self.expanded / 'objects', 'augmented-core')):
            directory.mkdir()
            binary = self.root / name
            binary.write_bytes(b'\x7fELF' + name.encode())
            receipt = {'source_sha256': 'a' * 64, 'targets': [{
                'package': 'plurx-core', 'target': 'plurx_core', 'kind': ['lib'],
                'test_profile': True, 'path': str(binary)}], 'objects': [{
                    'path': str(binary), 'sha256': hashlib.sha256(binary.read_bytes()).hexdigest()}]}
            (directory / 'objects.json').write_text(json.dumps(receipt))
        self.default = {'cluster::old', 'store::hiqlite::same', 'store::hiqlite_sessions::same',
                        'sharing::unchanged', 'root::ignored'}
        self.augmented = self.default | {'unrelated::new', 'other::new_ignored'}

    def artifacts(self, augmented):
        result = []
        for name in ('plurx-core', 'plurxd', 'hiqlite', 'unchanged-dependency'):
            manifest = self.source / ('vendor' if name == 'hiqlite' else 'crates') / name / 'Cargo.toml'
            # As in the real default build: plurx-core `fixtures` (through
            # plurxd's dev-dependency) already enables hiqlite's test helpers.
            features = ['base'] + (['sqlite', 'validation-test-helpers'] if name == 'hiqlite' else [])
            if augmented:
                features += sorted(replay.EXPECTED_ADDITIONS.get(name, set()))
            result.append({'reason': 'compiler-artifact', 'package_id': name,
                           'manifest_path': str(manifest), 'features': features})
        for name in CLUSTER_LIBRARIES:
            manifest = self.source / 'crates' / name / 'Cargo.toml'
            features = ['test-support'] + (['cluster-integration-tests'] if augmented else [])
            result.append({'reason': 'compiler-artifact', 'package_id': name,
                           'manifest_path': str(manifest), 'features': features})
        return result + [{'reason': 'build-finished', 'success': True}]

    def write_messages(self, path, values):
        path.write_text(''.join(json.dumps(value) + '\n' for value in values))

    def audit(self):
        return replay.audit_feature_delta(self.campaign / 'artifacts.jsonl',
                                         self.expanded / 'artifacts.jsonl', self.metadata)

    def listed(self, binary, cwd, env, ignored=False):
        if ignored:
            return {'root::ignored'} if binary.name == 'default-core' else {'root::ignored', 'other::new_ignored'}
        return self.default if binary.name == 'default-core' else self.augmented

    def prepare(self, **options):
        with patch.object(replay, 'list_core', side_effect=self.listed):
            return replay.prepare_selection(self.campaign, self.expanded, self.metadata, {}, **options)

    def test_forwarded_cluster_features_are_required_and_exact(self):
        for name in CLUSTER_LIBRARIES:
            for features in (['test-support'], ['cluster-integration-tests'],
                             ['test-support', 'cluster-integration-tests', 'extra']):
                with self.subTest(package=name, features=features):
                    records = self.artifacts(True)
                    next(r for r in records if r.get('package_id') == name)['features'] = features
                    self.write_messages(self.expanded / 'artifacts.jsonl', records)
                    with self.assertRaisesRegex(ValueError, 'unreviewed feature'):
                        self.audit()

    def test_exact_feature_delta(self):
        self.assertEqual({row['package'] for row in self.audit()},
                         set(replay.EXPECTED_ADDITIONS) | set(replay.UNCHANGED_FEATURES))

    def test_unexpected_dependency_feature_refuses(self):
        self.after[3]['features'].append('unexpected')
        self.write_messages(self.expanded / 'artifacts.jsonl', self.after)
        with self.assertRaisesRegex(ValueError, 'unreviewed feature'):
            self.audit()

    def test_missing_feature_refuses(self):
        self.after[0]['features'].remove('cluster-validation')
        self.write_messages(self.expanded / 'artifacts.jsonl', self.after)
        with self.assertRaisesRegex(ValueError, 'unreviewed feature'):
            self.audit()

    def test_package_graph_change_refuses(self):
        del self.after[3]
        self.write_messages(self.expanded / 'artifacts.jsonl', self.after)
        with self.assertRaisesRegex(ValueError, 'package graph'):
            self.audit()

    def test_failed_build_refuses(self):
        self.after[-1]['success'] = False
        self.write_messages(self.expanded / 'artifacts.jsonl', self.after)
        with self.assertRaisesRegex(ValueError, 'build failed'):
            self.audit()

    def test_mixed_profile_features_are_preserved(self):
        for records in (self.before, self.after):
            extra = dict(records[3], features=['alternative-profile'])
            records.insert(-1, extra)
        self.write_messages(self.campaign / 'artifacts.jsonl', self.before)
        self.write_messages(self.expanded / 'artifacts.jsonl', self.after)
        self.audit()
        self.after[-2]['features'].append('unreviewed-profile-change')
        self.write_messages(self.expanded / 'artifacts.jsonl', self.after)
        with self.assertRaisesRegex(ValueError, 'unreviewed feature'):
            self.audit()

    def test_feature_redistribution_between_profiles_refuses(self):
        for records in (self.before, self.after):
            records[3]['target'] = {'name': 'dependency', 'kind': ['lib']}
            records[3]['profile'] = {'test': False}
            records.insert(-1, dict(records[3], features=['alternative-profile'], profile={'test': True}))
        self.after[3]['features'], self.after[-2]['features'] = self.after[-2]['features'], self.after[3]['features']
        self.write_messages(self.campaign / 'artifacts.jsonl', self.before)
        self.write_messages(self.expanded / 'artifacts.jsonl', self.after)
        with self.assertRaisesRegex(ValueError, 'target/profile'):
            self.audit()

    def substituted(self, narrow_units, augmented_units, substitutions):
        """plurxd as on main: bin-only, so a stand-in test replaces the omitted one."""
        def stream(units, augmented):
            records = [r for r in self.artifacts(augmented) if r.get('package_id') != 'plurxd']
            plurxd = next(r for r in self.artifacts(augmented) if r.get('package_id') == 'plurxd')
            for name, kind, test, features in units:
                records.insert(-1, dict(plurxd, target={'name': name, 'kind': [kind]},
                                        profile={'test': test}, features=features))
            return records
        default, augmented = self.campaign / 'subst-default.jsonl', self.campaign / 'subst-augmented.jsonl'
        self.write_messages(default, stream(narrow_units, False))
        self.write_messages(augmented, stream(augmented_units, True))
        return replay.audit_feature_delta(default, augmented, self.metadata, substitutions)

    def test_substitute_test_pairs_with_the_omitted_test_and_nothing_else(self):
        added = ['base', 'cluster-integration-tests']
        bin_default, bin_augmented = ('plurxd', 'bin', False, ['base']), ('plurxd', 'bin', False, added)
        stand_in = ('sharing_daemon_restart', 'test', True, ['base'])
        omitted = ('live_tv_two_node', 'test', True, added)
        recorded = [{'package': 'plurxd', 'target': 'sharing_daemon_restart',
                     'substitute_for': ['live_tv_two_node']}]
        rows = self.substituted([bin_default, stand_in], [bin_augmented, omitted], recorded)
        plurxd = next(row for row in rows if row['package'] == 'plurxd')
        self.assertEqual(plurxd['substitute_pairs'], [{
            'substitute': 'sharing_daemon_restart', 'omitted': 'live_tv_two_node',
            'profile': {'test': True}, 'features': [added]}])
        cases = {
            'unrecorded default-only unit': ([bin_default, stand_in], [bin_augmented, omitted], [],
                                             'disappeared'),
            'pair gains an unreviewed feature': (
                [bin_default, stand_in], [bin_augmented, omitted[:3] + (added + ['extra'],)], recorded,
                'substitute pair changed features'),
            'pair loses the reviewed addition': (
                [bin_default, stand_in], [bin_augmented, omitted[:3] + (['base'],)], recorded,
                'substitute pair changed features'),
            'omitted test absent from augmented': ([bin_default, stand_in], [bin_augmented], recorded,
                                                   'no single augmented unit'),
            'omitted test under another profile': (
                [bin_default, stand_in], [bin_augmented, omitted[:2] + (False, added)], recorded,
                'no single augmented unit'),
            'recorded stand-in never built': ([bin_default], [bin_augmented, omitted], recorded,
                                              'substitute unit missing'),
            'a second default-only unit': (
                [bin_default, stand_in, ('uncapped_node', 'test', True, ['base'])],
                [bin_augmented, omitted], recorded, 'disappeared'),
            'substitute standing in for nothing': (
                [bin_default, stand_in], [bin_augmented, omitted],
                [dict(recorded[0], substitute_for=[])], 'stands in for no omitted test'),
            'substitution for a package outside the builds': (
                [bin_default, stand_in], [bin_augmented, omitted],
                recorded + [{'package': 'absent', 'target': 'x', 'substitute_for': ['y']}],
                'absent from the builds'),
        }
        for label, (narrow_units, augmented_units, substitutions, message) in cases.items():
            with self.subTest(label):
                with self.assertRaisesRegex(ValueError, message):
                    self.substituted(narrow_units, augmented_units, substitutions)

    def test_narrowed_selection_passes_its_recorded_substitutions_to_the_audit(self):
        narrow = self.narrowed()
        recorded = [{'package': 'plurxd', 'target': 'sharing_daemon_restart',
                     'substitute_for': ['live_tv_two_node']}]
        (narrow / 'targets.json').write_text(json.dumps({'substitutes': recorded}))
        with patch.object(replay, 'audit_feature_delta', side_effect=ValueError('stop')) as audit:
            with self.assertRaisesRegex(ValueError, 'stop'):
                self.prepare_narrow(narrow)
        self.assertEqual(audit.call_args.args[3], recorded)

    def narrowed(self):
        """A qualification layout: the workspace default build carries an extra
        dependency feature that the narrowed default and augmented builds lose."""
        narrow = self.campaign / 'narrow'
        narrow.mkdir()
        self.narrow_messages = self.artifacts(False)
        self.write_messages(narrow / 'artifacts.jsonl', self.narrow_messages)
        (narrow / 'targets.json').write_text(json.dumps({'substitutes': []}))
        self.before[3]['features'].append('unified-from-another-member')
        self.write_messages(self.campaign / 'artifacts.jsonl', self.before)
        return narrow

    def prepare_narrow(self, narrow):
        with patch.object(replay, 'list_core', side_effect=self.listed):
            return replay.prepare_selection(self.campaign, self.expanded, self.metadata, {}, narrow=narrow)

    def test_narrowed_selection_is_audited_strictly_and_its_shrinks_recorded(self):
        # Regression: the workspace default build unifies dependency features
        # that the plurx-core/plurxd qualification selection drops (14211:
        # futures-executor `default`), and the old relaxed audit refused that.
        narrow = self.narrowed()
        with self.assertRaisesRegex(ValueError, 'unreviewed feature'):
            self.audit()
        result = self.prepare_narrow(narrow)
        self.assertEqual(result['feature_bridge'], [{
            'package_id': 'unchanged-dependency',
            'removed_features': ['unified-from-another-member'],
            'variants': [{'variant': {'profile': None, 'target': None}, 'in_workspace_build': True,
                          'ambiguous_pairing': False,
                          'workspace_feature_sets': [['base', 'unified-from-another-member']],
                          'narrowed_feature_sets': [['base']],
                          'removed_features': ['unified-from-another-member']}]}])
        self.assertEqual({row['package'] for row in result['feature_delta']},
                         set(replay.EXPECTED_ADDITIONS) | set(replay.UNCHANGED_FEATURES))
        recorded = json.loads((self.expanded / 'core-replay-selection.json').read_text())
        self.assertEqual(recorded['feature_bridge'], result['feature_bridge'])

    def test_narrowed_audit_refuses_any_change_beyond_the_reviewed_additions(self):
        narrow = self.narrowed()
        cases = {
            # An extra feature on plurx-core in the augmented build.
            'injected core feature': (self.expanded, 0, 'injected', 'unreviewed feature'),
            # A third-party feature differing between narrow and augmented.
            'third-party change': (self.expanded, 3, 'drift', 'unreviewed feature'),
        }
        for label, (directory, index, feature, message) in cases.items():
            with self.subTest(label):
                records = json.loads(json.dumps(self.after))
                records[index]['features'].append(feature)
                self.write_messages(directory / 'artifacts.jsonl', records)
                with self.assertRaisesRegex(ValueError, message):
                    self.prepare_narrow(narrow)
        self.write_messages(self.expanded / 'artifacts.jsonl', self.after)

    def test_feature_bridge_refuses_anything_but_third_party_shrinkage(self):
        narrow = self.narrowed()
        def bridge(records):
            self.write_messages(narrow / 'artifacts.jsonl', records)
            return replay.audit_feature_bridge(self.campaign / 'artifacts.jsonl',
                                               narrow / 'artifacts.jsonl', self.metadata)
        cases = {
            'workspace member differs': (0, 'base', 'workspace member features differ'),
            'third-party gain': (3, 'gained', 'gained third-party features'),
        }
        for label, (index, feature, message) in cases.items():
            with self.subTest(label):
                records = json.loads(json.dumps(self.narrow_messages))
                if feature in records[index]['features']:
                    records[index]['features'].remove(feature)
                else:
                    records[index]['features'].append(feature)
                with self.assertRaisesRegex(ValueError, message):
                    bridge(records)
        with self.subTest('package outside the workspace build'):
            records = json.loads(json.dumps(self.narrow_messages))
            records.insert(-1, dict(records[3], package_id='narrow-only'))
            with self.assertRaisesRegex(ValueError, 'outside the workspace build'):
                bridge(records)
        self.assertEqual(len(bridge(self.narrow_messages)), 1)

    def variant_bridge(self, workspace, narrowed):
        """Bridge two streams given as {package_id: [(target, test_profile, features)]}."""
        def records(spec):
            out = []
            for package, rows in spec.items():
                folder = 'crates' if package in ('plurx-core', 'plurxd') else 'deps'
                for target, test, features in rows:
                    out.append({'reason': 'compiler-artifact', 'package_id': package,
                                'manifest_path': str(self.source / folder / package / 'Cargo.toml'),
                                'target': {'name': target, 'kind': ['lib']}, 'profile': {'test': test},
                                'features': features})
            return out + [{'reason': 'build-finished', 'success': True}]
        whole, narrow = self.campaign / 'variant-workspace.jsonl', self.campaign / 'variant-narrow.jsonl'
        self.write_messages(whole, records(workspace))
        self.write_messages(narrow, records(narrowed))
        return replay.audit_feature_bridge(whole, narrow, self.metadata)

    def test_feature_bridge_compares_each_target_and_profile(self):
        # Regression (Fable B1 on 528fb4772): package-wide feature sets let a
        # narrowed variant borrow features another workspace variant had.
        host_target = {'dep': [('host', False, ['a', 'b']), ('dep', False, ['a'])]}
        cases = {
            'third-party target gains the host features': (host_target,
                {'dep': [('host', False, ['a', 'b']), ('dep', False, ['a', 'b'])]}),
            'third-party host and target swapped': (
                {'dep': [('host', False, ['a']), ('dep', False, ['a', 'b'])]},
                {'dep': [('host', False, ['a', 'b']), ('dep', False, ['a'])]}),
            'member lib and lib-test swapped': (
                {'plurxd': [('plurxd', False, ['x']), ('plurxd', True, ['x', 'y'])]},
                {'plurxd': [('plurxd', False, ['x', 'y']), ('plurxd', True, ['x'])]}),
            'member variant the workspace build lacks': (
                {'plurxd': [('plurxd', False, ['x'])]},
                {'plurxd': [('plurxd', False, ['x']), ('plurxd', True, ['x'])]}),
        }
        for label, (workspace, narrowed) in cases.items():
            with self.subTest(label):
                with self.assertRaisesRegex(ValueError, 'narrowed default build|workspace member'):
                    self.variant_bridge(workspace, narrowed)
        # A genuine per-variant shrink passes and is recorded per variant.
        shrinks = self.variant_bridge(host_target, {'dep': [('host', False, ['a']), ('dep', False, ['a'])]})
        self.assertEqual([(row['package_id'], row['removed_features'],
                           [(v['variant']['target']['name'], v['removed_features']) for v in row['variants']])
                          for row in shrinks], [('dep', ['b'], [('host', ['b'])])])

    def test_feature_bridge_bounds_an_ambiguous_multi_set_key(self):
        # Host and target builds of one dependency share a Cargo target/profile
        # key, and nothing says which set is which (Fable rulings on 9dab383ad
        # and e964d082e; proof 14462 met it on hashbrown, serde and quote).
        recorded = lambda shrinks: [(v['ambiguous_pairing'], v['workspace_feature_sets'],
                                     v['narrowed_feature_sets'], v['removed_features'])
                                    for row in shrinks for v in row['variants']]
        with self.subTest('two to one (hashbrown) passes and is recorded'):
            self.assertEqual(recorded(self.variant_bridge(
                {'dep': [('dep', False, []), ('dep', False, ['default-hasher'])]},
                {'dep': [('dep', False, [])]})), [(True, [[], ['default-hasher']], [[]], ['default-hasher'])])
        with self.subTest('one to two (quote) passes and is recorded'):
            self.assertEqual(recorded(self.variant_bridge(
                {'dep': [('dep', False, ['default', 'proc-macro'])]},
                {'dep': [('dep', False, ['default', 'proc-macro']), ('dep', False, ['proc-macro'])]})),
                [(True, [['default', 'proc-macro']], [['default', 'proc-macro'], ['proc-macro']], [])])
        with self.subTest('two to two within a one-to-one pairing passes and is recorded'):
            self.assertEqual(recorded(self.variant_bridge(
                {'dep': [('dep', False, ['a', 'b']), ('dep', False, ['c'])]},
                {'dep': [('dep', False, ['a']), ('dep', False, ['c'])]})), [(True, [['a', 'b'], ['c']], [['a'], ['c']], ['b'])])
        cases = {
            'two to two gaining a feature neither workspace set has': (
                {'dep': [('dep', False, ['a', 'b']), ('dep', False, ['a'])]},
                {'dep': [('dep', False, ['a', 'z']), ('dep', False, ['a'])]}, 'gained third-party features'),
            'two to two with no one-to-one pairing': (
                {'dep': [('dep', False, ['a', 'b']), ('dep', False, ['c'])]},
                {'dep': [('dep', False, ['a']), ('dep', False, ['b'])]}, 'no one-to-one pairing'),
            'three workspace sets': (
                {'dep': [('dep', False, ['a']), ('dep', False, ['b']), ('dep', False, [])]},
                {'dep': [('dep', False, ['a'])]}, 'more than two feature sets'),
            'three narrowed sets': (
                {'dep': [('dep', False, ['a', 'b']), ('dep', False, ['a'])]},
                {'dep': [('dep', False, ['a']), ('dep', False, ['b']), ('dep', False, [])]},
                'more than two feature sets'),
            'one narrowed set beyond both workspace sets': (
                {'dep': [('dep', False, ['a']), ('dep', False, ['b'])]},
                {'dep': [('dep', False, ['a', 'b'])]}, 'gained third-party features'),
        }
        for label, (workspace, narrowed, message) in cases.items():
            with self.subTest(label):
                with self.assertRaisesRegex(ValueError, message):
                    self.variant_bridge(workspace, narrowed)
        # Identical sets under the shared key are no change and pass unrecorded.
        shared = {'dep': [('dep', False, ['a', 'b']), ('dep', False, ['a'])]}
        self.assertEqual(self.variant_bridge(shared, shared), [])

    def test_feature_bridge_records_a_third_party_variant_absent_from_the_workspace_build(self):
        shrinks = self.variant_bridge({'dep': [('dep', False, ['a', 'b'])]},
                                      {'dep': [('dep', False, ['a', 'b']), ('proc', False, ['a'])]})
        self.assertEqual([(v['variant']['target']['name'], v['in_workspace_build'])
                          for v in shrinks[0]['variants']], [('proc', False)])
        with self.assertRaisesRegex(ValueError, 'gained third-party features'):
            self.variant_bridge({'dep': [('dep', False, ['a'])]},
                                {'dep': [('dep', False, ['a']), ('proc', False, ['a', 'c'])]})

    def test_narrowed_audit_refuses_a_third_party_loss_from_narrow_to_augmented(self):
        narrow = self.narrowed()
        records = json.loads(json.dumps(self.after))
        records[3]['features'] = []
        self.write_messages(self.expanded / 'artifacts.jsonl', records)
        with self.assertRaisesRegex(ValueError, 'unreviewed feature'):
            self.prepare_narrow(narrow)

    def test_hiqlite_helpers_in_the_default_build_are_not_an_augmented_change(self):
        # Regression: the audit expected Hiqlite's `validation-test-helpers`
        # only in the augmented build and raised "default already contains
        # augmented features: hiqlite" on every real campaign since d09179a51.
        # The default stream here has that real shape.
        self.assertIn('validation-test-helpers', self.before[2]['features'])
        rows = {row['package']: row for row in self.audit()}
        self.assertEqual(rows['hiqlite']['added_features'], [])
        self.assertEqual(rows['hiqlite']['default_feature_sets'], rows['hiqlite']['augmented_feature_sets'])
        self.assertEqual(rows['plurx-core']['added_features'], sorted(replay.EXPECTED_ADDITIONS['plurx-core']))
        self.assertEqual(rows['plurxd']['added_features'], sorted(replay.EXPECTED_ADDITIONS['plurxd']))

    def test_hiqlite_feature_change_or_missing_helpers_refuses(self):
        self.after[2]['features'].append('unreviewed')
        self.write_messages(self.expanded / 'artifacts.jsonl', self.after)
        with self.assertRaisesRegex(ValueError, 'feature invariant broken for hiqlite'):
            self.audit()
        for records in (self.before, self.after):
            records[2]['features'] = ['base', 'sqlite']
        self.write_messages(self.campaign / 'artifacts.jsonl', self.before)
        self.write_messages(self.expanded / 'artifacts.jsonl', self.after)
        with self.assertRaisesRegex(ValueError, 'feature invariant broken for hiqlite'):
            self.audit()
        del self.before[2], self.after[2]
        self.write_messages(self.campaign / 'artifacts.jsonl', self.before)
        self.write_messages(self.expanded / 'artifacts.jsonl', self.after)
        with self.assertRaisesRegex(ValueError, 'required unchanged package missing'):
            self.audit()

    def test_default_already_augmented_refuses(self):
        self.before[0]['features'].append('cluster-validation')
        self.write_messages(self.campaign / 'artifacts.jsonl', self.before)
        with self.assertRaisesRegex(ValueError, 'already contains'):
            self.audit()

    def test_selection_and_receipt_preserve_ignored_status(self):
        result = self.prepare()
        self.assertEqual(set(result['selected_names']), {
            'cluster::old', 'store::hiqlite::same', 'store::hiqlite_sessions::same',
            'unrelated::new', 'other::new_ignored'})
        self.assertEqual(result['selected_ignored_names'], ['other::new_ignored'])
        self.assertEqual(result['omitted_unaffected_names'], ['root::ignored', 'sharing::unchanged'])
        self.assertEqual(json.loads((self.expanded / 'core-replay-selection.json').read_text()), result)

    def source_review(self):
        from source_scope import input_digest
        self.source.mkdir()
        for name in ('Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml'):
            (self.source / name).write_text('reviewed input')
        schema = self.source / 'crates/plurx-core/src/schema.sql'
        schema.parent.mkdir(parents=True)
        schema.write_text('CREATE TABLE reviewed(id INTEGER);')
        review = self.root / 'reviewed-scope.json'
        review.write_text(json.dumps(input_digest(self.source)))
        return review, schema

    def test_reviewed_source_keeps_affected_selection(self):
        review, _ = self.source_review()
        with patch.object(replay, 'list_core', side_effect=self.listed):
            result = replay.prepare_selection(self.campaign, self.expanded, self.metadata, {}, review)
        self.assertTrue(result['source_scope_audit']['matches'])
        self.assertEqual(result['prefixes'], list(replay.PREFIXES))
        self.assertIn('sharing::unchanged', result['omitted_unaffected_names'])

    def test_sql_source_drift_forces_full_replay_without_prefix_claim(self):
        review, schema = self.source_review()
        schema.write_text('CREATE TABLE changed(id INTEGER);')
        with patch.object(replay, 'list_core', side_effect=self.listed):
            result = replay.prepare_selection(self.campaign, self.expanded, self.metadata, {}, review)
        self.assertFalse(result['source_scope_audit']['matches'])
        self.assertEqual(set(result['selected_names']), self.augmented)
        self.assertEqual(result['omitted_unaffected_names'], [])
        self.assertEqual(result['prefixes'], [])
        self.assertEqual(result['execution'], 'full')
        self.assertTrue(result['scope'].startswith('full augmented core run'))

    def test_failed_default_refuses(self):
        (self.campaign / 'test-exit-status.txt').write_text('1\n')
        with self.assertRaisesRegex(ValueError, 'full default suite'):
            self.prepare()

    def test_a_part_without_the_default_pass_always_runs_the_full_core_suite(self):
        (self.campaign / 'test-exit-status.txt').unlink()
        with self.assertRaises(FileNotFoundError):
            self.prepare()
        result = self.prepare(default_elsewhere=True)
        self.assertEqual(result['execution'], 'full')
        self.assertEqual(result['selected_names'], result['augmented_names'])
        self.assertEqual(result['omitted_unaffected_names'], [])

    def test_source_mismatch_refuses(self):
        path = self.expanded / 'objects/objects.json'
        receipt = json.loads(path.read_text()); receipt['source_sha256'] = 'b' * 64
        path.write_text(json.dumps(receipt))
        with self.assertRaisesRegex(ValueError, 'identical frozen source'):
            self.prepare()

    def test_changed_binary_refuses(self):
        (self.root / 'default-core').write_bytes(b'overwritten')
        with self.assertRaisesRegex(ValueError, 'changed after Cargo'):
            self.prepare()

    def test_removed_default_test_refuses(self):
        self.augmented.remove('sharing::unchanged')
        with self.assertRaisesRegex(ValueError, 'removed default'):
            self.prepare()

    def test_existing_ignore_change_refuses(self):
        original = self.listed
        def changed(binary, cwd, env, ignored=False):
            if ignored and binary.name == 'augmented-core':
                return {'other::new_ignored'}
            return original(binary, cwd, env, ignored)
        self.listed = changed
        with self.assertRaisesRegex(ValueError, 'changed ignored status'):
            self.prepare()

    def test_empty_inventory_refuses(self):
        with self.assertRaisesRegex(ValueError, 'empty'):
            replay.choose_names(set(), self.augmented)

    def test_lists_require_unique_names_and_summary(self):
        self.assertEqual(replay.listed_names('a: test\nb: test\n\n2 tests, 0 benchmarks\n'), {'a', 'b'})
        self.assertEqual(replay.listed_names('0 tests, 0 benchmarks\n'), set())
        for output in ('a: test\na: test\n2 tests, 0 benchmarks\n', 'a: test\n'):
            with self.assertRaises(ValueError):
                replay.listed_names(output)


if __name__ == '__main__':
    unittest.main()
