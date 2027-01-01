"""Offline contract checks; these do not qualify native coverage execution."""
import argparse
import hashlib
import io
import json
import os
import runpy
import subprocess
import sys
from pathlib import Path
import tarfile
import tempfile
import unittest
from unittest.mock import patch

import campaign


class CollectorGuards(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix='unit-coverage-guards-')
        self.addCleanup(self.temporary.cleanup)
        self.directory = Path(self.temporary.name)
        self.root = self.directory / 'source'
        self.root.mkdir()
        (self.root / 'main.rs').write_text('fn main() {}\n')
        self.commit = 'a' * 40
        self.archive = self.directory / 'source.tgz'
        with tarfile.open(self.archive, 'w:gz', format=tarfile.PAX_FORMAT,
                          pax_headers={'comment': self.commit}) as archive:
            archive.add(self.root / 'main.rs', arcname='main.rs')
        self.sha = campaign.digest(self.archive)

    def verify(self, *, allow_generated_fixtures=False):
        return campaign.verify_source(self.root, self.archive, self.sha, self.commit,
                                      allow_generated_fixtures=allow_generated_fixtures)

    def test_pinned_llvm_cov_subcommand_on_cache_hit_and_install(self):
        collector = object.__new__(campaign.Campaign)
        collector.env = {'CARGO_HOME': str(self.directory)}
        collector.cache = self.directory
        tools = self.directory / 'bin'
        tools.mkdir()
        (tools / 'rustup').touch()
        tool = tools / 'cargo-llvm-cov'
        version = 'cargo-llvm-cov ' + campaign.LLVM_COV
        command = [str(tool), 'llvm-cov', '--version']
        for cached in (False, True):
            with self.subTest(cached=cached):
                if cached:
                    tool.touch()
                with patch.object(collector, 'run') as run, \
                     patch.object(collector, 'capture', side_effect=[
                         'rustc ' + campaign.RUST + ' (pin)', 'cargo ' + campaign.RUST + ' (pin)',
                         version, RuntimeError('reached sysroot')]) as capture, \
                     patch.object(subprocess, 'run', return_value=argparse.Namespace(stdout=version)) as probe:
                    with self.assertRaisesRegex(RuntimeError, 'reached sysroot'):
                        collector.bootstrap()
                    if cached:
                        self.assertEqual(probe.call_args.args[0], command)
                    else:
                        probe.assert_not_called()
                    self.assertEqual([call.args[0] for call in run.call_args_list],
                                     ['install-toolchain'] + ([] if cached else ['install-llvm-cov']))
                    capture.assert_any_call('llvm-cov-version', command)

    def test_every_subnet_the_host_wrapper_can_pick_is_accepted(self):
        wrapper = runpy.run_path(str(Path(campaign.__file__).resolve().parents[1] / 'unit-coverage'))
        for subnet in wrapper['FIXTURE_SUBNETS']:
            self.assertEqual(campaign.fixture_ip(str(subnet[2])), str(subnet[2]))
        for refused in ('100.64.0.2', '100.127.250.1', '192.168.0.2'):
            with self.subTest(refused=refused), self.assertRaises(argparse.ArgumentTypeError):
                campaign.fixture_ip(refused)

    def test_exact_archive_and_commit(self):
        self.assertEqual(self.verify()['files_verified'], 1)

    def test_changed_source_refuses(self):
        (self.root / 'main.rs').write_text('fn main() { panic!() }\n')
        with self.assertRaisesRegex(ValueError, 'source differs'):
            self.verify()

    def test_extra_source_refuses(self):
        (self.root / 'injected.rs').write_text('injected')
        with self.assertRaisesRegex(ValueError, 'unarchived'):
            self.verify()

    def test_only_post_test_verification_accepts_the_known_completed_fixtures(self):
        for relative in campaign.GENERATED_FIXTURE_PATHS:
            path = self.root / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b'synthetic generated media, not source')
        with self.assertRaisesRegex(ValueError, 'unarchived'):
            self.verify()
        result = self.verify(allow_generated_fixtures=True)
        self.assertEqual(result['files_verified'], 1)
        self.assertEqual(result['generated_fixture_files'],
                         sorted(map(str, campaign.GENERATED_FIXTURE_PATHS)))
        self.assertEqual(len(result['generated_fixture_files']), 16)

    def test_generated_fixture_exception_never_accepts_injected_source_or_other_paths(self):
        for relative in ('target/fixtures/injected.rs', 'target/fixtures/injected.sql',
                         'target/fixtures/injected.toml', 'target/fixtures/unknown.mkv',
                         'target/fixtures/h264.mkv.1.0.tmp',
                         'target/fixtures/nested/h264.mkv', 'target/injected.rs'):
            path = self.root / relative
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b'injected')
            with self.subTest(path=relative), self.assertRaisesRegex(ValueError, 'unarchived'):
                self.verify(allow_generated_fixtures=True)
            path.unlink()

    def test_generated_fixture_exception_still_rejects_links_and_nonregular_entries(self):
        path = self.root / 'target/fixtures/h264.mkv'
        path.parent.mkdir(parents=True)
        path.symlink_to(self.root / 'main.rs')
        with self.assertRaisesRegex(ValueError, 'source link'):
            self.verify(allow_generated_fixtures=True)
        path.unlink()
        if hasattr(os, 'mkfifo'):
            os.mkfifo(path)
            with self.assertRaisesRegex(ValueError, 'non-regular generated fixture'):
                self.verify(allow_generated_fixtures=True)

    def test_generated_fixture_exception_keeps_every_archived_byte_checked(self):
        path = self.root / 'target/fixtures/h264.mkv'
        path.parent.mkdir(parents=True)
        path.write_bytes(b'archived fixture')
        with tarfile.open(self.archive, 'w:gz', format=tarfile.PAX_FORMAT,
                          pax_headers={'comment': self.commit}) as archive:
            archive.add(self.root / 'main.rs', arcname='main.rs')
            archive.add(path, arcname='target/fixtures/h264.mkv')
        self.sha = campaign.digest(self.archive)
        verified = self.verify(allow_generated_fixtures=True)
        self.assertEqual(verified['files_verified'], 2)
        self.assertEqual(verified['generated_fixture_files'], [])
        path.write_bytes(b'changed archived fixture')
        with self.assertRaisesRegex(ValueError, 'source differs'):
            self.verify(allow_generated_fixtures=True)
        path.write_bytes(b'archived fixture')
        (self.root / 'main.rs').write_text('fn injected() {}')
        with self.assertRaisesRegex(ValueError, 'source differs'):
            self.verify(allow_generated_fixtures=True)

    def test_commit_and_archive_digest_refuse(self):
        for sha, commit in [('0' * 64, self.commit), (self.sha, 'b' * 40)]:
            with self.assertRaises(ValueError):
                campaign.verify_source(self.root, self.archive, sha, commit)

    def test_symlink_and_git_directory_refuse(self):
        (self.root / 'other').symlink_to(self.directory)
        with self.assertRaises(ValueError):
            self.verify()
        (self.root / 'other').unlink()
        (self.root / '.git').mkdir()
        with self.assertRaises(ValueError):
            self.verify()

    def test_unsafe_archive_member_refuses(self):
        with tarfile.open(self.archive, 'w:gz', format=tarfile.PAX_FORMAT,
                          pax_headers={'comment': self.commit}) as archive:
            item = tarfile.TarInfo('../escape.rs'); item.size = 1
            archive.addfile(item, io.BytesIO(b'x'))
        self.sha = campaign.digest(self.archive)
        with self.assertRaisesRegex(ValueError, 'unsafe'):
            self.verify()

    def test_show_env_supports_pinned_wrapper_and_plain_flags(self):
        for text in [
            'export RUSTFLAGS="-C instrument-coverage --cfg=coverage"\n',
            'export __CARGO_LLVM_COV_RUSTC_WRAPPER_RUSTFLAGS="-C\x1finstrument-coverage\x1f--cfg=coverage"\nexport RUSTC_WRAPPER="/cache/bin/cargo-llvm-cov"\n',
        ]:
            self.assertTrue(campaign.parse_show_env(text))
        for text in ['export RUSTFLAGS="-C instrument-coverage"\n',
                     'export RUSTFLAGS=x\nexport RUSTFLAGS=y\n', 'echo injected\n']:
            with self.assertRaises(ValueError):
                campaign.parse_show_env(text)

    def test_integer_counters_only(self):
        def report(count, covered):
            return {'data': [{'totals': {'lines': {'count': count, 'covered': covered}}}]}
        self.assertEqual(campaign.validated_lines(report(100, 85))['percent'], 85)
        for count, covered in [(0, 0), (1, 2), (True, 1), (10, 8.5)]:
            with self.assertRaises(ValueError):
                campaign.validated_lines(report(count, covered))

    def test_success_inputs_absent_on_failure(self):
        output = self.directory / 'output'
        argv = ['--source-archive', str(self.archive), '--source-sha256', self.sha,
                '--source-commit', self.commit, '--source-epoch', '0', '--output', str(output)]
        with patch.dict(os.environ, {'CARGO_HOME': '/opt/coverage-cache/cargo-home',
                                    'RUSTUP_HOME': '/opt/coverage-cache/rustup',
                                    'CARGO_TARGET_DIR': '/opt/coverage-cache/coverage/target'}), \
             patch.object(campaign.Campaign, 'collect', side_effect=RuntimeError('required phase failed')):
            self.assertEqual(campaign.main(argv), 1)
        self.assertFalse((output / 'cov.json').exists())
        self.assertFalse((output / 'receipt.json').exists())
        self.assertEqual(json.loads((output / 'failure.json').read_text())['status'], 'failed')

    def test_failed_sharing_preflight_prevents_expensive_default_execution(self):
        collector = object.__new__(campaign.Campaign)
        collector.root = self.root
        collector.output = self.directory / 'early-failure'
        collector.output.mkdir()
        collector.args = argparse.Namespace(source_archive=self.archive,
            source_sha256=self.sha, source_commit=self.commit, source_epoch=0, native=False)
        phases = []
        def fail_sharing(*_args):
            phases.append('sharing')
            raise RuntimeError('sharing preflight failed')
        with patch.object(collector, 'bootstrap', side_effect=lambda: phases.append('bootstrap')), \
             patch.object(collector, 'build', return_value=({}, {})), \
             patch.object(collector, 'verify_normal_bins'), \
             patch.object(collector, 'preflight', side_effect=lambda *_: phases.append('preflight')), \
             patch.object(collector, 'sharing', side_effect=fail_sharing), \
             patch.object(collector, 'run') as expensive:
            with self.assertRaisesRegex(RuntimeError, 'sharing preflight failed'):
                collector.collect()
            expensive.assert_not_called()
        self.assertEqual(phases, ['bootstrap', 'preflight', 'sharing'])
        self.assertFalse((collector.output / 'cov.json').exists())
        self.assertFalse((collector.output / 'receipt.json').exists())

    def test_sharing_failure_names_only_selected_cases_and_keeps_exit_status(self):
        collector = object.__new__(campaign.Campaign)
        collector.args = argparse.Namespace(qualification=True)
        collector.env = {'PLURX_SHARING_FIXTURE_IP': '100.127.250.2'}
        collector.output = self.directory
        (self.directory / 'logs').mkdir()
        collector.records = []
        collector.root = self.root

        def run(*args, stdout, **kwargs):
            stdout.write('test sharing::resume ... FAILED\n'
                         'test unrelated ... FAILED\nprivate fixture detail\n')
            return subprocess.CompletedProcess(args, 101)

        with patch.dict(campaign.os.environ, collector.env), \
             patch.object(campaign.socket, 'socket'), \
             patch.object(collector, 'verify_normal_bins'), \
             patch.object(collector, 'test_env', return_value={'plurxd-http': '.'}), \
             patch.object(collector, 'artifact', return_value='plurxd_http'), \
             patch.object(collector, 'names', return_value={'sharing::resume', 'sharing::browse'}), \
             patch.object(campaign.subprocess, 'run', side_effect=run):
            with self.assertRaises(RuntimeError) as error:
                collector.sharing({}, {})
        self.assertIn('sharing-plurxd exited 101: sharing::resume', str(error.exception))
        self.assertNotIn('unrelated', str(error.exception))
        self.assertNotIn('private fixture detail', str(error.exception))
        self.assertEqual(collector.records[-1]['exit_status'], 101)
        self.assertFalse((collector.output / 'receipt.json').exists())

    @staticmethod
    def qualification_metadata(plurxd_default=(), core_required=None,
                               plurxd_siblings=('sharing_daemon_restart', 'zz_later_sibling')):
        def test(name, required=None):
            target = {'name': name, 'kind': ['test']}
            if required is not None:
                target['required-features'] = required
            return target
        core = [{'name': 'plurx_core', 'kind': ['lib']}] + [
            test(name, core_required if name == 'hiqlite_tls_provider' else None)
            for name in ('store_contract', 'schema_lineage_upgrade', 'hiqlite_encoded_bootstrap',
                         'hiqlite_tls_provider', 'rustls_single_provider')]
        plurxd = [{'name': 'plurxd', 'kind': ['bin']}] + [
            test(name, ['cluster-integration-tests'])
            for name in ('cluster_activation', 'cluster_activity', 'live_tv_two_node', 'adaptive_two_node')
        ] + [test(name, ['cluster'] if name == 'sharing_daemon_restart' else None)
             for name in plurxd_siblings]
        return {'packages': [
            {'name': 'plurx-core', 'targets': core, 'features': {
                'default': ['tls'], 'tls': [], 'extra': [], 'hiqlite-store': []}},
            {'name': 'plurxd', 'targets': plurxd, 'features': {
                'default': list(plurxd_default), 'all-cluster': ['cluster-integration-tests'],
                'cluster': ['plurx-core/hiqlite-store'],
                'cluster-integration-tests': ['cluster']}}]}

    def test_narrowed_build_omits_only_tests_the_default_features_cannot_build(self):
        narrow = campaign.Campaign.narrow_targets
        full = campaign.Campaign.qualification_targets()
        core = ['-p', 'plurx-core', '-p', 'plurxd', '--lib',
                '--test', 'hiqlite_encoded_bootstrap', '--test', 'hiqlite_tls_provider',
                '--test', 'rustls_single_provider']
        targets, omitted, substitutes = narrow(self.qualification_metadata())
        # plurxd is bin-only, so with live_tv_two_node omitted it would leave the
        # build entirely: its first default-buildable test by name stands in.
        self.assertEqual(targets, core + ['--test', 'sharing_daemon_restart'])
        self.assertEqual(omitted, [{'package': 'plurxd', 'target': 'live_tv_two_node',
                                    'required_features': ['cluster-integration-tests']}])
        self.assertEqual(substitutes, [{'package': 'plurxd', 'target': 'sharing_daemon_restart',
                                        'substitute_for': ['live_tv_two_node']}])
        # A stand-in is never a target that needs features the defaults lack.
        self.assertNotIn('adaptive_two_node', targets)
        with self.assertRaisesRegex(ValueError, 'no default-buildable test to stand in'):
            narrow(self.qualification_metadata(plurxd_siblings=()))
        # A default that enables the required feature, even transitively, keeps
        # the target, so nothing is omitted or substituted.
        for default in (['cluster-integration-tests'], ['all-cluster']):
            with self.subTest(default=default):
                self.assertEqual(narrow(self.qualification_metadata(plurxd_default=default)), (full, [], []))
        # No substitution while the package keeps another root (here a library).
        with_lib = self.qualification_metadata()
        with_lib['packages'][1]['targets'].append({'name': 'plurxd', 'kind': ['lib']})
        self.assertEqual(narrow(with_lib), (core, omitted, []))
        # A required feature the default enables is satisfied; one it does not
        # is omitted. plurx-core keeps its library root, so it gets no stand-in.
        self.assertEqual(narrow(self.qualification_metadata(
            plurxd_default=['all-cluster'], core_required=['tls']))[1:], ([], []))
        self.assertEqual(narrow(self.qualification_metadata(
            core_required=['hiqlite-store'])), (targets, omitted, substitutes))
        self.assertEqual(narrow(self.qualification_metadata(
            plurxd_default=['all-cluster'], core_required=['extra']))[1:],
            ([{'package': 'plurx-core', 'target': 'hiqlite_tls_provider', 'required_features': ['extra']}], []))
        # A selection target that is missing or ambiguous is refused, never guessed.
        missing = self.qualification_metadata()
        missing['packages'][0]['targets'] = [t for t in missing['packages'][0]['targets']
                                             if t['name'] != 'rustls_single_provider']
        with self.assertRaisesRegex(ValueError, 'rustls_single_provider'):
            narrow(missing)
        twice = self.qualification_metadata()
        twice['packages'][1]['targets'].append({'name': 'rustls_single_provider', 'kind': ['test']})
        with self.assertRaisesRegex(ValueError, 'rustls_single_provider'):
            narrow(twice)

    def test_qualification_audits_against_a_narrowed_default_build_before_augmenting(self):
        collector = object.__new__(campaign.Campaign)
        collector.output = self.directory / 'narrowed'
        collector.output.mkdir()
        collector.args = argparse.Namespace(qualification=True)
        commands = []
        def run(name, command, stdout=None, **_kwargs):
            commands.append((name, command))
            if name == 'narrowed-default-metadata':
                Path(stdout).write_text(json.dumps(self.qualification_metadata()))
                return 0
            raise RuntimeError('stop after the build order is known')
        with patch.object(collector, 'run', side_effect=run), \
             patch.object(collector, 'build', side_effect=lambda *a, **k: commands.append(('augmented', None)) or ({}, {})), \
             patch.object(campaign, 'prepare_selection') as prepare:
            with self.assertRaisesRegex(RuntimeError, 'build order'):
                collector.augmented()
            prepare.assert_not_called()
        self.assertEqual(commands[0][0], 'narrowed-default-metadata')
        self.assertEqual(commands[0][1][-2:], ['--features', 'plurxd/cluster'])
        name, command = commands[1]
        self.assertEqual(name, 'narrowed-default-build')
        self.assertEqual(command[command.index('--features') + 1], 'plurxd/cluster')
        built = command[command.index('--locked') + 1:command.index('--no-run')]
        self.assertEqual(built, campaign.Campaign.narrow_targets(self.qualification_metadata())[0])
        self.assertNotIn('live_tv_two_node', built)
        self.assertIn('sharing_daemon_restart', built)
        recorded = json.loads((collector.output / 'narrow' / 'targets.json').read_text())
        self.assertEqual(recorded['built'], built)
        self.assertEqual(recorded['omitted_for_required_features'], [
            {'package': 'plurxd', 'target': 'live_tv_two_node', 'required_features': ['cluster-integration-tests']}])
        self.assertEqual(recorded['substitutes'], [{'package': 'plurxd', 'target': 'sharing_daemon_restart',
                                                    'substitute_for': ['live_tv_two_node']}])
        # The narrowed build's objects never become coverage inputs.
        self.assertNotIn('exact_coverage.py', ' '.join(map(str, command)))

    def test_runtime_escrow_failure_cannot_export_or_publish(self):
        collector = object.__new__(campaign.Campaign)
        collector.root = self.root
        collector.output = self.directory / 'escrow-failure'
        collector.output.mkdir()
        collector.args = argparse.Namespace(source_archive=self.archive,
            source_sha256=self.sha, source_commit=self.commit, source_epoch=0, native=False)
        executed = []
        def run(name, *_args, **_kwargs):
            executed.append(name)
            return 0
        with patch.object(collector, 'bootstrap'), \
             patch.object(collector, 'build', return_value=({}, {})), \
             patch.object(collector, 'verify_normal_bins'), \
             patch.object(collector, 'preflight'), \
             patch.object(collector, 'sharing'), \
             patch.object(collector, 'augmented', return_value=(collector.output / 'expanded', 'synthetic')), \
             patch.object(collector, 'escrow_runtime_outputs', side_effect=ValueError('foreign profile')), \
             patch.object(collector, 'run', side_effect=run):
            with self.assertRaisesRegex(ValueError, 'foreign profile'):
                collector.collect()
        self.assertEqual(executed, ['default-tests'])
        self.assertFalse((collector.output / 'cov.json').exists())
        self.assertFalse((collector.output / 'receipt.json').exists())

    def test_completed_campaign_records_generated_media_without_treating_it_as_source(self):
        collector = object.__new__(campaign.Campaign)
        collector.root = self.root
        collector.output = self.directory / 'completed'
        collector.output.mkdir()
        collector.args = argparse.Namespace(source_archive=self.archive,
            source_sha256=self.sha, source_commit=self.commit, source_epoch=0, native=False)
        collector.tools = {'synthetic': 'offline protocol test, not native qualification'}
        collector.llvm = self.directory / 'synthetic-tools'
        def generate_fixture(*_args):
            fixture = self.root / 'target/fixtures/h264.mkv'
            fixture.parent.mkdir(parents=True)
            fixture.write_bytes(b'synthetic generated media')
        def run(name, *_args, **_kwargs):
            if name == 'export':
                report = collector.output / 'report/coverage.json'
                report.parent.mkdir()
                report.write_text(json.dumps({'data': [{'totals': {'lines': {
                    'count': 10, 'covered': 9, 'percent': 90}}}]}))
            return 0
        with patch.object(collector, 'bootstrap'), \
             patch.object(collector, 'build', return_value=({}, {})), \
             patch.object(collector, 'verify_normal_bins'), \
             patch.object(collector, 'preflight'), \
             patch.object(collector, 'sharing', side_effect=generate_fixture), \
             patch.object(collector, 'escrow_runtime_outputs'), \
             patch.object(collector, 'augmented', return_value=(collector.output / 'expanded',
                 {'mode': 'synthetic offline test'})), \
             patch.object(collector, 'run', side_effect=run):
            collector.collect()
        initial = json.loads((collector.output / 'source-verification.json').read_text())
        final = json.loads((collector.output / 'source-post-verification.json').read_text())
        receipt = json.loads((collector.output / 'receipt.json').read_text())
        self.assertEqual(initial['generated_fixture_files'], [])
        self.assertEqual(final['generated_fixture_files'], ['target/fixtures/h264.mkv'])
        self.assertEqual(receipt['generated_fixture_files'], final['generated_fixture_files'])
        self.assertEqual(receipt['files_verified'], 1)

    def collect_part(self, part):
        collector = object.__new__(campaign.Campaign)
        collector.root = self.root
        collector.output = self.directory / ('part-' + part)
        collector.output.mkdir()
        collector.args = argparse.Namespace(source_archive=self.archive, source_sha256=self.sha,
            source_commit=self.commit, source_epoch=0, native=False, qualification=True, part=part)
        collector.tools, collector.llvm = {}, self.directory / 'synthetic-tools'
        phases, exports = [], []

        def run(name, command, **_kwargs):
            phases.append(name)
            if name == 'export':
                exports.extend(map(str, command))
                report = collector.output / 'report'
                report.mkdir()
                (report / 'coverage.json').write_text(json.dumps({'data': [{'totals': {'lines': {
                    'count': 10, 'covered': 9, 'percent': 90}}}]}))
                (report / 'coverage.lcov').write_text('synthetic')
            return 0
        with patch.object(collector, 'bootstrap'), \
             patch.object(collector, 'build', return_value=({}, {})), \
             patch.object(collector, 'verify_normal_bins'), \
             patch.object(collector, 'sharing', side_effect=lambda *_: phases.append('sharing')), \
             patch.object(collector, 'default_part', side_effect=lambda: phases.append('default') or {'partition': part}), \
             patch.object(collector, 'augmented', side_effect=lambda: phases.append('augmented') or (None, 'full')), \
             patch.object(collector, 'escrow_runtime_outputs'), \
             patch.object(collector, 'run', side_effect=run):
            collector.collect()
        manifests = [exports[index + 1] for index, item in enumerate(exports) if item == '--objects']
        return phases, manifests, json.loads((collector.output / 'receipt.json').read_text())

    def test_the_parts_together_run_every_phase_exactly_once(self):
        ran = []
        for part, corpus in campaign.PART_CORPUS.items():
            with self.subTest(part=part):
                phases, manifests, receipt = self.collect_part(part)
                self.assertEqual(phases.pop(), 'export')
                ran += [(part, name) for name in phases]
                self.assertEqual((receipt['part'], receipt['corpus']), (part, corpus))
                augmented = part == campaign.AUGMENTED_PART
                self.assertEqual(len(manifests), 2 if augmented else 1)
                self.assertEqual(receipt['default_outcomes'], None if augmented else {'partition': part})
        defaults = campaign.default_partition.official.PARTITIONS
        self.assertCountEqual(ran, [('augmented', 'augmented'), ('store', 'sharing'),
                                    ('daemon-2', 'qualification-vod-restart'),
                                    *((name, 'default') for name in defaults)])

    def test_part_requires_a_qualification_campaign(self):
        argv = ['--source-archive', 'a', '--source-sha256', self.sha, '--source-commit', self.commit,
                '--source-epoch', '0', '--output', 'o', '--part', 'core']
        with patch('sys.stderr', io.StringIO()), self.assertRaises(SystemExit):
            campaign.main(argv)

    def test_a_default_part_runs_cargo_with_the_partition_runner_and_proves_completion(self):
        partition = campaign.default_partition
        self.addCleanup(partition.use, partition.official.OUTPUT)
        package = self.root / 'crate'
        harnesses = {name: self.directory / f'{name}-{"0" * 16}' for name in ('plurxd_http', 'plurx_core')}
        collector = object.__new__(campaign.Campaign)
        collector.output = self.directory / 'default'
        collector.output.mkdir()
        collector.env = {'KEPT': '1'}
        collector.args = argparse.Namespace(qualification=True, part='core')
        (collector.output / 'metadata.json').write_text(json.dumps(
            {'packages': [{'id': 'p', 'manifest_path': str(package / 'Cargo.toml')}]}))
        (collector.output / 'artifacts.jsonl').write_text(''.join(json.dumps(
            {'reason': 'compiler-artifact', 'package_id': 'p', 'profile': {'test': True},
             'executable': str(path), 'target': {'src_path': str(package / 'src/lib.rs')}}) + '\n'
            for path in harnesses.values()))

        def run(marker):
            def cargo(name, command, *, env, check):
                self.assertEqual((name, check, env['KEPT']), ('default-tests-core', False, '1'))
                self.assertEqual(command, collector.default_command())
                runner = env[partition.official.workspace.RUNNER_VARIABLE]
                self.assertIn('default_partition.py', runner)
                self.assertIn(str(collector.output / 'default-part'), runner)
                if marker:
                    (collector.output / 'default-part/passed-0').write_text(marker)
                return 0
            return cargo
        with patch.object(collector, 'run', side_effect=run(None)), \
             self.assertRaisesRegex(ValueError, 'did not run the complete default part core'):
            collector.default_part()
        for path in (collector.output / 'default-part').iterdir():
            path.unlink()
        (collector.output / 'default-part').rmdir()
        with patch.object(collector, 'run', side_effect=run('plurx_core@src/lib.rs')):
            receipt = collector.default_part()
        self.assertEqual(receipt, {'partition': 'core', 'passed': ['plurx_core@src/lib.rs'],
                                   'inventory': ['plurx_core@src/lib.rs', 'plurxd_http@src/lib.rs']})

    def test_the_runner_executes_only_its_part_from_any_directory(self):
        output, member = self.directory / 'default-part', self.directory / 'member'
        output.mkdir()
        member.mkdir()
        targets = {}
        for name, status in (('plurx_core', 0), ('store_contract', 1)):
            harness = (self.directory / f'{name}-{"0" * 16}').resolve()
            harness.write_text(f'#!/bin/sh\ntouch "$PWD/ran-{name}"\nexit {status}\n')
            harness.chmod(0o755)
            source = 'src/lib.rs' if name == 'plurx_core' else 'tests/store_contract.rs'
            targets[str(harness)] = name + '@' + source
        (output / 'plan.json').write_text(json.dumps({'partition': 'core', 'targets': targets}))
        for harness in targets:
            subprocess.run([sys.executable, campaign.HERE / 'default_partition.py', output, harness],
                           cwd=member, env={**os.environ, 'PYTHONDONTWRITEBYTECODE': '1'}, check=True)
        # The other part's harness would have failed; it never ran.
        self.assertEqual([path.name for path in member.iterdir()], ['ran-plurx_core'])
        self.assertEqual([path.read_text() for path in output.glob('passed-*')], ['plurx_core@src/lib.rs'])

    def test_the_lcov_export_keeps_its_line_records(self):
        import exact_coverage
        command = ['llvm-cov', 'export', '-format=text', '-instr-profile=p', '-object', 'o', '-summary-only']
        self.assertEqual(exact_coverage.lcov_command(command), [
            'llvm-cov', 'export', '-format=lcov', '-skip-functions', '-instr-profile=p', '-object', 'o'])

    def test_a_failed_default_part_names_its_failed_cases_only(self):
        collector = object.__new__(campaign.Campaign)
        collector.output = self.directory / 'failed'
        (collector.output / 'logs').mkdir(parents=True)
        (collector.output / 'logs/default-tests-core.log').write_text(
            'test a::ok ... ok\ntest a::bad ... FAILED\ntest b::loud - should panic ... FAILED\n'
            'test secret=value printed ... FAILED\n')
        self.assertEqual(collector.failed_cases('default-tests-core'), {'a::bad', 'b::loud'})
        # A test that runs itself as a child that must fail also logs its own pass.
        log = collector.output / 'logs/default-tests-core.log'
        child = 'test c::refuses_child ... FAILED\ntest c::refuses_child ... ok\n'
        log.write_text(child + 'test a::bad ... FAILED\n')
        self.assertEqual(collector.failed_cases('default-tests-core'), {'a::bad'})
        log.write_text(child)
        self.assertEqual(collector.failed_cases('default-tests-core'), {'c::refuses_child'})

    def test_a_failed_augmented_harness_names_its_cases_and_where_they_panicked(self):
        collector = object.__new__(campaign.Campaign)
        collector.output = self.directory / 'augmented-failure'
        (collector.output / 'logs').mkdir(parents=True)
        collector.args = argparse.Namespace(qualification=True, part=campaign.AUGMENTED_PART)
        collector.env = {}
        def run(name, command, **_kwargs):
            bad = name == 'augmented-plurx_core'
            (collector.output / 'logs' / (name + '.log')).write_text(
                "test a::ok ... ok\ntest a::bad ... FAILED\n"
                "thread 'a::bad' (42) panicked at crates/plurx-core/src/a.rs:7:5:\nsecret body\n"
                "thread 'a::ok' (43) panicked at crates/plurx-core/src/a.rs:9:5:\n" if bad else 'test b::ok ... ok\n')
            return 101 if bad else 0
        replay = {'augmented_binary': '/plurx_core', 'execution': 'full', 'scope': 'full'}
        with patch.object(collector, 'run', side_effect=run), \
             patch.object(collector, 'build_narrow', return_value=None), \
             patch.object(collector, 'build', return_value=({}, {})), \
             patch.object(campaign, 'prepare_selection', return_value=replay), \
             patch.object(collector, 'test_env', return_value={'plurx-core': '/c', 'plurxd': '/d'}), \
             patch.object(collector, 'artifact', side_effect=lambda _r, _p, target, _k: '/' + target), \
             patch.object(collector, 'names'), \
             patch.object(campaign.socket, 'socket') as sockets:
            sockets.return_value.__enter__.return_value.getsockname.return_value = ('172.17.0.2', 1)
            with self.assertRaises(RuntimeError) as failure:
                collector.augmented()
        self.assertEqual(str(failure.exception), 'one or more augmented harnesses failed: '
                         'plurx_core exited 101: a::bad (crates/plurx-core/src/a.rs:7)')

    def test_no_native_threshold_or_driver_corpus(self):
        self.assertEqual(len(campaign.NATIVE), 12)
        self.assertEqual(len(campaign.AUGMENTED), 9)
        self.assertEqual(campaign.EXCLUDED, 'plurx-cluster-check')
        self.assertIn(('plurx-core', 'store_contract', 'test', 1), campaign.AUGMENTED)



