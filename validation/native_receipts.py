"""Authenticate original native passes and retain them for unchanged inputs.

This emits adoption evidence, never a replacement native pass. It reads git and
the forge's API only, so the lane runs it on Linux first and starts the Apple
job when something is left to run; that job verifies its pinned tools and runs
this again before it executes anything. A successful original job and its
reviewed producer bind both build and test operations to the unchanged inputs.
Whole-suite adoption still requires a successful original job. A separate
case planner retains authenticated native passes from failed original jobs;
only its missing or inapplicable cases remain due. Builds retain their full
original-job guard.
The Apple job of a promotion qualification (ci.yml, dispatched) runs the same
journeys and tray checks. It is an origin here under its own binding, and it
plans its own journeys with this module; its unit tests are never retained.
The schema-1 producer did not record a macOS build fingerprint: compatibility
here is the original workflow's pinned Xcode/architecture/runtime contract,
not a claim that the host OS or physical-device acceptance was reproduced.
"""
from __future__ import annotations

import argparse
import ast
import functools
import hashlib
import http.client
import json
import os
from pathlib import Path, PurePosixPath
import posixpath
import re
import subprocess
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request
import zipfile
import zlib

from validation import mirror_guard, recipe_pins, tv_journey_inputs as journeys
from validation.apple_simulator_runtime import runtime_identifier
from validation.main_preflight_adoption import (
    UNADOPTABLE, read_workflow, api_context, bind_event, commit_available, git, input_digest,
    matches_input, reason, terminal_status,
)
from validation.native_tv_transcript import case_events, summary_matches_timeouts
from validation.python_unit_receipts import (
    API, IntegrityError, ReceiptError, atomic_json, bounded_json, positive, require,
)

JOB = 'Apple compile and native TV navigation'
WORKFLOW = '.github/workflows/main-fast-lane.yml'
RUNS_ON = ['self-hosted', 'macOS', 'ARM64', 'lab', 'apple', 'xcode-27.3']
# ci.yml's job also asks for the Mac it is timed for; before 2027-01-01 it did not.
CI_RUNS_ON = [*RUNS_ON, 'primary']
XCODE = 'Xcode 27.3\nBuild version 27C47'
RUNTIME = runtime_identifier('tvOS', XCODE.split()[1])
# Reviewed digests of earlier versions of the fast lane's Apple job, whose passes
# still count beside the candidate's own version. Moving the toolchain pin emptied
# this and CI_JOB_SHA256: every earlier version checked the retired Xcode.
JOB_SHA256 = ()
# The qualification's Apple job: ci.yml, dispatched for one promotion.
CI_JOB = 'Apple iOS + tvOS tests'
CI_WORKFLOW = '.github/workflows/ci.yml'
# The same list for that job: its text before it asked for `primary`, whose steps
# are the same.
CI_JOB_SHA256 = (
    'ebcbb93b0315749a9efa52d4404c28a09841d68aeca4cc628ef278cfe225cdf9',
)
# That job prints every unit test twice over: a passing log is 5 MB, more than
# the API client reads. This bound is for that one log only.
MAX_CI_LOG = 32 * 1024 * 1024
MAX_ARCHIVE = 512 * 1024 * 1024
MAX_EXPANDED = 2 * 1024 * 1024 * 1024
MAX_MEMBERS = 50000
MAX_SOURCE = 1024 * 1024 * 1024
MAX_CANDIDATES = 16
MAX_ARTIFACT_PAGES = 20
# Runs of the candidate's own branch and pull request whose artifacts are looked
# up by name. The newest uploads of the whole repository reach back only hours.
MAX_OWN_RUNS = 12
MAX_OWN_LOOKUPS = 36
MAX_ORIGINS = MAX_CANDIDATES + 2 * MAX_OWN_RUNS
# zipfile and json also raise RuntimeError (unsupported or encrypted members,
# nesting) and EOFError for an archive or document they cannot read.
UNADOPTABLE_NATIVE = UNADOPTABLE + (zlib.error, RuntimeError, EOFError)
# Looking for evidence must not use up the job it is meant to shorten.
MAX_SECONDS = 600
DEADLINE = None
REPORT = Path('.main-preflight-receipts/native/receipt.json')
COMMON = ['Makefile', '.gitattributes']
CASE_TRANSCRIPT = 'validation/native_tv_transcript.py'
# What the journeys run on: the Apple TV app, its Top Shelf extension and the
# UI-test bundle, plus what generates, builds and runs them. Unit tests, their
# fixtures and iPhone-only resources are in none of the three.
JOURNEY_INPUTS = [*COMMON, journeys.PROJECT, *journeys.SWIFT, *journeys.BUNDLED, *journeys.SIGNED,
                  journeys.RUNNER, 'scripts/build-number', 'validation/apple_simulator_runtime.py', CASE_TRANSCRIPT]
# `make apple-build` compiles the iPhone app too, and adopting the whole family
# stands in for that build as well.
IPHONE_BUILD_INPUTS = ['clients/apple/iOS.entitlements', 'clients/apple/Resources/Assets.xcassets/**',
    'crates/plurxd/src/web/reader.js', 'crates/plurxd/src/web/offline-reader.js',
    'crates/plurxd/src/web/offline-reader.html']
