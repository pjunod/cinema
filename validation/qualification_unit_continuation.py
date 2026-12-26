"""Authenticate complete command coverage without executing unit bodies.

This adapter does not turn a failed historical job into a passing lane. Its
commands are the literals below, never text from a receipt. Rust commands are
not adopted here: the cluster jobs run their own Make targets. Adoption uses a separately typed source cohort with authenticated
original completion and measured local overlays; compiled discovery is not a
historical runtime outcome.
"""
from __future__ import annotations

import os
from pathlib import Path
import re
import shlex
import subprocess
import sys
import tarfile
import tempfile
from functools import lru_cache

from validation import promotion_unit_retention as retention
from validation import python_unit_receipts as receipts
from validation.main_preflight_adoption import run_commands

JOB_NAMES = {
    'validation': 'fast policy and contract preflight',
    'operations': 'fast policy and contract preflight',
    'android_jvm': 'Android JVM tests and lint',
}
# Literal historical invocation identities; these are not executable receipt data.
COMMANDS = {
    'validation': "python3 -m unittest discover -s tests/validation -p 'test_*.py'",
    'operations': 'make operations-check',
    'android_jvm': 'BUILDX_CONFIG=target/validation/buildx make android-test',
}


def clean_log(raw):
    text = re.sub(r'^\d{4}-\d\d-\d\dT[0-9:.]+Z ', '', raw, flags=re.M)
    return re.sub(r'\x1b\[[0-9;]*[A-Za-z]', '', text)


def changed_inputs(record, candidate, shared_logs=None):
    """No protocol-path exemption: the adapter/workflow are tested inputs too."""
    changes = record['changes']
    if set(changes)=={'sha256_ref'}:
        digest=changes['sha256_ref']
        receipts.require(shared_logs is not None and retention.DIGEST.fullmatch(digest)
                         and digest in shared_logs and shared_logs[digest].get('sha256')==digest,
                         'Shared applicability manifest unavailable or aliased')
        manifest=receipts.bounded_json(retention.decoded_log(shared_logs[digest]).encode())
        receipts.require(set(manifest)=={'source_commit','candidate','changes'}
                         and manifest['source_commit']==record['source_commit'] and manifest['candidate']==candidate,
                         'Shared applicability manifest belongs to another source or candidate')
        changes=manifest['changes']
    paths = retention.changed(record['source_commit'], candidate)
    receipts.require(isinstance(changes, dict) and set(changes) == set(paths),
                     'Continuation must classify every changed path')
    affected = set()
    for path, row in changes.items():
        receipts.require(set(row) == {'before', 'after', 'affected_ids', 'reason'}
                         and isinstance(row['reason'], str) and row['reason'].strip(),
                         'Missing reviewed continuation applicability reason')
        old = retention.git_bytes(record['source_commit'], path)
        new = retention.git_bytes(candidate, path)
        receipts.require(row['before'] == (retention.digest(old) if old is not None else None)
                         and row['after'] == (retention.digest(new) if new is not None else None),
                         'Continuation source witness mismatch')
        ids = row['affected_ids']
        receipts.require(isinstance(ids, list) and len(ids) == len(set(ids))
                         and all(isinstance(i, str) and 0 < len(i) <= 1024 for i in ids),
                         'Invalid continuation affected identity')
        affected.update(ids)
    return affected


def canonical_job_keys(workflow):
    """Refuse YAML job aliases, alternate key spellings, and duplicate IDs."""
    receipts.require(workflow.count('\njobs:\n') == 1, 'Ambiguous workflow jobs mapping')
    jobs = workflow.split('\njobs:\n', 1)[1]
    names = set()
    for line in jobs.splitlines():
        if not re.match(r'^  [^ ]', line) or line.startswith('  #'):
            continue
        key = re.fullmatch(r'  ([A-Za-z_][A-Za-z0-9_-]*):', line)
        receipts.require(key is not None and key[1] not in names,
                         'Noncanonical or repeated workflow job key')
        names.add(key[1])
    receipts.require(names, 'Empty workflow jobs mapping')
    return names


