"""Reviewed recipe pins: one hash per protected recipe, one file per hash.

A receipt may stand in for a test run only under a recipe somebody reviewed.
Pinning a whole Makefile or workflow made every unrelated edit change the same
line, and a clean merge of two reviewed files had a third hash nobody pinned.
Here a file is split into slices and each protected slice has its own pin in
`validation/recipe-pins/<file>/<slice>.sha256`, so unrelated edits touch no
common line and their merge validates with the pins it already has.

The split is subtractive. A slice may go unpinned only when it is a job
marked independent, or is a Makefile rule of the plainest form that no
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

# A job outside this table needs its own marker file, <job>.independent, so two
# branches that each add a job touch no common line. A job with neither is refused.
PINNED_JOBS = {
    'ci.yml': frozenset({'scope', 'preflight', 'rust_units', 'check', 'apple', 'pr_gate'}),
    'main-fast-lane.yml': frozenset({
        'paperwork', 'scope', 'structure', 'preflight', 'rust_units', 'promotion_gate',
        'web_compile', 'apple_compile',  # these two produce the web and native receipts
        'family_gate',  # scripts/land reads its result as a combined run's verdict
        'apple_receipts',  # its result can stand in for apple_compile at the gate
        'rust_compile', 'rust_gate_reuse',  # one records a passed Rust gate, the other reuses it
    }),
    'rust-units.yml': frozenset({
        'select', 'rust_units_archive', 'shard', 'verdict', 'rust_units_recheck',
        'rust_units_baseline', 'gate',
    }),
}
# Every job of these is pinned: a marker file may not free one.
FULLY_PINNED = frozenset({'rust-units.yml'})
# Artifacts a pinned job reads as evidence. An independent job may not upload one.
EVIDENCE_ARTIFACTS = re.compile(r'official-rust|source-gate|effort-qualification|rust-units-'
                                r'|rust-gate-|native-adoption|web-unit-adoption|tv-navigation|formal-model')
_JOB_TITLE = re.compile(r'[A-Za-z0-9][A-Za-z0-9_ ,/().-]*(?:\$\{\{ matrix\.[a-z_]+ \}\}\)?)?')
_ARTIFACT = re.compile(r'[a-z][a-z0-9-]*(?:\$\{\{ (?:matrix|github)\.[a-z_]+ \}\}-?)*')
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
_NAMED = r'[A-Za-z_][A-Za-z0-9_]*'
_ASSIGN = rf'(?:(?:override|export) )*{_NAMED} *(?:\?=|\+=|:=|::=|=)'
# What the frame may hold. Any of these is hashed; a line that could give a
# protected rule a prerequisite this splitter does not follow is refused.
_FRAME_LINE = re.compile(
    rf'(?s)(?:{_ASSIGN}.*|\.DEFAULT_GOAL :?= .*|{_NAMES}: {_ASSIGN}.*|\.(?!PHONY|EXTRA_PREREQS)[A-Z_]+:(?: {_NAMES})?'
    rf'|(?:un)?export(?: {_NAMED})+|(?:ifdef|ifndef) {_NAMED}|(?:else )?(?:ifeq|ifneq) .*|else|endif)')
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
    require(not any(mark.isspace() and mark not in ' \t\n' for mark in text),
            what + ' has a space that only looks like one')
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
            current = None
            continue
        if word in ('ifdef', 'ifndef', 'ifeq', 'ifneq') or re.match(r'(ifeq|ifneq)\(', word):
            depth += 1
        elif word == 'endif':
            depth -= 1
            require(depth >= 0, 'Makefile conditional is unbalanced')
        require(_FRAME_LINE.fullmatch(line) is not None and not re.search(r'\$[({]eval\b', line),
                'Makefile has a global line of an unsupported form')
        frame.append(line)
        current = None  # make reads a tab line here as more global text, not a recipe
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
    scalar = None  # indent of the last key or item, once it has a value of its own
    for number, line in enumerate(lines, 1):
        where = f'workflow line {number}'
        indent = len(line) - len(line.lstrip(' '))
        if not line.strip(' '):
            require(not line, where + ' holds only spaces')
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
        if line[indent:].startswith('#'):
            continue
        require(scalar is None or indent <= scalar, where + ' continues a value from the line above')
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
                in_jobs, scalar = True, None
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
        require(key is not None or content.startswith('- '), where + ' continues a value from the line above')
        if _BLOCK.fullmatch(value):
            require('+' not in value.split()[0], where + ' keeps trailing blank lines')
            block = len(key[1]) if key else indent
        scalar = (len(key[1]) if key else indent) if value and not value.startswith('#') else None
        slices[current].append(line)
    require(in_jobs and len(slices) > 1, 'workflow has no jobs')
    require(all(slices[name] for name in slices), 'workflow has an empty section')
    return {name: ('\n'.join(kept) + '\n').encode() for name, kept in slices.items()}


def check_job_edges(workflow, slices):
    """A pinned job may take only a result, never a value, from a free job.

    The title and artifact rules stop accidents. A consumer still authenticates
    the run, the job and the artifact it reads.
    """
    pinned, free = PINNED_JOBS[workflow], independent_jobs(workflow)
    jobs = set(slices) - {HEAD}
    require(not pinned & free, 'job is both pinned and independent: ' + ', '.join(sorted(pinned & free)))
    require(jobs >= pinned, 'workflow lost a pinned job: ' + ', '.join(sorted(pinned - jobs)))
    require(jobs <= pinned | free,
            'workflow has a job that is neither pinned nor independent: ' + ', '.join(sorted(jobs - pinned - free)))
    titles = [job_title(name, slices[name].decode(), name in pinned) for name in sorted(jobs)]
    require(len(titles) == len(set(titles)), 'workflow has two jobs with one name')
    for name in pinned:
        read = {item.decode() for item in re.findall(rb"needs\s*(?:\.\s*|\[\s*['\"])([A-Za-z0-9_-]+)(?:['\"]\s*\])?\s*"
                                                    rb"(?:\.\s*|\[\s*['\"])outputs", slices[name])}
        require(read <= pinned, f'pinned job {name} reads outputs of an independent job')
    for name in jobs & free:
        check_uploads(name, slices[name].decode())


def job_title(name, text, pinned):
    require(not re.search(r'(?m)^    ["\']', text), f'job {name} has a quoted key')
    titles = re.findall(r'(?m)^    name:(.*)$', text)
    require(len(titles) <= 1, f'job {name} has two names')
    if not titles:
        return name
    require(pinned or _JOB_TITLE.fullmatch(titles[0].strip(' ')) is not None, f'job {name} has a name that is not plain text')
    return titles[0].strip(' "\'')


def check_uploads(name, text):
    steps = [step for step in re.split(r'(?m)^      - ', text)[1:] if 'upload-artifact' in step]
    require(text.count('upload-artifact') == sum(step.count('upload-artifact') for step in steps),
            f'independent job {name} uploads outside a plain step')
    for step in steps:
        names = re.findall(r'(?m)^          name:(.*)$', step)
        require(len(names) == 1 and _ARTIFACT.fullmatch(names[0].strip(' ')) is not None,
                f'independent job {name} uploads an artifact without a literal name')
        require(not EVIDENCE_ARTIFACTS.search(step), f'independent job {name} uploads a reviewed evidence artifact')


def marker_path(workflow, job):
    return f'{DIRECTORY}/{workflow}/{job}.independent'


def independent_jobs(workflow):
    folder = ROOT / DIRECTORY / workflow
    require_real(folder)
    found = set()
    for path in folder.glob('*.independent'):
        require_real(path)
        require(workflow not in FULLY_PINNED, workflow + ' may have no independent job')
        require(path.is_file() and path.read_bytes() == b'independent\n', 'Malformed marker: ' + marker_path(workflow, path.stem))
        found.add(path.stem)
    return frozenset(found)


def require_real(path):
    """No part of a pin's path below the checkout may be a link."""
    while path != ROOT:
        require(not path.is_symlink(), 'Recipe pins may not be links: ' + str(path.relative_to(ROOT)))
        path = path.parent