# The reviewed project.yml hash below binds these lists: a new source path, build
# script or resource changes that file, and reuse stops until it is reviewed.
BUILD_SPECS = {
    # The Makefile is pinned by recipe in validation/recipe-pins, not here.
    # Reviewed raw project spec with derived build numbers: the placeholder
    # CURRENT_PROJECT_VERSION "1", user-script sandboxing off on the two app
    # targets, and one "Stamp derived build number" post-build phase each,
    # which runs scripts/build-number (an input below) and sets CFBundleVersion
    # in the built Info.plist. Placeholder-only variants may enter the reviewed
    # spec closure through APPLE_PROJECT_SHAPE; actual Git blobs still bind
    # fingerprints and case compatibility. Resource, script, or flag changes
    # require a newly reviewed boundary, not counter normalization.
    # release: v0.11.0 changes only MARKETING_VERSION "0.10.1" -> "0.11.0".
    # PR #2646 adds UITests/TVNavigationServer.swift, PhonePlayerTapTests.swift
    # and the UITests/Fixtures/navigation.mp4 resource to plurx-iOSUITests;
    # all are in-tree under clients/apple/UITests, which plurx-tvOSUITests
    # already builds whole. No script, flag, package or outside path changes.
    # release: v0.12.0 changes only MARKETING_VERSION "0.11.0" -> "0.12.0".
    # Top Shelf adds the plurx-tvOSTopShelf extension target, embedded in
    # plurx-tvOS, with its own copy of the build-number phase, an app-group
    # entitlement on both, and a URL scheme. Every source is in-tree under
    # clients/apple; no package or outside path changes.
    # Binge adds the tests/contracts/binge fixture folder as a resource of the
    # two Apple unit-test targets (one folder entry each, read by the shared
    # binge contract tests). No script, flag or package changes.
    # The Apple UI redesign gives plurx-iOSUITests the whole in-tree
    # UITests/Fixtures folder as its resource (was navigation.mp4 alone), so
    # the phone Live TV journey can serve the bundled live stream that
    # plurx-tvOSUITests already carries. No script, flag, package or outside
    # path changes.
    # On-device captions bundle one fixed speech clip, the self-test input,
    # from crates/plurxd-media-core into both app targets as a resource; it
    # joins the journey inputs. No script, flag or package changes.
    # Top Shelf declares arm64 in its Info.plist, which App Store Connect
    # requires. No script, flag, package or outside path changes.
    # Encore, a fourth layout: the two Apple TV journey schemes select the
    # Encore and empty-Home journey classes beside the existing ones. Only
    # test selection in the schemes changes. No script, flag, package,
    # resource or outside path changes.
    # The TV focus journeys add the in-tree class TVFocusNavigationTests to the
    # navigation scheme's selected tests and the physical scheme's skipped
    # ones. No script, flag, package or outside path changes.
    # release: v0.13.0 changes only MARKETING_VERSION "0.12.0" -> "0.13.0".
    # The Shortcuts tile journeys add the in-tree class
    # TVShortcutTilesNavigationTests to the navigation scheme's selected tests
    # and the physical scheme's skipped ones. No script, flag, package or
    # outside path changes.
    # Subtitle replay: both unit-test targets bundle the in-tree case file
    # tests/playback/subtitle-replay-cases.json as a resource, beside the
    # other playback case files. No script, flag, package or outside path changes.
    'clients/apple/project.yml': 'e7f8c11f4f28b1c63f7bf84d0072b37b8c44bc113eb249722a327cb828597aa0',
    'validation/apple_simulator_runtime.py': '76b4169a6c3dab2dbf32c28ee5f765f0c0b09a24ca9d83abce5cfa2e7ec95a32',
    'scripts/apple-tv-navigation-test': 'c758a25eb73a8991508d5ed165e615dd12c49b5e8edbb990f97826ddc1dc0b4e',
    'clients/server-tray/macos/Package.swift': '8e5ac76e4b9bece61bd85f3f92ecdceca2482bd99cfbd23bbdf4e0b6dee0c322',
    # PR #1552: the tray build accepts --arch arm64 only (Intel Macs dropped).
    # The root layout cleanup reads the icons from docs/brand/export (was brand/).
    'clients/server-tray/macos/build': '961f9d0126f83664a763e54dcfaa327b63ab607ef05089e899899a0913b2ea23',
}
FAMILY_SPECS = {
    'tv_navigation': ['Makefile', 'clients/apple/project.yml', 'scripts/apple-tv-navigation-test',
        'validation/apple_simulator_runtime.py'],
    'desktop_macos': ['Makefile', 'clients/server-tray/macos/Package.swift', 'clients/server-tray/macos/build'],
}
INPUTS = {
    'tv_navigation': JOURNEY_INPUTS + IPHONE_BUILD_INPUTS,
    'desktop_macos': COMMON + ['clients/server-tray/macos/**', 'LICENSE', 'VERSION', 'Cargo.toml',
        'docs/brand/export/icon*'],
}


def native_block(workflow, raw=False, job='apple_compile'):
    matches = list(re.finditer(rf'(?ms)^  {job}:\n.*?(?=^  [A-Za-z0-9_]+:|\Z)', workflow))
    require(len(matches) == 1, 'Ambiguous Apple workflow producer')
    return matches[0].group() if raw else recipe_pins.without_next_comment(matches[0].group())


def producer(commit, current):
    origin = mirror_guard.strip(read_workflow(commit, WORKFLOW, git))
    old, original = native_block(origin), native_block(origin, raw=True)
    now = native_block(mirror_guard.strip(read_workflow(current, WORKFLOW, git)))
    require(hashlib.sha256(original.encode()).hexdigest() in JOB_SHA256
            or old == now,
            'Unknown native workflow producer')
    # The adapter's own adoption records are deliberately never accepted as
    # native origin evidence; producer output must still be an original pass.


def ci_producer(commit, current):
    """The qualification's Apple job at an origin: reviewed, or today's own."""
    origin = mirror_guard.strip(read_workflow(commit, CI_WORKFLOW, git))
    now = mirror_guard.strip(read_workflow(current, CI_WORKFLOW, git))
    require(hashlib.sha256(native_block(origin, raw=True, job='apple').encode()).hexdigest() in CI_JOB_SHA256
            or native_block(origin, job='apple') == native_block(now, job='apple'),
            'Unknown qualification workflow producer')


# The reviewed input closure is unchanged by the generated positive integer
# build counter. Actual input fingerprints and case compatibility still use
# complete Git blobs, so this does not transfer passes between build numbers.
# Subtitle replay: the shape now includes the replay case file bundled into
# both unit-test targets (see BUILD_SPECS above); nothing else moved.
APPLE_PROJECT_SHAPE = "885d82b29a1931e7280dc9efe521ef905e9f2d0c290d3c333d24be8866246464"
APPLE_BUILD_COUNTER = re.compile(rb'(?m)^(    CURRENT_PROJECT_VERSION: ")[1-9][0-9]*(")$')


def reviewed_build_spec(path, data):
    if path == 'Makefile':
        try:
            recipe_pins.require_reviewed_makefile(data, recipe_pins.NATIVE_RULES)
        except ReceiptError:
            return False
        return True
    if hashlib.sha256(data).hexdigest() == BUILD_SPECS[path]:
        return True
    if path != 'clients/apple/project.yml':
        return False
    normalized, count = APPLE_BUILD_COUNTER.subn(rb'\g<1>0\g<2>', data)
    return count == 1 and hashlib.sha256(normalized).hexdigest() == APPLE_PROJECT_SHAPE


def build_specs(commit, family):
    """Only the reviewed deterministic producers define this input closure."""
    if family == 'tv_navigation':
        # The journey runner's reviewed versions are recorded with its cases.
        case_build_specs(commit)
        return
    for path in FAMILY_SPECS[family]:
        data = subprocess.check_output(['git', 'show', commit + ':' + path], timeout=10)
        require(reviewed_build_spec(path, data),
                'Unreviewed native build specification: ' + path)


@functools.lru_cache(maxsize=1 << 17)
def is_input(path, patterns, ancestors=False):
    """Depends on its arguments only: one plan asks it for every file of every origin."""
    return any(matches_input(path, pattern) or (ancestors and pattern.startswith(path + '/'))
               for pattern in patterns)


def regular_inputs(commit, family):
    patterns = tuple(INPUTS[family])
    for row in git('ls-tree', '-r', '-z', commit).split('\0'):
        if not row:
            continue
        header, path = row.split('\t', 1)
        mode, kind, _ = header.split()
        # Also reject symlink/gitlink ancestors of a selected subtree: replacing
        # clients/apple itself with a link must not make its inputs disappear.
        if is_input(path, patterns, ancestors=True):
            require(mode in ('100644', '100755') and kind == 'blob',
                    'Native input closure contains a symlink/submodule: ' + path)


def project_sources_exist(commit):
    """Every path project.yml names, or `xcodegen generate` and the build fail.

    That includes the unit tests' fixtures, whose contents are no journey input.
    """
    files = {row.split('\t', 1)[1] for row in git('ls-tree', '-r', '-z', commit).split('\0') if row}
    folders = {str(parent) for path in files for parent in PurePosixPath(path).parents}
    named = re.findall(r'(?m)^ +- path: (\S+)', show(commit, journeys.PROJECT).decode())
    require(named, 'Native project names no sources')
    for path in named:
        path = posixpath.normpath('clients/apple/' + path)
        require(path in files or path in folders, 'Native project source is missing: ' + path)


def unchanged(commit, current, family):
    for source in (commit, current):
        build_specs(source, family)
        regular_inputs(source, family)
    if family == 'tv_navigation':
        project_sources_exist(current)
    row = {'inputs': INPUTS[family]}
    return input_digest(commit, row) == input_digest(current, row)


