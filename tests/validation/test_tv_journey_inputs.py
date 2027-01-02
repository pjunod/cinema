"""Which changes keep an Apple TV journey's pass, and which must not."""
from pathlib import Path
import re
import unittest
from unittest.mock import patch

from validation import native_receipts as native
from validation import tv_journey_inputs as journeys
from validation.main_preflight_adoption import matches_input
from validation.python_unit_receipts import ReceiptError
from validation.tvos_source_view import Unclear, tvos_view

ROOT = Path(__file__).resolve().parents[2]
APPLE = ROOT / 'clients/apple'
TV_TARGETS = ('plurx-tvOS', 'plurx-tvOSTopShelf', 'plurx-tvOSUITests')


def target(name):
    """One target's block of project.yml, whose layout XcodeGen's spec fixes here."""
    text = (APPLE / 'project.yml').read_text()
    targets = text[text.index('\ntargets:\n'):text.index('\nschemes:\n')]
    return re.search(rf'(?ms)^  {re.escape(name)}:\n(.*?)(?=^  \S|\Z)', targets + '\n')[1]


def source_paths(name):
    return [(APPLE / path).resolve().relative_to(ROOT).as_posix()
            for path in re.findall(r'(?m)^      - path: (\S+)', target(name))]


def covered(path, patterns):
    return any(matches_input(path, pattern) for pattern in patterns)


def files_under(path):
    whole = ROOT / path
    return [item.relative_to(ROOT).as_posix() for item in whole.rglob('*') if item.is_file()] \
        if whole.is_dir() else [path]


class TargetMembershipTests(unittest.TestCase):
    def test_every_file_the_three_tv_targets_build_or_sign_with_is_an_input(self):
        for name in TV_TARGETS:
            paths = source_paths(name)
            self.assertTrue(paths, name)
            signed = re.findall(r'CODE_SIGN_ENTITLEMENTS: (\S+)', target(name))
            for path in [*paths, *('clients/apple/' + item for item in signed)]:
                for item in files_under(path):
                    if not item.endswith('.DS_Store'):
                        self.assertTrue(covered(item, native.JOURNEY_INPUTS), f'{name} builds {item}')

    def test_no_tv_target_builds_a_file_listed_as_not_built(self):
        for name in TV_TARGETS:
            for path in source_paths(name):
                for item in files_under(path):
                    self.assertFalse(covered(item, journeys.NOT_BUILT), f'{name} builds {item}')

    def test_every_tracked_apple_file_is_classified(self):
        tracked = native.git('ls-files', '-z', 'clients/apple').split('\0')
        for path in filter(None, tracked):
            self.assertNotEqual(covered(path, native.JOURNEY_INPUTS), covered(path, journeys.NOT_BUILT), path)

    def test_the_whole_family_also_covers_what_the_iphone_build_reads(self):
        signed = re.findall(r'CODE_SIGN_ENTITLEMENTS: (\S+)', target('plurx-iOS'))
        for path in [*source_paths('plurx-iOS'), *('clients/apple/' + item for item in signed)]:
            for item in files_under(path):
                self.assertTrue(covered(item, native.INPUTS['tv_navigation']), item)

    def test_a_missing_project_source_stops_the_whole_family(self):
        project = (APPLE / 'project.yml').read_bytes()
        tracked = [path for path in native.git('ls-files', '-z').split('\0') if path]

        def check(paths):
            tree = ''.join(f'100644 blob {"a" * 40}\t{path}\0' for path in paths)
            with patch.object(native, 'git', return_value=tree), patch.object(native, 'show', return_value=project):
                native.project_sources_exist('commit')
        check(tracked)
        for gone in ('tests/playback/dvr-visibility-cases.json', 'tests/contracts/binge/', 'clients/apple/Tests/'):
            with self.subTest(gone=gone), self.assertRaisesRegex(ReceiptError, 'source is missing'):
                check([path for path in tracked if not path.startswith(gone)])

    def test_the_lane_build_compiles_no_unit_test(self):
        text = (APPLE / 'project.yml').read_text()
        for scheme in ('plurx-iOS', 'plurx-tvOS'):
            block = text[text.index('\nschemes:\n'):]
            block = re.search(rf'(?ms)^  {scheme}:\n(.*?)(?=^  \S|\Z)', block)[1]
            self.assertIn(f'        {scheme}: all\n        {scheme}Tests: [test]\n', block)


