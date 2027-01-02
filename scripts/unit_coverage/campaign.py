#!/usr/bin/env python3
"""Measure one frozen source archive with a fixed, software-only test corpus."""
import sys
sys.dont_write_bytecode = True

import argparse
from datetime import datetime, timezone
import hashlib
import ipaddress
import json
import os
from pathlib import Path
import re
import selectors
import shlex
import shutil
import socket
import stat
import subprocess
import tarfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from affected_core_replay import listed_names, prepare_selection
import default_partition
from validation.coverage_report import AUGMENTED_PART, PART_CORPUS, RESTART_PART, SHARING_PART

RUST = '1.97.1'
LLVM_COV = '0.9.1'
# The coverage baseline exercises the clustered daemon even when the product
# defaults to standalone. Both baseline builds must use the same features.
BASELINE_FEATURE = 'plurxd/cluster'
FEATURES = ('plurx-core/cluster-read-cost-validation,'
            'plurx-core/cluster-validation,plurxd/cluster-integration-tests')
EXCLUDED = 'plurx-cluster-check'
LIBRARY_KINDS = {'lib', 'rlib', 'dylib', 'cdylib', 'staticlib', 'proc-macro'}
BASE_CORPUS = ['default-workspace', 'ignored-cgnat-sharing', 'augmented-core',
               'augmented-full-integrations']
QUALIFICATION_WORKSPACE = ['default-workspace', 'ignored-cgnat-sharing', 'augmented-core',
                           'augmented-remaining-integrations', 'vodencode-restart-check']
QUALIFIED_ELSEWHERE = {'store_contract', 'schema_lineage_upgrade', 'cluster_activation', 'cluster_activity'}
HERE = Path(__file__).resolve().parent
AUGMENTED = (
    ('plurx-core', 'plurx_core', 'lib', 2),
    ('plurx-core', 'store_contract', 'test', 1),
    ('plurx-core', 'schema_lineage_upgrade', 'test', 1),
    ('plurx-core', 'hiqlite_encoded_bootstrap', 'test', 1),
    ('plurx-core', 'hiqlite_tls_provider', 'test', 1),
    ('plurx-core', 'rustls_single_provider', 'test', 1),
    ('plurxd', 'cluster_activation', 'test', 1),
    ('plurxd', 'cluster_activity', 'test', 1),
    ('plurxd', 'live_tv_two_node', 'test', 1),
)
NATIVE = (
    ('plurxd-media-core', 'vodserve::tests::encoded_vod_vfr_input_is_sampled_on_the_declared_rational_grid', 600),
    ('plurxd-media-core', 'vodserve::tests::encoded_vod_bitmap_burn_restores_cues_that_predate_video_seek_landing', 600),
    ('plurx-core', 'process::fixed_probe::tests::descriptor_bound_idet_overrules_misflag_and_confirms_interlace', 120),
    ('plurxd-media-core', 'transcode::media_origin::probe_media_origin_reads_the_preceding_keyframe', 60),
    ('plurxd-media-core', 'ffmpeg::tests::dovi_probe_output_receives_frame_hashes', 30),
    ('plurx-core', 'transcode::encoder::tests::benchmark_real_cpu_emits_a_complete_positive_measurement', 240),
    ('plurxd-media-core', 'transcoder_optimization::comparison::tests::real_media_production_tools_comparison', 900),
    ('plurxd-media-core', 'pipeprobe::census::tests::census_smoke_on_this_host', 300),
    ('plurxd-media-core', 'live_tv::caption_probe::live_caption_audit_on_this_node', 600),
    ('plurxd-media-core', 'vodserve::tests::encoded_vod_two_hour_audio_restart_budget', 300),
    ('plurxd-media-core', 'storeprobe::tests::a_real_file_yields_a_real_throughput_and_seek_number', 120),
    ('plurxd-http', 'http::publication::tests::epub_manifest_does_not_expand_large_resource', 180),
)


def digest(path):
    with Path(path).open('rb') as stream:
        return hashlib.file_digest(stream, 'sha256').hexdigest()


def write_json(path, value):
    with Path(path).open('x') as stream:
        json.dump(value, stream, indent=2)
        stream.write('\n')


# crates/plurx-core/src/testfixtures.rs deliberately ignores CARGO_TARGET_DIR:
# fixture_dir/source/pipe_path/source_with_eac3_audio/source_with_chapters keep
# these completed media artifacts in the checkout. Publication scratch files
# are renamed, and its two nested-directory regressions clean up their roots.
FIXTURE_KINDS = ('open-gop', 'closed-gop', 'clean-cra', 'alternate-pps', 'h264', 'vp9')
GENERATED_FIXTURE_PATHS = frozenset(
    [Path('target/fixtures') / (kind + suffix)
     for kind in FIXTURE_KINDS for suffix in ('.mkv', '.edit-free.pipe.mp4')]
    + [Path('target/fixtures') / name
       for name in ('eac3.mkv', 'chaptered.mkv', 'chapters.ffmeta', '.publication.lock')]
)


# Clean-environment subprocesses intentionally discard LLVM_PROFILE_FILE.
# scan::probe's re-exec fixtures and desktop-control's trust-info fixture then
# use LLVM's default filename in these exact package working directories.
ESCAPED_PROFILE_DIRS = (Path('crates/plurx-core'), Path('crates/plurx-desktop-control'))
ESCAPED_PROFILE_NAME = re.compile(r'default_[0-9]{1,20}_[0-9]{1,20}_[0-9]{1,20}\.profraw')
MAX_ESCAPED_PROFILE_BYTES = 128 * 1024**2
MAX_ESCAPED_PROFILE_COUNT = 64
MAX_ESCAPED_PROFILE_TOTAL = 512 * 1024**2
PIPE_FIXTURE_PATH = Path('crates/plurx-core/pipe:1')


