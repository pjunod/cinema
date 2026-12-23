"""Retain authenticated whole-command Node unit passes for unchanged inputs.

Only unit commands are adopted. The workflow still parses JavaScript and runs
TypeScript. Unknown origin or compatibility proof leaves the real command due.
"""
from __future__ import annotations

import argparse
import hashlib
import io
import json
from pathlib import Path
import re
import subprocess
import zipfile

from validation import mirror_guard
from validation.main_preflight_adoption import (
    UNADOPTABLE, read_workflow, api_context, bind_event, commit_available, git, journal_key,
    reason, terminal_status,
)
from validation.python_unit_receipts import IntegrityError, atomic_json, bounded_json, positive, require

WORKFLOW = '.github/workflows/main-fast-lane.yml'
JOB = 'fast web syntax gate'
# The origin job's runs_on as Forgejo's jobs API reports it: web_compile runs on the
# static `general` runners, because its tsc install cannot leave a Firecracker guest.
RUNS_ON = ['self-hosted', 'Linux', 'X64', 'lab', 'general']
COMMANDS = {
    'jsconfig-generated': ['node', 'tests/web/jsconfig-generated.test.js'],
    'player-typedef': ['node', 'tests/web/player-typedef.test.js'],
    'suite': ['make', 'web-unit-check'],
}
LEGACY_JOB_SHA256 = '438b7d51e99d364e7f7ba1c2ea287d1872b9f18d2b0732d1e9eba04a7071f793'
WRAPPED_JOB_SHA256 = 'b2de0a8b789cc74ba31cb8a4a88fe680dbb22827238267bc04128aa8722194f3'
# Reviewed Main ff74993e3 requested-lane producer, waiting on the structural
# gate instead of preflight; its steps are unchanged. The full shared-workflow
# and original-execution checks still bind receipt reuse.
# #2779 moved it to the ci-fleet-plurx-light-v1 class, where it could not install tsc.
# It is back on `general` with its earlier runs-on and options; the only other
# difference from 38a5236165d8 is a comment. Steps unchanged.
CURRENT_JOB_SHA256 = '5ad83d776316d19926dbf833b362e31d2bf733d2100b8bdda408499a47b81875'
# The inventory includes the AI subtitles, pending-enhancement and HDR10+ tests.
# PR #2145 adds Rust tests to the separate cluster-wal-check recipe.
# PR #2179 changes only the android and android-release recipes.
# PR #2195 adds only the cluster features test to web-unit-check.
# PR #2203 adds the Activity cluster-path Node test to web-unit-check.
# PR #2259 adds the Activity controls and Settings Maintenance Node tests to
# web-unit-check, and the separate activity-browser-check target.
# The Library channel stage fix adds only the separate
# library-channel-stage-browser-check target.
# PR #2318 adds the Marquee registry and contrast Node tests to
# web-unit-check and the Marquee browser journey to the browser recipe.
# The standalone storage and Store query changes add Rust checks.
# The Store query-efficiency change adds only a cluster-wal-check run.
# plurx#1988 renames the docker-up image helper to scripts/shared-image and
# rewords its comment; no web command changes.
# PR #2328 adds the Activity gap-fix Node test to web-unit-check.
# PR #2449 groups and trims Make help. Target prerequisites and recipes are unchanged.
# The plurxd lib/bin split (#2407) points the plurxd unit recipes at the
# library (`-p plurxd --lib` for `-p plurxd --bin plurxd`); no web command changes.
# The plurxd-cluster crate (split C1) points the serving_fence exact runs of
# cluster-wal-check at `-p plurxd-cluster --lib`; no web command changes.
# HTTP extraction changes only the package for 64 cluster-wal-check tests.
# Only build stamp comments changed in the Makefile.
# The SQLite promotion adds `--features cluster` to the daemon unit recipes;
# no web command changes.
# Playback info adds its page-model Node test to web-unit-check and the
# separate playback-info-browser-check target, whose fixture lives in a
# private mktemp directory.
# Playback info also runs android-test's Kotlin compiler out of process (one
# GRADLE_OPTS line); no web command changes.
# The HDR10+ delivered attribute adds tests/web/hdr10plus-delivered.test.js to
# web-unit-check.
# The standalone default build chooses the daemon variant in the docker and
# docker-up recipes; no web command changes.
# Binge adds tests/web/binge-model.test.js, binge-strip.test.js and
# up-next.test.js to web-unit-check (one node --test line) and the separate
# web-binge-browser-check target.
# The root layout cleanup moves the isolated Cargo workspaces from spikes/ to
# tests/workspaces/ (manifest paths and comments only); no web command changes.
# Season air dates add tests/web/season-air-dates.test.js to web-unit-check, and
# the slow-apply stage tests join cluster-wal-check.
# Scrub previews add tests/web/scrub-preview.test.js to web-unit-check.
MAKEFILE_SHA256 = '40452fa642f4fecdfd5a9140b07c275c4e57158a81a7f0e670c8f1c54e977897'
# The exact pre-migration wrapper executed CI8682 originals but could not
# recognize its own producer. Admit only those reviewed bytes, never an
# arbitrary older wrapper or a pass under the former Makefile inventory.
PREDECESSOR_WRAPPER_BLOB = '639abdf4787d1a505743862752d9e1a1f744a466'
PREDECESSOR_WRAPPER_SHA256 = 'cd9107838332418a6e2e8530a253bda30a2e9f81e4584e537c6c7a30faf5bb76'
MAX_CANDIDATES = 16
MAX_ARTIFACT_PAGES = 4
REPORTS = Path('.main-preflight-receipts/web-unit')
# Audited non-inputs of this exact Node inventory. Keep other documentation,
# all shipped native/server code, JSON fixtures, tests, scripts and tools.
# The workflow and wrapper producer are independently authenticated below.
EXEMPT = {
    WORKFLOW, 'validation/native_receipts.py', 'validation/web_unit_receipts.py',
    'tests/validation/test_native_receipts.py', 'tests/validation/test_web_unit_receipts.py',
    'tests/operations/test_apple_tv_navigation_gate.py',
    'tests/operations/test_apple_tv_navigation_runner.py',
    'tests/operations/test_web_test_inventory.py',
    # Corrective-history metadata is not read by the audited Node inventory.
    'tests/client-fixes.toml',
    'docs/features/PROJECT-BACKLOG.md', 'docs/features/SUBTITLE-COMPLETION-STATUS.md',
}
# No Node filesystem reader traverses Apple UI test sources or the Rust clock
# selector. These exact reviewed byte transitions permit only the known runner
# export/resume change and strict filter-header fix plus its Rust regression.
TRANSITIONS = {
    'scripts/apple-tv-navigation-test': ('c758a25eb73a8991508d5ed165e615dd12c49b5e8edbb990f97826ddc1dc0b4e', '8c9f0687923af53d97608cf90ced64c26d75abce3dd4380cef403aacf0269c68'),
    'crates/plurxd/src/subtitle_translation/runtime.rs': ('ceaac16fb23fe9cc643409b53f8feb28736ab487ff9acc5864e9848645f94fcb', '4b7165465a70f4db74329b009e3755190bf923d7c5e87dbaf28f6b03b31f2ba8'),
}