class SourceViewTests(unittest.TestCase):
    def same(self, old, new):
        return journeys.same_program(old.encode(), new.encode())

    def test_comments_and_iphone_only_code_do_not_reach_the_tv_app(self):
        base = 'let a = 1\n#if os(iOS)\nlet phone = 1\n#else\nlet tv = 1\n#endif\n'
        for new in (base.replace('phone = 1', 'phone = 2'),
                    '// Why.\n/* more /* nested */ */\n' + base,
                    base.replace('let a = 1', 'let a = 1 // one'),
                    base + '#if os(iOS) || os(visionOS)\nlet more = 1\n#endif\n',
                    base + '#if !os(tvOS)\nlet more = 1\n#endif\n',
                    base + '#if os(iOS) && DEBUG\nlet more = 1\n#endif\n'):
            with self.subTest(new=new):
                self.assertTrue(self.same(base, new))
        self.assertTrue(journeys.same_program(None, b'#if os(iOS)\nimport UIKit\n#endif\n'))

    def test_anything_the_tv_app_compiles_counts(self):
        base = 'let a = 1\n#if os(iOS)\nlet phone = 1\n#else\nlet tv = 1\n#endif\n'
        for new in (base.replace('let a = 1', 'let a = 2'), base.replace('tv = 1', 'tv = 2'),
                    base.replace('os(iOS)', 'os(tvOS)'), base.replace('os(iOS)', 'DEBUG'),
                    base + '#if DEBUG\nlet more = 1\n#endif\n',
                    base + '#if canImport(UIKit)\nlet more = 1\n#endif\n',
                    base + '#if targetEnvironment(simulator)\nlet more = 1\n#endif\n',
                    base + '#if os(iOS) || DEBUG\nlet more = 1\n#endif\n',
                    base + '#if os(iOS)\n#elseif DEBUG\nlet more = 1\n#endif\n',
                    'import Foo\n' + base, base + 'let url = "http://a"\n'):
            with self.subTest(new=new):
                self.assertFalse(self.same(base, new))
        self.assertFalse(journeys.same_program(None, b'let added = 1\n'))
        self.assertFalse(journeys.same_program(b'extension View {}\n', None))

    def test_text_in_strings_is_neither_a_comment_nor_a_directive(self):
        for literal in ('"http://a"', '#"a " // b"#', '"\\(call("x") + ")") // b"',
                        '"""\n#if os(iOS)\nkept\n#endif\n"""', '#"""\n"" /* "\n"""#'):
            source = f'let a = {literal}\n'
            with self.subTest(literal=literal):
                self.assertEqual(tvos_view(source.encode()), source.rstrip('\n'))
                self.assertFalse(self.same(source, source.replace('a', 'b')))
        # Two texts that differ only inside a multi-line string's blank lines.
        self.assertFalse(self.same('let a = """\nx\n\ny\n"""\n', 'let a = """\nx\ny\n"""\n'))

    def test_a_comment_still_separates_what_it_stands_between(self):
        self.assertEqual(tvos_view(b'a/* x */b'), 'a b')
        self.assertEqual(tvos_view(b'a /* x\n */ b'), 'a\n b')

    def test_text_with_two_readings_is_refused_and_every_change_to_it_counts(self):
        for source in ('let r = /"/\n', 'let r = #/ " /#\n', 'let a = "open\n', '/* open\n',
                       '#if os(iOS)\n', '#endif\n', '#if os(iOS\n#endif\n', '#if a b\n#endif\n',
                       'log(#line)\n', 'f(file: #fileID)\n', '#sourceLocation(file: "a", line: 1)\n',
                       '# if os(iOS)\n# endif\n',
                       # Swift reads a directive after other code on its line.
                       '#if os(iOS)\na(); #endif\ntv()\nb(); #if os(tvOS)\n#endif\n',
                       '#if os(iOS)\n#endif tv()\n', '#if os(iOS)\n#else tv()\n#endif\n',
                       'func `f // a`() {}\n', 'func `{`() {}\n', 'let a = #"""#\nlet b = ##" """# // k "##\n',
                       '#if X\n#if os(iOS)\n#elseif D1\na()\n#elseif D2\nb()\n#endif\n#endif\n', 'let a = "\\(b /* " */)"\n', 'a\r\n', 'a\0b\n'):
            with self.subTest(source=source):
                with self.assertRaises(Unclear):
                    tvos_view(source.encode())
                self.assertFalse(self.same(source, source + '// note\n'))
                self.assertTrue(self.same(source, source))
        with self.assertRaises(Unclear):
            tvos_view(b'\xff')

    def test_almost_every_apple_source_can_be_read(self):
        sources = [path for folder in ('Sources', 'TopShelf', 'UITests') for path in (APPLE / folder).glob('*.swift')]
        refused = []
        for path in sources:
            try:
                tvos_view(path.read_bytes())
            except Unclear:
                refused.append(path.name)
        self.assertGreater(len(sources), 200)
        self.assertLess(len(refused), 12, refused)


