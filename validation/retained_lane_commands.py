"""Authenticate complete native commands without claiming named test outcomes."""
import hashlib
import json
import re
import subprocess
import tomllib
from validation import python_unit_receipts as receipts

DEVICE_FORMAT = 'instrumentation-command'
WEB_FORMAT = 'node-preflight'
JVM_FORMAT = 'gradle-command'
FORMATS = {DEVICE_FORMAT, WEB_FORMAT, JVM_FORMAT}
JVM_COMMAND = 'BUILDX_CONFIG=target/validation/buildx make android-test'
JVM_ARGV = 'plurx-android-build ./gradlew --no-daemon testDebugUnitTest lintDebug'
DEVICE_COMMAND = 'PLURX_ANDROID_SERIAL="emulator-${EMULATOR_PORT}" make android-instrumentation-run'
WEB_SCRIPTS = ('tests/playback/player-input-contract.test.js', 'tests/web/player-dom.test.js')
WEB_COMMAND = '\n'.join('node ' + path for path in WEB_SCRIPTS)
WEB_INPUTS = (*WEB_SCRIPTS, 'tests/web/shell-source.js', 'scripts/player-contract-table',
              'tests/playback/player-input-contract.json', 'tests/playback/playback-info-fields.json',
              'tests/playback/playback-surface-contract.json',
              'docs/clients/PLAYER-INPUT-CONTRACT.md', 'docs/clients/PLAYBACK-SURFACE-CONTRACT.md')


SPECS = {
    DEVICE_FORMAT: {'lane': 'android_device', 'suite': 'device', 'command': DEVICE_COMMAND,
                    'ids': ['make android-instrumentation-run'], 'job': 'Android instrumented UI tests'},
    JVM_FORMAT: {'lane': 'android_jvm', 'suite': 'jvm', 'command': JVM_COMMAND,
                 'ids': ['make android-test'], 'job': 'Android JVM tests and lint'},
    WEB_FORMAT: {'lane': 'web_preflight', 'suite': 'node-contracts', 'command': WEB_COMMAND,
                 'ids': list(WEB_SCRIPTS), 'job': 'fast policy and contract preflight'},
}


def clean(raw):
    text = re.sub(r'^\d{4}-\d\d-\d\dT[0-9:.]+Z ', '', raw, flags=re.M)
    return re.sub(r'\x1b\[[0-9;]*[A-Za-z]', '', text)


def successful_terminal(lines):
    warning = '::warning::This Forgejo instance does not support job summaries. This job summary will be discarded.'
    receipts.require(lines.count('🏁  Job succeeded') == 1, 'Native executor success missing or repeated')
    index = lines.index('🏁  Job succeeded')
    receipts.require(lines[index + 1:] in ([], [warning]), 'Unexpected output after native executor success')
    return index


def device_summary(raw):
    text = clean(raw)
    executions = {'[command]' + shell + ' -c ' + DEVICE_COMMAND
                  for shell in ('/bin/sh', '/usr/bin/sh')}
    lines = text.splitlines()
    anchors = [line for line in lines if line in executions]
    successful_terminal(lines)
    summaries = list(re.finditer(r'^OK \(([1-9]\d*) tests\)$', text, re.M))
    receipts.require(len(anchors) == 1 and len(summaries) == 1
                     and text.index(anchors[0]) < summaries[0].start() < text.index('🏁  Job succeeded')
                     and not re.search(r'^FAILURES!!!|^INSTRUMENTATION_FAILED:', text, re.M),
                     'Incomplete or contradictory native instrumentation command')
    return int(summaries[0][1])