@functools.lru_cache(maxsize=None)
def full_source_digest(commit):
    """Reproduce schema-1 path+NUL+file-content hash from clean Git blobs.

    Submodules and symlinks cannot be reconstructed as that producer's ordinary
    worktree files with certainty and therefore withhold reuse. Closure hashes
    independently bind file modes, names, removals and additions.
    """
    entries = []
    for row in git('ls-tree', '-r', '-z', commit).split('\0'):
        if not row:
            continue
        header, path = row.split('\t', 1)
        mode, kind, oid = header.split()
        require(mode in ('100644', '100755') and kind == 'blob',
                'Legacy full-tree proof cannot resolve symlinks/submodules')
        entries.append((path, oid))
    require(len(entries) <= MAX_MEMBERS, 'Source file bound exceeded')
    digest, total = hashlib.sha256(), 0
    with subprocess.Popen(['git', 'cat-file', '--batch'], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE) as process:
        try:
            for path, oid in sorted(entries):
                process.stdin.write((oid + '\n').encode())
                process.stdin.flush()
                header = process.stdout.readline(128).decode().split()
                require(len(header) == 3 and header[:2] == [oid, 'blob'], 'Invalid source blob')
                size = int(header[2])
                require(0 <= size <= MAX_SOURCE - total, 'Source byte bound exceeded')
                total += size
                digest.update(path.encode())
                digest.update(b'\0')
                remaining = size
                while remaining:
                    chunk = process.stdout.read(min(remaining, 1024 * 1024))
                    require(chunk, 'Truncated source blob')
                    digest.update(chunk)
                    remaining -= len(chunk)
                require(process.stdout.read(1) == b'\n', 'Invalid source blob framing')
        finally:
            process.stdin.close()
            process.stdout.close()
            process.wait(timeout=10)
    return digest.hexdigest()


class PublicRedirect(urllib.request.HTTPRedirectHandler):
    """Artifact redirects may be signed; repository credentials never follow."""
    def redirect_request(self, request, fp, code, msg, headers, newurl):
        parsed = urllib.parse.urlsplit(newurl)
        require(parsed.scheme in ('https', 'http') and parsed.hostname
                and not parsed.username and not parsed.password and not parsed.fragment,
                'Unsafe artifact redirect')
        # Do not use the parent's copied request headers, even for the same host.
        return urllib.request.Request(newurl, headers={'Accept': 'application/octet-stream'})


def safe_storage():
    require(all(not parent.is_symlink() for parent in (REPORT, *REPORT.parents)),
            'Receipt storage symlink')


def download(api, artifact):
    """Stream into task-local storage; do not load/extract large bundles."""
    size = artifact['size_in_bytes']
    require(type(size) is int and 0 < size <= MAX_ARCHIVE, 'Artifact size outside bound')
    ident = positive(artifact['id'])
    url = api.root + f'/actions/artifacts/{ident}/zip'
    request = urllib.request.Request(url, headers={'Authorization': 'token ' + api.token})
    opener = urllib.request.build_opener(PublicRedirect())
    # Explicit local directory avoids unowned system-temp evidence/cache files.
    directory = REPORT.parent / 'downloads'
    safe_storage()
    require(not directory.is_symlink(), 'Artifact directory symlink')
    directory.mkdir(parents=True, exist_ok=True)
    result = tempfile.TemporaryFile(dir=directory)
    try:
        with opener.open(request, timeout=30) as response:
            total = 0
            while True:
                chunk = response.read(min(1024 * 1024, MAX_ARCHIVE + 1 - total))
                if not chunk:
                    break
                total += len(chunk)
                require(total <= MAX_ARCHIVE, 'Artifact download exceeds bound')
                result.write(chunk)
        require(total == size, 'Artifact download size mismatch')
        result.seek(0)
        return result
    except (OSError, http.client.HTTPException) as error:
        result.close()
        raise ReceiptError('Artifact download unavailable: ' + type(error).__name__) from None
    except BaseException:
        result.close()
        raise


def archive_member(stream, name, maximum=4 * 1024 * 1024):
    with zipfile.ZipFile(stream) as archive:
        members = archive.infolist()
        require(0 < len(members) <= MAX_MEMBERS, 'Archive member bound exceeded')
        names, expanded = set(), 0
        for member in members:
            path = PurePosixPath(member.filename)
            require(member.filename not in names and not path.is_absolute()
                    and '..' not in path.parts and '\\' not in member.filename,
                    'Unsafe or duplicate archive member')
            names.add(member.filename)
            expanded += member.file_size
            require(expanded <= MAX_EXPANDED and not member.flag_bits & 1,
                    'Archive expansion/encryption bound exceeded')
        require(name in names, 'Original receipt member unavailable')
        member = archive.getinfo(name)
        require(not member.is_dir() and member.file_size <= maximum,
                'Receipt member exceeds bound')
        return archive.read(member)  # CRC checked; never extract any artifact path.


def required_tests(commit):
    source = git('show', commit + ':scripts/apple-tv-navigation-test')
    tree = ast.parse(source)
    values = [ast.literal_eval(node.value) for node in tree.body
              if isinstance(node, ast.Assign) and any(isinstance(target, ast.Name)
                    and target.id == 'REQUIRED' for target in node.targets)]
    require(len(values) == 1 and isinstance(values[0], list) and values[0]
            and len(values[0]) == len(set(values[0]))
            and all(isinstance(value, str) for value in values[0]), 'Invalid required native suite')
    return values[0]


def verify_tv(receipt, commit):
    required = required_tests(commit)
    require(receipt.get('schema') == 1 and receipt.get('source_sha') == commit
            and receipt.get('source_dirty') is False
            and receipt.get('source_tree_sha256') == full_source_digest(commit),
            'Original native source snapshot mismatch')
    require(receipt.get('required_tests') == receipt.get('selected_tests') == required
            and receipt.get('status') == 'passed' and receipt.get('native_suite_complete') is True
            and receipt.get('xcode') == XCODE and receipt.get('runtime') == RUNTIME,
            'Native suite completeness/toolchain mismatch')
    summary = receipt.get('test_summary', {})
    require(summary.get('passedTests') == len(required) and summary.get('failedTests') == 0
            and summary.get('skippedTests') == 0, 'Incomplete executed native summary')
    command = receipt.get('command', [])
    require(isinstance(command, list) and command[:2] == ['xcodebuild', 'test']
            and [item for item in command if item.startswith('-only-testing:')] ==
            ['-only-testing:plurx-tvOSUITests/' + test for test in required],
            'Native executed selection mismatch')


def verify_desktop(data):
    log = data.decode('utf-8')
    # XCTest summary, not Swift Testing's trailing zero-test compatibility line.
    require("Test Suite 'All tests' passed" in log
            and re.search(r'Executed [1-9][0-9]* tests?, with 0 failures \(0 unexpected\)', log)
            and not re.search(r"Test (?:Suite|Case) .* failed", log),
            'Original desktop native test completion unavailable')


def ancestor(commit, current):
    return subprocess.run(['git', 'merge-base', '--is-ancestor', commit, current],
                          stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=10).returncode == 0


