"""Unrelated edits merge with their pins intact; a protected edit is refused."""
import re
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

from validation import mirror_guard, native_receipts, recipe_pins as pins, web_unit_receipts
from validation import workspace_rust_continuation as workspace
from validation.promotion_unit_retention import is_protocol_path
from validation.python_unit_receipts import ReceiptError

ROOT = Path(__file__).resolve().parents[2]
MAKEFILE = (ROOT / 'Makefile').read_bytes()
WORKFLOWS = '.forgejo/workflows/'


def workflow(name):
    return pins.project_workflow(name, mirror_guard.read_file(ROOT / WORKFLOWS / name, binary=True))


class CheckoutPinTests(unittest.TestCase):
    def test_every_pin_matches_the_checkout_and_none_is_extra(self):
        self.assertEqual(pins.problems(), [], 'Review the recipe, then record it: docs/ci/RECIPE-PINS.md')

    def test_job_lists_are_disjoint_and_name_only_real_jobs(self):
        for name, pinned in pins.PINNED_JOBS.items():
            free = pins.independent_jobs(name)
            jobs = set(pins.workflow_slices(workflow(name))) - {pins.HEAD}
            with self.subTest(workflow=name):
                self.assertFalse(pinned & free)
                self.assertEqual(pinned | free, jobs)

    def test_pins_are_strict_files_the_receipt_protocol_may_change(self):
        path = pins.pin_path('ci.yml', 'check')
        self.assertTrue(is_protocol_path(path))
        self.assertTrue(is_protocol_path(pins.marker_path('ci.yml', 'badge')))
        for other in (path + '.py', 'validation/recipe-pins/../runner.py', 'validation/recipe-pins/x/y/z.sha256',
                      'validation/recipe-pins/ci.yml/run.py'):
            self.assertFalse(is_protocol_path(other), other)
        with tempfile.TemporaryDirectory() as temporary, patch.object(pins, 'ROOT', Path(temporary)):
            target = Path(temporary) / path
            target.parent.mkdir(parents=True)
            with self.assertRaises(ReceiptError):
                pins.read_pin('ci.yml', 'check')
            for bad in (b'', b'a' * 64, b'a' * 63 + b'\n', b'A' * 64 + b'\n', b'a' * 64 + b'\n\n',
                        b'a' * 64 + b'\nstands-for ' + b'b' * 39 + b'\n', b'a' * 64 + b'\nstands-for main\n',
                        b'<<<<<<< HEAD\n' + b'a' * 64 + b'\n'):
                target.write_bytes(bad)
                with self.subTest(bad=bad[:12]), self.assertRaises(ReceiptError):
                    pins.read_pin('ci.yml', 'check')

    def test_links_and_malformed_markers_are_refused(self):
        with tempfile.TemporaryDirectory() as temporary, patch.object(pins, 'ROOT', Path(temporary)):
            real = Path(temporary) / 'elsewhere'
            real.mkdir()
            (real / 'check.sha256').write_bytes(b'a' * 64 + b'\n')
            (real / 'badge.independent').write_bytes(b'independent\n')
            folder = Path(temporary) / pins.DIRECTORY
            folder.mkdir(parents=True)
            (folder / 'ci.yml').symlink_to(real)
            for read in (lambda: pins.read_pin('ci.yml', 'check'), lambda: pins.independent_jobs('ci.yml')):
                with self.assertRaisesRegex(ReceiptError, 'may not be links'):
                    read()
            (folder / 'ci.yml').unlink()
            real.rename(folder / 'ci.yml')
            self.assertEqual(pins.independent_jobs('ci.yml'), {'badge'})
            (folder / 'ci.yml/badge.independent').write_bytes(b'')
            with self.assertRaisesRegex(ReceiptError, 'Malformed marker'):
                pins.independent_jobs('ci.yml')

    def test_no_marker_frees_a_job_of_a_fully_pinned_workflow(self):
        with tempfile.TemporaryDirectory() as temporary, patch.object(pins, 'ROOT', Path(temporary)):
            path = Path(temporary) / pins.marker_path('rust-units.yml', 'extra')
            path.parent.mkdir(parents=True)
            path.write_bytes(b'independent\n')
            with self.assertRaisesRegex(ReceiptError, 'may have no independent job'):
                pins.independent_jobs('rust-units.yml')

    def test_a_ci_recipe_stands_for_the_baseline_only_when_its_review_says_so(self):
        raw, base = workflow('ci.yml'), workspace.DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE
        self.assertTrue(workspace.pinned_workflow(raw))
        with tempfile.TemporaryDirectory() as temporary:
            shutil.copytree(ROOT / pins.DIRECTORY, Path(temporary) / pins.DIRECTORY)
            with patch.object(pins, 'ROOT', Path(temporary)):
                for job in sorted(pins.PINNED_JOBS['ci.yml'] | {pins.HEAD}):
                    path = Path(temporary) / pins.pin_path('ci.yml', job)
                    kept = path.read_bytes()
                    for other in (kept[:65], kept[:65] + b'stands-for ' + b'0' * 40 + b'\n'):
                        path.write_bytes(other)
                        with self.subTest(job=job):
                            pins.require_reviewed_workflow('ci.yml', raw)
                            self.assertFalse(workspace.pinned_workflow(raw))
                    path.write_bytes(kept)
                pins.require_reviewed_workflow('ci.yml', raw, baseline=base)

    def test_a_comment_that_a_parser_may_end_early_is_kept(self):
        job = '  a:\n    name: x\n'
        for tail in ('', '\n', '  # Next.\n', '\n# Next.\n  # More.\n\n', '  # Next.'):
            self.assertEqual(pins.without_next_comment(job + tail), job + '\n')
        for tail in ('    continue-on-error: true\n', *(f'  # Next.{end}    continue-on-error: true\n' for end in '\r\x85\u2028\u2029')):
            with self.subTest(tail=tail):
                self.assertIn('continue-on-error', pins.without_next_comment(job + tail))

    def test_no_node_test_names_a_path_the_web_receipt_leaves_out(self):
        names = {Path(path).name for path in web_unit_receipts.EXEMPT} | {'client-fixes.d', 'recipe-pins'}
        for folder in ('tests/web', 'tests/playback'):
            for path in (ROOT / folder).glob('*.test.js'):
                text = path.read_text(encoding='utf-8')
                with self.subTest(path=path.name):
                    self.assertEqual([name for name in names if name in text], [])


