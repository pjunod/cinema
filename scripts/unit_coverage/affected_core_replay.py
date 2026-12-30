#!/usr/bin/env python3
"""Select an affected augmented core replay after an independently passing default.

This narrows execution only. Full Cargo object manifests remain unchanged.
"""
import hashlib
import json
from pathlib import Path
import re
import subprocess


PREFIXES = ('cluster::', 'store::hiqlite')
EXPECTED_ADDITIONS = {
    # The daemon and HTTP package forward the cluster campaign feature.
    'plurxd-http': {'cluster-integration-tests'},
    'plurxd-app': {'cluster-integration-tests'},
    'plurxd-playback': {'cluster-integration-tests'},
    'plurxd-media-core': {'cluster-integration-tests'},
    'plurx-core': {'cluster-read-cost-validation', 'cluster-validation',
                   'hiqlite-contract-tests'},
    'plurxd': {'cluster-integration-tests'},
}
# Packages whose features the augmented build must leave exactly as the
# default build has them, and which both builds must carry. Since d09179a51
# plurx-core's `fixtures` enables `hiqlite?/validation-test-helpers` and
# plurxd's dev-dependency enables `fixtures`, so the default workspace test
# build already has Hiqlite's helpers; augmenting adds nothing to Hiqlite.
UNCHANGED_FEATURES = {
    'hiqlite': {'validation-test-helpers'},
}


def cargo_features(path):
    """Keep every observed feature set, including build/test profile variants."""
    packages = {}
    complete = False
    for line in Path(path).read_text().splitlines():
        if not line.strip():
            continue
        record = json.loads(line)
        if record.get('reason') == 'build-finished':
            if record.get('success') is not True:
                raise ValueError('Cargo build failed: ' + str(path))
            complete = True
        if record.get('reason') != 'compiler-artifact':
            continue
        package = record['package_id']
        manifest = Path(record['manifest_path'])
        if manifest.name != 'Cargo.toml':
            raise ValueError('unexpected Cargo manifest: ' + str(manifest))
        item = packages.setdefault(package, {'manifest': str(manifest), 'sets': set(), 'variants': {}})
        if item['manifest'] != str(manifest):
            raise ValueError('package manifest changed in artifact stream')
        features = frozenset(record['features'])
        item['sets'].add(features)
        variant = json.dumps({'target': record.get('target'),
                              'profile': record.get('profile')}, sort_keys=True)
        item['variants'].setdefault(variant, set()).add(features)
    if not complete or not packages:
        raise ValueError('incomplete Cargo artifact stream: ' + str(path))
    return packages


def unit(variant):
    target = json.loads(variant)['target'] or {}
    return target.get('name'), 'test' in (target.get('kind') or [])