def job_steps(workflow, job):
    """Retain step boundaries so pipefail in another step is not authority."""
    jobs = list(re.finditer(r"(?m)^  ([A-Za-z0-9_]+):\s*$", workflow))
    matches = [i for i, match in enumerate(jobs) if match[1] == job]
    receipts.require(len(matches) == 1, 'Ambiguous historical workflow job')
    index = matches[0]
    body = workflow[jobs[index].end():jobs[index + 1].start()
                    if index + 1 < len(jobs) else len(workflow)]
    starts = list(re.finditer(r"(?m)^      - ", body))
    return [body[start.start():starts[i + 1].start()
                 if i + 1 < len(starts) else len(body)]
            for i, start in enumerate(starts)]


def _workflow(commit):
    """A source commit's ci.yml with the root layout's moved paths in their reviewed spelling."""
    from validation import mirror_guard
    raw = retention.git_bytes(commit, '.github/workflows/ci.yml')
    return None if raw is None else mirror_guard.root_layout_recipe(raw)


def historical_command(workflow, kind):
    job = {'android_jvm': 'android_jvm'}.get(kind, 'preflight')
    expected = {
        'validation': ['make validation-lint', COMMANDS['validation']],
        'operations': [COMMANDS['operations']],
        'android_jvm': ['mkdir -p target/validation/buildx', COMMANDS['android_jvm']],
    }[kind]
    steps = job_steps(workflow, job)
    checkouts = [step for step in steps if re.search(
        r'(?m)^      - uses: https://data\.forgejo\.org/actions/checkout@11d5960a326750d5838078e36cf38b85af677262(?: \# v4)?$', step)]
    receipts.require(len(checkouts) == 1
                     and re.search(r'(?m)^          persist-credentials: false$', checkouts[0])
                     and not re.search(r'(?m)^        if:', checkouts[0])
                     and not re.search(r'(?m)^          ref:', checkouts[0]),
                     'Historical checkout does not bind the actual event source')
    for step in steps:
        if re.search(r'(?m)^        working-directory:',step):
            continue
        if re.search(r'(?m)^        env:',step):
            continue
        shell = re.findall(r'(?m)^        shell: (.+)$', step)
        if shell and shell != ['bash']:
            continue
        commands = run_commands('jobs:\n  proof:\n' + step, 'proof')
        if commands == expected:
            return True
    return False


# The pinned Linux CI image also sets the scope's run shell to Bash. Bind
# the entire reviewed header so a different shell or working directory
# cannot change how the historical promotion inputs were authenticated.
PINNED_IMAGE_SCOPE_HEADERS = frozenset({
    '166d47a63bfaf0286c0d7b0375b65efba360e8a457bda07fcef9f0161a7ca6a2',
    # Same image and shell with the Store timeout and Rust matrix outputs.
    '3edb8a5356a638c2f2a9d53c2ec62b58a43a6ed5497e0b35c5aa20fdf0d3484c',
    # The scoped promotion also exposes the coverage-mode output.
    '01f5c54cfcf84a9e90f596ce9856ad1fa2ac3ced730390233c5b0135e07b1ed5',
    # Official promotion partitioning adds only the Rust partitions output.
    '6f8fd425d3524ec157c2d10270220338b8a4a9eea9f42ecad701cf8fe16e91a5',
})


