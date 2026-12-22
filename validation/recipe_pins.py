"""Reviewed recipe pins: one hash per protected recipe, one file per hash.

A receipt may stand in for a test run only under a recipe somebody reviewed.
Pinning a whole Makefile or workflow made every unrelated edit change the same
line, and a clean merge of two reviewed files had a third hash nobody pinned.
Here a file is split into slices and each protected slice has its own pin in
`validation/recipe-pins/<file>/<slice>.sha256`, so unrelated edits touch no
common line and their merge validates with the pins it already has.

The split is subtractive. A slice may go unpinned only when it is on a named
list of independent jobs, or is a Makefile rule of the plainest form that no
protected rule depends on. Everything else is hashed, and a construct the
splitter cannot place is refused. docs/ci/RECIPE-PINS.md has the rules.

`python3 -m validation.recipe_pins` lists the pins that do not match the
checkout. `--write <file>/<slice>` records one after its recipe is reviewed.
"""
from __future__ import annotations

import argparse
import hashlib
from pathlib import Path
import re
import sys

from validation import mirror_guard
from validation.python_unit_receipts import ReceiptError, require

ROOT = Path(__file__).resolve().parents[1]
DIRECTORY = 'validation/recipe-pins'
FRAME = '_frame'
HEAD = '_head'
WHOLE = '_file'

NATIVE_RULES = ('apple-build', 'apple-tv-navigation-test', 'desktop-macos-build',
                'desktop-macos-check', 'desktop-macos-test')
WEB_RULES = ('web-unit-check',)
MAKE_RULES = frozenset(NATIVE_RULES + WEB_RULES)

# Jobs whose bytes no receipt relies on. A job in neither this list nor the
# pin directory is refused, so a new job needs a decision before it is free.
INDEPENDENT_JOBS = {
    'ci.yml': frozenset({
        'mobile_version', 'structure', 'rust_compile', 'cluster_store_legacy',
        'cluster_store_shards', 'cluster_store_shadow', 'cluster_store', 'cluster_topology',
        'cluster_transport_recovery_contracts', 'cluster_transport_recovery_voter',
        'cluster_transport_recovery_learner', 'cluster_transport_recovery', 'cluster_wal',
        'cluster_daemon', 'web_layout', 'vod_web', 'android_jvm', 'android_apks',
        'android_device', 'package_smoke', 'publish_main', 'rust_coverage',
        'rust_coverage_report', 'badge',
    }),
    'main-fast-lane.yml': frozenset({
        'worker_control_proof', 'rust_compile', 'web_compile', 'apple_compile', 'android_compile',
    }),
    'rust-units.yml': frozenset(),
}
PINNED_JOBS = {
    'ci.yml': frozenset({'scope', 'preflight', 'check', 'apple', 'pr_gate'}),
    'main-fast-lane.yml': frozenset({
        'paperwork', 'scope', 'structure', 'preflight', 'rust_units', 'promotion_gate',
    }),
    'rust-units.yml': frozenset({
        'select', 'rust_units_archive', 'shard', 'verdict', 'rust_units_baseline', 'gate',
    }),
}
# Artifacts a pinned job reads as evidence. An independent job may not upload one.
EVIDENCE_ARTIFACTS = re.compile(r'official-rust|source-gate|effort-qualification|rust-units-')
WHOLE_FILES = ('.config/nextest.toml', 'rust-toolchain.toml', 'validation/evidence.py',
               'validation/rust-unit-inputs.toml', 'validation/rust_units.py')

_DIRECTIVES = frozenset({
    'include', '-include', 'sinclude', 'define', 'endef', 'export', 'unexport', 'override',
    'private', 'undefine', 'vpath', 'load', '-load', 'ifdef', 'ifndef', 'ifeq', 'ifneq',
    'else', 'endif',
})
_NAMES = r'[a-z0-9][a-z0-9-]*(?: [a-z0-9][a-z0-9-]*)*'
_PLAIN_RULE = re.compile(rf'({_NAMES}):((?: [a-z0-9][a-z0-9-]*)*) *(?:#[^\\]*)?')
_PHONY = re.compile(rf'\.PHONY: ({_NAMES})')
# Adding a Node test to the suite is not a recipe change: both sides of a
# receipt still need identical Makefiles and identical test sources.
_NODE_TEST = r'tests/(?:web|playback)/[A-Za-z0-9_-][A-Za-z0-9_.-]*\.test\.js'
_NODE_LINE = re.compile(rf'\t@node (?:--test )?{_NODE_TEST}(?: {_NODE_TEST})*')
_SHELL_COMMENT = re.compile(r'\t# [^$\\]*')