def audit_feature_delta(default_messages, augmented_messages, workspace_metadata, substitutions=()):
    """The augmented build may differ from a default build of the same
    selection only by EXPECTED_ADDITIONS, exactly.

    `substitutions` are the narrowed build's recorded stand-ins
    (campaign.narrow_targets): a test the default features cannot build is
    replaced by a default-buildable sibling. Each stand-in unit must pair with
    the omitted test's augmented unit, same profile, with exactly the expected
    additions; no other unit may exist in the default build alone."""
    before = cargo_features(default_messages)
    after = cargo_features(augmented_messages)
    if before.keys() != after.keys():
        raise ValueError('package graph changed outside the reviewed feature-only boundary')
    named = {p['id']: p['name'] for p in workspace_metadata['packages']}
    changes = []
    consumed = []
    observed = set()
    unchanged = set()
    for package in sorted(after):
        first, second = before[package], after[package]
        if first['manifest'] != second['manifest']:
            raise ValueError('source manifest changed: ' + package)
        name = named.get(package)
        # --no-deps metadata omits the vendored Hiqlite package. Accept only
        # the exact frozen workspace vendor path, never an arbitrary namesake.
        vendor_manifest = Path(workspace_metadata['workspace_root']) / 'vendor/hiqlite/Cargo.toml'
        if Path(second['manifest']) == vendor_manifest:
            if name not in (None, 'hiqlite'):
                raise ValueError('unexpected identity for vendored Hiqlite')
            name = 'hiqlite'
        if name in UNCHANGED_FEATURES:
            if name in unchanged:
                raise ValueError('ambiguous package identity for ' + name)
            unchanged.add(name)
            required = UNCHANGED_FEATURES[name]
            if first['sets'] != second['sets'] or not all(required <= features for features in first['sets']):
                raise ValueError('feature invariant broken for ' + name + ': ' + repr({
                    'default': sorted(map(sorted, first['sets'])),
                    'augmented': sorted(map(sorted, second['sets'])),
                    'required_in_both': sorted(required),
                }))
            changes.append({'package': name, 'package_id': package,
                            'default_feature_sets': sorted(map(sorted, first['sets'])),
                            'augmented_feature_sets': sorted(map(sorted, second['sets'])),
                            'added_features': [], 'unchanged_features': sorted(required)})
        additions = EXPECTED_ADDITIONS.get(name, set())
        expected_sets = {features | additions for features in first['sets']}
        # Compare corresponding target/profile artifacts too; a package-wide
        # union must not hide feature redistribution between existing variants.
        default_only = first['variants'].keys() - second['variants'].keys()
        pairs = []
        for substitution in [s for s in substitutions if s['package'] == name]:
            consumed.append(substitution)
            if not substitution['substitute_for']:
                raise ValueError('recorded substitute stands in for no omitted test: '
                                 + substitution['target'])
            units = sorted(v for v in default_only if unit(v) == (substitution['target'], True))
            if not units:
                raise ValueError('recorded substitute unit missing from the default build: '
                                 + substitution['target'])
            for variant in units:
                profile = json.loads(variant)['profile']
                for omitted in substitution['substitute_for']:
                    match = [v for v in second['variants'].keys() - first['variants'].keys()
                             if unit(v) == (omitted, True) and json.loads(v)['profile'] == profile]
                    if len(match) != 1:
                        raise ValueError('omitted test has no single augmented unit to pair with: ' + omitted)
                    expected = {values | additions for values in first['variants'][variant]}
                    if second['variants'][match[0]] != expected:
                        raise ValueError('substitute pair changed features beyond the reviewed additions: '
                                         + substitution['target'] + ' for ' + omitted)
                    pairs.append({'substitute': substitution['target'], 'omitted': omitted,
                                  'profile': profile, 'features': sorted(map(sorted, expected))})
            default_only -= set(units)
        if default_only:
            raise ValueError('existing Cargo target/profile disappeared: ' + package)
        for variant in first['variants'].keys() & second['variants'].keys():
            features = {values | additions for values in first['variants'][variant]}
            actual = second['variants'][variant]
            if actual != features:
                raise ValueError('unreviewed feature change for Cargo target/profile: ' + package)
        if second['sets'] != expected_sets:
            raise ValueError('unreviewed feature change for ' + package + ': ' + repr({
                'default': sorted(map(sorted, first['sets'])),
                'augmented': sorted(map(sorted, second['sets'])),
                'expected_additions': sorted(additions),
            }))
        if additions:
            if name in observed:
                raise ValueError('ambiguous package identity for ' + name)
            observed.add(name)
            # Each addition must really be absent in every default variant.
            if any(features & additions for features in first['sets']):
                raise ValueError('default already contains augmented features: ' + name)
            changes.append({'package': name, 'package_id': package,
                            'default_feature_sets': sorted(map(sorted, first['sets'])),
                            'augmented_feature_sets': sorted(map(sorted, second['sets'])),
                            'added_features': sorted(additions),
                            **({'substitute_pairs': pairs} if pairs else {})})
        elif pairs:
            raise ValueError('substitution recorded for a package outside the reviewed delta: ' + name)
    if sorted(map(json.dumps, consumed)) != sorted(map(json.dumps, substitutions)):
        raise ValueError('recorded substitution names a package absent from the builds')
    if observed != EXPECTED_ADDITIONS.keys():
        raise ValueError('required feature delta missing: ' + repr(EXPECTED_ADDITIONS.keys() - observed))
    if unchanged != UNCHANGED_FEATURES.keys():
        raise ValueError('required unchanged package missing: ' + repr(UNCHANGED_FEATURES.keys() - unchanged))
    return changes