def authenticate_scope(api, run_id, run, workflow, document, prior, repository):
    """A supplied input alone does not prove that manual binding executed."""
    event = receipts.bounded_json(run['event_payload'].encode())
    inputs = event['inputs']
    base = receipts.sha(inputs['promotion_base_sha'])
    receipts.require(subprocess.run(['git', 'merge-base', '--is-ancestor', base, prior],
                     stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                     timeout=10).returncode == 0,
                     'Historical candidate did not contain its declared main base')
    scopes = [j for j in api.pages(f'/actions/runs/{run_id}/jobs')
              if j['name'] == 'validation scope']
    receipts.require(len(scopes) == 1 and scopes[0]['status'] == 'success'
                     and scopes[0]['attempt'] == 1 and scopes[0]['run_id'] == run_id
                     and scopes[0]['repo_id'] == repository,
                     'Historical manual binding scope did not succeed uniquely')
    steps = job_steps(workflow, 'scope')
    receipts.require(not re.search(r'(?m)^defaults:', workflow),
                     'Historical workflow changes the default command executor')
    scope_header = re.search(r'(?ms)^  scope:\n(.*?)(?=^    steps:)', workflow)
    receipts.require(scope_header is not None
                     and (retention.digest(scope_header[1].encode()) in PINNED_IMAGE_SCOPE_HEADERS
                          or not re.search(r'(?m)^    (?:continue-on-error|defaults|env):', scope_header[1])),
                     'Historical binding scope masks errors or overrides its context')
    bind = [step for step in steps if re.search(r'(?m)^        id: promotion$', step)]
    receipts.require(len(bind) == 1, 'Historical promotion binding step unavailable')
    # Closed, source-backed condition: all three nonempty values make it true.
    expected = "github.event_name == 'workflow_dispatch' && (inputs.promotion_pr != '' || inputs.promotion_head_sha != '' || inputs.promotion_base_sha != '')"
    condition = re.search(r'(?ms)^        if: >-\n(.*?)(?=^        [A-Za-z_]+:)', bind[0])
    actual = ' '.join(condition[1].split()) if condition is not None else ''
    optional_predecessor = expected.removesuffix(')') + " || inputs.predecessor_run != '')"
    receipts.require(actual in (expected, optional_predecessor)
                     and inputs.get('predecessor_run', '') == ''
                     and all(inputs[k] for k in ('promotion_pr', 'promotion_head_sha', 'promotion_base_sha')),
                     'Historical manual binding condition is not proved true')
    receipts.require(not re.search(r'(?m)^        (?:continue-on-error|working-directory|shell):', bind[0]),
                     'Historical binding is masked or changes its execution context')
    environment = re.search(r'(?ms)^        env:\n(.*?)(?=^        [A-Za-z_]+:)', bind[0])
    receipts.require(environment is not None, 'Historical binding environment unavailable')
    rows = re.findall(r'(?m)^          ([A-Z_]+): (.+)$', environment[1])
    expected_environment = {
        'GITHUB_TOKEN': '${{ github.token }}',
        'PLURX_PROMOTION_PR': '${{ inputs.promotion_pr }}',
        'PLURX_PROMOTION_HEAD_SHA': '${{ inputs.promotion_head_sha }}',
        'PLURX_PROMOTION_BASE_SHA': '${{ inputs.promotion_base_sha }}',
    }
    if actual == optional_predecessor:
        expected_environment['PLURX_PREDECESSOR_RUN'] = '${{ inputs.predecessor_run }}'
    receipts.require(len(rows) == len(expected_environment) and dict(rows) == expected_environment
                     and len(environment[1].splitlines()) == len(rows),
                     'Historical binding environment is not the exact input mapping')
    commands = re.findall(r'(?m)^        run: (.*)$', bind[0])
    receipts.require(commands == ['python3 -m validation.qualification --bind-manual >> "$GITHUB_OUTPUT"']
                     and all(line in bind[0] for line in (
                         'PLURX_PROMOTION_PR: ${{ inputs.promotion_pr }}',
                         'PLURX_PROMOTION_HEAD_SHA: ${{ inputs.promotion_head_sha }}',
                         'PLURX_PROMOTION_BASE_SHA: ${{ inputs.promotion_base_sha }}')),
                     'Historical scope does not execute the actual binding command')
    receipts.require(retention.git_bytes(prior, 'validation/qualification.py') is not None,
                     'Historical manual binding implementation unavailable')
    return base