def job_block(workflow, name):
    matches = list(re.finditer(r'(?ms)^  ' + re.escape(name) + r':\n.*?(?=^  [A-Za-z0-9_]+:|\Z)', workflow))
    require(len(matches) == 1, 'Ambiguous workflow job: ' + name)
    return matches[0].group()


def producer(commit, current):
    old = mirror_guard.strip(read_workflow(commit, WORKFLOW, git))
    now = mirror_guard.strip(read_workflow(current, WORKFLOW, git))
    block = job_block(old, 'web_compile')
    digest = hashlib.sha256(block.encode()).hexdigest()
    require(digest in (LEGACY_JOB_SHA256, WRAPPED_JOB_SHA256, CURRENT_JOB_SHA256), 'Unknown web command producer')
    require(hashlib.sha256(job_block(now, 'web_compile').encode()).hexdigest() == CURRENT_JOB_SHA256,
            'Current web command environment/control flow changed')
    # Global env, defaults, permissions and the other producer jobs cannot
    # drift unnoticed while the workflow file is outside the unit closure.
    for name in ('web_compile', 'apple_compile'):
        old = old.replace(job_block(old, name), '')
        now = now.replace(job_block(now, name), '')
    require(old == now, 'Shared workflow configuration changed')
    if digest != LEGACY_JOB_SHA256:
        old_wrapper = git('rev-parse', commit + ':validation/web_unit_receipts.py')
        current_wrapper = git('rev-parse', current + ':validation/web_unit_receipts.py')
        predecessor = (digest == CURRENT_JOB_SHA256
                       and old_wrapper == PREDECESSOR_WRAPPER_BLOB
                       and hashlib.sha256(subprocess.check_output(
                           ['git', 'show', commit + ':validation/web_unit_receipts.py'],
                           timeout=10)).hexdigest() == PREDECESSOR_WRAPPER_SHA256)
        require(old_wrapper == current_wrapper or predecessor,
                'Unknown historical web wrapper implementation')
    return 'legacy' if digest == LEGACY_JOB_SHA256 else 'wrapped'