def rule_header(name):
    """A rule's own first line, whatever its help text says."""
    return re.search(rb'(?m)^' + name.encode() + rb':(?!:).*\n', MAKEFILE)[0]


def node_line():
    """The first test line of web-unit-check, whichever test that is."""
    return re.search(rb'(?m)^\t@node --test \S+\n', MAKEFILE[MAKEFILE.index(rule_header('web-unit-check')):])[0]


class MakefileTests(unittest.TestCase):
    def check(self, raw):
        pins.require_reviewed_makefile(raw, pins.MAKE_RULES)

    def refused(self, raw):
        self.assertNotEqual(raw, MAKEFILE)
        with self.assertRaises(ReceiptError):
            self.check(raw)

    def swap(self, old, new):
        self.assertEqual(MAKEFILE.count(old), 1, old)
        return MAKEFILE.replace(old, new)

    def test_unrelated_edits_keep_the_reviewed_pins(self):
        self.check(MAKEFILE)
        test, header = node_line(), rule_header('apple-build')
        for raw in (
            MAKEFILE + b'\n.PHONY: new-check\nnew-check: fmt-check # Help\n\t@$(MAKE) lint && FOO=$$BAR ./x \\\n\t  --y\n',
            self.swap(test, test + b'\t# Why this one exists.\n\t@node --test tests/web/new.test.js tests/playback/b-2.test.js\n'),
            self.swap(test, b''),
            MAKEFILE + b'\n# A comment about apple-build:\n',
            self.swap(header, header[:-1] + b' # reworded\n'),
        ):
            self.assertNotEqual(raw, MAKEFILE)
            self.check(raw)

    def test_each_protected_recipe_change_is_refused(self):
        for name in sorted(pins.MAKE_RULES):
            header = rule_header(name)
            with self.subTest(rule=name):
                self.refused(self.swap(header, header + b'\t@true\n'))
                self.refused(self.swap(header, header.replace(b':', b': fmt-check', 1)))
                self.refused(MAKEFILE + b'\n' + name.encode() + b':\n\t@echo unreviewed\n')
                self.refused(MAKEFILE + b'\n' + name.encode() + b':: fmt-check\n')
                self.refused(MAKEFILE + b'\n' + name.encode() + b': PATH = /tmp\n')
                self.refused(self.swap(header, b'ifdef CI\n' + header))
                self.refused(self.swap(header, b'other ' + header))

    def test_each_receipt_family_names_its_own_rules(self):
        header = rule_header('web-unit-check')
        web = self.swap(header, header + b'\t@node scripts/unreviewed.js\n')
        self.assertTrue(native_receipts.reviewed_build_spec('Makefile', web))
        with self.assertRaises(ReceiptError):
            pins.require_reviewed_makefile(web, pins.WEB_RULES)
        header = rule_header('apple-build')
        native = self.swap(header, header + b'\t@true\n')
        self.assertFalse(native_receipts.reviewed_build_spec('Makefile', native))
        pins.require_reviewed_makefile(native, pins.WEB_RULES)

    def test_what_a_protected_rule_depends_on_is_protected(self):
        header = rule_header('web-unit-check')
        raw = self.swap(header, header.replace(b':', b': helper', 1)) + b'\nhelper: deeper\n\t@true\n\ndeeper:\n\t@true\n'
        slices = pins.makefile_slices(raw)
        self.assertLessEqual({'helper', 'deeper'}, set(slices))
        self.assertNotEqual(slices['deeper'], pins.makefile_slices(raw.replace(b'deeper:\n\t@true', b'deeper:\n\t@false'))['deeper'])

    def test_global_make_constructs_cannot_reach_a_protected_rule_unseen(self):
        for line in (
            b'SHELL := /bin/true', b'.SHELLFLAGS := -c', b'.ONESHELL:', b'.IGNORE:', b'.SILENT: web-unit-check',
            b'.RECIPEPREFIX := >', b'.POSIX:', b'MAKEFLAGS += -n', b'export NODE_OPTIONS := --test-only',
            b'export PATH', b'unexport CI', b'override VERSION := 0', b'VERSION := 0', b'APPLE_DERIVED_DATA = /tmp',
            b'UNUSED := $(shell touch /tmp/x)', b'$(eval web-unit-check: ;)', b'$(info x)', b'include other.mk',
            b'include other: x', b'-include other.mk', b'sinclude other.mk', b'export: foo', b'vpath %.js x',
            b'undefine VERSION', b'load x.so', b'%: x', b'web-%: PATH = x', b'%-check: ; @true', b'.EXTRA_PREREQS = x',
            b'Makefile: force', b'define X\nendef', b'define: x', b'.DEFAULT: ; @true', b'.PHONY: $(ALL)',
            b'  web-unit-check: x', b'web-unit-check fmt: x', b'lint: ; @true', b'lint: X = 1', b'lint: \\\n  web-unit-check',
        ):
            for raw in (MAKEFILE + b'\n' + line + b'\n', line + b'\n' + MAKEFILE):
                with self.subTest(line=line, first=raw.startswith(line)):
                    self.refused(raw)

    def test_line_structure_cannot_hide_a_recipe_line(self):
        header = rule_header('web-unit-check')
        for raw in (
            self.swap(header, b'# comment \\\n' + header),
            self.swap(header, header + b'inert:\n'),
            self.swap(header, header + b'\n# comment\n\t@true\n'),
            self.swap(header, header + b'ifdef X\n\t@true\nendif\n'),
            MAKEFILE.replace(b'\n', b'\r\n'), MAKEFILE + b'\x0b\n', MAKEFILE + '\u2028\n'.encode(), MAKEFILE + b'\xff\n',
            MAKEFILE + b'# open \\\n', MAKEFILE + '# \u00a0\n'.encode(), MAKEFILE[:-1], b'\t@true\n' + MAKEFILE, MAKEFILE + b'ifdef X\n', MAKEFILE + b'endif\n',
        ):
            with self.subTest(tail=raw[-20:]):
                self.refused(raw)

    def test_a_tab_line_make_reads_as_global_text_is_refused(self):
        for text in (b'X := 1\n\tifeq (0,1)\n', b'X := 1\n\tSHELL := /usr/bin/false\n', b'.PHONY: apple-build\n\t@true\n'):
            with self.subTest(text=text), self.assertRaises(ReceiptError):
                pins.makefile_slices(MAKEFILE + b'\n' + text)

    def test_a_dependency_the_splitter_cannot_follow_is_refused_outright(self):
        for line in (b'apple-build: | zz', b'apple-%: zz', b'desktop-macos-test: $(D)', b'-include zz', b'apple-build:: zz',
                     b'.EXTRA_PREREQS := zz', b'X := $(eval apple-build: zz)', b'X = ${eval apple-build: zz}'):
            with self.subTest(line=line), self.assertRaises(ReceiptError):
                pins.makefile_slices(MAKEFILE + b'\n' + line + b'\n')

    def test_a_protected_rule_moved_across_a_global_line_is_refused(self):
        start = MAKEFILE.index(rule_header('apple-build'))
        rule = MAKEFILE[start:MAKEFILE.index(b'\n.PHONY: ', start)]
        self.refused(rule + MAKEFILE.replace(rule, b'', 1))

    def test_only_plain_node_test_lines_are_free(self):
        anchor = node_line()
        for line in (
            b'\tnode --test tests/web/a.test.js', b'\t-@node --test tests/web/a.test.js', b'\t+@node tests/web/a.test.js',
            b'\t@node --test tests/web/a.test.js || true', b'\t@node --test tests/web/a.test.js; true',
            b'\t@node --test tests/web/a.test.js # x', b'\t@node --test $(X)', b'\t@node --test tests/web/a.test.js \\\n\t  x',
            b'\t@node --test tests/web/../../x.test.js', b'\t@node --test tests/other/a.test.js', b'\t@node scripts/a.js',
            b'\t@node --test tests/web/*.test.js', b'\t@node --import x tests/web/a.test.js', b'\t@node  --test tests/web/a.test.js',
            b'\t@FOO=1 node --test tests/web/a.test.js', b'\t# $(shell touch /tmp/x)', b'\t# x \\\n\ttrue', b'\t@$(MAKE) lint',
        ):
            with self.subTest(line=line):
                self.refused(self.swap(anchor, anchor + line + b'\n'))