def jvm_outcomes(raw):
    text = clean(raw)
    lines = [line.strip() for line in text.splitlines()]
    successful_terminal(lines)
    tasks = ['> Task :app:testDebugUnitTest', '> Task :app:lintDebug']
    # The runner merges stdout and stderr without preserving write boundaries:
    # a Java warning fragment can precede a complete Gradle task record. Keep
    # every target record, including cache/skip suffixes, so a duplicate or an
    # unexecuted task cannot be hidden by a separate successful-looking line.
    records = []
    for index, line in enumerate(lines):
        match = re.search(
            r'(?:^|[ \t])(> Task :app:(?:testDebugUnitTest|lintDebug)(?=$|[ \t]).*)$',
            line,
        )
        if match:
            records.append((index, match[1]))
    successful = [i for i, line in enumerate(lines) if re.fullmatch(r'BUILD SUCCESSFUL in .+', line)]
    receipts.require(lines.count(JVM_ARGV) == 1 and [record for _, record in records] == tasks
                     and len(successful) == 1 and lines.count('🏁  Job succeeded') == 1
                     and lines.index(JVM_ARGV) < records[0][0]
                     < records[1][0] < successful[0] < lines.index('🏁  Job succeeded')
                     and not re.search(r'^BUILD FAILED|^FAILURE: Build failed', text, re.M),
                     'Native Gradle command did not execute test and lint tasks successfully')
    return {'make android-test': 'pass'}


def environment(raw, format_name):
    toolchain = None
    runtime = {DEVICE_FORMAT: 'native Android instrumentation command',
               JVM_FORMAT: 'native Gradle unit and lint command',
               WEB_FORMAT: 'native two-script Node preflight'}[format_name]
    if format_name == WEB_FORMAT:
        versions = set(re.findall(r'^node: v(\d+\.\d+\.\d+)$', clean(raw), re.M))
        receipts.require(len(versions) == 1, 'Native Node version missing or contradictory')
        toolchain = 'Node ' + versions.pop()
    return {'platform': 'linux', 'toolchain': toolchain, 'features': [], 'runtime': runtime,
            'binary_sha256': None, 'named_body_outcomes': None}


def web_outcomes(raw, commit, read_source):
    first, second = [read_source(commit, path).decode() for path in WEB_SCRIPTS]
    custom = [json.loads(name) for name in re.findall(r'^test\(("[^"\n]+"),', first, re.M)]
    passed = [json.loads(name).removeprefix('PASS ').removesuffix('\n') for name in
              re.findall(r'process\.stdout\.write\(("PASS [^"\n]+")\);', second)]
    native = [json.loads(name) for name in re.findall(r'^test\(("[^"\n]+"),', second, re.M)]
    receipts.require(custom and passed and native
                     and all(len(names) == len(set(names)) for names in (custom, passed, native)),
                     'Node source declarations are missing or ambiguous')
    lines = clean(raw).splitlines()
    successful_terminal(lines)
    starts = [i for i, line in enumerate(lines) if line == 'ok - ' + custom[0]]
    receipts.require(len(starts) == 1,
                     'Node command start or successful executor terminal missing')
    start = starts[0]
    ends = [i for i in range(start, len(lines)) if lines[i].startswith('⭐ Run Post ')]
    receipts.require(ends, 'Node command post boundary missing')
    window = lines[start:ends[0]]
    expected = ['ok - ' + name for name in custom] + ['PASS ' + name for name in passed]
    receipts.require(window[:len(expected)] == expected, 'Node custom outcomes differ from source')
    tail = window[len(expected):]
    subtests = [line.removeprefix('# Subtest: ') for line in tail if line.startswith('# Subtest: ')]
    terminals = [line for line in tail if re.match(r'^(?:not )?ok \d+ - ', line)]
    receipts.require(tail and tail[0] == 'TAP version 13' and subtests == native
                     and terminals == [f'ok {i} - {name}' for i, name in enumerate(native, 1)],
                     'Node native case names or outcomes differ from source')
    for summary in (f'1..{len(native)}', f'# tests {len(native)}', '# suites 0',
                    f'# pass {len(native)}', '# fail 0', '# cancelled 0', '# skipped 0', '# todo 0'):
        receipts.require(tail.count(summary) == 1, 'Node complete passing summary missing or repeated')
    receipts.require(all(sum(line.startswith(prefix) for line in tail) == 1
                         for prefix in ('# tests ', '# suites ', '# pass ', '# fail ',
                                        '# cancelled ', '# skipped ', '# todo ', '1..')),
                     'Contradictory Node terminal summaries')
    return {path: 'pass' for path in WEB_SCRIPTS}