def bind_dispatch(api, run, repository):
    """Bind a dispatched ci.yml run to the one promotion it qualified.

    A dispatch has no pull request of its own: its inputs name one, and the
    `scope` job the Apple job needs has already proved them against the live
    branch. Here they must still agree with the run's own source and ref, with
    the pull request as the forge records it, and with a base in its history.
    """
    require(run.get('trigger_event') == 'workflow_dispatch' and run.get('event') in ('', 'workflow_dispatch')
            and run.get('workflow_id') == 'ci.yml' and isinstance(run.get('event_payload'), str),
            'Origin run is not a dispatched qualification')
    event = bounded_json(run['event_payload'].encode())
    require(isinstance(event, dict) and isinstance(event.get('inputs'), dict), 'Qualification has no inputs')
    inputs, commit = event['inputs'], run['commit_sha']
    require(event['repository']['id'] == run['repository']['id'] == repository
            and event['repository']['full_name'] == run['repository']['full_name']
            and event['workflow'] in ('.forgejo/workflows/ci.yml', '.github/workflows/ci.yml'),
            'Qualification repository/workflow mismatch')
    number, base = inputs.get('promotion_pr'), inputs.get('promotion_base_sha')
    require(isinstance(number, str) and re.fullmatch(r'[1-9][0-9]{0,8}', number),
            'Qualification names no promotion pull request')
    require(isinstance(commit, str) and inputs.get('promotion_head_sha') == commit,
            'Qualification head differs from its source')
    require(isinstance(base, str) and re.fullmatch(r'[0-9a-f]{40}', base)
            and commit_available(commit) and commit_available(base) and ancestor(base, commit),
            'Qualification base is not in its source')
    pull = api.get(f'/pulls/{number}')
    head, ref = pull['head'], event['ref']
    require(pull['number'] == int(number) and pull['base']['ref'] == 'main'
            and head['repo']['id'] == pull['base']['repo']['id'] == repository,
            'Qualification pull request is not a same-repository main promotion')
    # The forge renames a merged pull request's head once its branch is deleted.
    gone = pull['merged'] is True and head['ref'] == f'refs/pull/{number}/head'
    require(isinstance(ref, str) and ref.startswith('refs/heads/')
            and (gone or ref == 'refs/heads/' + head['ref']), 'Qualification ran on another branch')
    return int(number), pull


def qualification_log(api, job):
    request = urllib.request.Request(api.root + f'/actions/jobs/{positive(job)}/logs',
                                     headers={'Authorization': 'token ' + api.token})
    try:
        with api.opener.open(request, timeout=30) as response:
            data = response.read(MAX_CI_LOG + 1)
    except (OSError, http.client.HTTPException) as error:
        raise ReceiptError('Qualification log unavailable: ' + type(error).__name__) from None
    require(len(data) <= MAX_CI_LOG, 'Qualification log exceeds bound')
    return data


def origin(api, artifact, scope, current, current_run, *, tv_cases=False):
    rid = positive(artifact['run_id'])
    require((current_run is None or rid < current_run) and artifact.get('expired') is False,
            'Expired/current/future origin')
    run = api.get(f'/actions/runs/{rid}')
    require(run['id'] == rid and run['repository']['id'] == scope['repository'], 'Foreign origin run')
    qualification = run.get('trigger_event') == 'workflow_dispatch' and run.get('workflow_id') == 'ci.yml'
    pull = None
    if qualification:
        number, pull = bind_dispatch(api, run, scope['repository'])
        old_scope = {'repository': scope['repository'], 'pr': number}
    else:
        require(run.get('event') == 'pull_request', 'Origin run is not a pull request')
        require(isinstance(run.get('event_payload'), str), 'Origin run lacks a PR event payload')
        event = bounded_json(run['event_payload'].encode())
        require(isinstance(event, dict) and type(event.get('number')) is int,
                'Origin PR event lacks an integer pull request number')
        old_scope = {'repository': scope['repository'], 'pr': positive(event['number'])}
        bind_event(run, old_scope)
    commit = run['commit_sha']
    require(commit_available(commit), 'Origin source unavailable')
    require(ancestor(commit, current), 'Origin source is not an ancestor')
    if old_scope['pr'] != scope['pr']:
        pull = pull or api.get(f"/pulls/{old_scope['pr']}")
        require(pull['merged'] is True and pull['state'] == 'closed'
                and pull['head']['sha'] == commit
                and pull['head']['repo']['id'] == pull['base']['repo']['id'] == scope['repository']
                and pull['base']['ref'] == 'main', 'Cross-PR origin was not merged from this source')
        merged = pull['merge_commit_sha']
        require(commit_available(merged) and ancestor(merged, current), 'Origin merge is not an ancestor')
    (ci_producer if qualification else producer)(commit, current)
    jobs = api.pages(f'/actions/runs/{rid}/jobs')
    jobs = [job for job in jobs if job['name'] == (CI_JOB if qualification else JOB)]
    require(len(jobs) == 1, 'Ambiguous original native job')
    job = jobs[0]
    require(job['run_id'] == rid and job['repo_id'] == scope['repository']
            and job['attempt'] == 1 and (terminal_status(job) == 'success'
                or (tv_cases and artifact['name'].startswith('tv-navigation-')
                    and terminal_status(job) == 'failure'))
            and job['runs_on'] in ((RUNS_ON, CI_RUNS_ON) if qualification else (RUNS_ON,)),
            'Original native job did not pass its environment contract')
    name = artifact['name']
    require(name in (f'tv-navigation-{rid}-1', f'desktop-macos-check-{rid}-1'), 'Misnamed original artifact')
    log = (qualification_log(api, job['id']) if qualification
           else api.bytes(f"/actions/jobs/{positive(job['id'])}/logs")).decode()
    # A pull request checkout fetches the commit by name. A branch checkout with
    # full history does not, so there the commit it reports checking out counts.
    checkout = (len(re.findall(rf'(?m)^(?:\S+ )?\[command\]\S*git log -1 --format=%H\n(?:\S+ )?{commit}$', log)) == 1
                if qualification else commit + f":refs/remotes/pull/{old_scope['pr']}/head" in log)
    require(checkout and log.count(f'Artifact {name} has been successfully uploaded!') == 1
            and 'Xcode 27.3' in log and 'Build version 27C47' in log,
            'Original checkout/toolchain/publication proof unavailable')
    return {'repository': scope['repository'], 'pr': old_scope['pr'], 'run': rid,
            'workflow': 'ci.yml' if qualification else 'main-fast-lane.yml',
            'job': job['id'], 'attempt': 1, 'commit': commit, 'artifact': artifact['id'],
            'artifact_name': name, 'environment_contract': {'runs_on': job['runs_on'], 'xcode': XCODE}}


def native_artifacts(api, current_run):
    """Bound discovery work; incomplete history never discards found evidence.

    API ordering can affect which positives are found, but cannot authenticate
    one: adopt independently checks every candidate's original run and source.
    """
    candidates, seen = [], set()
    for page in range(1, MAX_ARTIFACT_PAGES + 1):
        try:
            batch = api.get('/actions/artifacts', {'page': page, 'limit': 50})
            require(isinstance(batch, list) and len(batch) <= 50, 'Invalid artifact pagination')
        except IntegrityError:
            raise
        except UNADOPTABLE_NATIVE as error:
            print(f'Native history page unavailable — {reason(error)}; retaining found candidates')
            break
        for artifact in batch:
            if not isinstance(artifact, dict):
                continue
            name, rid, ident = artifact.get('name'), artifact.get('run_id'), artifact.get('id')
            if (isinstance(name, str) and re.fullmatch(
                    r'(?:tv-navigation|desktop-macos-check)-[1-9][0-9]*-1', name)
                    and type(rid) is int and 0 < rid < current_run
                    and type(ident) is int and ident > 0 and ident not in seen
                    and artifact.get('expired') is False):
                candidates.append(artifact)
                seen.add(ident)
                if len(candidates) == MAX_CANDIDATES:
                    return candidates
        if len(batch) < 50:
            break
    return candidates