def _without_node_tests(lines):
    """One marker stands for each run of Node tests, so losing them all shows."""
    kept = []
    for line in lines:
        if _SHELL_COMMENT.fullmatch(line):
            continue
        if _NODE_LINE.fullmatch(line):
            line = '<node tests>'
            if kept and kept[-1] == line:
                continue
        kept.append(line)
    return kept


def digest(raw):
    return hashlib.sha256(raw).hexdigest()


def _text(raw, what):
    require(isinstance(raw, bytes), 'Missing ' + what)
    try:
        text = raw.decode('utf-8')
    except UnicodeDecodeError:
        raise ReceiptError(what + ' is not UTF-8') from None
    require(text.endswith('\n') and not re.search('[\x00-\x08\x0b-\x1f\x7f-\x9f\u2028\u2029\ufeff]', text),
            what + ' has characters that hide line structure')
    return text


def _logical_lines(text):
    """Join backslash continuations, as make does before it reads a line."""
    joined = []
    for line in text[:-1].split('\n'):
        if joined and joined[-1][1]:
            joined[-1][0] += '\n' + line
        else:
            joined.append([line, False])
        joined[-1][1] = (len(line) - len(line.rstrip('\\'))) % 2 == 1
    require(not joined[-1][1], 'Makefile ends inside a continued line')
    return [line for line, _ in joined]


def makefile_slices(raw):
    """Every protected rule by name, and one frame holding all else that counts.

    Only a plain rule outside the protected closure is left out, with its own
    recipe lines. Assignments, conditionals, exports, special targets and any
    line of another shape stay in the frame, and a marker keeps each protected
    rule's place among them.
    """
    lines = _logical_lines(_text(raw, 'Makefile'))
    plain = {}
    for line in lines:
        rule = _PLAIN_RULE.fullmatch(line)
        if rule and line.split()[0].rstrip(':') not in _DIRECTIVES:
            for name in rule[1].split():
                plain.setdefault(name, []).append(rule[2].split())
    protected, due = set(), list(MAKE_RULES)
    while due:
        name = due.pop()
        if name not in protected:
            protected.add(name)
            due.extend(item for needs in plain.get(name, []) for item in needs)
    for name in MAKE_RULES:
        require(len(plain.get(name, [])) == 1, 'Makefile needs exactly one plain rule for ' + name)

    slices, frame = {}, []
    current, depth = None, 0
    for line in lines:
        words = line.split()
        if not words:
            continue
        if line.startswith('\t'):
            require(current is not None, 'Makefile recipe line has no rule')
            if current:
                current.append(line)
            continue
        if line.startswith('#'):
            continue
        word = words[0].rstrip(':')
        require(word not in ('define', 'endef'), 'Makefile define blocks are not supported')
        rule = _PLAIN_RULE.fullmatch(line) if word not in _DIRECTIVES else None
        phony = _PHONY.fullmatch(line)
        if rule and depth == 0:
            names = rule[1].split()
            guarded = protected.intersection(names)
            if not guarded:
                current = []  # an inert rule: its recipe lines go with it
                continue
            require(len(names) == 1, 'A protected Makefile rule names several targets')
            name = names[0]
            require(name not in slices, 'Makefile has a second rule for ' + name)
            frame.append('<rule ' + name + '>')
            current = slices[name] = [name + ':' + rule[2]]  # its help comment is inert
            continue
        if phony and depth == 0:
            kept = sorted(protected.intersection(phony[1].split()))
            if kept:
                frame.append('.PHONY: ' + ' '.join(kept))
                current = frame
            else:
                current = []
            continue
        if word in ('ifdef', 'ifndef', 'ifeq', 'ifneq') or re.match(r'(ifeq|ifneq)\(', word):
            depth += 1
        elif word == 'endif':
            depth -= 1
            require(depth >= 0, 'Makefile conditional is unbalanced')
        frame.append(line)
        current = frame
    require(depth == 0, 'Makefile conditional is unbalanced')
    require(MAKE_RULES <= set(slices), 'A protected Makefile rule is conditional')
    for name, kept in slices.items():
        if name in WEB_RULES:
            kept[1:] = _without_node_tests(kept[1:])
        require(not re.search(r'\bMAKE\b|(?<![\w./-])g?make(?![\w.-])', '\n'.join(kept[1:])),
                'A protected Makefile rule runs make again: ' + name)
    slices[FRAME] = frame
    return {name: ('\n'.join(kept) + '\n').encode() for name, kept in slices.items()}