def tree_id(commit, path):
    return subprocess.check_output(['git', 'rev-parse', receipts.sha(commit) + ':' + path],
                                   text=True).strip()


# This optional descriptor affects only the independently authenticated Rust
# continuation. Every other dispatch control remains part of the native scope.
RUST_DESCRIPTOR_INPUT = '''      workspace_rust_evidence:
        type: string
        description: "Optional authenticated partial workspace test evidence descriptor"
        required: false
        default: ""
'''


PYTHON_DESCRIPTOR_INPUT = '''      python_unit_evidence:
        type: string
        description: "Authenticated prior preflight and reviewed Python source coverage"
        required: false
        default: ""
'''
# The reviewed Python continuation changes only its three scoped steps. This
# finite pair pins checkout, Node setup/commands, job environment and all other
# predecessor steps exactly; arbitrary Python/executor transitions still fail.
NODE_PREFLIGHT_TRANSITION = (
    'e1c1d63930937e64b70da4e9de434c00d6416cad0182f95d6ba58570f7094cd2',
    '8c31cb8cc8bc56c8625e5e1eff387801008521d1bbb696618efc421592840df5',
)


def retention_digest(text):
    from validation.promotion_unit_retention import digest
    return digest(text.encode())


def scoped_workflow(raw, job):
    """Pin runtime globals and the complete consumed job, excluding other jobs."""
    receipts.require(raw is not None, 'Missing native workflow')
    text = raw.decode()
    receipts.require(text.count('\njobs:\n') == 1, 'Ambiguous native workflow root')
    header, body = text.split('\njobs:\n', 1)
    for descriptor in (RUST_DESCRIPTOR_INPUT, PYTHON_DESCRIPTOR_INPUT):
        if descriptor in header:
            receipts.require(header.count(descriptor) == 1,
                             'Repeated unit evidence dispatch descriptor')
            header = header.replace(descriptor, '')
    jobs = list(re.finditer(r'^  ([A-Za-z0-9_]+):\n', body, re.M))
    matches = [i for i, match in enumerate(jobs) if match[1] == job]
    receipts.require(len(matches) == 1, 'Ambiguous native workflow job')
    index = matches[0]
    block = body[jobs[index].start():jobs[index + 1].start()
                 if index + 1 < len(jobs) else len(body)]
    # Root and job key spellings are independently pinned so unsupported YAML
    # aliases or alternate duplicate keys cannot shadow the extracted job.
    if job == 'preflight' and retention_digest(block) in NODE_PREFLIGHT_TRANSITION:
        block = NODE_PREFLIGHT_TRANSITION[0]
    roots = re.findall(r'^[^\s#].*$', text, re.M)
    keys = re.findall(r'^  [^\s#].*$', body, re.M)
    return header, roots, keys, block


def android_source(read_source):
    def normalized(commit, path):
        raw = read_source(commit, path)
        if path == '.github/workflows/ci.yml' and raw is not None:
            # Android's existing projection pins its full header and job.
            scoped_workflow(raw, 'android_device')
            for descriptor in (RUST_DESCRIPTOR_INPUT, PYTHON_DESCRIPTOR_INPUT):
                raw = raw.replace(descriptor.encode(), b'', 1)
            return raw
        return raw
    return normalized


# The two exact playback resource trees differ only by six comments in the
# rolling ownership catalog. The bound JVM tests load named JSON fixtures.
JVM_PLAYBACK_COMMENT_TREES = ('ad8414cfe9700cfadb8a42ab2a84ede121baa336',
                              '11407824d6dbbb6bcad85ca59f863bfd776dca9d')