@lru_cache(maxsize=16)
def frozen_python_ids(prior, kind):
    """Load the authenticated old source's discovery universe without running tests.

    The subprocess receives source only and a minimal credential-free environment.
    Its imports, loader errors, duplicate IDs and timeout are fail-closed.
    """
    receipts.sha(prior)
    receipts.require(kind in {'validation', 'operations'}, 'Not a Python suite')
    with tempfile.TemporaryDirectory(prefix='plurx-unit-discovery-') as temporary:
        root = Path(temporary)
        archive = root / 'source.tar'
        with archive.open('wb') as output:
            result = subprocess.run(['git', 'archive', prior], stdout=output,
                                    stderr=subprocess.PIPE, timeout=60)
        receipts.require(result.returncode == 0 and archive.stat().st_size <= 256 * 1024 * 1024,
                         'Historical source archive unavailable or oversized')
        with tarfile.open(archive) as source:
            members = source.getmembers()
            receipts.require(len(members) <= 20000
                             and sum(member.size for member in members) <= 256 * 1024 * 1024,
                             'Historical extraction bound exhausted')
            source.extractall(root, filter='data')
        archive.unlink()
        program = ("import json; from validation.python_unit_receipts import discover; "
                   "print(json.dumps(sorted(t.id() for t in discover(" + repr(kind) + "))))")
        environment = {'PATH': os.environ.get('PATH', '/usr/bin:/bin'), 'HOME': temporary,
                       'PYTHONDONTWRITEBYTECODE': '1', 'GIT_CONFIG_NOSYSTEM': '1',
                       'GIT_CONFIG_GLOBAL': os.devnull}
        completed = subprocess.run([sys.executable, '-c', program], cwd=root,
                                   env=environment, capture_output=True, timeout=120)
        receipts.require(completed.returncode == 0, 'Historical Python inventory discovery failed')
        ids = receipts.bounded_json(completed.stdout)
        receipts.require(isinstance(ids, list) and 0 < len(ids) <= receipts.MAX_TESTS
                         and len(ids) == len(set(ids)) and all(isinstance(i, str) for i in ids),
                         'Historical Python inventory is ambiguous')
        return tuple(ids)


def make_commands(text, target):
    """Read one recipe of the fixed predecessor source that source_gate_repair resumes."""
    marker = target + ': ##'
    receipts.require(text.count(marker) == 1, 'Ambiguous canonical Make recipe')
    block = text.split(marker, 1)[1].split('\n.PHONY:', 1)[0]
    result, parts = [], []
    for line in block.splitlines()[1:]:
        if not line.startswith('\t') or not line.strip() or line.lstrip().startswith('#'):
            continue
        value = line.strip()
        parts.append(value.removesuffix('\\').strip())
        if not value.endswith('\\'):
            result.append(' '.join(parts))
            parts = []
    receipts.require(result and not parts and len(result) == len(set(result)),
                     'Incomplete or repeated canonical command')
    return result


def rust_identity(command):
    """Bind package, target, feature graph, filter and invocation environment."""
    words = shlex.split(command)
    at = words.index('$(CARGO)')
    receipts.require(words[at + 1] == 'test' and '--locked' in words,
                     'Canonical Rust command is not a locked test')
    prefix=[word for word in words[:at] if word != 'scripts/require-test-count']
    environment = dict(word.split('=',1) for word in prefix if '=' in word)
    receipts.require(len(environment) == len(prefix), 'Unknown canonical command prefix')
    harness_at = words.index('--') if '--' in words else len(words)
    cargo, harness = words[at + 2:harness_at], words[harness_at + 1:]
    flags, filters, i = {}, [], 0
    valued = {'-p', '--manifest-path', '--test', '--bin', '--features'}
    plain = {'--locked', '--lib', '--no-default-features', '--release'}
    while i < len(cargo):
        word = cargo[i]
        if word in valued:
            receipts.require(word not in flags and i + 1 < len(cargo), 'Ambiguous Rust argument')
            flags[word] = cargo[i + 1]
            i += 2
        elif word in plain:
            receipts.require(word not in flags, 'Duplicate Rust flag')
            flags[word] = True
            i += 1
        else:
            receipts.require(not word.startswith('-'), 'Unknown Rust compilation argument')
            filters.append(word)
            i += 1
    receipts.require(len(filters) <= 1 and ('--lib' in flags or '--test' in flags or '--bin' in flags or flags.get('--manifest-path') == 'vendor/hiqlite-wal/Cargo.toml' or flags.get('-p') == 'plurx-cluster-check'),
                     'Rust command lacks one explicit target')
    receipts.require(all(word in {'--exact', '--nocapture', '--ignored', '--test-threads=1'}
                         for word in harness), 'Unknown Rust harness semantics')
    return {'cargo': flags, 'filter': filters[0] if filters else None,
            'harness': harness, 'environment': environment}