class ObjectSelectionGuards(unittest.TestCase):
    """The augmented qualification build selects plurx-core and plurxd with
    --lib, which since split S0 also builds plurxd's never-executed lib
    harness; selection must omit exactly that object."""

    def test_omitted_test_lib_is_not_a_coverage_object(self):
        import exact_coverage
        with tempfile.TemporaryDirectory(prefix='unit-coverage-select-') as name:
            root = Path(name)
            objects = {}
            for stem in ('core-lib', 'daemon-lib', 'daemon-it', 'daemon-bin'):
                path = root / 'target' / (stem + '-0123456789abcdef')
                path.parent.mkdir(exist_ok=True)
                path.write_bytes(b'\x7fELF' + stem.encode())
                path.chmod(0o755)
                objects[stem] = str(path)
            packages = [{'id': 'core 1', 'name': 'plurx-core', 'manifest_path': str(root / 'core/Cargo.toml')},
                        {'id': 'daemon 1', 'name': 'plurxd', 'manifest_path': str(root / 'daemon/Cargo.toml')}]
            metadata = root / 'metadata.json'
            metadata.write_text(json.dumps({'workspace_members': ['core 1', 'daemon 1'], 'packages': packages,
                                            'workspace_root': str(root), 'target_directory': str(root / 'target')}))

            def artifact(package, target, kind, test, stem):
                return json.dumps({'reason': 'compiler-artifact', 'package_id': package, 'fresh': False,
                                   'target': {'name': target, 'kind': kind}, 'profile': {'test': test},
                                   'executable': objects[stem], 'filenames': []})
            messages = root / 'artifacts.jsonl'
            messages.write_text('\n'.join([
                artifact('core 1', 'plurx_core', ['lib'], True, 'core-lib'),
                artifact('daemon 1', 'plurxd', ['lib'], True, 'daemon-lib'),
                artifact('daemon 1', 'live_tv_two_node', ['test'], True, 'daemon-it'),
                artifact('daemon 1', 'plurxd', ['bin'], False, 'daemon-bin'),
                json.dumps({'reason': 'build-finished', 'success': True})]) + '\n')
            args = argparse.Namespace(source_sha256=None, metadata=metadata, messages=messages,
                                      exclude=['plurx-cluster-check'], package=['plurx-core', 'plurxd'],
                                      omit_test_lib=['plurxd'], hash_objects=True, snapshot_normal_bins=False,
                                      output=root / 'objects', cargo_home=root / 'cargo',
                                      rustup_home=root / 'rustup')
            with patch('sys.stdout', io.StringIO()):
                exact_coverage.select(args)
            receipt = json.loads((root / 'objects/objects.json').read_text())
            selected = {(item['package'], item['target'], tuple(item['kind']), item['test_profile'])
                        for item in receipt['targets']}
            self.assertEqual(selected, {('plurx-core', 'plurx_core', ('lib',), True),
                                        ('plurxd', 'live_tv_two_node', ('test',), True),
                                        ('plurxd', 'plurxd', ('bin',), False)})
            self.assertNotIn(objects['daemon-lib'], {item['path'] for item in receipt['objects']})

    def test_qualification_build_keeps_one_feature_unified_invocation(self):
        source = (Path(__file__).resolve().parent / 'campaign.py').read_text()
        self.assertIn("cargo_targets = self.qualification_targets()", source)
        self.assertEqual(campaign.Campaign.qualification_targets()[:5],
                         ['-p', 'plurx-core', '-p', 'plurxd', '--lib'])
        self.assertIn("'--omit-test-lib', 'plurxd'", source)