def out_of_time():
    if DEADLINE is None or time.monotonic() < DEADLINE:
        return False
    print('Native evidence search reached its time limit; what is left stays due')
    return True


def remember_reads(api):
    """The two adoption passes read the same origins; ask the forge once."""
    read, seen = api.bytes, {}

    def remembered(path, query=None):
        key = path, tuple(sorted((query or {}).items()))
        if key not in seen:
            seen[key] = read(path, query)
        return seen[key]
    api.bytes = remembered


def reusable_families(commit, current):
    """What this source might supply, by one diff: saves requests, proves nothing."""
    changed = [path for path in git('diff', '--name-only', '--no-renames', '-z', commit, current).split('\0') if path]
    families = [family for family, patterns in INPUTS.items()
                if not any(is_input(path, tuple(patterns)) for path in changed)]
    if 'tv_navigation' in families:
        return families
    # Some journeys' passes may still stand when the whole family's do not.
    changed = [path for path in changed if is_input(path, tuple(JOURNEY_INPUTS))]
    reviewed = {*FIXTURE_TRANSITIONS, 'Makefile', journeys.RUNNER, CASE_TRANSCRIPT}
    if all(path in reviewed or journeys.is_swift(path) for path in changed):
        try:
            if any(journeys.is_swift(path) for path in changed):
                case_input_compatibility(commit, current)
            families.insert(0, 'tv_navigation')
        except UNADOPTABLE_NATIVE as error:
            print(f'Own source {commit[:12]}: no journey kept — {reason(error)}')
    else:
        print(f'Own source {commit[:12]}: no journey kept — build inputs changed')
    return families


def own_artifacts(api, scope, current, run_id):
    """Uploads of this pull request's own earlier runs, looked up by name.

    `native_artifacts` sees only the newest uploads of the whole repository.
    Like it, this finds candidates and authenticates none of them.
    """
    found, names = [], {'tv_navigation': 'tv-navigation', 'desktop_macos': 'desktop-macos-check'}
    try:
        head = api.get(f"/pulls/{scope['pr']}")['head']['ref']
        require(isinstance(head, str) and re.fullmatch(r'[A-Za-z0-9._/-]+', head), 'Unusable head branch name')
        runs = {}
        for ref, workflow in ((f'refs/heads/{head}', 'ci.yml'),
                              (f"refs/pull/{scope['pr']}/head", 'main-fast-lane.yml')):
            batch = api.get('/actions/runs', {'ref': ref, 'workflow_id': workflow, 'page': 1, 'limit': 50})
            for run in batch['workflow_runs']:
                if type(run.get('id')) is int and 0 < run['id'] < run_id:
                    runs[run['id']] = run['commit_sha']
        families, uploaded, looked = {}, 0, 0
        for rid in sorted(runs, reverse=True):
            commit = runs[rid]
            if commit not in families:
                families[commit] = (reusable_families(commit, current)
                                    if commit_available(commit) and ancestor(commit, current) else [])
            # Most runs of a branch never had an Apple job: only those that
            # uploaded something count towards the run bound.
            if uploaded == MAX_OWN_RUNS or looked >= MAX_OWN_LOOKUPS or out_of_time():
                break
            before = len(found)
            for family in families[commit]:
                looked += 1
                name = f'{names[family]}-{rid}-1'
                rows = api.get('/actions/artifacts', {'name': name, 'page': 1, 'limit': 50})
                require(isinstance(rows, list), 'Invalid artifact lookup')
                found += [row for row in rows if isinstance(row, dict) and row.get('name') == name
                          and row.get('run_id') == rid and type(row.get('id')) is int
                          and row.get('expired') is False][:1]
            uploaded += len(found) > before
    except IntegrityError:
        raise
    except UNADOPTABLE_NATIVE as error:
        print(f'Own native history incomplete — {reason(error)}; retaining found candidates')
    return found


def discover_artifacts(api, scope, current, run_id):
    remember_reads(api)
    artifacts = {row['id']: row for row in own_artifacts(api, scope, current, run_id)}
    for row in native_artifacts(api, run_id):
        artifacts.setdefault(row['id'], row)
    return list(artifacts.values())


def adopt(api, scope, current, run_id, artifacts, families=tuple(INPUTS)):
    adopted = {}
    candidates = [item for item in artifacts if re.fullmatch(
        r'(?:tv-navigation|desktop-macos-check)-[1-9][0-9]*-1', str(item.get('name', '')))]
    candidates.sort(key=lambda item: item.get('run_id', 0), reverse=True)
    for artifact in candidates[:MAX_ORIGINS]:
        family = 'tv_navigation' if artifact['name'].startswith('tv-navigation-') else 'desktop_macos'
        if family in adopted or family not in families:
            continue
        if out_of_time():
            break
        try:
            record = origin(api, artifact, scope, current, run_id)
            require(unchanged(record['commit'], current, family), 'Native input closure changed')
            with download(api, artifact) as stream:
                data = archive_member(stream, 'receipt.json' if family == 'tv_navigation' else 'desktop-macos-check.log')
                receipt = bounded_json(data) if family == 'tv_navigation' else None
                if receipt and receipt.get('schema') == 2:
                    stream.seek(0)
                    raw_log = archive_member(stream, 'xcodebuild.log', 32 * 1024 * 1024)
                    verify_tv_suite(receipt, raw_log.decode('utf-8'), record['commit'])
                elif family == 'tv_navigation':
                    verify_tv(receipt, record['commit'])
            if family == 'tv_navigation':
                record['environment_contract']['runtime'] = RUNTIME
            else:
                verify_desktop(data)
            # A TV original artifact requires apple scope, whose reviewed job
            # runs apple-build before the journeys (a qualification builds the
            # same two apps in apple-test instead). A desktop original XCTest
            # log requires desktop-macos-check, including the required arm64 build.
            # Adopted jobs emit no TV original artifact and no desktop XCTest
            # summary, so adoption records cannot become original evidence.
            build = 'make apple-test' if record.get('workflow') == 'ci.yml' else 'make apple-build'
            operations = ([build, 'make apple-tv-navigation-test']
                          if family == 'tv_navigation' else ['make desktop-macos-check'])
            adopted[family] = {**record, 'disposition': 'adopted', 'operations': operations,
                'original_member_sha256': hashlib.sha256(data).hexdigest(),
                'inputs': INPUTS[family],
                'input_digest': input_digest(record['commit'], {'inputs': INPUTS[family]})}
            print(f"Adopted {family}: original run {record['run']} job {record['job']} source {record['commit']}")
        except IntegrityError:
            raise
        except UNADOPTABLE_NATIVE as error:
            print(f"Native artifact {artifact.get('id')}: not adopted — {reason(error)}; builds and tests remain due")
    return adopted