def command_log(proof, record):
    reference = record['log']
    receipts.require(set(reference) == {'sha256_ref'} and retention.DIGEST.fullmatch(reference['sha256_ref']),
                     'Invalid shared command log reference')
    item = proof['logs'][reference['sha256_ref']]
    receipts.require(item['sha256'] == reference['sha256_ref'], 'Shared actual log identity mismatch')
    return retention.decoded_log(item)


@lru_cache(maxsize=16)
def source_archive_digest(source):
    receipts.sha(source)
    with tempfile.TemporaryDirectory(prefix='plurx-unit-source-binding-') as temporary:
        path = Path(temporary) / 'source.tar'
        with path.open('wb') as output:
            completed = subprocess.run(['git','archive',source],stdout=output,stderr=subprocess.PIPE,timeout=60)
        receipts.require(completed.returncode == 0 and path.stat().st_size <= 256*1024*1024,
                         'Execution source archive unavailable')
        return retention.digest(path.read_bytes())


def normalized_cargo(command, *, compile_only=False):
    words = shlex.split(command)
    if compile_only:
        words = [word for word in words if word != '--no-run' and not word.startswith('--message-format=')]
    executors=[index for index,word in enumerate(words) if word == 'cargo' or re.fullmatch(r'/(?:home|opt)/(?:[^/ ]+/)*\.rustup/toolchains/1\.97\.1-x86_64-unknown-linux-gnu/bin/cargo',word)]
    receipts.require(len(executors)==1, 'Actual command has no uniquely pinned Cargo executor')
    at=executors[0]
    prefix = words[:at]
    receipts.require(all('=' in word or word == 'scripts/require-test-count' for word in prefix),
                     'Unknown actual Cargo command prefix')
    prefix = [word for word in prefix if word != 'scripts/require-test-count']
    return rust_identity(shlex.join(prefix + ['$(CARGO)'] + words[at+1:]))


def require_native_terminals(body,actual,exit_code,command):
    terminals=re.findall(r'^test result: (ok|FAILED)\. (\d+) passed; (\d+) failed; (\d+) ignored;',body,re.M)
    receipts.require(terminals and sum(int(row[1]) for row in terminals)==sum(value=='pass' for value in actual.values())
                     and sum(int(row[2]) for row in terminals)==sum(value=='fail' for value in actual.values())
                     and sum(int(row[3]) for row in terminals)==sum(value=='ignored' for value in actual.values()),
                     'Complete native terminal counts contradict named outcomes')
    mismatch=re.search(r'^expected (?:at least )?\d+ matching Rust test\(s\), but \d+ passed$|^expected one passing outcome for ',body,re.M)
    if exit_code==0:
        receipts.require(all(row[0]=='ok' and row[2]=='0' for row in terminals) and mismatch is None
                         and not re.search(r'(?im)^(?:error:|fatal:|make: \*\*\*)',body),
                         'Actual failed Cargo command cannot be labelled successful')
        words=shlex.split(command)
        if 'scripts/require-test-count' in words:
            environment=normalized_cargo(command)['environment']
            count=sum(value=='pass' for value in actual.values())
            expected=environment.get('PLURX_EXPECT_TEST_COUNT')
            if expected is None and '--exact' in words:expected='1'
            receipts.require(expected is None or count==int(expected),'Actual historical exact wrapper predicate failed')
            minimum=environment.get('PLURX_EXPECT_TEST_COUNT_AT_LEAST')
            receipts.require(minimum is None or count>=int(minimum),'Actual historical minimum wrapper predicate failed')
            receipts.require(all(actual.get(name)=='pass' for name in environment.get('PLURX_EXPECT_TEST_NAMES','').split(',') if name),
                             'Actual historical required-name wrapper predicate failed')