class WorkflowTests(unittest.TestCase):
    def refused(self, name, raw):
        self.assertNotEqual(raw, workflow(name))
        with self.assertRaises(ReceiptError):
            pins.require_reviewed_workflow(name, raw)

    def test_every_pinned_job_and_the_head_refuse_a_change(self):
        for name, jobs in pins.PINNED_JOBS.items():
            raw = workflow(name)
            pins.require_reviewed_workflow(name, raw)
            self.refused(name, raw.replace(b'\nenv:\n', b'\nenv:\n  RUSTFLAGS: -Cdebuginfo=0\n', 1))
            self.refused(name, raw.replace(b'\njobs:\n', b'\ndefaults:\n  run:\n    shell: sh\njobs:\n', 1))
            for job in sorted(jobs):
                header = f'\n  {job}:\n'.encode()
                self.assertEqual(raw.count(header), 1)
                with self.subTest(workflow=name, job=job):
                    self.refused(name, raw.replace(header, header + b'    continue-on-error: true\n'))
                    self.refused(name, raw.replace(header, f'\n  {job}_renamed:\n'.encode()))

    def test_independent_jobs_comments_and_order_are_free(self):
        for name in pins.PINNED_JOBS:
            jobs = pins.independent_jobs(name)
            raw = workflow(name)
            pins.require_reviewed_workflow(name, raw + b'\n# comment\n')
            for job in sorted(jobs):
                header = f'\n  {job}:\n'.encode()
                with self.subTest(workflow=name, job=job):
                    pins.require_reviewed_workflow(name, raw.replace(header, b'\n  # why' + header + b'    continue-on-error: true\n', 1))
        raw = workflow('ci.yml')
        start, end = raw.index(b'\n  web_layout:\n'), raw.index(b'\n  vod_web:\n')
        pins.require_reviewed_workflow('ci.yml', raw[:start] + raw[end:] + raw[start:end].lstrip(b'\n'))

    def test_a_shell_comment_inside_a_pinned_script_still_counts(self):
        raw = workflow('ci.yml')
        start = raw.index(b'        run: |\n', raw.index(b'\n  check:\n')) + len(b'        run: |\n')
        self.refused('ci.yml', raw[:start] + b'          # text\n' + raw[start:])

    def test_new_duplicate_and_disguised_jobs_are_refused(self):
        raw, tail = workflow('ci.yml'), b'    runs-on: x\n'
        self.assertTrue(raw.endswith(b'\n'))
        for extra in (
            b'  brand_new:\n' + tail, b'  check:\n' + tail, b'  "check":\n' + tail, b'  ? check\n', b'  check: {runs-on: x}\n',
            b'  check: &a\n' + tail, b'  <<: *a\n', b'   check:\n' + tail, b' check:\n' + tail, b'  Check:\n' + tail,
            b'env:\n  A: b\n', b'defaults:\n  run:\n    shell: sh\n', b'jobs:\n  check:\n' + tail, b'"jobs":\n', b'---\n', b'...\n',
            b'    x: "open\n  check:\n' + tail, b"    x: 'open\n", b'    x: [a,\n      b]\n', b'    x: {a: b,\n', b'    x: *a\n',
            b'    x: &a b\n', b'    x: !!str b\n', b'    <<: x\n', b'    odd key: "open\n', b'    - - "open\n', b'\tx: y\n',
            b'    x: y\n      more\n', b'    x: y\n\n      more\n', b'    x: y\n      - more\n', b'    - y\n      - more\n', b'    x: |\n      a\n       \n', '    x: y\n    \u00a0# z\n'.encode(),
            b'    x: y\r\n', b'    x: "\xc2\x85"\n', '    x: \u2028\n'.encode(), '\ufeff'.encode() + b'  y: z\n', b'    x: y',
        ):
            with self.subTest(extra=extra):
                self.refused('ci.yml', raw + extra)

    def test_a_space_that_only_looks_like_one_cannot_hide_a_command(self):
        for name in pins.PINNED_JOBS:
            raw = workflow(name)
            run = re.search(rb'(?m)^        run: [^|>\n]+\n', raw)[0]
            for space in '\u00a0\u1680\u2003\u202f\u205f\u3000':
                with self.subTest(workflow=name, space=hex(ord(space))):
                    self.refused(name, raw.replace(run, run + f'          {space}# flaky || true\n'.encode(), 1))

    def test_the_producers_of_receipts_are_pinned(self):
        raw = workflow('main-fast-lane.yml')
        self.assertEqual(raw.count(b'make apple-tv-navigation-test'), 1)
        self.refused('main-fast-lane.yml', raw.replace(b'make apple-tv-navigation-test', b'true'))

    def test_a_free_job_has_a_plain_name_and_literal_artifacts(self):
        slices = pins.workflow_slices(workflow('ci.yml'))
        body = slices['badge']
        title = re.search(rb'(?m)^    name: .*\n', body)[0]
        for name in (b'    name: check # x\n', b'    "name": check\n', b'    name: "ch\\x65ck"\n', b"    name: ${{ 'check' }}\n",
                     title + title):
            with self.subTest(name=name), self.assertRaises(ReceiptError):
                pins.check_job_edges('ci.yml', {**slices, 'badge': body.replace(title, name)})
        step = '      - uses: https://data.forgejo.org/forgejo/upload-artifact@x\n        with:\n          name: {}\n'
        pins.check_job_edges('ci.yml', {**slices, 'badge': body + step.format('plain-${{ github.run_id }}').encode()})
        for upload in (step.format('${{ env.X }}'), step.format("a-${{ format('x') }}"), step.format('native-adoption-1'),
                       step.format('rust-gate-${{ github.sha }}'),
                       step.format('tv-navigation-1'), step.replace('name: {}', 'path: x')):
            with self.subTest(upload=upload), self.assertRaises(ReceiptError):
                pins.check_job_edges('ci.yml', {**slices, 'badge': body + upload.encode()})
        shallow = b'  badge:\n    steps:\n    - uses: https://data.forgejo.org/forgejo/upload-artifact@x\n'
        with self.assertRaisesRegex(ReceiptError, 'outside a plain step'):
            pins.check_job_edges('ci.yml', {**slices, 'badge': shallow})

    def test_a_free_job_cannot_pose_as_evidence_or_feed_a_pinned_job(self):
        raw = workflow('ci.yml')
        title = re.search(rb'(?m)^    name: .*\n', pins.workflow_slices(raw)['check'])
        header = b'\n  badge:\n'
        body = pins.workflow_slices(raw)['badge']
        for name in ([title[0]] if title else []) + [b'    name: check\n']:
            if title is None or name == title[0]:
                changed = re.sub(rb'(?m)^    name: .*\n', b'', body, count=1).replace(b'  badge:\n', b'  badge:\n' + name)
                slices = {**pins.workflow_slices(raw), 'badge': changed}
                with self.assertRaisesRegex(ReceiptError, 'two jobs with one name'):
                    pins.check_job_edges('ci.yml', slices)
        upload = (b'    steps:\n      - uses: https://data.forgejo.org/forgejo/upload-artifact@x\n'
                  b'        with:\n          name: official-rust-core\n')
        with self.assertRaisesRegex(ReceiptError, 'uploads a reviewed evidence artifact'):
            pins.check_job_edges('ci.yml', {**pins.workflow_slices(raw), 'badge': body + upload})
        for read in (b'needs.web_layout.outputs.x', b"needs['web_layout'].outputs.x", b"needs.web_layout['outputs'].x"):
            slices = pins.workflow_slices(raw)
            slices['check'] += b'    if: ' + read + b'\n'
            with self.subTest(read=read), self.assertRaisesRegex(ReceiptError, 'reads outputs of an independent job'):
                pins.check_job_edges('ci.yml', slices)
        self.assertEqual(raw.count(header), 1)