# Exact reviewed byte pairs preserve earlier successful assertions. The
# affected journeys remain due whenever their fixture moves across a pair.
HISTORICAL_FIXTURE_INVALIDATIONS = {
    'TVLiveNavigationTests/testLiveFullscreenRevealMoreReportAndBackRetainSession',
    'TVMeridianNavigationTests/testPanelOwnsNativeFocusAndBackPreservesLibraryRoute',
}
FIXTURE_TRANSITIONS = {
    'clients/apple/UITests/TVNavigationTestCase.swift': {
        ('5d25989409706e2e7b82c3c563f44313b2a020deddbad98f3d2def80fd3106d8',
         '87ebaaf6158e6114cdb939ba66c00fa05303a336c4f86e71afd50a2174a3f21e'):
            HISTORICAL_FIXTURE_INVALIDATIONS,
    },
    'clients/apple/UITests/TVLiveNavigationTests.swift': {
        ('464293ad77eaabb18cd3e53eddfb0e99a44b8e8da20b07bfe1a83e209f373873',
         'ee78be532ccdd614ec4acd108b4191345b817f065d332de6ffa68cd768956846'):
            HISTORICAL_FIXTURE_INVALIDATIONS,
        ('94f6780e4f74ca7d54d055e4941667310f97d4399448613522fea91eb99de064',
         '262c0ce08352fa66582aeaa926f6cb47e8dae7311e904004677ca1c7e76e1371'):
            {'TVLiveNavigationTests/testGuide77ChannelsKeepsNativeFocusVisibleAndResponsive'},
    },
    'clients/apple/UITests/TVSharedPlaybackNavigationTests.swift': {
        ('9a8e7ec7e19c1a3a83a10fdaa743f25584a981bebf6fe0121be1e2b4105dbc4f',
         '9530e646d9b979b1b9455aca7b324be1993c402ac23e775ee9384394d0cc113e'):
            {'TVSharedPlaybackNavigationTests/testSharedPlaybackRevealQualityReportAndBackRetainSession'},
    },
    'clients/apple/UITests/TVPlaybackNavigationTests.swift': {
        ('0e90a830af9e5705b7e2f1ea615ea0e9ff96686e43f03e57059cb842da68cde7',
         '92651eb74d6cf48769e29b92d048747dbbc6e5eb80c3d3f655be071609a369d1'):
            {'TVPlaybackNavigationTests/testLocalMovieTimelineHoldKeepsPreviewMovingUntilRelease'},
    },
    # Only the named journey's setup changed: it waits for the Recordings page.
    'clients/apple/UITests/TVDvrNavigationTests.swift': {
        ('2bcb2447d383d603a06789a1d1ca1c51b032df084a695580a225b514f2fae3d6',
         '7313596ee00e44aa7de3db8fa0407c9f0979a86cba89a08327eaa157b2e16761'):
            {'TVDvrNavigationTests/testRuleOptionsTakeFocusFromAPressMadeWhileTheyOpen'},
    },
}
# Reviewed schema-2 runner; changes require another explicit producer review.
# The current producer selects the standard simulator for the active SDK.
CASE_PRE_TIMEOUT_RUNNER_SHA256 = '834944f7ee9e7d235a921a604b4bb150e158b3ca4c169b0cd21d096278f2dbd9'
# The same suite, selection, and simulator; reconcile named XCTest timeout
# records alongside ordinary events using the pinned transcript parser.
# This digest leaves out the runner's REQUIRED list (runner_digest): adding a
# journey does not change how the others are selected, run or recorded.
# 2027-01-01: the runner also saves samples of a frozen app and its crash
# reports. Selection, commands, outcomes and receipt checks are unchanged, but
# passes of the runner before it are not carried over: no transition names it.
CASE_RUNNER_SHA256 = '6243ce572b2f81e0790c84e8e057d11476005f86c94ab5d9cb4f85c9ed7a80c9'
CASE_TIMEOUT_TRANSCRIPT_SHA256 = '9f7e17957a8f0166093a3a95b55c6007b527e165754effee92d93b20c52f6ef7'
CASE_TRANSCRIPT_SHA256 = '31e86fd3fcf09375c4b49c7b9de0fed02ab63ec2b68e4516d8cf98e619bb5aff'
# PR #2449 changes the tvOS journey target's help marker, without changing
# its command. This exact forward transition is only for original TV cases.
CASE_MAKEFILE_TRANSITION = (
    '8a5eeb0253926025b1293eec3b110dc57180a1a94579800afc8969f2daed73e4',
    'c8b7851f5f11a164e6d50dd7e34c2a9cc6ccfe349c7de23c65f88f18a4196c07',
)


def show(commit, path):
    return subprocess.check_output(['git', 'show', commit + ':' + path], timeout=10)


def runner_digest(data):
    """The runner's reviewed identity: its bytes without the journey list."""
    whole = hashlib.sha256(data).hexdigest()
    if whole in (BUILD_SPECS[journeys.RUNNER], CASE_PRE_TIMEOUT_RUNNER_SHA256):
        return whole  # earlier versions, reviewed whole
    try:
        return hashlib.sha256(journeys.runner_shape(data)).hexdigest()
    except (ValueError, SyntaxError):
        return whole


def journey_files(commit):
    regular_inputs(commit, 'tv_navigation')
    tree = {}
    for row in git('ls-tree', '-r', '-z', commit).split('\0'):
        if row:
            header, path = row.split('\t', 1)
            if is_input(path, tuple(JOURNEY_INPUTS)):
                tree[path] = tuple(header.split())
    return tree


def swift_change(path, commit, current, old, now):
    """The journeys one changed Swift file makes due; refuses when that is unknown."""
    before, after = (show(source, path) if path in tree else None
                     for source, tree in ((commit, old), (current, now)))
    pair = tuple(hashlib.sha256(data or b'').hexdigest() for data in (before, after))
    if pair in FIXTURE_TRANSITIONS.get(path, {}):
        return FIXTURE_TRANSITIONS[path][pair]
    if journeys.same_program(before, after):
        return set()

    def other_ui_tests():
        for source, tree in ((commit, old), (current, now)):
            for other in tree:
                if other != path and other.startswith('clients/apple/UITests/') and other.endswith('.swift'):
                    yield show(source, other)

    name = journeys.changed_class(path, before, after, other_ui_tests)
    require(name, 'Native input changed outside reviewed transitions: ' + path)
    return {test for test in required_tests(commit) if test.startswith(name + '/')}


def case_input_compatibility(commit, current):
    """The journeys whose earlier passes a change of inputs makes due.

    Refuses when any difference could reach a journey this cannot name.
    """
    old, now = journey_files(commit), journey_files(current)
    # The new runner's parser is checked against its reviewed hash below.
    # Earlier producers had no parser import and omit that path by design.
    changed = sorted(path for path in (old.keys() | now.keys()) - {CASE_TRANSCRIPT}
                     if old.get(path) != now.get(path))
    require(all(path in old and path in now or journeys.is_swift(path) for path in changed),
            'Native input names changed')
    runner = {
        (BUILD_SPECS[journeys.RUNNER], CASE_PRE_TIMEOUT_RUNNER_SHA256),
        (BUILD_SPECS[journeys.RUNNER], CASE_RUNNER_SHA256),
        (CASE_PRE_TIMEOUT_RUNNER_SHA256, CASE_RUNNER_SHA256),
        (CASE_RUNNER_SHA256, CASE_RUNNER_SHA256),
    }
    invalidated, reviewed_makefile_change = set(), False
    for path in changed:
        require(path not in old or path not in now or old[path][:2] == now[path][:2],
                'Native input changed outside reviewed transitions: ' + path)
        if journeys.is_swift(path):
            invalidated |= swift_change(path, commit, current, old, now)
        elif path == journeys.RUNNER:
            pair = tuple(runner_digest(show(source, path)) for source in (commit, current))
            require(pair in runner, 'Unreviewed native input transition: ' + path)
        elif path == 'Makefile':
            before, after = show(commit, path), show(current, path)
            if (hashlib.sha256(before).hexdigest(), hashlib.sha256(after).hexdigest()) == CASE_MAKEFILE_TRANSITION:
                reviewed_makefile_change = True
            else:
                # Every protected recipe and every global line, whose reviewed
                # pins case_build_specs checks for both commits below.
                require(recipe_pins.makefile_slices(before) == recipe_pins.makefile_slices(after),
                        'Unreviewed native input transition: ' + path)
        else:
            raise ReceiptError('Native input changed outside reviewed transitions: ' + path)
    for source, tree in zip((commit, current), (old, now)):
        uses_transcript = case_build_specs(
            source, allow_previous_makefile=source == commit and reviewed_makefile_change)
        require((CASE_TRANSCRIPT in tree) == uses_transcript, 'Native transcript parser and runner do not match')
    return invalidated