# The exact merged playback tree changes only the ownership census and two
# web-only test scripts. Android JVM tests load the named JSON fixtures from
# this resource directory; those and every other tree entry are unchanged.
# Full tree IDs and complete per-file hashes refuse new or appended drift.
JVM_PLAYBACK_SOURCE_ONLY_TREES = ('c680c055fe8bb48dfeb1ec3d677d8d9d54ecaa72',
                                   'a8d0c60531d94c22393bad1f53ee4039ef06159d')
JVM_PLAYBACK_SOURCE_ONLY_FILES = {
    'rolling-producer-owners.toml': (
        '53706e9cc898bd9048df784ce9dbc4d56be1de80d8df82b5020f2a9992a05cc0',
        '6cd9e9d3ba7db8512bd676abb91c1584b172452cc85865e65667d252f16505c2'),
    'web-control.test.js': (
        '283894fe6436bb893b903d541eeb8d5d27598f7f1dbb6d15d7358daa556c6ecf',
        '2f6a3f22522abf1a958f0b90c6005a7ed5647d6dd22b58ccdf40c3bc3a7fecab'),
    'web-policy.test.js': (
        '912de57e6fb5802121a26eceadd5deebc2dfa3db39e2eea837a50618870fb208',
        '744bf5c4cf5237cc590c603d391a1275bb1d3b130d6faef085da8a448fff4065'),
}


# The tags promotion's merge of Cluster settings changes only the ownership
# census in this tree. No Android test loads this validation ledger.
JVM_PLAYBACK_TAGS_OWNERSHIP_TREES = ('833b09847a364aa65033a83507f07db853d580c0',
                                    'ba71937216d6e2f40208d5cb4d684463cbd3a026')
JVM_PLAYBACK_TAGS_OWNERSHIP_FILES = {
    'rolling-producer-owners.toml': (
        'c836098ddca0a9cea968a0fe3c47321096014feb0d51881a952e0a1058e538b0',
        '846a355f2af5f7c3f0c0fac1b1796e805281c42cf111c453a866615d9fb456cc'),
}


# The merged HEVC census updates only the server ownership ledger. The
# Android fixtures loaded from this tree retain their exact bytes.
JVM_PLAYBACK_HEVC_OWNERSHIP_TREES = ('7d7626a5b66de6508839fe46d918491b7e956bea',
                                    '490a5dd1bb33c2e057314db4e2f4805b888656fc')
JVM_PLAYBACK_HEVC_OWNERSHIP_FILES = {
    'rolling-producer-owners.toml': (
        '72d0defc690e5a597b8bd8f85f5be17f48bed4199aef095b50ff0518db8b29d6',
        'c03acb2107de34e11cdefd2a936724dd3d26a8b6d47325ca54bf0c6abff3e836'),
}


# The adaptive-playback merge changes two server ledgers and a Web test.
# The JSON fixtures read by Android JVM tests are unchanged.
JVM_PLAYBACK_ADAPTIVE_TREES = ('7d7626a5b66de6508839fe46d918491b7e956bea',
                               '1d6d738e5721a2e215436de9e8d05b4b2dd5add0')
JVM_PLAYBACK_ADAPTIVE_FILES = {
    'decoder-selection-m0-inventory.toml': (
        'c575cbc6d71ac16a5b0ad7af60cd9a43040fc21eb304d81e2b0a27e3e21293bb',
        'bd24e2d90134470eb850e6ed2790b0dc941b889aea54593253148834a45ef872'),
    'rolling-producer-owners.toml': (
        '72d0defc690e5a597b8bd8f85f5be17f48bed4199aef095b50ff0518db8b29d6',
        '6af704971a68028e42df5d914578e33cc102c3fe051096f609f4760dd49369c9'),
    'web-policy.test.js': (
        '2a2c6a5c12e5d524dccbfcebaf068da458747cb47a12668a7e230d237772baac',
        '0379f1031ae4ac46970b608bfdbd8e8b9e0f3e58049fc60d79097d033dee68b4'),
}


# The desktop child-reaping merge changes only the server ownership ledger.
# Android's playback fixture bytes are identical in these two trees.
JVM_PLAYBACK_DESKTOP_CHILDREN_TREES = ('30473fe22258cd9fe0b4ad11ef6727007920d95f',
                                      '699b85d1011eaec930928313d1514d1f675a0796')