def authenticated_ids(identity):
    receipts.require(isinstance(identity,str),'Malformed CI command origin')
    match=re.fullmatch(r'run:([1-9]\d{0,18})/job:([1-9]\d{0,18})',identity)
    receipts.require(match is not None,'Malformed CI command origin')
    return tuple(receipts.positive(int(value)) for value in match.groups())


def expanded_commands(proof, candidate, objects=None):
    """Resolve only declared command slots; ordinary authority checks still follow."""
    from validation.unit_evidence_objects import Objects
    receipts.require(set(proof) == {'version', 'source_commit', 'commands', 'logs'}
                     and proof['version'] in {1, 2} and proof['source_commit'] == candidate,
                     'Unknown or stale command proof')
    claims = proof['commands']
    receipts.require(isinstance(claims, list) and 0 < len(claims) <= 512,
                     'Empty or oversized command enrollment')
    objects = objects or Objects(proof['logs'])
    claims = [objects.resolve(item, proof['version'] == 2) for item in claims]
    names = [item.get('name') for item in claims]
    receipts.require(all(isinstance(name, str) and name in COMMANDS for name in names)
                     and len(names) == len(set(names)), 'Unknown or repeated expanded command')
    if proof['version'] == 2:
        claims = [objects.expand_records(item, candidate) for item in claims]
    return {**proof, 'commands': claims}


def authenticate(api, proof, document, repository, live_logs=None):
    """Local records use the authenticated writer; CI records also use live logs."""
    if proof['version'] == 2:
        proof = expanded_commands(proof, document['source_commit'])
    from validation.unit_evidence_objects import LiveLogs
    live_logs = LiveLogs() if live_logs is None else live_logs
    runs, jobs_by_run, scopes = {}, {}, set()
    for item in proof['commands']:
        kind = item['name']
        receipts.require(kind in COMMANDS and item.get('protocol') == 'source-cohort-v1',
                         'Unknown or retired command unit')
        for record in item['records']:
            origin = record['origin']
            from validation import nonrust_unit_cohort as cohort
            if origin['execution'].get('legacy_capture') in cohort.INCOMING_PYTHON_FULL:
                receipts.require(item.get('protocol') == 'source-cohort-v1'
                                 and kind in {'validation', 'operations'}
                                 and document['pr'] == 1045 and document['branch'] == 'effort/dv-hdr-repair'
                                 and repository == 1,
                                 'Incoming opaque Python is outside its one main-bound promotion')
                cohort.incoming_python_policy(record)
                continue
            if origin['kind'] != 'authenticated-ci':
                continue
            if origin['execution'].get('legacy_capture') in {
                    row['raw_sha256'] for row in cohort.LINKED_PYTHON_CI_RUNS.values()}:
                receipts.require(item.get('protocol') == 'source-cohort-v1'
                                 and kind in {'validation', 'operations'},
                                 'Linked Python CI cannot authorize another command')
                cohort.authenticate_linked_python_ci(api, proof, record, document, repository,
                                                      live_logs, runs, jobs_by_run)
                continue
            run_id, job_id = authenticated_ids(origin['identity'])
            if run_id not in runs:
                runs[run_id]=api.get(f'/actions/runs/{run_id}')
                jobs_by_run[run_id]=api.pages(f'/actions/runs/{run_id}/jobs')
            run=runs[run_id]
            jobs=[job for job in jobs_by_run[run_id] if job['id']==job_id]
            receipts.require(run['repository']['id'] == repository and run['commit_sha'] == record['source_commit']
                             and run['workflow_id'] == 'ci.yml' and len(jobs) == 1
                             and jobs[0]['name'] == JOB_NAMES[kind] and jobs[0]['attempt'] == 1
                             and jobs[0]['run_id'] == run_id and jobs[0]['repo_id'] == repository
                             and jobs[0]['status'] in {'success','failure'}, 'Historical command job identity mismatch')
            execution=origin['execution']
            receipts.require(execution.get('mode') == 'source-cohort-v1' and execution.get('job_status')==jobs[0]['status'],
                             'Declared historical job disposition differs from live authority')
            event = receipts.bounded_json(run['event_payload'].encode())
            inputs = event['inputs']
            receipts.require(run.get('trigger_event') == 'workflow_dispatch'
                             and event['ref'] == 'refs/heads/' + document['branch']
                             and inputs['promotion_pr'] == str(document['pr'])
                             and inputs['promotion_head_sha'] == record['source_commit'],
                             'Historical commands did not run on this main-bound effort')
            workflow = _workflow(record['source_commit'])
            receipts.require(workflow is not None, 'Historical workflow unavailable')
            if execution.get('native_discovery') is True:
                from validation.native_python_discovery import native_event
                receipts.require(item.get('protocol') == 'source-cohort-v1'
                                 and kind in {'validation', 'operations'} and jobs[0]['status'] == 'success',
                                 'Native discovery belongs to another command or unsuccessful job')
                native_event(record['source_commit'], workflow.decode(), inputs)
            else:
                receipts.require(historical_command(workflow.decode(), kind),
                                 'Historical command executor differs')
            key=(run_id,record['source_commit'])
            if key not in scopes:
                authenticate_scope(api,run_id,run,workflow.decode(),document,record['source_commit'],repository)
                scopes.add(key)
            raw = live_logs.get(api, run_id, job_id)
            receipts.require(retention.digest(raw) == record['log']['sha256_ref']
                             and command_log(proof, record).encode() == raw, 'Authenticated command log mismatch')