_KEY = re.compile(r'( *(?:- +)?)(?:[A-Za-z0-9_.-]+|"[^"\\]*"|\'[^\']*\'):(?: +(.*))?')
_BLOCK = re.compile(r'[|>][-+0-9]*(?: +#.*)?')
_CLOSED = re.compile(r'(?:"(?:[^"\\]|\\.)*"|\'(?:[^\']|\'\')*\'|\[[^\[\]]*\]|\{[^{}]*\})(?: +#.*)?')


def workflow_slices(raw):
    """The bytes above `jobs:` and each job's own, without comment-only lines.

    The images carry no YAML parser, so this accepts only the block layout the
    workflows use and refuses anything that could make a parser see different
    jobs from the ones split here.
    """
    lines = _text(raw, 'workflow')[:-1].split('\n')
    slices, current, roots = {HEAD: []}, HEAD, []
    block = None  # indent of the key that opened the current block scalar
    blank = []  # blank lines count only between two lines of one scalar
    in_jobs = False
    for number, line in enumerate(lines, 1):
        where = f'workflow line {number}'
        indent = len(line) - len(line.lstrip(' '))
        if not line.strip():
            if block is not None:
                blank.append(line)
            continue
        require('\t' not in line[:indent + 1], where + ' is indented with a tab')
        if block is not None:
            if indent > block:
                slices[current] += [*blank, line]
                blank = []
                continue
            block = None
        blank = []
        if line.lstrip().startswith('#'):
            continue
        content = line[indent:]
        key = _KEY.fullmatch(line)
        value = (key[2] if key else re.sub(r'^(?:- +)+', '', content)) or ''
        value = value.strip()
        require(not re.match(r'- +-(?: |$)', content), where + ' nests one list item in another')
        if indent == 0:
            require(key is not None and re.match(r'[a-z]+:', line), where + ' is not a plain root key')
            root = line.partition(':')[0]
            require(root not in roots, 'workflow has two root keys named ' + root)
            require(not in_jobs, 'workflow has a root key after jobs')
            roots.append(root)
            if root == 'jobs':
                require(line == 'jobs:', 'workflow jobs are not a plain block')
                in_jobs = True
                continue
        elif in_jobs and indent < 4:
            job = re.fullmatch(r'  ([a-z][a-z0-9_]*):', line)
            require(job is not None, where + ' is not a plain job key')
            require(job[1] not in slices, 'workflow has two jobs named ' + job[1])
            current = job[1]
            slices[current] = []
        # Stripping the mirror gate can leave a condition starting `!cancelled()`.
        require(not re.match(r'[&*%@`?]|!(?!cancelled\(\) )|<<', value) and not re.match(r'(?:- +)?(?:<<|\?)', content),
                where + ' uses an anchor, alias, tag or merge key')
        closed = _CLOSED.fullmatch(value) is not None
        require(value[:1] not in ('"', "'", '[', '{') or closed, where + ' opens a value it does not close')
        require(key is not None or closed or not re.search(r':(?: |$)', value), where + ' has a key of another form')
        if _BLOCK.fullmatch(value):
            require('+' not in value.split()[0], where + ' keeps trailing blank lines')
            block = len(key[1]) if key else indent
        slices[current].append(line)
    require(in_jobs and len(slices) > 1, 'workflow has no jobs')
    require(all(slices[name] for name in slices), 'workflow has an empty section')
    return {name: ('\n'.join(kept) + '\n').encode() for name, kept in slices.items()}


def check_job_edges(workflow, slices):
    """A pinned job may take only a result, never a value, from a free job."""
    pinned, free = PINNED_JOBS[workflow], INDEPENDENT_JOBS[workflow]
    jobs = set(slices) - {HEAD}
    require(jobs >= pinned, 'workflow lost a pinned job: ' + ', '.join(sorted(pinned - jobs)))
    require(jobs <= pinned | free,
            'workflow has a job that is neither pinned nor independent: ' + ', '.join(sorted(jobs - pinned - free)))
    titles = [(re.findall(rb'(?m)^    name: *(.*)$', slices[name]) or [name.encode()])[0].strip(b' "\'')
              for name in jobs]
    require(len(titles) == len(set(titles)), 'workflow has two jobs with one name')
    for name in pinned:
        read = {item.decode() for item in re.findall(rb"needs\s*(?:\.\s*|\[\s*['\"])([A-Za-z0-9_-]+)(?:['\"]\s*\])?\s*"
                                                    rb"(?:\.\s*|\[\s*['\"])outputs", slices[name])}
        require(read <= pinned, f'pinned job {name} reads outputs of an independent job')
    for name in jobs & free:
        for step in re.split(r'(?m)^      - ', slices[name].decode())[1:]:
            require('upload-artifact' not in step or not EVIDENCE_ARTIFACTS.search(step),
                    f'independent job {name} uploads a reviewed evidence artifact')