class JourneyClassTests(unittest.TestCase):
    PATH = 'clients/apple/UITests/TVExampleNavigationTests.swift'

    def source(self, body='func testOne() {}', name='TVExampleNavigationTests', after='', imports='import XCTest\n'):
        return (f'#if os(tvOS)\n{imports}/// Doc.\n@MainActor\nfinal class {name}: TVNavigationTestCase {{\n'
                f'    {body}\n}}\n{after}#endif\n').encode()

    def changed(self, old, new, others=()):
        return journeys.changed_class(self.PATH, old, new, lambda: iter(others))

    def test_a_change_inside_one_journey_class_reaches_only_that_class(self):
        name = 'TVExampleNavigationTests'
        self.assertEqual(self.changed(self.source(), self.source('func testOne() { work("}") }')), name)
        self.assertEqual(self.changed(None, self.source()), name)
        self.assertEqual(self.changed(self.source(), None), name)
        self.assertEqual(self.changed(self.source(), self.source('func testTwo() {}'), [b'final class Other {}']), name)

    def test_anything_that_could_reach_another_class_is_not_confined(self):
        base = self.source()
        for new in (self.source(after='extension XCUIApplication { var x: Int { 1 } }\n'),
                    self.source(after='  func helper() {}\n'),
                    self.source('}\n  extension String {'),
                    self.source(after='let shared = 1\n'),
                    self.source(imports='import XCTest\nimport Network\n'),
                    self.source(imports='@testable import XCTest\n'),
                    self.source(name='TVOtherNavigationTests'),
                    self.source().replace(b'final class', b'class'),
                    self.source().replace(b': TVNavigationTestCase', b': XCTestCase'),
                    self.source('let r = /"/')):
            with self.subTest(new=new):
                self.assertIsNone(self.changed(base, new))
                self.assertIsNone(self.changed(new, base))
        brought = self.source(imports='import SwiftUI\nimport XCTest\n')
        self.assertIsNone(self.changed(None, brought))
        self.assertIsNone(self.changed(brought, None))
        escaped = self.source('func `{`() {}\n}\n  extension String { var zz: Int { 1 }\n  func `}`() {} }')
        self.assertIsNone(self.changed(escaped, escaped.replace(b'{ 1 }', b'{ 2 }')))
        self.assertIsNone(self.changed(base, self.source('func b() {}'), [b'TVExampleNavigationTests.shared']))
        for path in ('TVNavigationTestCase', 'TVNavigationServer', 'ViewerNavigationQueries',
                     'TVPhysicalNavigationAcceptanceTests', 'LibraryRowsNavigationTests'):
            self.assertIsNone(journeys.changed_class(
                f'clients/apple/UITests/{path}.swift', base, self.source('func b() {}'), lambda: iter(())))

    def test_every_journey_class_in_the_tree_is_confined_today(self):
        for path in sorted((APPLE / 'UITests').glob('TV*NavigationTests.swift')):
            data = path.read_bytes()
            others = [item.read_bytes() for item in (APPLE / 'UITests').glob('*.swift') if item != path]
            if path.name == 'TVNavigationTests.swift':
                continue  # it passes #line to its assertions, so every change to it counts
            relative = path.relative_to(ROOT).as_posix()
            self.assertEqual(journeys.changed_class(relative, data, data, lambda: iter(others)), path.stem)