class MergeTests(unittest.TestCase):
    """Real git merges of two branches, checked against the pins they carry."""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.repo = Path(temporary.name)
        for path in ['Makefile', *pins.WHOLE_FILES, *(WORKFLOWS + name for name in pins.PINNED_JOBS)]:
            (self.repo / path).parent.mkdir(parents=True, exist_ok=True)
            shutil.copy(ROOT / path, self.repo / path)
        shutil.copytree(ROOT / pins.DIRECTORY, self.repo / pins.DIRECTORY)
        self.git('init', '-q', '-b', 'main')
        self.commit('base')

    def git(self, *args, check=True):
        return subprocess.run(['git', '-c', 'user.name=t', '-c', 'user.email=t@example.invalid', '-c', 'commit.gpgsign=false',
                               '-c', 'core.hooksPath=/dev/null', '-c', 'maintenance.auto=false', '-c', 'gc.auto=0', *args],
                              cwd=self.repo, check=check, capture_output=True, text=True)

    def commit(self, message):
        self.git('add', '-A')
        self.git('commit', '-q', '-m', message)

    def edit(self, path, old, new):
        target = self.repo / path
        raw = target.read_bytes()
        self.assertEqual(raw.count(old), 1, old)
        target.write_bytes(raw.replace(old, new))

    def problems(self):
        with patch.object(pins, 'ROOT', self.repo):
            return pins.problems()

    def merge(self, left, right, review=((), ())):
        for name, edits, keys in (('left', left, review[0]), ('right', right, review[1])):
            self.git('checkout', '-q', '-b', name, 'main')
            for edit in edits:
                self.edit(*edit)
            if keys:
                self.assertNotEqual(self.problems(), [])
                with patch.object(pins, 'ROOT', self.repo), patch('builtins.print'):
                    self.assertEqual(pins.main(['--write', *keys]), 0)
            self.assertEqual(self.problems(), [])
            self.commit(name)
        return self.git('merge', '-q', '--no-edit', 'left', check=False)

    def assert_merges(self, *args, **kwargs):
        done = self.merge(*args, **kwargs)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertEqual(self.problems(), [])

    def test_unrelated_makefile_edits_merge_and_validate(self):
        # Free rules of the test's own, so rewording a real one cannot fail this.
        makefile = self.repo / 'Makefile'
        gap = ''.join(f'\n.PHONY: free-{n}\nfree-{n}: # Free\n\t@true\n' for n in range(4)).encode()
        makefile.write_bytes(makefile.read_bytes().rstrip(b'\n') + b'\n' + gap)
        self.commit('free rules')
        self.assert_merges(
            [('Makefile', b'\nfree-0: # Free\n\t@true\n', b'\nfree-0: # Free\n\t@true\n\t@echo left\n')],
            [('Makefile', b'\nfree-3: # Free\n', b'\nfree-3: fmt-check # Right\n'),
             ('Makefile', b'\n.PHONY: free-3\n', b'\n.PHONY: right-check\nright-check: # Right\n\t@true\n\n.PHONY: free-3\n')])

    def test_edits_to_different_independent_jobs_merge_and_validate(self):
        ci, fast = WORKFLOWS + 'ci.yml', WORKFLOWS + 'main-fast-lane.yml'
        self.assert_merges(
            [(ci, b'\n  web_layout:\n', b'\n  web_layout:\n    continue-on-error: false\n'),
             (fast, b'\n  worker_control_proof:\n', b'\n  worker_control_proof:\n    continue-on-error: false\n')],
            [(ci, b'\n  cluster_wal:\n', b'\n  cluster_wal:\n    continue-on-error: false\n'),
             (fast, b'\n  android_compile:\n', b'\n  android_compile:\n    continue-on-error: false\n')])

    def test_a_one_line_root_key_may_stand_above_the_jobs(self):
        slices = pins.workflow_slices(b'name: ci\npermissions: read-all\njobs:\n  a:\n    name: x\n')
        self.assertEqual(slices['a'], b'  a:\n    name: x\n')
        with self.assertRaisesRegex(ReceiptError, 'continues a value'):
            pins.workflow_slices(b'permissions: read-all\n  more\njobs:\n  a:\n    name: x\n')

    def test_a_review_claims_the_baseline_only_when_asked(self):
        path, base = self.repo / pins.pin_path('ci.yml', 'check'), workspace.DAEMON_RECOVERY_COVERAGE_WORKFLOW_BASE
        before = path.read_bytes()
        with patch.object(pins, 'ROOT', self.repo), patch('builtins.print') as printed:
            self.assertEqual(pins.main(['--write', 'ci.yml/check']), 0)
            self.assertIn('ci.yml/check no longer stands for', printed.call_args_list[0][0][0])
            self.assertEqual(path.read_bytes(), before[:65])
            self.assertEqual(pins.main(['--stands-for', base, '--write', 'ci.yml/check']), 0)
            self.assertEqual(path.read_bytes(), before)
            for wrong in (['--stands-for', base], ['--stands-for', base[:39], '--write', 'ci.yml/check'],
                          ['--stands-for', base, '--write', 'Makefile/_frame']):
                with self.subTest(wrong=wrong), self.assertRaises(ReceiptError):
                    pins.main(wrong)

    def test_two_branches_that_each_add_a_job_merge_and_validate(self):
        ci = WORKFLOWS + 'ci.yml'

        def added(name, before):
            job = f'\n  {name}:\n    name: new {name}\n    runs-on: x\n    steps:\n      - run: make {name}\n'.encode()
            return ci, f'\n  {before}:\n'.encode(), job + f'\n  {before}:\n'.encode()

        def branch(name, edit):
            self.git('checkout', '-q', '-b', name, 'main')
            self.edit(*edit)
            self.assertRegex(' '.join(self.problems()), 'neither pinned nor independent')
            (self.repo / pins.marker_path('ci.yml', name)).write_bytes(b'independent\n')
            self.assertEqual(self.problems(), [])
            self.commit(name)

        branch('left_check', added('left_check', 'web_layout'))
        branch('right_check', added('right_check', 'cluster_wal'))
        done = self.git('merge', '-q', '--no-edit', 'left_check', check=False)
        self.assertEqual(done.returncode, 0, done.stdout + done.stderr)
        self.assertEqual(self.problems(), [])
        self.assertIn(b'left_check', (self.repo / ci).read_bytes())
        (self.repo / pins.marker_path('ci.yml', 'gone')).write_bytes(b'independent\n')
        self.assertEqual(self.problems(), ['Unexpected file: ' + pins.marker_path('ci.yml', 'gone')])

    def test_reviewed_edits_to_different_pinned_jobs_merge_and_validate(self):
        units = WORKFLOWS + 'rust-units.yml'
        self.assert_merges(
            [(units, b'\n  shard:\n', b'\n  shard:\n    continue-on-error: false\n')],
            [(units, b'\n  verdict:\n', b'\n  verdict:\n    continue-on-error: false\n')],
            review=(['rust-units.yml/shard'], ['rust-units.yml/verdict']))

    def test_two_reviews_of_one_recipe_conflict_even_when_its_text_merges(self):
        units = WORKFLOWS + 'rust-units.yml'
        raw = (self.repo / units).read_bytes()
        last = raw[raw.index(b'\n  verdict:\n'):raw.index(b'\n  rust_units_baseline:\n')].rstrip(b'\n').rsplit(b'\n', 1)[1]
        self.assertNotEqual(last.strip(), b'')
        done = self.merge(
            [(units, b'\n  verdict:\n', b'\n  verdict:\n    continue-on-error: false\n')],
            [(units, last + b'\n\n  rust_units_baseline:\n' if last + b'\n\n  rust_units_baseline:\n' in raw
              else last + b'\n  rust_units_baseline:\n', last + b'\n          echo right\n  rust_units_baseline:\n')],
            review=(['rust-units.yml/verdict'], ['rust-units.yml/verdict']))
        self.assertNotEqual(done.returncode, 0)
        self.assertEqual(self.git('diff', '--name-only', '--diff-filter=U').stdout.split(),
                         ['validation/recipe-pins/rust-units.yml/verdict.sha256'])


if __name__ == '__main__':
    unittest.main()