def audit_feature_bridge(workspace_messages, narrow_messages, workspace_metadata):
    """Relate the workspace default build to a default build of the narrower
    qualification selection, and return the dependencies that shrink.

    Resolver 2 unifies features over the selected packages only, so a narrower
    selection may drop third-party features other workspace members enable.
    Nothing else may change: no package outside the workspace build, no
    workspace-member feature change, and no third-party feature gained.
    """
    whole = cargo_features(workspace_messages)
    narrow = cargo_features(narrow_messages)
    outside = narrow.keys() - whole.keys()
    if outside:
        raise ValueError('narrowed default build has packages outside the workspace build: '
                         + repr(sorted(outside)))
    members = {package['id'] for package in workspace_metadata['packages']}
    shrinks = []
    for package in sorted(narrow):
        first, second = whole[package], narrow[package]
        if first['manifest'] != second['manifest']:
            raise ValueError('source manifest changed: ' + package)
        # Compare per Cargo target/profile, as audit_feature_delta does: a
        # package-wide union would let features move between variants.
        if package in members:
            unknown = second['variants'].keys() - first['variants'].keys()
            if unknown:
                raise ValueError('narrowed default build has a workspace member target/profile '
                                 'the workspace build lacks: ' + package)
            for variant in second['variants']:
                if second['variants'][variant] != first['variants'][variant]:
                    raise ValueError('workspace member features differ in the narrowed default build: '
                                     + package + ': ' + variant)
            continue
        changed = []
        for variant in sorted(second['variants']):
            narrowed = second['variants'][variant]
            # A target/profile the workspace build lacks is compared with every
            # workspace set of the package, and recorded.
            existing = first['variants'].get(variant, first['sets'])
            # Cargo's target/profile key has no host/target field, so one key
            # can hold a host and a target build of the dependency whose
            # pairing nothing in the stream records (Fable ruling, 14462:
            # hashbrown, serde, proc-macro2 on main). Such a key may hold at
            # most two sets; every narrowed set must lie within some workspace
            # set, two against two must match one-to-one, and any change is
            # recorded as an ambiguous pairing.
            ambiguous = variant in first['variants'] and (len(existing) > 1 or len(narrowed) > 1)
            if ambiguous and (len(existing) > 2 or len(narrowed) > 2):
                raise ValueError('more than two feature sets under one target/profile: '
                                 + package + ': ' + variant)
            for features in narrowed:
                if not any(features <= candidate for candidate in existing):
                    raise ValueError('narrowed default build gained third-party features: '
                                     + package + ': ' + variant + ': '
                                     + repr(sorted(features - set().union(*existing))))
            if ambiguous and len(existing) == 2 and len(narrowed) == 2:
                (a, b), (x, y) = sorted(narrowed, key=sorted), sorted(existing, key=sorted)
                if not ((a <= x and b <= y) or (a <= y and b <= x)):
                    raise ValueError('narrowed default build has no one-to-one pairing under an '
                                     'ambiguous multi-set target/profile: ' + package + ': ' + variant)
            if variant not in first['variants'] or narrowed != first['variants'][variant]:
                changed.append({'variant': json.loads(variant),
                                'in_workspace_build': variant in first['variants'],
                                'ambiguous_pairing': ambiguous,
                                'workspace_feature_sets': sorted(map(sorted, existing)),
                                'narrowed_feature_sets': sorted(map(sorted, narrowed)),
                                'removed_features': sorted(set().union(*existing) - set().union(*narrowed))})
        if changed:
            shrinks.append({'package_id': package,
                            'removed_features': sorted(set().union(*first['sets'])
                                                       - set().union(*second['sets'])),
                            'variants': changed})
    return shrinks


def core_object(receipt):
    found = {target['path'] for target in receipt['targets']
             if target['package'] == 'plurx-core' and target['target'] == 'plurx_core'
             and 'lib' in target['kind'] and target['test_profile']}
    if len(found) != 1:
        raise ValueError('missing or ambiguous exact core harness: ' + repr(found))
    path = Path(next(iter(found)))
    records = [record for record in receipt['objects'] if record['path'] == str(path)]
    if len(records) != 1 or 'sha256' not in records[0]:
        raise ValueError('core object must have one full hash receipt')
    with path.open('rb') as stream:
        actual = hashlib.file_digest(stream, 'sha256').hexdigest()
    if actual != records[0]['sha256']:
        raise ValueError('core harness changed after Cargo manifest capture: ' + str(path))
    return path, actual


def listed_names(output):
    names = [line[:-6] for line in output.splitlines() if line.endswith(': test')]
    if len(names) != len(set(names)):
        raise ValueError('duplicate core test names')
    if not re.search(r'^\d+ tests?, \d+ benchmarks?$', output, re.MULTILINE):
        raise ValueError('core --list output has no libtest summary')
    return set(names)


def list_core(binary, cwd, env, ignored=False):
    command = ['timeout', '--kill-after=10s', '120s', str(binary), '--list']
    if ignored:
        command.append('--ignored')
    result = subprocess.run(command, cwd=cwd, env=env, text=True,
                            stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=True)
    return listed_names(result.stdout)


def choose_names(default, augmented):
    if not default or not augmented:
        raise ValueError('empty core test inventory')
    if default - augmented:
        raise ValueError('augmented variant removed default core tests: ' + repr(sorted(default - augmented)))
    added = augmented - default
    selected = {name for name in augmented if name.startswith(PREFIXES)} | added
    if not selected:
        raise ValueError('affected replay selected zero core tests')
    return selected, added