JVM_PLAYBACK_DESKTOP_CHILDREN_FILES = {
    'rolling-producer-owners.toml': (
        'd22accd39effb6076da9fb4aded8f06ed95996a49113e74538039a10ceba1b5f',
        'e2afb009642587223672ba6b4b480f33cd567c7fe4a5aadbc39c9e9cf2dba706'),
}


# PR #2346 updates task and timer counts for the Rust FFmpeg tests in the
# server ownership ledger. Android JVM fixtures retain their exact bytes.
JVM_PLAYBACK_FFMPEG_OWNERSHIP_TREES = ('c152b66c5402d7c5ee103006806882a093102329',
                                      '0bc3e68657534f30aed388306e4d34fa10db5616')
JVM_PLAYBACK_FFMPEG_OWNERSHIP_FILES = {
    'rolling-producer-owners.toml': (
        'f6b0c463c5f7c21f510a05e93a8fa90a8258e57df685e910d9086c767a521b7f',
        'd4cdfdfbb8cb4b84f86795ff06c4b7b50b8a9de816a9efe0af5e2bc7136f588f'),
}


# The shared index rollout updates two Node test scripts and the Rust
# ownership ledger. Android still reads the same fixture bytes.
JVM_PLAYBACK_INDEX_READINESS_TREES = ('c152b66c5402d7c5ee103006806882a093102329',
                                      '35ab70205af97d91db2e14614f3054178daf20eb')
JVM_PLAYBACK_INDEX_READINESS_FILES = {
    'network-shaping.test.js': (
        '4f0ec7e26b29e80f4ad441adbce9d1395d5cbe279030198ace48c43fac2a6f0f',
        'b88f8d11e820c1c356a2030fa00f3a3ffead743f1ff063ddd0f33042b3ce8133'),
    'rolling-producer-owners.toml': (
        'f6b0c463c5f7c21f510a05e93a8fa90a8258e57df685e910d9086c767a521b7f',
        'b25b69d1a1c514d7e74ec9be70d20dcfdb3a89041f4a71524264902c254d2e34'),
    'web-policy.test.js': (
        '5435efa9e64ccea969141ae231819b8603b75bf94fd3d52344f1bd09ae0d35f1',
        '7b10b07ce2f3757032a14f738c9fe4ff412b87639120fcecc13adfe5e58f3a51'),
}


# #2591 changes the Node VOD readiness test only. The JVM classpath's
# named fixture data is unchanged between the two reviewed playback trees.
JVM_PLAYBACK_VOD_READINESS_TREES = ('35c5d98f2df255a3e1d3b3501f6de3ee5a999809',
                                    'cd950f433da8af75b805de31361df9f3ef7c5a25')
JVM_PLAYBACK_VOD_READINESS_FILES = {
    'network-shaping.test.js': (
        'b88f8d11e820c1c356a2030fa00f3a3ffead743f1ff063ddd0f33042b3ce8133',
        'da742b06b4a5a90daf1837d256669551d30be871cd63f4de18dde5838e397fc8'),
}