def source_inputs(commit):
    files = {}
    for entry in git('ls-tree', '-r', '-z', commit).split('\0'):
        if not entry:
            continue
        header, path = entry.split('\t', 1)
        mode, kind, oid = header.split()
        require(mode in ('100644', '100755') and kind == 'blob',
                'Web source tree contains a symlink/submodule: ' + path)
        if path in EXEMPT or path.startswith(('clients/apple/UITests/', 'tests/client-fixes.d/')):
            continue
        files[path] = (mode, kind, oid)
    return files


def unchanged_inputs(commit, current):
    old, now = source_inputs(commit), source_inputs(current)
    require(old.keys() == now.keys(), 'Web input membership changed')
    transitions = []
    for path in old:
        if old[path] == now[path]:
            continue
        require(old[path][:2] == now[path][:2] and path in TRANSITIONS,
                'Web input changed: ' + path)
        pair = tuple(hashlib.sha256(subprocess.check_output(
            ['git', 'show', source + ':' + path], timeout=10)).hexdigest()
            for source in (commit, current))
        require(pair == TRANSITIONS[path], 'Unreviewed web input transition: ' + path)
        transitions.append(path)
    for source in (commit, current):
        require(hashlib.sha256(subprocess.check_output(
            ['git', 'show', source + ':Makefile'], timeout=10)).hexdigest() == MAKEFILE_SHA256,
            'Unknown web command inventory')
    def digest(files):
        return hashlib.sha256(json.dumps(sorted(files.items())).encode()).hexdigest()
    return {'original_input_digest': digest(old), 'current_input_digest': digest(now),
            'reviewed_transitions': sorted(transitions)}


def candidate_runs(api, scope, current_run):
    """Same-PR final preflight artifacts are discovery hints, never proof."""
    name = journal_key(scope)
    found = set()
    for page in range(1, MAX_ARTIFACT_PAGES + 1):
        batch = api.get('/actions/artifacts', {'name': name, 'page': page, 'limit': 50})
        require(isinstance(batch, list) and len(batch) <= 50, 'Invalid web origin pagination')
        for artifact in batch:
            if (isinstance(artifact, dict) and artifact.get('name') == name
                    and artifact.get('expired') is False and type(artifact.get('run_id')) is int
                    and 0 < artifact['run_id'] < current_run):
                found.add(artifact['run_id'])
        if len(batch) < 50 or len(found) >= MAX_CANDIDATES:
            break
    return sorted(found, reverse=True)[:MAX_CANDIDATES]