def without_next_comment(block):
    """A job's text ends with one blank line; a comment below it is about the next job.

    A comment holding a character some YAML parsers end a line at is kept, because
    a key could follow it.
    """
    return re.sub(r'\n(?:[ \t]*\n| {0,2}#[^\n\r\x85\u2028\u2029]*(?:\n|\Z))*\Z', '\n\n', block)


def pin_path(owner, name):
    return f'{DIRECTORY}/{owner}/{name}.sha256'


def owner_of(path):
    return path.rsplit('/', 1)[-1]


def read_pin(owner, name, baseline=None):
    """The reviewed hash. With `baseline`, the pin must also say it stands for it."""
    path = ROOT / pin_path(owner, name)
    require_real(path)
    require(path.is_file(), 'No reviewed pin: ' + pin_path(owner, name))
    found = re.fullmatch(rb'([0-9a-f]{64})\n(?:stands-for ([0-9a-f]{40})\n)?', path.read_bytes())
    require(found is not None, 'Malformed pin: ' + pin_path(owner, name))
    require(owner == 'ci.yml' or not found[2], f'Only a ci.yml pin can stand for a baseline: {owner}/{name}')
    require(baseline is None or (found[2] or b'').decode() == baseline,
            f'Pin does not stand for the reviewed baseline: {owner}/{name}')
    return found[1].decode()