def case_build_specs(commit, *, allow_previous_makefile=False):
    """Verify the native producer and report whether it uses the pinned parser."""
    uses_transcript = False
    for path in FAMILY_SPECS['tv_navigation']:
        data = subprocess.check_output(['git', 'show', commit + ':' + path], timeout=10)
        if path == 'Makefile' and allow_previous_makefile:
            require(hashlib.sha256(data).hexdigest() == CASE_MAKEFILE_TRANSITION[0],
                    'Unreviewed previous native Makefile')
            continue
        if path == 'scripts/apple-tv-navigation-test':
            digest = runner_digest(data)
            if digest == CASE_RUNNER_SHA256:
                parser = subprocess.check_output(['git', 'show', commit + ':' + CASE_TRANSCRIPT], timeout=10)
                require(hashlib.sha256(parser).hexdigest() in
                        {CASE_TIMEOUT_TRANSCRIPT_SHA256, CASE_TRANSCRIPT_SHA256},
                        'Unreviewed native transcript parser')
                uses_transcript = True
                continue
            if digest == CASE_PRE_TIMEOUT_RUNNER_SHA256:
                continue
        require(reviewed_build_spec(path, data), 'Unreviewed native build specification: ' + path)
    return uses_transcript


def case_outcomes(log, selected):
    try:
        return case_events(log, selected)
    except ValueError as error:
        raise ReceiptError(str(error)) from error


def verify_tv_cases(receipt, log, commit):
    required = required_tests(commit)
    selected = receipt.get('selected_tests')
    require(type(receipt.get('schema')) is int and receipt['schema'] in (1, 2)
            and receipt.get('source_sha') == commit
            and receipt.get('source_dirty') is False
            and receipt.get('source_tree_sha256') == full_source_digest(commit)
            and receipt.get('required_tests') == required
            and isinstance(selected, list) and selected and len(selected) == len(set(selected))
            and all(test in required for test in selected)
            and receipt.get('status') in ('passed', 'failed')
            and receipt.get('xcode') == XCODE and receipt.get('runtime') == RUNTIME,
            'Native case source/selection/toolchain mismatch')
    command = receipt.get('command', [])
    require(isinstance(command, list) and command[:2] == ['xcodebuild', 'test']
            and all(isinstance(item, str) for item in command)
            and [item for item in command if item.startswith('-only-testing:')] ==
            ['-only-testing:plurx-tvOSUITests/' + test for test in selected],
            'Native case command selection mismatch')
    if receipt['schema'] == 1:
        # This reviewed producer's failed branch lacks an end-snapshot field.
        # Its initial full Git snapshot, immutable CI checkout, pinned script,
        # original job and archived raw output are the legacy trust boundary.
        digest = hashlib.sha256(subprocess.check_output(
            ['git', 'show', commit + ':scripts/apple-tv-navigation-test'], timeout=10)).hexdigest()
        require(digest == BUILD_SPECS['scripts/apple-tv-navigation-test'] and selected == required,
                'Unsupported legacy native case producer')
    else:
        require(receipt.get('source_unchanged') is True
                and receipt.get('finished_source') == {
                    'sha': commit, 'dirty': False, 'tree_sha256': receipt['source_tree_sha256']},
                'Native case end-source proof unavailable')
    outcomes, interruptions = case_outcomes(log, selected)
    require(receipt['schema'] == 2 or not interruptions,
            'Legacy native receipt cannot prove a named timeout or termination')
    summary = receipt.get('test_summary', {})
    require(all(type(summary.get(field)) is int and summary[field] == list(outcomes.values()).count(value)
                for field, value in (('passedTests', 'passed'), ('failedTests', 'failed'), ('skippedTests', 'skipped'))),
            'Native named outcomes and summary disagree')
    require(summary_matches_timeouts(summary, interruptions),
            'Native interruption identity differs from result summary')
    if receipt['schema'] == 2 and receipt.get('case_results') != outcomes:
        # Earlier producers discarded the entire inventory on these specific
        # interruptions. Recover only from a pinned producer whose parser
        # lacked that event, with independent transcript and summary agreement.
        require(receipt.get('case_results') == {} and receipt['status'] == 'failed'
                and receipt.get('error') == 'Native named outcomes and result summary disagree'
                and bool(interruptions), 'Native case inventory differs from original log')
        data = subprocess.check_output(['git', 'show', commit + ':scripts/apple-tv-navigation-test'], timeout=10)
        runner = runner_digest(data)
        termination = None in interruptions.values()
        compatible = runner == CASE_PRE_TIMEOUT_RUNNER_SHA256 and not termination
        if runner == CASE_RUNNER_SHA256 and termination:
            parser = subprocess.check_output(['git', 'show', commit + ':' + CASE_TRANSCRIPT], timeout=10)
            compatible = hashlib.sha256(parser).hexdigest() == CASE_TIMEOUT_TRANSCRIPT_SHA256
        require(compatible,
                'Unsupported producer with a missing native case inventory')
    if receipt['status'] == 'passed':
        require(set(outcomes) == set(selected) and set(outcomes.values()) == {'passed'},
                'Native success omitted selected cases')
    return {test for test, outcome in outcomes.items() if outcome == 'passed'}


def verify_tv_suite(receipt, log, commit):
    """A schema-2 run stands in for the whole suite only if it ran all of it."""
    required = required_tests(commit)
    require(receipt.get('status') == 'passed' and receipt.get('native_suite_complete') is True
            and receipt.get('selected_tests') == required and receipt.get('retained_passes') == {}
            and verify_tv_cases(receipt, log, commit) == set(required),
            'Original native run did not pass the whole suite itself')


def adopt_tv_cases(api, scope, current, run_id, artifacts):
    passes, required = {}, required_tests(current)
    for artifact in sorted(artifacts, key=lambda item: item.get('run_id', 0), reverse=True)[:MAX_ORIGINS]:
        if set(required) <= passes.keys():
            break  # nothing older can add a journey
        if out_of_time():
            break
        if not re.fullmatch(r'tv-navigation-[1-9][0-9]*-1', str(artifact.get('name', ''))):
            continue
        try:
            record = origin(api, artifact, scope, current, run_id, tv_cases=True)
            invalidated = case_input_compatibility(record['commit'], current)
            with download(api, artifact) as stream:
                data = archive_member(stream, 'receipt.json')
                stream.seek(0)
                raw_log = archive_member(stream, 'xcodebuild.log', 32 * 1024 * 1024)
            tests = verify_tv_cases(bounded_json(data), raw_log.decode('utf-8'), record['commit'])
            evidence = {**record, 'environment_contract': {**record['environment_contract'], 'runtime': RUNTIME},
                        'receipt_sha256': hashlib.sha256(data).hexdigest(),
                        'log_sha256': hashlib.sha256(raw_log).hexdigest(),
                        'input_digest': input_digest(record['commit'], {'inputs': INPUTS['tv_navigation']}),
                        'current_input_digest': input_digest(current, {'inputs': INPUTS['tv_navigation']})}
            for test in sorted(tests - invalidated):
                passes.setdefault(test, {**evidence, 'test': test})
        except IntegrityError:
            raise
        except UNADOPTABLE_NATIVE as error:
            print(f"Native cases from artifact {artifact.get('id')}: not retained — {reason(error)}")
    passes = {test: source for test, source in passes.items() if test in required}
    return {'required_tests': required, 'passes': passes,
            'pending': [test for test in required if test not in passes]}