def original_report(api, scope, rid, commit, command, node, lines):
    """Bind the wrapped producer's original report, never an adopted pass."""
    name = f'web-unit-adoption-{rid}-1'
    artifacts = [artifact for artifact in api.pages('/actions/artifacts', {'name': name})
                 if artifact.get('name') == name and artifact.get('run_id') == rid]
    require(len(artifacts) == 1, 'Missing or ambiguous web original artifact')
    artifact = artifacts[0]
    size = artifact.get('size_in_bytes')
    require(artifact.get('expired') is False and type(size) is int and 0 < size <= 65_536,
            'Expired or oversized web original artifact')
    aid = positive(artifact['id'])
    publication = (f'Artifact {name} has been successfully uploaded! '
                   f'Final size is {size} bytes. Artifact ID is {aid}')
    require(lines.count(publication) == 1, 'Web original artifact publication unavailable')
    raw = api.bytes(f'/actions/artifacts/{aid}/zip')
    require(len(raw) == size, 'Web original artifact size mismatch')
    with zipfile.ZipFile(io.BytesIO(raw)) as archive:
        members = archive.infolist()
        expected = {key + '.json' for key in COMMANDS}
        require(len(members) == len(expected)
                and {member.filename for member in members} == expected,
                'Unexpected or duplicate web original archive members')
        for member in members:
            require(not member.is_dir() and not member.flag_bits & 1
                    and (member.external_attr >> 16) & 0o170000 != 0o120000
                    and 0 < member.file_size <= 16_384,
                    'Unsafe web original archive member')
        # Reading every member verifies CRCs, including unselected reports.
        contents = {member.filename: archive.read(member) for member in members}
        reports = {name: bounded_json(data) for name, data in contents.items()}
    report = reports[command + '.json']
    require(isinstance(report, dict) and set(report) == {
                'version', 'scope', 'current_commit', 'current_run', 'disposition',
                'command', 'returncode', 'source_unchanged', 'node'}
            and type(report['version']) is int and report['version'] == 1
            and report['scope'] == scope
            and all(type(report['scope'].get(key)) is int for key in ('repository', 'pr'))
            and report['current_commit'] == commit
            and type(report['current_run']) is int and report['current_run'] == rid
            and report['disposition'] == 'executed'
            and report['command'] == COMMANDS[command]
            and type(report['returncode']) is int and report['returncode'] == 0
            and report['source_unchanged'] is True
            and isinstance(node, str) and re.fullmatch(r'v22\.[0-9]+\.[0-9]+', node)
            and report['node'] == node,
            'Web original report identity/execution/toolchain mismatch')
    return {'artifact': aid, 'artifact_sha256': hashlib.sha256(raw).hexdigest(),
            'report_sha256': hashlib.sha256(contents[command + '.json']).hexdigest()}