def require_pinned(owner, slices, names, message, baseline=None):
    for name in sorted(names):
        require(digest(slices[name]) == read_pin(owner, name, baseline), f'{message}: {owner}/{name}')


def require_reviewed_makefile(raw, rules, message='Unreviewed Makefile recipe'):
    """`rules`, all they depend on, and the frame are what somebody reviewed."""
    slices = makefile_slices(raw)
    others = MAKE_RULES - set(rules)
    require_pinned('Makefile', slices, set(slices) - others, message)


def require_reviewed_workflow(workflow, raw, message='Unreviewed workflow recipe', baseline=None):
    slices = workflow_slices(raw)
    check_job_edges(workflow, slices)
    require_pinned(workflow, slices, PINNED_JOBS[workflow] | {HEAD}, message, baseline)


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
    try:
        return _problems(checkout_slices())
    except ReceiptError as error:
        return [str(error)]


def _problems(found):
    result = []
    expected = {pin_path(owner, name) for owner, name in found}
    for workflow in PINNED_JOBS:
        raw = mirror_guard.read_file(ROOT / '.forgejo/workflows' / workflow, binary=True)
        jobs = set(workflow_slices(project_workflow(workflow, raw)))
        expected |= {marker_path(workflow, job) for job in independent_jobs(workflow) & jobs}
    for (owner, name), raw in sorted(found.items()):
        try:
            current = read_pin(owner, name)
        except ReceiptError as error:
            result.append(str(error))
            continue
        if current != digest(raw):
            result.append(f'Pin does not match the checkout: {owner}/{name}')
    present = {path.relative_to(ROOT).as_posix() for path in (ROOT / DIRECTORY).rglob('*') if not path.is_dir()}
    result.extend('Unexpected file: ' + path for path in sorted(present - expected))
    return result


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument('--write', nargs='+', metavar='FILE/SLICE', default=[],
                        help='record these slices as reviewed; name each one')
    parser.add_argument('--stands-for', metavar='COMMIT',
                        help='also record that the written ci.yml slices do what this baseline commit does')
    options = parser.parse_args(argv)
    selected, baseline = options.write, options.stands_for
    require(baseline is None or (re.fullmatch('[0-9a-f]{40}', baseline) and selected
                                 and all(key.startswith('ci.yml/') for key in selected)),
            '--stands-for takes a full commit and only ci.yml slices')
    found = {owner + '/' + name: (owner, name, raw) for (owner, name), raw in checkout_slices().items()}
    for key in selected:
        require(key in found, 'No such recipe slice: ' + key)
    for key in selected:
        owner, name, raw = found[key]
        path = ROOT / pin_path(owner, name)
        path.parent.mkdir(parents=True, exist_ok=True)
        before = path.read_text(encoding='ascii') if path.is_file() else ''
        if 'stands-for' in before and not baseline:
            print(f'{key} no longer stands for the reviewed baseline; see docs/ci/RECIPE-PINS.md')
        path.write_text(digest(raw) + '\n' + (f'stands-for {baseline}\n' if baseline else ''), encoding='ascii')
    remaining = problems()
    for problem in remaining:
        print(problem)
    if remaining:
        print('A form the splitter refuses needs a change to validation/recipe_pins.py; no --write clears it.')
        print('Review each changed recipe, then: python3 -m validation.recipe_pins --write <file>/<slice>')
    return 1 if remaining else 0


if __name__ == '__main__':
    try:
        sys.exit(main())
    except ReceiptError as refusal:
        sys.exit(str(refusal))