def planned_artifacts(api, cases):
    """Resolve only the immutable origins already selected by this plan.

    Repository-wide discovery is intentionally absent: unrelated uploads during
    compilation must not evict or supersede this plan's authenticated evidence.
    Every resolved row still goes through the full original-case verifier.
    """
    require(isinstance(cases, dict) and isinstance(cases.get('passes'), dict),
            'Native plan pass map malformed')
    passes = cases['passes']
    require(len(passes) <= len(cases.get('required_tests', []))
            and all(isinstance(source, dict) for source in passes.values()),
            'Native plan original records malformed')
    identifiers = sorted({positive(source.get('artifact')) for source in passes.values()})
    require(len(identifiers) <= MAX_ORIGINS, 'Native plan origin bound exceeded')
    artifacts = []
    for ident in identifiers:
        artifact = api.get(f'/actions/artifacts/{ident}')
        require(isinstance(artifact, dict) and type(artifact.get('id')) is int
                and artifact['id'] == ident, 'Native plan artifact identity mismatch')
        artifacts.append(artifact)
    return artifacts


def qualification_context():
    """The current ci.yml run, bound to its live promotion like an origin is."""
    binding = os.environ.get('PROMOTION_BINDING', '')
    require(binding, 'This run qualifies no promotion')
    binding = bounded_json(binding.encode())
    commit, run_id = git('rev-parse', 'HEAD'), int(os.environ['GITHUB_RUN_ID'])
    require(commit == os.environ['GITHUB_SHA'] == binding['head_sha'], 'Checkout/source mismatch')
    require(not git('diff', '--name-only', 'HEAD'), 'Current tracked source differs from prepared commit')
    require(os.environ.get('GITHUB_RUN_ATTEMPT', '1') == '1', 'Use a new attempt, not rerun')
    root, slug = os.environ['GITHUB_API_URL'], os.environ['GITHUB_REPOSITORY']
    require(root.startswith(os.environ['GITHUB_SERVER_URL'].rstrip('/') + '/'), 'CI API origin mismatch')
    api = API(root, slug, os.environ.get('GITHUB_TOKEN'))
    run = api.get(f'/actions/runs/{run_id}')
    require(run['id'] == run_id and run['commit_sha'] == commit and run['repository']['full_name'] == slug
            and binding['repository'] == slug, 'Current API run ID/source mismatch')
    repository = positive(run['repository']['id'])
    number, pull = bind_dispatch(api, run, repository)
    require(number == binding['pull_request'] and pull['state'] == 'open' and pull['head']['sha'] == commit,
            'Live promotion moved or closed')
    return api, {'repository': repository, 'pr': number}, commit, run_id


def nothing_retained(current):
    required = required_tests(current)
    return {'required_tests': required, 'passes': {}, 'pending': required}


def write_report(scope, current, run_id, adopted, tv_cases):
    safe_storage()
    atomic_json(REPORT, {
        'version': 1, 'scope': scope, 'current_commit': current,
        'current_run': run_id, 'adoptions': adopted, 'tv_cases': tv_cases,
        'compatibility': 'Pinned workflow toolchain contract; schema 1 has no host OS fingerprint'})


def verify_plan(api, scope, current, run_id, *, partial=False):
    """Authenticate the plan again. `partial` keeps the passes that still hold."""
    safe_storage()
    plan = bounded_json(REPORT.read_bytes())
    require(plan.get('scope') == scope and plan.get('current_commit') == current
            and plan.get('current_run') == run_id, 'Native plan current CI identity mismatch')
    actual = adopt_tv_cases(api, scope, current, run_id, planned_artifacts(api, plan.get('tv_cases')))
    if partial and plan['tv_cases'] != actual:
        planned = plan['tv_cases']['passes']
        passes = {test: source for test, source in actual['passes'].items() if planned.get(test) == source}
        actual = {**actual, 'passes': passes,
                  'pending': [test for test in actual['required_tests'] if test not in passes]}
        write_report(scope, current, run_id, plan['adoptions'], actual)
    else:
        require(plan.get('tv_cases') == actual, 'Native plan lacks reauthenticated original case evidence')
    print(f"Reauthenticated native plan: {len(actual['passes'])} retained; {len(actual['pending'])} due")


def run_everything(error):
    """Leave a qualification a plan that retains nothing.

    Its run cannot be restarted and lasts hours, and the suite it runs without
    a usable plan is the whole one, so losing the evidence costs time only.
    """
    print(f'Native evidence unavailable — {reason(error)}; builds and tests remain due')
    current, run_id = git('rev-parse', 'HEAD'), int(os.environ['GITHUB_RUN_ID'])
    adopted = {}
    try:
        # The tray may already have stood on an adoption: keep its record.
        plan = bounded_json(REPORT.read_bytes())
        if (plan['current_commit'], plan['current_run']) == (current, run_id):
            adopted = plan['adoptions']
    except UNADOPTABLE_NATIVE:
        pass
    write_report(None, current, run_id, adopted, nothing_retained(current))


def main(argv=None):
    global DEADLINE
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--verify-tv-plan', action='store_true',
                        help='Reauthenticate every original case immediately before native execution')
    options = parser.parse_args(argv)
    qualification = os.environ.get('GITHUB_EVENT_NAME') == 'workflow_dispatch'
    # A qualification survives anything its evidence search can raise.
    unavailable = Exception if qualification else UNADOPTABLE_NATIVE
    if qualification or not options.verify_tv_plan:
        DEADLINE = time.monotonic() + MAX_SECONDS
    adopted = {}
    try:
        # Either context authenticates live same-repository PR/head/base and
        # rejects stale worktrees, reruns, and forged local event metadata.
        api, scope, current, run_id = qualification_context() if qualification else api_context()
        if options.verify_tv_plan:
            verify_plan(api, scope, current, run_id, partial=qualification)
            return
    except IntegrityError:
        raise
    except unavailable as error:
        if not qualification:
            raise
        run_everything(error)
    else:
        try:
            artifacts = discover_artifacts(api, scope, current, run_id)
            # A qualification plans its journeys one by one, never as a suite.
            adopted = (adopt(api, scope, current, run_id, artifacts, families=('desktop_macos',)) if qualification
                       else adopt(api, scope, current, run_id, artifacts))
            tv_cases = adopt_tv_cases(api, scope, current, run_id, artifacts)
        except IntegrityError:
            raise
        except unavailable as error:
            print(f'Native history unavailable — {reason(error)}; builds and tests remain due')
            adopted, tv_cases = {}, nothing_retained(current)
        write_report(scope, current, run_id, adopted, tv_cases)
    if options.verify_tv_plan:
        return
    with open(os.environ['GITHUB_OUTPUT'], 'a') as output:
        for family in INPUTS:
            output.write(f'{family}={str(family in adopted).lower()}\n')


if __name__ == '__main__':
    main()