class RuntimeEscrowGuards(unittest.TestCase):
    def setUp(self):
        self.temporary = tempfile.TemporaryDirectory(prefix='runtime-escrow-guards-')
        self.addCleanup(self.temporary.cleanup)
        self.base = Path(self.temporary.name)
        self.root = self.base / 'source'
        self.root.mkdir()
        (self.root / 'main.rs').write_text('fn main() {}\n')
        self.archive = self.base / 'source.tgz'
        self.commit = 'a' * 40
        self.make_archive(['main.rs'])
        self.output = self.base / 'cohort'
        self.output.mkdir()
        self.profiles = self.output / 'profiles'
        self.profiles.mkdir()
        self.llvm = self.base / 'pinned-llvm'
        self.binary = self.base / 'exact-core-elf'
        self.binary.write_bytes(b'\x7fELFsynthetic exact object')
        self.binary_id = 'abcdef12' * 5
        self.profile_ids = 'Binary IDs:\n' + self.binary_id + '\n'
        self.manifests = [self.output / 'default.json', self.output / 'augmented.json']
        self.write_manifests()

    def make_archive(self, paths):
        with tarfile.open(self.archive, 'w:gz', format=tarfile.PAX_FORMAT,
                          pax_headers={'comment': self.commit}) as archive:
            for path in paths:
                archive.add(self.root / path, arcname=path)
        self.sha = campaign.digest(self.archive)

    def write_manifests(self):
        metadata = self.binary.stat()
        record = {'path': str(self.binary), 'sha256': campaign.digest(self.binary),
                  'device': metadata.st_dev, 'inode': metadata.st_ino,
                  'bytes': metadata.st_size, 'mtime_ns': metadata.st_mtime_ns}
        for manifest in self.manifests:
            manifest.write_text(json.dumps({'source_sha256': self.sha, 'objects': [record]}))

    def profile(self, directory='crates/plurx-core', name='default_123_0_456.profraw'):
        path = self.root / directory / name
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_bytes(b'synthetic raw profile; real format tested separately')
        return path

    def tool(self, program, arguments, env):
        self.assertEqual(program.parent, self.llvm)
        if program.name == 'llvm-profdata':
            self.assertEqual(arguments[:2], ['show', '--binary-ids'])
            return 'Instrumentation level: Front-end\n' + self.profile_ids
        self.assertEqual(program.name, 'llvm-readobj')
        self.assertEqual(arguments[0], '--notes')
        return 'NoteSections [\n Build ID: ' + self.binary_id + '\n]\n'

    def escrow(self):
        with patch.object(campaign, 'llvm_output', side_effect=self.tool):
            return campaign.escrow_generated_outputs(self.root, self.archive, self.sha,
                self.manifests, self.output, self.profiles, self.llvm, {})

    def test_valid_profiles_and_exact_pipe_are_preserved_without_changing_archived_bytes(self):
        core = self.profile()
        desktop = self.profile('crates/plurx-desktop-control')
        pipe = self.root / campaign.PIPE_FIXTURE_PATH
        pipe.write_bytes(b'partial')
        hashes = {str(path.relative_to(self.root)): campaign.digest(path)
                  for path in (core, desktop, pipe)}
        receipt = self.escrow()
        self.assertEqual(len(receipt['files']), 3)
        for record in receipt['files']:
            self.assertTrue(record['moved'])
            self.assertEqual(campaign.digest(record['destination']), hashes[record['original_relative_path']])
            self.assertFalse(Path(record['source']).exists())
        self.assertEqual(len(list(self.profiles.glob('*.profraw'))), 2)
        self.assertEqual((self.root / 'main.rs').read_text(), 'fn main() {}\n')
        self.assertTrue(campaign.verify_source(self.root, self.archive, self.sha, self.commit))

    def test_identity_tool_output_is_bounded_while_reading_and_status_is_required(self):
        self.assertEqual(campaign.llvm_output(sys.executable, ['-c', 'print("Binary IDs:")'], {}),
                         'Binary IDs:\n')
        for channel in ('stdout', 'stderr'):
            script = 'import sys; sys.' + channel + '.write("x" * (128 * 1024 + 1))'
            with self.subTest(channel=channel), self.assertRaisesRegex(ValueError, 'output exceeds'):
                campaign.llvm_output(sys.executable, ['-c', script], {})
        with self.assertRaises(subprocess.CalledProcessError):
            campaign.llvm_output(sys.executable, ['-c', 'raise SystemExit(13)'], {})

    def test_malformed_absent_and_foreign_binary_ids_never_move_the_profile(self):
        path = self.profile()
        for ids in ('', 'Binary IDs:\n', 'Binary IDs:\nnot-hex\n',
                    'Binary IDs:\n' + self.binary_id + '\n' + self.binary_id + '\n',
                    'Binary IDs:\n' + 'f' * 40 + '\n',
                    'Binary IDs:\n' + self.binary_id + '\n' + 'f' * 40 + '\n'):
            with self.subTest(ids=ids):
                self.profile_ids = ids
                with self.assertRaises(ValueError):
                    self.escrow()
                self.assertTrue(path.exists())
                self.assertFalse(list(self.profiles.iterdir()))
                self.assertFalse((self.output / 'runtime-escrow.json').exists())

    def test_changed_object_or_another_archive_cannot_authorize_a_profile(self):
        path = self.profile()
        self.binary.write_bytes(b'\x7fELFdifferent object')
        with self.assertRaisesRegex(ValueError, 'object changed'):
            self.escrow()
        self.write_manifests()
        receipt = json.loads(self.manifests[1].read_text())
        receipt['source_sha256'] = 'f' * 64
        self.manifests[1].write_text(json.dumps(receipt))
        with self.assertRaisesRegex(ValueError, 'another source archive'):
            self.escrow()
        self.assertTrue(path.exists())
        self.assertFalse(list(self.profiles.iterdir()))

    def test_runtime_links_nonregular_empty_and_oversized_files_are_refused(self):
        path = self.profile()
        path.unlink()
        path.symlink_to(self.root / 'main.rs')
        with self.assertRaises(ValueError):
            self.escrow()
        path.unlink()
        if hasattr(os, 'mkfifo'):
            os.mkfifo(path)
            with self.assertRaises(ValueError):
                self.escrow()
            path.unlink()
        path.touch()
        with self.assertRaises(ValueError):
            self.escrow()
        path.write_bytes(b'bounded profile')
        for bound, value in [('MAX_ESCAPED_PROFILE_BYTES', 1),
                             ('MAX_ESCAPED_PROFILE_COUNT', 0),
                             ('MAX_ESCAPED_PROFILE_TOTAL', 1)]:
            with self.subTest(bound=bound), patch.object(campaign, bound, value), self.assertRaises(ValueError):
                self.escrow()
        self.assertTrue(path.exists())

    def test_wrong_pipe_bytes_are_not_an_output_allowance(self):
        pipe = self.root / campaign.PIPE_FIXTURE_PATH
        pipe.parent.mkdir(parents=True)
        for data in (b'', b'changed', b'partial plus extra'):
            with self.subTest(data=data):
                pipe.write_bytes(data)
                with self.assertRaises(ValueError):
                    self.escrow()
                self.assertEqual(pipe.read_bytes(), data)
        pipe.unlink()
        pipe.symlink_to(self.root / 'main.rs')
        with self.assertRaises(ValueError):
            self.escrow()

    def test_archived_runtime_named_file_is_never_removed(self):
        profile = self.profile()
        relative = str(profile.relative_to(self.root))
        self.make_archive(['main.rs', relative])
        self.write_manifests()
        before = profile.read_bytes()
        with self.assertRaisesRegex(ValueError, 'archived bytes'):
            self.escrow()
        self.assertEqual(profile.read_bytes(), before)

    def test_unknown_paths_and_generated_rust_are_not_escrow_exceptions(self):
        unknown = self.profile('crates/other')
        invalid_name = self.profile(name='default_unrecognized.profraw')
        generated = self.root / 'target/generated/bincode/EncKeys_Encode.rs'
        generated.parent.mkdir(parents=True)
        generated.write_text('injected source')
        receipt = self.escrow()
        self.assertEqual(receipt['files'], [])
        for path in (unknown, invalid_name, generated):
            self.assertTrue(path.exists())
        with self.assertRaisesRegex(ValueError, 'unarchived'):
            campaign.verify_source(self.root, self.archive, self.sha, self.commit,
                                   allow_generated_fixtures=True)

    def test_llvm_failure_or_input_mutation_cannot_move_a_profile(self):
        path = self.profile()
        with patch.object(campaign, 'llvm_output', side_effect=RuntimeError('LLVM refused input')):
            with self.assertRaises(RuntimeError):
                campaign.escrow_generated_outputs(self.root, self.archive, self.sha,
                    self.manifests, self.output, self.profiles, self.llvm, {})
        def mutate(program, arguments, env):
            result = self.tool(program, arguments, env)
            if program.name == 'llvm-profdata':
                path.write_bytes(b'replaced while LLVM inspected it')
            return result
        with patch.object(campaign, 'llvm_output', side_effect=mutate), self.assertRaisesRegex(ValueError, 'changed'):
            campaign.escrow_generated_outputs(self.root, self.archive, self.sha,
                self.manifests, self.output, self.profiles, self.llvm, {})
        self.assertTrue(path.exists())
        self.assertFalse(list(self.profiles.iterdir()))

    def test_existing_profile_destination_is_never_overwritten(self):
        path = self.profile()
        relative = str(path.relative_to(self.root))
        path_digest = hashlib.sha256(relative.encode()).hexdigest()[:16]
        destination = self.profiles / ('escaped-' + path_digest + '-' + campaign.digest(path) + '.profraw')
        destination.write_bytes(b'unrelated existing profile')
        with self.assertRaises(FileExistsError):
            self.escrow()
        self.assertTrue(path.exists())
        self.assertEqual(destination.read_bytes(), b'unrelated existing profile')
        self.assertFalse((self.output / 'runtime-escrow.json').exists())


if __name__ == '__main__':
    unittest.main()