def prepare_selection(campaign, expanded, metadata, env, reviewed_scope=None, *, narrow=None,
                      default_elsewhere=False):
    campaign, expanded = Path(campaign), Path(expanded)
    # The affected subset is sound only beside a full default pass. When other
    # jobs run the default suite, this one runs the whole augmented core instead.
    if not default_elsewhere and (campaign / 'test-exit-status.txt').read_text().strip() != '0':
        raise ValueError('affected replay requires the full default suite to have passed')
    default_receipt = json.loads((campaign / 'objects-default/objects.json').read_text())
    augmented_receipt = json.loads((expanded / 'objects/objects.json').read_text())
    if not default_receipt.get('source_sha256') or default_receipt['source_sha256'] != augmented_receipt.get('source_sha256'):
        raise ValueError('default and augmented harnesses must have identical frozen source')
    # Under qualification the augmented build covers only plurx-core and
    # plurxd, so it is audited strictly against a default build of that same
    # selection (`narrow`), which the bridge then ties to the workspace build.
    feature_bridge = None
    default_messages = campaign / 'artifacts.jsonl'
    if narrow is not None:
        feature_bridge = audit_feature_bridge(default_messages, Path(narrow) / 'artifacts.jsonl', metadata)
        default_messages = Path(narrow) / 'artifacts.jsonl'
        substitutions = json.loads((Path(narrow) / 'targets.json').read_text())['substitutes']
    else:
        substitutions = ()
    feature_delta = audit_feature_delta(default_messages, expanded / 'artifacts.jsonl', metadata,
                                        substitutions)
    default_binary, default_hash = core_object(default_receipt)
    augmented_binary, augmented_hash = core_object(augmented_receipt)
    cwd = next(str(Path(p['manifest_path']).parent) for p in metadata['packages'] if p['name'] == 'plurx-core')
    default = list_core(default_binary, cwd, env)
    augmented = list_core(augmented_binary, cwd, env)
    default_ignored = list_core(default_binary, cwd, env, ignored=True)
    augmented_ignored = list_core(augmented_binary, cwd, env, ignored=True)
    if not default_ignored <= default or not augmented_ignored <= augmented:
        raise ValueError('ignored names absent from full inventory')
    if default_ignored != augmented_ignored & default:
        raise ValueError('existing core tests changed ignored status')
    selected, added = choose_names(default, augmented)
    source_scope = None
    full_replay = False
    if reviewed_scope is not None:
        from source_scope import compare_scope
        source_scope = compare_scope(metadata['workspace_root'], reviewed_scope)
        full_replay = not source_scope['matches']
    if default_elsewhere:
        full_replay = True
    if full_replay:
        selected = augmented
    if not selected - augmented_ignored:
        raise ValueError('affected replay selected no runnable core tests')
    record = {
        'schema': 1,
        'source_sha256': default_receipt['source_sha256'],
        'scope': ('full augmented core run because other jobs run the default suite' if default_elsewhere
                  else 'full augmented core run because reviewed source inputs changed' if full_replay
                  else 'affected augmented core replay after full passing default; not a full augmented core run'),
        'execution': 'full' if full_replay else 'affected',
        'prefixes': [] if full_replay else list(PREFIXES), 'feature_delta': feature_delta,
        'feature_bridge': feature_bridge,
        'source_scope_audit': source_scope,
        'default_binary': str(default_binary), 'default_binary_sha256': default_hash,
        'augmented_binary': str(augmented_binary), 'augmented_binary_sha256': augmented_hash,
        'default_names': sorted(default), 'augmented_names': sorted(augmented),
        'default_ignored': sorted(default_ignored), 'augmented_ignored': sorted(augmented_ignored),
        'added_names': sorted(added), 'selected_names': sorted(selected),
        'selected_runnable_names': sorted(selected - augmented_ignored),
        'selected_ignored_names': sorted(selected & augmented_ignored),
        'omitted_unaffected_names': sorted(augmented - selected),
        'object_scope': 'the captured default and selected augmented Cargo objects',
    }
    path = expanded / 'core-replay-selection.json'
    with path.open('x') as handle:
        json.dump(record, handle, indent=2)
        handle.write('\n')
    print(json.dumps({'core_replay_receipt': str(path), 'selected': len(selected),
                      'runnable': len(selected - augmented_ignored), 'added': len(added),
                      'omitted_unaffected': len(augmented - selected)}), flush=True)
    return record