def pin_path(owner, name):
    return f'{DIRECTORY}/{owner}/{name}.sha256'


def owner_of(path):
    return path.rsplit('/', 1)[-1]


def read_pin(owner, name):
    path = ROOT / pin_path(owner, name)
    require(path.is_file() and not path.is_symlink(), 'No reviewed pin: ' + pin_path(owner, name))
    raw = path.read_bytes()
    require(re.fullmatch(rb'[0-9a-f]{64}\n', raw) is not None, 'Malformed pin: ' + pin_path(owner, name))
    return raw[:-1].decode()


def require_pinned(owner, slices, names, message):
    for name in sorted(names):
        require(digest(slices[name]) == read_pin(owner, name), f'{message}: {owner}/{name}')


def require_reviewed_makefile(raw, rules, message='Unreviewed Makefile recipe'):
    """`rules`, all they depend on, and the frame are what somebody reviewed."""
    slices = makefile_slices(raw)
    others = MAKE_RULES - set(rules)
    require_pinned('Makefile', slices, set(slices) - others, message)


def require_reviewed_workflow(workflow, raw, message='Unreviewed workflow recipe'):
    slices = workflow_slices(raw)
    check_job_edges(workflow, slices)
    require_pinned(workflow, slices, PINNED_JOBS[workflow] | {HEAD}, message)


def require_reviewed_file(path, raw, message='Unreviewed recipe file'):
    require(isinstance(raw, bytes) and digest(raw) == read_pin(owner_of(path), WHOLE), f'{message}: {path}')


def checkout_slices():
    """Every slice the checkout must have a pin for, keyed (owner, name)."""
    found = {('Makefile', name): raw for name, raw in makefile_slices((ROOT / 'Makefile').read_bytes()).items()}
    for workflow in PINNED_JOBS:
        raw = mirror_guard.read_file(ROOT / '.forgejo/workflows' / workflow, binary=True)
        slices = workflow_slices(project_workflow(workflow, raw))
        check_job_edges(workflow, slices)
        found.update({(workflow, name): slices[name] for name in PINNED_JOBS[workflow] | {HEAD}})
    found.update({(owner_of(path), WHOLE): (ROOT / path).read_bytes() for path in WHOLE_FILES})
    return found


def project_workflow(workflow, raw):
    """The bytes each consumer hashes: gate removed, moved paths respelled."""
    if workflow == 'ci.yml':
        return mirror_guard.historical_recipe(raw)
    if workflow == 'main-fast-lane.yml':
        from validation.nextest_shard_continuation import main_workflow_projection
        return main_workflow_projection(raw)
    return mirror_guard.strip(raw)


def problems():
    """Stale, missing and orphan pins; empty when the directory is exact."""
    found = checkout_slices()
    result = []
    for (owner, name), raw in sorted(found.items()):
        try:
            current = read_pin(owner, name)
        except ReceiptError as error:
            result.append(str(error))
            continue
        if current != digest(raw):
            result.append(f'Pin does not match the checkout: {owner}/{name}')
    expected = {pin_path(owner, name) for owner, name in found}
    present = {path.relative_to(ROOT).as_posix() for path in (ROOT / DIRECTORY).rglob('*') if not path.is_dir()}
    result.extend('Unexpected file: ' + path for path in sorted(present - expected))
    return result


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--write', nargs='+', metavar='FILE/SLICE', default=[],
                        help='record these slices as reviewed; name each one')
    selected = parser.parse_args(argv).write
    found = {owner + '/' + name: (owner, name, raw) for (owner, name), raw in checkout_slices().items()}
    for key in selected:
        require(key in found, 'No such recipe slice: ' + key)
    for key in selected:
        owner, name, raw = found[key]
        path = ROOT / pin_path(owner, name)
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(digest(raw) + '\n', encoding='ascii')
    remaining = problems()
    for problem in remaining:
        print(problem)
    if remaining:
        print('Review each changed recipe, then: python3 -m validation.recipe_pins --write <file>/<slice>')
    return 1 if remaining else 0


if __name__ == '__main__':
    sys.exit(main())