def authenticate(api, scope, current, current_run, rid, command, node):
    require(type(rid) is int and 0 < rid < current_run, 'Invalid web origin run')
    run = api.get(f'/actions/runs/{rid}')
    require(run['id'] == rid and run['repository']['id'] == scope['repository'], 'Foreign web origin run')
    bind_event(run, scope)
    commit = run['commit_sha']
    require(commit_available(commit), 'Web origin source unavailable')
    require(subprocess.run(['git', 'merge-base', '--is-ancestor', commit, current],
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=10).returncode == 0,
            'Web origin is not an ancestor')
    kind = producer(commit, current)
    inputs = unchanged_inputs(commit, current)
    jobs = [job for job in api.pages(f'/actions/runs/{rid}/jobs') if job['name'] == JOB]
    require(len(jobs) == 1, 'Ambiguous web origin job')
    job = jobs[0]
    require(job['run_id'] == rid and job['repo_id'] == scope['repository']
            and job['attempt'] == 1 and terminal_status(job) == 'success'
            and job['runs_on'] == RUNS_ON, 'Web origin job did not pass its environment contract')
    raw = api.bytes(f"/actions/jobs/{positive(job['id'])}/logs")
    lines = [re.sub(r'^\d{4}-\d\d-\d\dT[^ ]+ ', '', line) for line in raw.decode().splitlines()]
    log = '\n'.join(lines)
    versions = re.findall(r'^node: (v22\.[0-9]+\.[0-9]+)$', log, re.MULTILINE)
    require(commit + f":refs/remotes/pull/{scope['pr']}/head" in log
            and lines[-1:] == ['🏁  Job succeeded']
            and re.search(r'^# tests [1-9][0-9]*$', log, re.MULTILINE)
            and re.search(r'^# fail 0$', log, re.MULTILINE)
            and not re.search(r'^# fail [1-9][0-9]*$', log, re.MULTILINE),
            'Web original checkout/toolchain/executed-success proof unavailable')
    # The exact legacy block executes all three commands unconditionally.
    # A newer wrapper may have adopted a command; only its own post-execution
    # marker can authenticate that command as a new original pass.
    artifact_proof = {}
    if kind == 'wrapped':
        marker = f'WEB-UNIT-ORIGINAL-PASS {command} {commit}'
        require(lines.count(marker) == 1, 'Adopted web wrapper is not original execution evidence')
        artifact_proof = original_report(api, scope, rid, commit, command, node, lines)
    else:
        require(versions == [node], 'Legacy web Node toolchain proof unavailable')
    return {'repository': scope['repository'], 'pr': scope['pr'], 'run': rid,
            'job': job['id'], 'attempt': 1, 'commit': commit, 'command': COMMANDS[command],
            'node': node, 'log_sha256': hashlib.sha256(raw).hexdigest(), **artifact_proof, **inputs}


def write_report(command, report):
    path = REPORTS / (command + '.json')
    require(all(not item.is_symlink() for item in (path, *path.parents)), 'Unsafe web receipt storage')
    atomic_json(path, report)


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--command', choices=COMMANDS, default='suite')
    command = parser.parse_args(argv).command
    api, scope, current, run_id = api_context()
    node = subprocess.check_output(['node', '--version'], text=True, timeout=10).strip()
    require(re.fullmatch(r'v22\.[0-9]+\.[0-9]+', node), 'Current web Node toolchain differs from pinned major')
    try:
        candidates = candidate_runs(api, scope, run_id)
    except IntegrityError:
        raise
    except UNADOPTABLE as error:
        print('Web unit history unavailable — ' + reason(error), flush=True)
        candidates = []
    for rid in candidates:
        try:
            original = authenticate(api, scope, current, run_id, rid, command, node)
            write_report(command, {'version': 1, 'scope': scope, 'current_commit': current,
                         'current_run': run_id, 'disposition': 'adopted', 'original': original})
            print(f'WEB-UNIT-ADOPTED {command} original-run={rid} original-job={original["job"]}', flush=True)
            return 0
        except IntegrityError:
            raise
        except UNADOPTABLE as error:
            print(f'Web unit origin {rid} not adopted — {reason(error)}', flush=True)
    result = subprocess.run(COMMANDS[command])
    clean = git('rev-parse', 'HEAD') == current and not git('diff', '--name-only', 'HEAD')
    write_report(command, {'version': 1, 'scope': scope, 'current_commit': current,
                 'current_run': run_id, 'disposition': 'executed', 'command': COMMANDS[command],
                 'returncode': result.returncode, 'source_unchanged': clean, 'node': node})
    require(clean, 'Web source changed during original unit execution')
    if result.returncode == 0:
        print(f'WEB-UNIT-ORIGINAL-PASS {command} {current}', flush=True)
    return result.returncode


if __name__ == '__main__':
    raise SystemExit(main())