def regular_snapshot(path, limit=None):
    """Hash one held regular file and reject pathname/metadata replacement."""
    path = Path(path)
    before = path.lstat()
    if not stat.S_ISREG(before.st_mode) or (limit is not None and not 0 < before.st_size <= limit):
        raise ValueError('runtime input must be a bounded regular file: ' + str(path))
    descriptor = os.open(path, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
    with os.fdopen(descriptor, 'rb') as stream:
        held = os.fstat(stream.fileno())
        sha256 = hashlib.file_digest(stream, 'sha256').hexdigest()
        after = os.fstat(stream.fileno())
    current = path.lstat()
    fields = ('st_dev', 'st_ino', 'st_size', 'st_mtime_ns', 'st_ctime_ns', 'st_mode')
    if any(getattr(before, key) != getattr(other, key)
           for other in (held, after, current) for key in fields):
        raise ValueError('runtime input changed while reading: ' + str(path))
    return {**{key: getattr(current, key) for key in fields}, 'sha256': sha256}


def llvm_output(program, arguments, env):
    """Read bounded identity output without trusting a profile's reported size."""
    command = [str(program), *map(str, arguments)]
    process = subprocess.Popen(command, env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    captured = {'stdout': bytearray(), 'stderr': bytearray()}
    deadline = time.monotonic() + 30
    selector = selectors.DefaultSelector()
    try:
        selector.register(process.stdout, selectors.EVENT_READ, 'stdout')
        selector.register(process.stderr, selectors.EVENT_READ, 'stderr')
        while selector.get_map():
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise subprocess.TimeoutExpired(command, 30)
            for key, _ in selector.select(remaining):
                block = os.read(key.fileobj.fileno(), 16384)
                if not block:
                    selector.unregister(key.fileobj)
                    continue
                data = captured[key.data]
                if len(data) + len(block) > 128 * 1024:
                    raise ValueError('LLVM identity output exceeds its bound')
                data.extend(block)
        status = process.wait(timeout=max(0, deadline - time.monotonic()))
        stdout, stderr = (bytes(captured[name]).decode('utf-8') for name in ('stdout', 'stderr'))
        if status:
            raise subprocess.CalledProcessError(status, command, output=stdout, stderr=stderr)
        return stdout
    finally:
        selector.close()
        if process.poll() is None:
            process.kill()
            process.wait()
        process.stdout.close()
        process.stderr.close()


def profile_binary_ids(output):
    lines = output.splitlines()
    starts = [index for index, line in enumerate(lines) if line.strip() == 'Binary IDs:']
    if len(starts) != 1:
        raise ValueError('raw profile must identify its binaries')
    identities = [line.strip().lower() for line in lines[starts[0] + 1:] if line.strip()]
    if (not identities or len(identities) > 64 or len(set(identities)) != len(identities)
            or any(not re.fullmatch(r'[0-9a-f]{2,128}', value) or len(value) % 2
                   for value in identities)):
        raise ValueError('raw profile has malformed or absent binary IDs')
    return set(identities)


def authorized_profile_objects(manifests, source_sha256, required, llvm, env):
    """Authorize only IDs from exact hashed objects of this frozen archive."""
    records = {}
    for manifest in manifests:
        receipt = json.loads(Path(manifest).read_text())
        if receipt.get('source_sha256') != source_sha256:
            raise ValueError('runtime escrow cannot adopt another source archive')
        for record in receipt['objects']:
            path = record['path']
            if path in records and records[path] != record:
                raise ValueError('runtime object receipts disagree: ' + path)
            if not re.fullmatch(r'[0-9a-f]{64}', record.get('sha256', '')):
                raise ValueError('runtime object needs a full hash receipt')
            records[path] = record
    authorized = {}
    for path, record in sorted(records.items()):
        if not required - authorized.keys():
            break
        before = Path(path).lstat()
        if not stat.S_ISREG(before.st_mode):
            raise ValueError('runtime object is not regular: ' + path)
        notes = llvm_output(llvm / 'llvm-readobj', ['--notes', path], env)
        identities = {value.lower() for value in
                      re.findall(r'^\s*Build ID: ([0-9a-fA-F]+)\s*$', notes, re.MULTILINE)}
        matched = identities & required
        if matched:
            snapshot = regular_snapshot(path)
            if (snapshot['sha256'] != record['sha256']
                    or any(snapshot[key] != record[field] for key, field in
                           (('st_dev', 'device'), ('st_ino', 'inode'), ('st_size', 'bytes'),
                            ('st_mtime_ns', 'mtime_ns')))
                    or any(getattr(before, key) != snapshot[key] for key in
                           ('st_dev', 'st_ino', 'st_size', 'st_mtime_ns', 'st_ctime_ns'))):
                raise ValueError('runtime object changed after its receipt: ' + path)
            for identity in matched:
                authorized[identity] = {'path': path, 'sha256': snapshot['sha256']}
    if required - authorized.keys():
        raise ValueError('escaped profile binary IDs do not belong to this cohort: '
                         + repr(sorted(required - authorized.keys())))
    return authorized


def escrow_generated_outputs(root, archive, source_sha256, manifests, output, profiles, llvm, env):
    """Preserve known runtime outputs; never add source-verifier exceptions."""
    root, output, profiles, llvm = map(Path, (root, output, profiles, llvm))
    if (output.resolve().is_relative_to(root.resolve()) or profiles != output / 'profiles'
            or profiles.is_symlink() or not profiles.is_dir() or len(manifests) not in (1, 2)):
        raise ValueError('runtime escrow needs the fresh outside-source cohort profile pool and its receipts')
    if digest(archive) != source_sha256:
        raise ValueError('runtime escrow archive digest mismatch')
    with tarfile.open(archive, 'r:*') as source:
        archived = {Path(member.name) for member in source if member.isfile()}
    candidates = []
    for directory in ESCAPED_PROFILE_DIRS:
        parent = root / directory
        if parent.is_symlink() or (parent.exists() and not parent.is_dir()):
            raise ValueError('runtime package directory is not a real directory')
        if not parent.exists():
            continue
        for path in sorted(parent.iterdir()):
            if ESCAPED_PROFILE_NAME.fullmatch(path.name):
                candidates.append((path, 'profile', MAX_ESCAPED_PROFILE_BYTES))
    pipe = root / PIPE_FIXTURE_PATH
    if pipe.exists() or pipe.is_symlink():
        candidates.append((pipe, 'pipe-fixture', len(b'partial')))
    if sum(kind == 'profile' for _, kind, _ in candidates) > MAX_ESCAPED_PROFILE_COUNT:
        raise ValueError('too many escaped profiles')
    if sum(path.lstat().st_size for path, kind, _ in candidates if kind == 'profile') > MAX_ESCAPED_PROFILE_TOTAL:
        raise ValueError('escaped profiles exceed their aggregate byte bound')
    validated = []
    required = set()
    for path, kind, limit in candidates:
        relative = path.relative_to(root)
        if relative in archived:
            raise ValueError('archived bytes can never be runtime escrow: ' + str(relative))
        # Reject links in any intermediate directory before opening the file.
        if any(parent.is_symlink() for parent in path.parents if parent != root and root in parent.parents):
            raise ValueError('runtime path crosses a directory link')
        snapshot = regular_snapshot(path, limit)
        identities = set()
        if kind == 'pipe-fixture':
            if snapshot['sha256'] != hashlib.sha256(b'partial').hexdigest():
                raise ValueError('unexpected pipe fixture bytes')
        else:
            identities = profile_binary_ids(llvm_output(
                llvm / 'llvm-profdata', ['show', '--binary-ids', path], env))
            required.update(identities)
        if regular_snapshot(path, limit) != snapshot:
            raise ValueError('runtime input changed during LLVM validation')
        validated.append({'source': str(path), 'original_relative_path': str(relative),
                          'kind': kind, 'snapshot': snapshot, 'binary_ids': sorted(identities)})
    if sum(item['snapshot']['st_size'] for item in validated if item['kind'] == 'profile') > MAX_ESCAPED_PROFILE_TOTAL:
        raise ValueError('escaped profiles exceed their aggregate byte bound')
    authorized = authorized_profile_objects(manifests, source_sha256, required, llvm, env)
    escrow = output / 'runtime-escrow'
    escrow.mkdir()
    journal = escrow / 'moves.jsonl'
    with journal.open('x') as stream:
        for index, item in enumerate(validated):
            source = Path(item['source'])
            snapshot = item['snapshot']
            if regular_snapshot(source) != snapshot:
                raise ValueError('runtime input changed before preservation')
            stage = escrow / ('input-' + str(index))
            descriptor = os.open(source, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW)
            with os.fdopen(descriptor, 'rb') as original, stage.open('xb') as destination:
                shutil.copyfileobj(original, destination)
                destination.flush()
                os.fsync(destination.fileno())
            stage.chmod(stat.S_IMODE(snapshot['st_mode']))
            if regular_snapshot(stage)['sha256'] != snapshot['sha256']:
                raise ValueError('runtime preservation copy differs')
            if regular_snapshot(source) != snapshot:
                raise ValueError('runtime input changed while preserving')
            if item['kind'] == 'profile':
                path_digest = hashlib.sha256(item['original_relative_path'].encode()).hexdigest()[:16]
                destination = profiles / ('escaped-' + path_digest + '-' + snapshot['sha256'] + '.profraw')
            else:
                destination = escrow / 'core-pipe-output.txt'
            item.update(destination=str(destination), moved=False)
            stream.write(json.dumps(item) + '\n')
            stream.flush()
            os.fsync(stream.fileno())
            os.link(stage, destination)  # Never replace an existing profile or receipt.
            if regular_snapshot(destination)['sha256'] != snapshot['sha256']:
                raise ValueError('runtime destination changed before its move')
            if regular_snapshot(source) != snapshot:
                raise ValueError('runtime input changed before its move')
            source.unlink()
            stage.unlink()
            item['moved'] = True
            stream.write(json.dumps(item) + '\n')
            stream.flush()
            os.fsync(stream.fileno())
    receipt = {'schema': 1, 'source_sha256': source_sha256,
               'scope': 'current-cohort escaped runtime outputs after strict source preflight',
               'authorized_objects': authorized, 'files': validated}
    write_json(output / 'runtime-escrow.json', receipt)
    return receipt


def verify_source(root, archive, expected_digest, commit, *, allow_generated_fixtures=False):
    root, archive = Path(root).resolve(), Path(archive).resolve()
    if digest(archive) != expected_digest:
        raise ValueError('source archive SHA256 mismatch')
    expected = set()
    with tarfile.open(archive, 'r:*') as source:
        if source.pax_headers.get('comment') != commit:
            raise ValueError('git archive commit identity mismatch')
        for member in source:
            relative = Path(member.name)
            path = root / relative
            if relative.is_absolute() or '..' in relative.parts or '.git' in relative.parts:
                raise ValueError('unsafe source archive path: ' + member.name)
            if not path.resolve().is_relative_to(root):
                raise ValueError('source path escapes owned extraction: ' + member.name)
            if member.isdir():
                if not path.is_dir() or path.is_symlink():
                    raise ValueError('source directory mismatch: ' + member.name)
                continue
            if not member.isfile() or path.is_symlink() or not path.is_file():
                raise ValueError('non-regular source member: ' + member.name)
            if relative in expected:
                raise ValueError('duplicate source archive member: ' + member.name)
            expected.add(relative)
            with source.extractfile(member) as stream:
                wanted = hashlib.file_digest(stream, 'sha256').hexdigest()
            if digest(path) != wanted:
                raise ValueError('extracted source differs: ' + member.name)
    actual = set()
    generated = []
    for parent, dirs, files in os.walk(root, followlinks=False):
        for name in dirs:
            path = Path(parent) / name
            if path.is_symlink() or name == '.git':
                raise ValueError('unexpected source directory: ' + str(path))
        for name in files:
            path = Path(parent) / name
            if path.is_symlink():
                raise ValueError('unexpected source link: ' + str(path))
            relative = path.relative_to(root)
            if (allow_generated_fixtures and relative not in expected
                    and relative in GENERATED_FIXTURE_PATHS):
                if not path.is_file():
                    raise ValueError('non-regular generated fixture: ' + str(path))
                generated.append(str(relative))
                continue
            actual.add(relative)
    if actual != expected:
        raise ValueError('unarchived or missing source files: ' + repr(sorted(map(str, actual ^ expected))[:20]))
    if not expected:
        raise ValueError('empty source archive')
    return {'source_sha256': expected_digest, 'source_commit': commit,
            'files_verified': len(expected), 'generated_fixture_files': sorted(generated)}


def parse_show_env(text):
    result = {}
    for line in text.splitlines():
        words = shlex.split(line.rstrip(';'))
        if len(words) != 2 or words[0] != 'export' or '=' not in words[1]:
            raise ValueError('unexpected cargo-llvm-cov show-env output')
        name, value = words[1].split('=', 1)
        if not re.fullmatch('_*[A-Z][A-Z0-9_]*', name) or name in result:
            raise ValueError('invalid or duplicate instrumentation variable')
        result[name] = value
    flags = (result.get('RUSTFLAGS', '') + result.get('CARGO_ENCODED_RUSTFLAGS', '')
             + result.get('__CARGO_LLVM_COV_RUSTC_WRAPPER_RUSTFLAGS', ''))
    if 'instrument-coverage' not in flags or '--cfg=coverage' not in flags:
        raise ValueError('coverage instrumentation absent from pinned tool output')
    return result


def validated_lines(report):
    lines = report['data'][0]['totals']['lines']
    count, covered = lines['count'], lines['covered']
    if type(count) is not int or type(covered) is not int or count <= 0 or not 0 <= covered <= count:
        raise ValueError('invalid line coverage counters')
    return {'count': count, 'covered': covered, 'percent': 100 * covered / count}


class Campaign:
    def __init__(self, args):
        self.args = args
        self.root = Path.cwd().resolve()
        self.output = args.output.resolve()
        self.cache = Path('/opt/coverage-cache').resolve()
        if self.output.is_relative_to(self.root) or self.output.is_relative_to(self.cache):
            raise ValueError('coverage receipts must be outside source and compiler cache')
        if self.output.exists() and any(self.output.iterdir()):
            raise ValueError('coverage output must be a fresh directory')
        self.output.mkdir(parents=True, exist_ok=True)
        (self.output / 'logs').mkdir()
        (self.output / 'profiles').mkdir()
        self.records = []
        self.env = {key: value for key, value in os.environ.items()
                    if key in ('PATH', 'HOME', 'LANG', 'LC_ALL', 'TMPDIR')}
        defaults = {'CARGO_HOME': self.cache / 'cargo-home',
                    'RUSTUP_HOME': self.cache / 'rustup',
                    'CARGO_TARGET_DIR': self.cache / 'coverage/target'}
        for key, fallback in defaults.items():
            path = Path(os.environ.get(key, str(fallback))).resolve()
            if not path.is_relative_to(self.cache) or path == self.cache:
                raise ValueError(key + ' must be inside the owned coverage cache')
            self.env[key] = str(path)
        self.target = Path(self.env['CARGO_TARGET_DIR'])
        if self.target.name != 'llvm-cov-target':
            self.target /= 'llvm-cov-target'
        self.env.update(CARGO_TARGET_DIR=str(self.target), CARGO_BUILD_JOBS='1',
                        RUST_TEST_THREADS='2', RUST_MIN_STACK='8388608', CARGO_INCREMENTAL='0',
                        RUSTUP_TOOLCHAIN=RUST, PYTHONDONTWRITEBYTECODE='1',
                        CARGO_TERM_COLOR='never', PLURX_BUILD_SHA=args.source_commit,
                        PLURX_BUILD_REF='main', SOURCE_DATE_EPOCH=str(args.source_epoch),
                        PLURX_SHARING_FIXTURE_IP=args.fixture_ip)
        self.env['PATH'] = self.env['CARGO_HOME'] + '/bin:' + self.env.get('PATH', '/usr/bin:/bin')
        self.env['LLVM_PROFILE_FILE'] = str(self.output / 'profiles/%p-%m.profraw')

    @property
    def qualification(self):
        return getattr(self.args, 'qualification', False)

    @property
    def part(self):
        """The share of the corpus this job measures, or None for all of it."""
        return getattr(self.args, 'part', None)

    def manifests(self):
        paths = [self.output / 'objects-default/objects.json']
        if self.part in (None, AUGMENTED_PART):
            paths.append(self.output / 'expanded/objects/objects.json')
        return paths

    def run(self, name, command, *, cwd=None, env=None, stdout=None, bound=10800, check=True):
        command = list(map(str, command))
        logpath = self.output / 'logs' / (name + '.log')
        started = time.monotonic()
        with logpath.open('x') as log:
            if stdout is None:
                result = subprocess.run(['timeout', '--kill-after=30s', str(bound) + 's', *command],
                                        cwd=cwd or self.root, env=env or self.env,
                                        stdout=log, stderr=log)
            else:
                with Path(stdout).open('x') as out:
                    result = subprocess.run(['timeout', '--kill-after=30s', str(bound) + 's', *command],
                                            cwd=cwd or self.root, env=env or self.env,
                                            stdout=out, stderr=log)
        self.records.append({'phase': name, 'command': command, 'exit_status': result.returncode,
                             'seconds': round(time.monotonic() - started, 3), 'log': str(logpath),
                             'stdout': str(stdout) if stdout else None})
        # A progress file is diagnostic; receipt.json is written only on success.
        temporary = self.output / 'phases.tmp'
        temporary.write_text(json.dumps(self.records, indent=2) + '\n')
        temporary.replace(self.output / 'phases.json')
        print(json.dumps({key: self.records[-1][key] for key in ('phase', 'exit_status', 'seconds')}), flush=True)
        if check and result.returncode:
            print(logpath.read_text(errors='replace')[-6000:], file=sys.stderr, flush=True)
            raise RuntimeError(name + ' failed; full log: ' + str(logpath))
        return result.returncode

    def capture(self, name, command, **kwargs):
        path = self.output / (name + '.txt')
        self.run(name, command, stdout=path, **kwargs)
        return path.read_text().strip()

    def bootstrap(self):
        cargo_home = Path(self.env['CARGO_HOME'])
        cargo_home.mkdir(parents=True, exist_ok=True)
        rustup = cargo_home / 'bin/rustup'
        if not rustup.is_file():
            installer = self.output / 'rustup-init.sh'
            self.run('fetch-rustup', ['curl', '--fail', '--silent', '--show-error', '--location',
                                     '--proto', '=https', '--tlsv1.2', 'https://sh.rustup.rs',
                                     '--output', installer], bound=300)
            self.run('install-rustup', ['sh', installer, '-y', '--no-modify-path',
                                       '--profile', 'minimal', '--default-toolchain', 'none'], bound=1200)
        self.run('install-toolchain', [rustup, 'toolchain', 'install', RUST, '--profile', 'minimal',
                                       '--component', 'llvm-tools-preview'], bound=3600)
        rustc = self.capture('rustc-version', ['rustc', '--version'])
        cargo = self.capture('cargo-version', ['cargo', '--version'])
        if not rustc.startswith('rustc ' + RUST + ' ') or not cargo.startswith('cargo ' + RUST + ' '):
            raise ValueError('compiler and Cargo must both match pinned Rust ' + RUST)
        tool = cargo_home / 'bin/cargo-llvm-cov'
        # Direct invocation still requires Cargo's subcommand argument.
        version_cmd = [str(tool), 'llvm-cov', '--version']
        version = subprocess.run(version_cmd, env=self.env, text=True,
                                 capture_output=True).stdout.strip() if tool.is_file() else ''
        if version != 'cargo-llvm-cov ' + LLVM_COV:
            install_env = dict(self.env)
            install_env['CARGO_TARGET_DIR'] = str(self.cache / 'coverage/tool-install-target')
            self.run('install-llvm-cov', ['cargo', 'install', 'cargo-llvm-cov', '--locked',
                                        '--version', '=' + LLVM_COV, '--root', cargo_home, '--force'],
                     env=install_env, bound=3600)
        version = self.capture('llvm-cov-version', version_cmd)
        if version != 'cargo-llvm-cov ' + LLVM_COV:
            raise ValueError('cargo-llvm-cov version mismatch')
        sysroot = Path(self.capture('rust-sysroot', ['rustc', '--print', 'sysroot']))
        host = next(line[6:] for line in self.capture('rustc-detail', ['rustc', '-vV']).splitlines()
                    if line.startswith('host: '))
        self.llvm = sysroot / 'lib/rustlib' / host / 'bin'
        for name in ('llvm-profdata', 'llvm-cov', 'llvm-readobj'):
            if not (self.llvm / name).is_file():
                raise ValueError('pinned LLVM tool missing: ' + name)
        ffmpeg = self.capture('ffmpeg-version', ['ffmpeg', '-version']).splitlines()[0]
        expected_ffmpeg = 8 if self.qualification else 6
        if not re.match(rf'ffmpeg version n?{expected_ffmpeg}\.', ffmpeg):
            raise ValueError(f'this corpus requires FFmpeg major {expected_ffmpeg}')
        if self.qualification:
            for name in ('ffmpeg', 'ffprobe'):
                executable = Path(shutil.which(name, path=self.env['PATH']) or '/')
                if executable.resolve() != Path('/usr/lib/jellyfin-ffmpeg') / name:
                    raise ValueError(f'qualification requires the CI image Jellyfin {name}')
                self.env['PLURX_' + name.upper()] = str(executable.resolve())
            bound = Path('/usr/local/lib/plurx/ffprobe')
            if not bound.is_file() or not os.access(bound, os.X_OK):
                raise ValueError('qualification requires the CI image descriptor-bound ffprobe')
            self.env['PLURX_BOUND_FFPROBE'] = str(bound)
        self.tools = {'rustc': rustc, 'cargo': cargo, 'cargo_llvm_cov': version,
                      'ffmpeg': ffmpeg, 'llvm_cov_sha256': digest(self.llvm / 'llvm-cov'),
                      'llvm_profdata_sha256': digest(self.llvm / 'llvm-profdata'),
                      'llvm_readobj_sha256': digest(self.llvm / 'llvm-readobj')}
        self.run('fetch-dependencies', ['cargo', 'fetch', '--locked'], bound=3600)
        instrumentation = self.capture('instrumentation', ['cargo', 'llvm-cov', 'show-env', '--sh'])
        self.env.update(parse_show_env(instrumentation))
        self.env.update(CARGO_TARGET_DIR=str(self.target),
                        LLVM_PROFILE_FILE=str(self.output / 'profiles/%p-%m.profraw'))
        self.env['LD_LIBRARY_PATH'] = ':'.join(map(str, [self.target / 'debug/deps',
                self.target / 'debug', sysroot / 'lib', sysroot / 'lib/rustlib' / host / 'lib']))
        write_json(self.output / 'toolchain.json', self.tools)

    @staticmethod
    def qualification_targets():
        # The other augmented integration binaries already get built and
        # executed by their Store and daemon qualification jobs.
        targets = ['-p', 'plurx-core', '-p', 'plurxd', '--lib']
        for _, target, kind, _ in AUGMENTED:
            if kind == 'test' and target not in QUALIFIED_ELSEWHERE:
                targets += ['--test', target]
        return targets

    @staticmethod
    def narrow_targets(metadata):
        """The qualification selection as the coverage baseline can build it.

        A test target whose required-features the default features do not
        enable cannot be named in a default build (Cargo refuses it), and it
        does not exist there; it is omitted and recorded, never forced on.
        A selected package left with no root at all (no library, no surviving
        test) would vanish from the narrowed build, so the package's first
        default-buildable test by name stands in for its omitted tests; the
        feature audit pairs the two explicitly (affected_core_replay)."""
        packages = {package['name']: package for package in metadata['packages']}
        selected = ('plurx-core', 'plurxd')
        enabled = {name: set() for name in selected}
        pending = [tuple(BASELINE_FEATURE.split('/', 1))]
        pending.extend((name, 'default') for name in selected)
        while pending:
            name, feature = pending.pop()
            if name not in enabled or feature in enabled[name]:
                continue
            features = packages[name]['features']
            if feature not in features:
                continue
            enabled[name].add(feature)
            for dependency in features[feature]:
                package, separator, dependency_feature = dependency.partition('/')
                pending.append((package, dependency_feature) if separator else (name, dependency))

        def buildable(package, target):
            return all(feature in enabled[package['name']]
                       for feature in target.get('required-features') or [])
        targets, omitted, arguments = [], [], iter(Campaign.qualification_targets())
        roots = {name: False for name in selected}
        for argument in arguments:
            if argument != '--test':
                targets.append(argument)
                if argument == '--lib':
                    for name in selected:
                        roots[name] |= any(set(target['kind']) & LIBRARY_KINDS
                                           for target in packages[name]['targets'])
                continue
            name = next(arguments)
            owners = [(package, target) for package in (packages[n] for n in selected)
                      for target in package['targets'] if target['name'] == name and 'test' in target['kind']]
            if len(owners) != 1:
                raise ValueError(f'qualification test target {name} is not exactly one test target')
            package, target = owners[0]
            if buildable(package, target):
                targets += ['--test', name]
                roots[package['name']] = True
            else:
                omitted.append({'package': package['name'], 'target': name,
                                'required_features': target.get('required-features') or []})
        substitutes = []
        for name in selected:
            replaced = sorted(item['target'] for item in omitted if item['package'] == name)
            if roots[name] or not replaced:
                continue
            candidates = sorted(target['name'] for target in packages[name]['targets']
                                if 'test' in target['kind'] and buildable(packages[name], target))
            if not candidates:
                raise ValueError(f'{name} has no default-buildable test to stand in for {replaced}')
            targets += ['--test', candidates[0]]
            substitutes.append({'package': name, 'target': candidates[0], 'substitute_for': replaced})
        return targets, omitted, substitutes

    def build_narrow(self, directory):
        """The default features over the qualification selection, for the
        feature audit only: its objects are never coverage inputs."""
        directory.mkdir(parents=True, exist_ok=True)
        flags = ['--features', BASELINE_FEATURE]
        self.run('narrowed-default-metadata', ['cargo', 'metadata', '--offline', '--locked', '--no-deps',
                 '--format-version', '1', *flags], stdout=directory / 'metadata.json')
        targets, omitted, substitutes = self.narrow_targets(json.loads((directory / 'metadata.json').read_text()))
        (directory / 'targets.json').write_text(json.dumps(
            {'built': targets, 'omitted_for_required_features': omitted, 'substitutes': substitutes},
            indent=2, sort_keys=True) + '\n')
        self.run('narrowed-default-build', ['cargo', 'test', '--offline', *flags, '--locked',
                 *targets, '--no-run', '--message-format=json'],
                 stdout=directory / 'artifacts.jsonl')
        return directory

    def build(self, directory, augmented=False):
        directory.mkdir(parents=True, exist_ok=True)
        tag = 'augmented' if augmented else 'default'
        flags = ['--features', FEATURES if augmented else BASELINE_FEATURE]
        cargo_targets = ['--workspace', '--tests', '--exclude', EXCLUDED]
        selection = []
        if augmented and self.qualification:
            # One Cargo invocation keeps feature unification: plurx-core's
            # `fixtures` features come from plurxd's dev-dependency. Since split
            # S0 plurxd is a lib too, so `--lib` also builds the daemon's
            # augmented lib harness; this job never runs it, so the object
            # selection omits it instead of exporting an object without profiles.
            cargo_targets = self.qualification_targets()
            selection = ['--package', 'plurx-core', '--package', 'plurxd',
                         '--omit-test-lib', 'plurxd']
        self.run(tag + '-metadata', ['cargo', 'metadata', '--offline', '--locked', '--no-deps',
                 '--format-version', '1', *flags], stdout=directory / 'metadata.json')
        self.run(tag + '-build', ['cargo', 'test', '--offline', '--locked', *cargo_targets,
                 *flags, '--no-run', '--message-format=json'],
                 stdout=directory / 'artifacts.jsonl')
        objects = directory / ('objects' if augmented else 'objects-default')
        self.run(tag + '-objects', [sys.executable, HERE / 'exact_coverage.py', 'select',
                 '--messages', directory / 'artifacts.jsonl', '--metadata', directory / 'metadata.json',
                 '--cargo-home', self.env['CARGO_HOME'], '--rustup-home', self.env['RUSTUP_HOME'],
                 '--hash-objects', '--snapshot-normal-bins', '--source-sha256', self.args.source_sha256,
                 *selection, '--output', objects])
        return json.loads((directory / 'metadata.json').read_text()), json.loads((objects / 'objects.json').read_text())

    def artifact(self, receipt, package, target, kind, test=True):
        matches = {item['path'] for item in receipt['targets'] if item['package'] == package
                   and item['target'] == target and kind in item['kind'] and item['test_profile'] == test}
        if len(matches) != 1:
            raise ValueError('missing/ambiguous harness: ' + repr((package, target, kind, matches)))
        path = next(iter(matches))
        records = [item for item in receipt['objects'] if item['path'] == path]
        if len(records) != 1 or records[0].get('sha256') != digest(path):
            raise ValueError('coverage object changed: ' + path)
        return path

    def verify_normal_bins(self, receipt):
        records = {item['path']: item for item in receipt['objects']}
        for target in receipt['targets']:
            if not target['test_profile'] and 'bin' in target['kind']:
                if digest(target['cargo_path']) != records[target['path']]['sha256']:
                    raise ValueError('normal binary overwritten before default phases finished')

    def names(self, tag, binary, cwd, *, ignored=False, filters=(), env=None):
        path = self.output / (tag + '-names.txt')
        self.run(tag + '-list', [binary, *filters, '--list', *(['--ignored'] if ignored else [])],
                 stdout=path, cwd=cwd, env=env, bound=120)
        names = listed_names(path.read_text())
        if not names:
            raise ValueError('selected zero tests: ' + tag)
        return names

    def test_env(self, metadata):
        return {p['name']: str(Path(p['manifest_path']).parent) for p in metadata['packages']}

    def preflight(self, metadata, receipt):
        directories = self.test_env(metadata)
        # The Store and sharing cases run in their owning lib harnesses.
        harnesses = (
            ('daemon-preflight', 'plurxd-http', 'plurxd_http',
             {'http::tests::sharing_http_claim_approval_rotation_and_pending_catalogue_denial'}, None),
            ('base-preflight', 'plurxd-base', 'plurxd_base',
             {'store_result::tests::production_store_results_never_use_bare_let_underscore',
              'store_result::tests::every_classified_failure_has_a_bounded_metric_row'},
             'store_result::tests::'),
        )
        runs = []
        for tag, package, target, required, prefix in harnesses:
            binary = self.artifact(receipt, package, target, 'lib')
            available = self.names(tag, binary, directories[package])
            if not required <= available:
                raise ValueError('required sharing/store preflight tests are missing')
            selected = required | {name for name in available if prefix and name.startswith(prefix)}
            runs.append((tag, binary, selected, directories[package]))
        for tag, binary, selected, cwd in runs:
            self.run(tag, [binary, *sorted(selected), '--exact', '--test-threads=1'], cwd=cwd, bound=300)

    def failed_cases(self, tag):
        """Libtest names a phase's log reports as failed; no other log text.

        Some tests run themselves as a child that must fail, and print its
        output. Name those only when nothing else explains the exit status.
        """
        verdicts = {'ok': set(), 'FAILED': set()}
        with (self.output / 'logs' / (tag + '.log')).open(errors='replace') as log:
            for line in log:
                match = re.fullmatch(r'test ([\w:]+)(?: - should panic)? \.\.\. (ok|FAILED)', line.strip())
                if match:
                    verdicts[match[2]].add(match[1])
        return verdicts['FAILED'] - verdicts['ok'] or verdicts['FAILED']

    def failure_detail(self, tag, selected=None):
        """Name each failed case and where it panicked, never what it printed.

        Only campaign.log leaves the runner on failure, so this line is all a
        reader has to tell one failing case from another.
        """
        failed = self.failed_cases(tag)
        if selected is not None:
            failed &= set(selected)
        places = {case: [] for case in failed}
        with (self.output / 'logs' / (tag + '.log')).open(errors='replace') as log:
            for line in log:
                match = re.fullmatch(r"thread '([\w:]+)'(?: \(\d+\))? panicked at ([\w./-]+:\d+):\d+:", line.strip())
                if match and match[2] not in places.get(match[1], [match[2]]):
                    places[match[1]].append(match[2])
        return ', '.join(case + (' (' + ' '.join(places[case]) + ')' if places[case] else '')
                         for case in sorted(failed)) or 'no failed case reported'

    def sharing(self, metadata, receipt):
        if os.environ.get('PLURX_SHARING_FIXTURE_IP') != self.env['PLURX_SHARING_FIXTURE_IP']:
            raise ValueError('host wrapper must provide the declared CGNAT fixture endpoint')
        address = ipaddress.ip_address(self.env['PLURX_SHARING_FIXTURE_IP'])
        if address not in ipaddress.ip_network('100.64.0.0/10'):
            raise ValueError('sharing endpoint is not CGNAT')
        with socket.socket() as probe:
            probe.bind((str(address), 0))
        self.verify_normal_bins(receipt)
        directories = self.test_env(metadata)
        failures = []
        harnesses = (
            ('sharing-plurxd', 'plurxd-http', 'plurxd_http', 'lib', ('sharing_',)),
        )
        for tag, package, target, kind, filters in harnesses:
            binary = self.artifact(receipt, package, target, kind)
            names = self.names(tag, binary, directories[package], ignored=True, filters=filters)
            status = self.run(tag, [binary, '--ignored', '--exact', *sorted(names),
                                    '--test-threads=1'], cwd=directories[package],
                              bound=3600, check=False)
            if status:
                failures.append(f'{tag} exited {status}: {self.failure_detail(tag, names)}')
        self.verify_normal_bins(receipt)
        if failures:
            raise RuntimeError('one or more ignored sharing harnesses failed: ' + '; '.join(failures))

    def augmented(self):
        expanded = self.output / 'expanded'
        # After the default phases, so overwriting target/debug/plurxd cannot
        # reach a default object; before the augmented build it is compared to.
        narrow = self.build_narrow(self.output / 'narrow') if self.qualification else None
        metadata, receipt = self.build(expanded, augmented=True)
        replay = prepare_selection(self.output, expanded, metadata, self.env, HERE / 'core_scope.json',
                                   narrow=narrow, default_elsewhere=self.part is not None)
        directories = self.test_env(metadata)
        # The default Docker bridge supplies this route without extra privileges.
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as probe:
            probe.connect(('192.0.2.1', 80))  # route lookup only, sends no packet
            address = ipaddress.ip_address(probe.getsockname()[0])
        if not any(address in ipaddress.ip_network(block) for block in
                   ('10.0.0.0/8', '172.16.0.0/12', '192.168.0.0/16')):
            raise ValueError('replicated fixtures require the ordinary RFC1918 Docker route')
        failures = []
        for package, target, kind, threads in AUGMENTED:
            if self.qualification and target in QUALIFIED_ELSEWHERE:
                continue
            binary = self.artifact(receipt, package, target, kind)
            command = [binary, '--test-threads=' + str(threads)]
            if target == 'plurx_core':
                if binary != replay['augmented_binary']:
                    raise ValueError('affected core selection names a different executable')
                if replay['execution'] == 'affected':
                    command += ['--exact', *replay['selected_names']]
                # Full fallback uses the unfiltered harness, preserving normal
                # ignored handling without an unbounded argv of exact names.
            else:
                self.names('augmented-' + target, binary, directories[package])
            status = self.run('augmented-' + target, command, cwd=directories[package], check=False)
            if status:
                failures.append(f"{target} exited {status}: {self.failure_detail('augmented-' + target)}")
        if failures:
            raise RuntimeError('one or more augmented harnesses failed: ' + '; '.join(failures))
        return expanded, replay['scope']

    def native(self, metadata, receipt):
        directories = self.test_env(metadata)
        env = dict(self.env)
        env.update(PLURX_CENSUS_SMOKE='software', PLURX_CAPTION_AUDIT_ENCODERS='copy,software')
        for key, name in [('PLURX_FFMPEG', 'ffmpeg'), ('PLURX_FFPROBE', 'ffprobe')]:
            path = shutil.which(name, path=env['PATH'])
            if path is None:
                raise ValueError('missing native software tool: ' + name)
            env[key] = path
        env['PLURX_TEST_NAMESPACE_BOOTSTRAP'] = self.artifact(receipt, 'plurxd', 'plurxd', 'bin', False)
        failed = False
        for index, (package, name, bound) in enumerate(NATIVE):
            target, kind = package.replace('-', '_'), 'lib'
            binary = self.artifact(receipt, package, target, kind)
            tag = 'native-' + str(index)
            names = self.names(tag, binary, directories[package], ignored=True,
                               filters=(name, '--exact'), env=env)
            if names != {name}:
                raise ValueError('native selection is not the declared exact test')
            failed |= bool(self.run(tag, [binary, name, '--exact', '--ignored', '--test-threads=1'],
                           cwd=directories[package], env=env, bound=bound, check=False))
        if failed:
            raise RuntimeError('one or more native software tests failed')

    def escrow_runtime_outputs(self):
        return escrow_generated_outputs(self.root, self.args.source_archive,
            self.args.source_sha256, self.manifests(), self.output, self.output / 'profiles', self.llvm, self.env)

    def default_command(self):
        return ['cargo', 'test', '--offline', '--workspace', '--tests', '--locked',
                '--exclude', EXCLUDED, '--features', BASELINE_FEATURE, '--no-fail-fast']

    def default_part(self):
        """Run one official partition of the default suite through Cargo's runner."""
        directory = self.output / 'default-part'
        directory.mkdir()
        targets = default_partition.compiled_targets(
            (self.output / 'artifacts.jsonl').read_text(),
            json.loads((self.output / 'metadata.json').read_text()))
        write_json(directory / 'plan.json', {'partition': self.part, 'targets': targets})
        runner = shlex.join([sys.executable, str(HERE / 'default_partition.py'), str(directory)])
        status = self.run('default-tests-' + self.part, self.default_command(), check=False,
                          env={**self.env, default_partition.official.workspace.RUNNER_VARIABLE: runner})
        if status:
            detail = self.failure_detail('default-tests-' + self.part)
            raise RuntimeError(f'default part {self.part} exited {status}: {detail}')
        default_partition.use(directory)
        return default_partition.receipt(self.part, targets)

    def collect(self):
        source = verify_source(self.root, self.args.source_archive,
                               self.args.source_sha256, self.args.source_commit)
        write_json(self.output / 'source-verification.json', source)
        # A new extraction can have older mtimes than the warm target. Refresh
        # compile inputs without changing bytes, so Cargo cannot reuse stale code.
        for path in self.root.rglob('*'):
            if path.is_file() and (path.suffix in ('.rs', '.sql', '.toml') or path.name == 'Cargo.lock'):
                path.touch()
        self.bootstrap()
        default_metadata, default_receipt = self.build(self.output)
        self.verify_normal_bins(default_receipt)
        if not self.qualification:
            self.preflight(default_metadata, default_receipt)
        if self.part in (None, SHARING_PART):
            self.sharing(default_metadata, default_receipt)
        default_outcomes = core_scope = None
        if self.part is None:
            status = self.run('default-tests', self.default_command(), bound=21600, check=False)
            (self.output / 'test-exit-status.txt').write_text(str(status) + '\n')
            if status:
                raise RuntimeError('full default workspace suite failed')
        elif self.part != AUGMENTED_PART:
            default_outcomes = self.default_part()
        if self.qualification and self.part in (None, RESTART_PART):
            self.run("qualification-vod-restart", ["make", "vodencode-restart-check", "CARGO=cargo"],
                     bound=1800)
        if self.part in (None, AUGMENTED_PART):
            _, core_scope = self.augmented()
        if self.args.native:
            self.native(default_metadata, default_receipt)
        self.escrow_runtime_outputs()
        source = verify_source(self.root, self.args.source_archive, self.args.source_sha256,
                               self.args.source_commit, allow_generated_fixtures=True)
        write_json(self.output / 'source-post-verification.json', source)
        self.run('export', [sys.executable, HERE / 'exact_coverage.py', 'export',
                 *(item for path in self.manifests() for item in ('--objects', path)),
                 '--profiles', self.output / 'profiles', '--llvm-profdata', self.llvm / 'llvm-profdata',
                 '--llvm-cov', self.llvm / 'llvm-cov', '--output', self.output / 'report',
                 *(['--lcov'] if self.qualification else [])])
        report = self.output / 'report/coverage.json'
        lines = validated_lines(json.loads(report.read_text()))
        # These publication inputs appear only after every required phase passes.
        with (self.output / 'cov.json').open('xb') as destination, report.open('rb') as stream:
            shutil.copyfileobj(stream, destination)
        lcov_fields = {}
        if self.qualification:
            lcov = self.output / 'coverage.lcov'
            shutil.copyfile(self.output / 'report/coverage.lcov', lcov)
            lcov_fields['profile_sha256'] = digest(lcov)
        if self.part is not None:
            lcov_fields.update(part=self.part, default_outcomes=default_outcomes)
        write_json(self.output / 'receipt.json', {
            'schema': 1, 'status': 'passed', **source, **lcov_fields,
            'measured_at_utc': datetime.now(timezone.utc).isoformat(),
            'source_epoch': self.args.source_epoch, 'toolchain': self.tools,
            'core_execution_scope': core_scope,
            'corpus': PART_CORPUS[self.part] if self.part is not None else
                      QUALIFICATION_WORKSPACE if self.qualification else
                      BASE_CORPUS + (['native-software-12'] if self.args.native else []),
            'native_tests': [name for _, name, _ in NATIVE] if self.args.native else [],
            'line_coverage': lines, 'report_sha256': digest(self.output / 'cov.json'),
            'object_manifests': [str(path.relative_to(self.output)) for path in self.manifests()],
            'core_selection': 'expanded/core-replay-selection.json' if core_scope is not None else None,
            'phases': 'phases.json',
            'runtime_escrow': 'runtime-escrow.json',
            'scope': 'Linux software coverage; no hardware, namespace-sandbox or formal qualification',
        })
        print(json.dumps({'status': 'passed', 'cov_json': str(self.output / 'cov.json'), **lines}), flush=True)


def fixture_ip(value):
    """The host wrapper picks the subnet; it is always x.y.z.2 in its CGNAT block."""
    address = ipaddress.ip_address(value)
    if address not in ipaddress.ip_network('100.127.240.0/20') or address.packed[-1] != 2:
        raise argparse.ArgumentTypeError('not a coverage fixture address')
    return str(address)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--fixture-ip', type=fixture_ip, default='100.127.250.2')
    parser.add_argument('--source-archive', type=Path, required=True)
    parser.add_argument('--source-sha256', required=True)
    parser.add_argument('--source-commit', required=True)
    parser.add_argument('--source-epoch', type=int, required=True)
    parser.add_argument('--output', type=Path, required=True)
    corpus = parser.add_mutually_exclusive_group()
    corpus.add_argument('--native', action='store_true')
    corpus.add_argument('--qualification', action='store_true')
    parser.add_argument('--part', choices=tuple(PART_CORPUS))
    args = parser.parse_args(argv)
    if args.part is not None and not args.qualification:
        parser.error('--part splits only a --qualification campaign')
    if not re.fullmatch('[0-9a-f]{64}', args.source_sha256) or not re.fullmatch('[0-9a-f]{40}', args.source_commit):
        parser.error('source SHA256 and commit must be full lowercase hexadecimal identities')
    if args.source_epoch < 0:
        parser.error('source epoch must be nonnegative')
    campaign = None
    try:
        campaign = Campaign(args)
        campaign.collect()
    except Exception as error:
        if campaign is not None:
            # Never manufacture publication inputs after failure.
            write_json(campaign.output / 'failure.json', {'status': 'failed', 'error': str(error)})
        print('unit coverage failed: ' + str(error), file=sys.stderr)
        return 1
    return 0


if __name__ == '__main__':
    raise SystemExit(main())