def validate(proof, candidate, existing=(), discovery=frozen_python_ids, *, selected_pr=False):
    """Only a complete source-applicable union authorizes command adoption."""
    receipts.require(set(proof) == {'version', 'source_commit', 'commands', 'logs'} and proof['version'] in {1, 2}
                     and proof['source_commit'] == candidate, 'Unknown or stale command proof')
    if proof['version'] == 2:
        proof = expanded_commands(proof, candidate)
    receipts.require(isinstance(proof['logs'], dict) and proof['logs'] and len(proof['logs']) <= 1024,
                     'Missing or oversized shared actual logs')
    claims = proof['commands']
    receipts.require(isinstance(claims, list) and claims and len(claims) <= 512,
                     'Empty or oversized command enrollment')
    from validation import nonrust_unit_cohort as cohort
    adopted = {}
    for item in claims:
        receipts.require(item.get('protocol') == 'source-cohort-v1', 'Unknown or retired command unit protocol')
        name = item['name']
        receipts.require(name in COMMANDS and name in cohort.KINDS and name not in adopted
                         and item['invocation'] == COMMANDS[name]
                         and not (name == 'android_jvm' and name in existing),
                         'Unknown or repeated non-Rust source-cohort command')
        adopted[name] = cohort.validate(item, proof, candidate, discovery,
                                        changed_inputs, clean_log, source_archive_digest, selected_pr=selected_pr)
    return adopted


def require_unmodified_cargo_environment(environment):
    semantic={'RUSTFLAGS','CARGO_ENCODED_RUSTFLAGS','CARGO_BUILD_TARGET','RUSTC',
              'RUSTC_WRAPPER','RUSTC_WORKSPACE_WRAPPER','CARGO_BUILD_RUSTC',
              'CARGO_BUILD_RUSTC_WRAPPER','CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER'}
    values=dict(environment)
    if re.fullmatch(r'/(?:home|opt)/[^\s]+/\.rustup/toolchains/1\.97\.1-x86_64-unknown-linux-gnu/bin/rustc',values.get('RUSTC','')):
        values.pop('RUSTC')
    overrides=[key for key,value in values.items() if value and
               (key in semantic or key.startswith('CARGO_PROFILE_') or
                (key.startswith('CARGO_TARGET_') and key.endswith('_RUSTFLAGS')))]
    receipts.require(not overrides,'Unbound semantic Cargo overrides: '+','.join(sorted(overrides)))