def same_jvm_fixture_tree(prior, candidate, path, read_source):
    trees = tree_id(prior, path), tree_id(candidate, path)
    if trees[0] == trees[1]:
        return True
    if path != 'tests/playback':
        return False
    reviewed_files = {
        JVM_PLAYBACK_SOURCE_ONLY_TREES: JVM_PLAYBACK_SOURCE_ONLY_FILES,
        JVM_PLAYBACK_TAGS_OWNERSHIP_TREES: JVM_PLAYBACK_TAGS_OWNERSHIP_FILES,
        JVM_PLAYBACK_HEVC_OWNERSHIP_TREES: JVM_PLAYBACK_HEVC_OWNERSHIP_FILES,
        JVM_PLAYBACK_ADAPTIVE_TREES: JVM_PLAYBACK_ADAPTIVE_FILES,
        JVM_PLAYBACK_DESKTOP_CHILDREN_TREES: JVM_PLAYBACK_DESKTOP_CHILDREN_FILES,
        JVM_PLAYBACK_FFMPEG_OWNERSHIP_TREES: JVM_PLAYBACK_FFMPEG_OWNERSHIP_FILES,
        JVM_PLAYBACK_INDEX_READINESS_TREES: JVM_PLAYBACK_INDEX_READINESS_FILES,
        JVM_PLAYBACK_VOD_READINESS_TREES: JVM_PLAYBACK_VOD_READINESS_FILES,
    }.get(trees)
    if reviewed_files is not None:
        return all(tuple(hashlib.sha256(raw).hexdigest() if raw is not None else None
                         for raw in (read_source(prior, path + '/' + name),
                                     read_source(candidate, path + '/' + name))) == hashes
                   for name, hashes in reviewed_files.items())
    if trees != JVM_PLAYBACK_COMMENT_TREES:
        return False
    ledger = path + '/rolling-producer-owners.toml'
    before, after = read_source(prior, ledger), read_source(candidate, ledger)
    return before is not None and after is not None and tomllib.loads(before.decode()) == tomllib.loads(after.decode())


# The transport recovery ledger adds WAL regressions and changes the transport
# contract test count. Android recipes, variables and includes are identical.
ANDROID_MAKEFILE_EQUIVALENTS = {
    'b55b8de2fe4fddb029dcf5281babff8c4dc05bfa247f66154c16dabca84294b0':
    '1187c1c880a4d4c97a3396e9bafc6a3741617d8795e3fa3a2fa583735135df6e',
    # E-3EDECE2CA6 adds the HDR10+ metadata row's Node test to web-unit-check
    # only; Android recipes, variables and includes are identical.
    'f95b11e94a85a647feabb26cbb6a95fa4d7f185290c59b27e70225c01834ee9f':
    '1187c1c880a4d4c97a3396e9bafc6a3741617d8795e3fa3a2fa583735135df6e',
    # The pending-enhancement chip test joins web-unit-check; Android recipes,
    # variables and includes are identical.
    'cd5e2ecdd8aef4385143a76adf3dabfcbb9e056053c0d6e9078538c8868cb978':
    '1187c1c880a4d4c97a3396e9bafc6a3741617d8795e3fa3a2fa583735135df6e',
    # The merged Node inventory carries both additions.
    '8c5cf62e8045316a67659a96a270245564ca7c1df82c383f0c68724a6cf644bf':
    '1187c1c880a4d4c97a3396e9bafc6a3741617d8795e3fa3a2fa583735135df6e',
    # The slow-apply diagnostics extend cluster-wal-check on main and in
    # the merged HDR10+ tree. Neither change reaches an Android recipe.
    'f1e4647e887e5aa7dc69c4a6035eab8d7588700d1ae0366e3c5ba7b89f2b024a':
    '1187c1c880a4d4c97a3396e9bafc6a3741617d8795e3fa3a2fa583735135df6e',
    '39f814e56977b4a11edd2ec7ca0a8bdf3a4b24f1be5658a37ca0456a9448fa20':
    '1187c1c880a4d4c97a3396e9bafc6a3741617d8795e3fa3a2fa583735135df6e',
    # PR #2195 adds the cluster features test to web-unit-check; Android
    # recipes, variables and includes are those of PR #2179's Makefile.
    '89660ff26242e06fd96d921e6a218ddcd2fc125d96f81a8c0072b7bc021782f7':
    '70075f01eb63e9cae2927db260d470a3b5df20981fcf239a0ed2036e78d4605a',
    # The Store query-efficiency merge adds only the writer plan contract
    # to cluster-wal-check. Every Android Make assignment and recipe matches.
    'd55ce38c1033752385b63775663b110e77dcd06ae9f8c42196bd748c359bad7c':
        'fe74c2db29e569e655d1380a21e5f0769e8fc5cac796cdb46a4cb624ef4ea3ee',
}


