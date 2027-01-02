"""Which Apple TV journeys a change between two commits can affect.

A journey's pass is kept only when nothing it ran can differ. This module
answers for one changed file; validation.native_receipts authenticates the
pass itself and compares everything else. docs/ci/NATIVE-CI-RECEIPTS.md has
the rules.
"""
from __future__ import annotations

import ast
import re

from validation.tvos_source_view import Unclear, closing_brace, tvos_view

PROJECT = 'clients/apple/project.yml'
RUNNER = 'scripts/apple-tv-navigation-test'
# Built into plurx-tvOS, plurx-tvOSTopShelf or plurx-tvOSUITests, or signed
# into them. A test derives the first two groups from project.yml's targets.
SWIFT = ('clients/apple/Sources/**', 'clients/apple/TopShelf/**', 'clients/apple/UITests/**')
BUNDLED = ('clients/apple/Resources/tvOS.xcassets/**', 'clients/apple/Resources/PrivacyInfo.xcprivacy',
           'crates/plurxd-media-core/src/subtitle_models/self-test.wav')
SIGNED = ('clients/apple/tvOS.entitlements', 'clients/apple/TopShelf.entitlements')
# In clients/apple, and read by no target the journeys build or run.
NOT_BUILT = ('clients/apple/.gitignore', 'clients/apple/README.md', 'clients/apple/ExportOptions.plist',
             'clients/apple/iOS.entitlements', 'clients/apple/Resources/Assets.xcassets/**',
             'clients/apple/Tests/**')

JOURNEY_CLASS = re.compile(r'clients/apple/UITests/(TV\w+NavigationTests)\.swift')


def is_swift(path):
    return path.endswith('.swift') and path.startswith(tuple(tree[:-2] for tree in SWIFT))


def same_program(old, new):
    """Whether two versions of a Swift file compile alike for Apple TV.

    A missing version (an added or removed file) reads as an empty file.
    """
    if old == new:
        return True
    try:
        return tvos_view(old or b'') == tvos_view(new or b'')
    except Unclear:
        return False


def _only_class(name, data):
    """The imports of a file that holds the journey class `name` and nothing else."""
    try:
        view = tvos_view(data)
        opening = re.fullmatch(r'((?:import \w+\n)*)(?:@MainActor\n)?final class ' + name
                               + r': TVNavigationTestCase (\{.*)', view, re.DOTALL)
        if opening and closing_brace(opening[2]) == len(opening[2]) - 1:
            return opening[1]
    except Unclear:
        pass
    return None


def changed_class(path, old, new, others):
    """The one journey class a change to `path` can affect, else None.

    An extension, a global or a changed import could reach other journeys, so
    the file may hold only its class before and after. `others()` yields both
    commits' other UI-test sources: one that names the class may use it.
    """
    match = JOURNEY_CLASS.fullmatch(path)
    if not match:
        return None
    imports = [_only_class(match[1], data) for data in (old, new) if data is not None]
    if None in imports or len(set(imports)) != 1:
        return None
    # An import reaches the whole bundle, so a file that comes or goes may bring
    # only the one every journey file has.
    if None in (old, new) and imports[0] != 'import XCTest\n':
        return None
    named = re.compile(rb'\b' + match[1].encode() + rb'\b')
    return None if any(named.search(data) for data in others()) else match[1]


def runner_shape(data):
    """The journey runner with its list of journey names left out.

    Which journeys a run covers is compared name by name; what the runner does
    with a name is the rest of the file.
    """
    source = data.decode('utf-8')
    found = [node for node in ast.parse(source).body if isinstance(node, ast.Assign)
             and any(getattr(target, 'id', None) == 'REQUIRED' for target in node.targets)]
    if len(found) != 1 or len(found[0].targets) != 1 or not isinstance(found[0].value, ast.List) or not all(
            isinstance(item, ast.Constant) and isinstance(item.value, str) for item in found[0].value.elts):
        raise ValueError('Runner has no plain REQUIRED list')
    lines = source.splitlines(keepends=True)
    first, last = found[0].lineno - 1, found[0].end_lineno
    if not lines[first].startswith('REQUIRED = [') or lines[last - 1] != ']\n':
        raise ValueError('REQUIRED list shares a line with other code')
    return ''.join([*lines[:first], 'REQUIRED = <journeys>\n', *lines[last:]]).encode()