class RunnerShapeTests(unittest.TestCase):
    RUNNER = b'import os\nREQUIRED = [\n    "A/testOne",\n]\n\n\ndef main():\n    return REQUIRED\n'

    def test_only_the_plain_journey_list_is_left_out(self):
        shape = journeys.runner_shape(self.RUNNER)
        self.assertEqual(shape, journeys.runner_shape(self.RUNNER.replace(b'"A/testOne"', b'"A/testOne", "B/testTwo"')))
        for change in (b'return REQUIRED[1:]', b'return list(REQUIRED)'):
            self.assertNotEqual(shape, journeys.runner_shape(self.RUNNER.replace(b'return REQUIRED', change)))
        self.assertNotEqual(shape, journeys.runner_shape(self.RUNNER + b'REQUIRED.append("B/testTwo")\n'))
        for bad in (self.RUNNER + b'REQUIRED = []\n', self.RUNNER.replace(b']\n', b']; drop()\n', 1),
                    self.RUNNER.replace(b'"A/testOne"', b'*other()'), b'import os\n',
                    self.RUNNER.replace(b'REQUIRED = [', b'ALL = REQUIRED = [')):
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                journeys.runner_shape(bad)


class CompatibilityTests(unittest.TestCase):
    """The rules together, over two commits given as path -> bytes."""
    APP = 'clients/apple/Sources/PlurxApp.swift'
    LIVE = 'clients/apple/UITests/TVLiveNavigationTests.swift'
    REQUIRED = ['TVLiveNavigationTests/testGuide', 'TVLiveNavigationTests/testSizes', 'TVNavigationTests/testGrid']

    def setUp(self):
        self.old = {
            self.APP: b'let app = 1\n#if os(iOS)\nlet phone = 1\n#endif\n',
            self.LIVE: b'import XCTest\nfinal class TVLiveNavigationTests: TVNavigationTestCase {\n    let a = 1\n}\n',
            'clients/apple/UITests/TVNavigationTestCase.swift': b'class TVNavigationTestCase {}\n',
            'clients/apple/UITests/Fixtures/navigation.mp4': b'video',
            'clients/apple/Resources/tvOS.xcassets/Contents.json': b'{}',
            'clients/apple/tvOS.entitlements': b'tv', 'clients/apple/project.yml': b'project',
            'clients/apple/README.md': b'read', 'clients/apple/Tests/AppTests.swift': b'unit',
            'clients/apple/iOS.entitlements': b'phone', 'tests/contracts/native-api.json': b'{}',
            'scripts/build-number': b'number',
        }

    def due(self, new, modes=()):
        commits = {'old': self.old, 'new': new}

        def git(*args):
            tree = commits[args[-1]]
            return ''.join(f"{'100755' if (args[-1], path) in modes else '100644'} blob {data.hex()}\t{path}\0"
                           for path, data in tree.items())

        def show(commit, path):
            return commits[commit][path]
        with patch.object(native, 'git', side_effect=git), patch.object(native, 'show', side_effect=show), \
                patch.object(native, 'required_tests', return_value=self.REQUIRED), \
                patch.object(native, 'case_build_specs', return_value=False):
            return native.case_input_compatibility('old', 'new')

    def test_files_outside_the_tv_app_and_its_ui_tests_keep_every_pass(self):
        for path in ('clients/apple/README.md', 'clients/apple/Tests/AppTests.swift', 'clients/apple/iOS.entitlements',
                     'tests/contracts/native-api.json'):
            with self.subTest(path=path):
                self.assertEqual(self.due({**self.old, path: b'changed'}), set())
        self.assertEqual(self.due({**self.old, 'clients/apple/Tests/NewTests.swift': b'new'}), set())
        self.assertEqual(self.due({**self.old, self.APP: self.old[self.APP].replace(b'phone = 1', b'phone = 2')}), set())
        self.assertEqual(self.due({**self.old, 'clients/apple/Sources/Phone.swift': b'#if os(iOS)\nlet a = 1\n#endif\n'}),
                         set())

    def test_one_journey_class_makes_only_its_own_journeys_due(self):
        self.assertEqual(self.due({**self.old, self.LIVE: self.old[self.LIVE].replace(b'a = 1', b'a = 2')}),
                         {'TVLiveNavigationTests/testGuide', 'TVLiveNavigationTests/testSizes'})

    def test_shared_app_code_and_every_other_input_makes_all_of_them_due(self):
        for path in (self.APP, 'clients/apple/UITests/TVNavigationTestCase.swift',
                     'clients/apple/UITests/Fixtures/navigation.mp4', 'clients/apple/tvOS.entitlements',
                     'clients/apple/Resources/tvOS.xcassets/Contents.json', 'clients/apple/project.yml',
                     'scripts/build-number'):
            with self.subTest(path=path), self.assertRaises(ReceiptError):
                self.due({**self.old, path: self.old[path] + b'let more = 1\n'})
        for path in ('clients/apple/Sources/New.swift', 'clients/apple/TopShelf/New.swift',
                     'clients/apple/UITests/NewHelpers.swift', 'clients/apple/UITests/Fixtures/new.png',
                     'clients/apple/Resources/tvOS.xcassets/new.json'):
            with self.subTest(added=path), self.assertRaises(ReceiptError):
                self.due({**self.old, path: b'let more = 1\n'})
        for path in (self.APP, 'clients/apple/UITests/Fixtures/navigation.mp4'):
            with self.subTest(removed=path), self.assertRaises(ReceiptError):
                self.due({name: data for name, data in self.old.items() if name != path})
        with self.assertRaises(ReceiptError):
            self.due(dict(self.old), modes={('new', self.APP)})

    def test_a_makefile_change_counts_only_through_a_protected_recipe_or_a_global_line(self):
        makefile = (ROOT / 'Makefile').read_bytes()
        self.old['Makefile'] = makefile
        self.assertEqual(self.due({**self.old, 'Makefile': makefile + b'\nunrelated-example:\n\t@echo hello\n'}), set())
        for change in (makefile + b'\nexport EXTRA := 1\n',
                       makefile.replace(b'\tpython3 scripts/apple-tv-navigation-test', b'\tX=1 python3 scripts/apple-tv-navigation-test')
                       .replace(b'  python3 scripts/apple-tv-navigation-test', b'  X=1 python3 scripts/apple-tv-navigation-test'),
                       makefile.replace(b'APPLE_DERIVED_DATA := build/DerivedData', b'APPLE_DERIVED_DATA := build/Other')):
            with self.subTest(change=len(change)):
                self.assertNotEqual(change, makefile)
                with self.assertRaises(ReceiptError):
                    self.due({**self.old, 'Makefile': change})

    def test_a_new_required_journey_keeps_the_others_and_any_other_runner_change_does_not(self):
        runner = (ROOT / journeys.RUNNER).read_bytes()
        self.old[journeys.RUNNER] = runner.replace(b'REQUIRED = [\n', b'REQUIRED = [\n    "TVNewNavigationTests/testNew",\n')
        self.assertEqual(self.due({**self.old, journeys.RUNNER: runner}), set())
        with self.assertRaises(ReceiptError):
            self.due({**self.old, journeys.RUNNER: runner.replace(b'"240"', b'"480"')})


class FixtureFilmTests(unittest.TestCase):
    def test_every_picture_of_the_fixture_film_can_be_shown_on_its_own(self):
        """A paused AVPlayer never finishes an exact seek into one long run of
        1 fps pictures, and the shared player gives up after 30 s of waiting.
        An MP4 track with no sync sample table has only sync samples."""
        film = (APPLE / 'UITests/Fixtures/navigation.mp4').read_bytes()
        self.assertIn(b'stsz', film)
        self.assertNotIn(b'stss', film)


if __name__ == '__main__':
    unittest.main()