def android_command_inputs(read_source, commit):
    from validation import promotion_unit_retention as retention

    values = retention.android_device_inputs(android_source(read_source), commit)
    makefile = values.get('make-complete')
    if makefile in ANDROID_MAKEFILE_EQUIVALENTS:
        values['make-complete'] = ANDROID_MAKEFILE_EQUIVALENTS[makefile]
    return values


def record_contract(lane, suite, record, candidate, raw, read_source):
    device = record['format'] == DEVICE_FORMAT
    jvm = record['format'] == JVM_FORMAT
    spec = SPECS[record['format']]
    command, ids = spec['command'], spec['ids']
    receipts.require(lane == spec['lane'] and suite['name'] == spec['suite']
                     and suite['ids'] == ids and len(suite['records']) == 1
                     and 'aggregate' not in suite and 'compatible_environments' not in suite
                     and record['sequence'] == 1 and record['origin']['kind'] == 'authenticated-ci'
                     and record['origin']['command'] == command
                     and record['outcomes'] == dict.fromkeys(ids, 'pass')
                     and suite['environment'] == record['environment'] == environment(raw, record['format']),
                     'Native whole-command scope, source or chronology differs')
    prior = record['source_commit']
    if device or jvm:
        receipts.require(android_command_inputs(read_source, prior)
                         == android_command_inputs(read_source, candidate),
                         'Native instrumentation command consumed inputs changed')
        if jvm:
            for path in ('tests/contracts', 'tests/playback', 'tests/sharing',
                         'crates/plurx-core/tests/fixtures'):
                receipts.require(same_jvm_fixture_tree(prior, candidate, path, read_source),
                                 'Native Gradle consumed fixture tree changed: ' + path)
        workflow_raw = read_source(prior, '.github/workflows/ci.yml')
        job = 'android_jvm' if jvm else 'android_device'
        receipts.require(scoped_workflow(workflow_raw, job)
                         == scoped_workflow(read_source(candidate, '.github/workflows/ci.yml'), job),
                         'Native Android consumed workflow changed')
        workflow = workflow_raw.decode()
        receipts.require(len(re.findall(r'^ +' + re.escape(command) + r'$', workflow, re.M)) == (2 if device else 1),
                         'Native Android workflow command differs')
        if device:
            device_summary(raw)
        else:
            jvm_outcomes(raw)
    else:
        for path in WEB_INPUTS:
            before, after = read_source(prior, path), read_source(candidate, path)
            receipts.require(before is not None and before == after,
                             'Node preflight consumed input changed: ' + path)
        receipts.require(tree_id(prior, 'crates/plurxd/src/web')
                         == tree_id(candidate, 'crates/plurxd/src/web'),
                         'Node preflight consumed web source changed')
        workflow_raw = read_source(prior, '.github/workflows/ci.yml')
        receipts.require(scoped_workflow(workflow_raw, 'preflight')
                         == scoped_workflow(read_source(candidate, '.github/workflows/ci.yml'), 'preflight'),
                         'Native Node consumed workflow changed')
        workflow = workflow_raw.decode()
        receipts.require(all(workflow.count('            node ' + path + '\n') == 1 for path in WEB_SCRIPTS),
                         'Native Node workflow commands differ')
        web_outcomes(raw, prior, read_source)


def authenticate(run, job, record, document):
    name = SPECS[record['format']]['job']
    receipts.require(run.get('workflow_id') == 'ci.yml' and job.get('name') == name
                     and job.get('status') == 'success' and type(job.get('attempt')) is int
                     and job['attempt'] == 1 and run.get('trigger_event') == 'workflow_dispatch',
                     'Native whole-command CI workflow, job, attempt or success differs')
    event = receipts.bounded_json(run['event_payload'].encode())
    inputs = event['inputs']
    receipts.require(event['ref'] == 'refs/heads/' + document['branch']
                     and inputs['promotion_pr'] == str(document['pr'])
                     and inputs['promotion_head_sha'] == record['source_commit']
                     and run['commit_sha'] == record['source_commit'],
                     'Native commands did not run on this main-bound effort')
