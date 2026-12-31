#!/usr/bin/env python3
"""Cargo target runner for one part of a split default coverage suite.

The parts, their case selection and their receipts are those of the official
uninstrumented partitions (validation/workspace_rust_partitions.py). Only the
receipt directory differs: a campaign may not write into its frozen source.
"""
import json
from pathlib import Path
import re
import sys

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from validation import workspace_rust_partitions as official


def use(output):
    official.OUTPUT = Path(output)
    official.PLAN = official.OUTPUT / 'plan.json'


def compiled_targets(messages, metadata):
    """Map every compiled test harness to the identity the partitions assign."""
    packages = {package['id']: Path(package['manifest_path']).parent for package in metadata['packages']}
    targets = {}
    for line in messages.splitlines():
        event = json.loads(line) if line.strip() else {}
        if (event.get('reason') != 'compiler-artifact' or not event['profile']['test']
                or not event.get('executable')):
            continue
        binary = Path(event['executable']).resolve()
        name = re.fullmatch(r'([a-zA-Z0-9_]+)-[0-9a-f]{16}', binary.name)
        if not name or event['package_id'] not in packages:
            raise ValueError('unrecognized Cargo test executable: ' + str(binary))
        source = Path(event['target']['src_path']).relative_to(packages[event['package_id']])
        key = name[1] + '@' + str(source)
        if key in targets.values() or str(binary) in targets:
            raise ValueError('duplicate compiled Cargo target: ' + key)
        targets[str(binary)] = key
    if not targets:
        raise ValueError('no compiled Cargo test harnesses')
    return targets


def receipt(part, targets):
    """The official partition receipt, without the run identity the campaign records."""
    assigned = sorted(key for key in targets.values() if official.target_belongs_to(key, part))
    passed = sorted(marker.read_text() for marker in official.OUTPUT.glob('passed-*'))
    if not assigned or passed != assigned:
        raise ValueError('Cargo did not run the complete default part ' + part)
    result = {'partition': part, 'inventory': sorted(targets.values()), 'passed': passed}
    if part in official.DAEMON_PARTITIONS:
        result['daemon_cases'] = json.loads((official.OUTPUT / 'daemon-cases.json').read_text())
    return result


if __name__ == '__main__':
    _, directory, executable = sys.argv
    use(directory)
    official.run_target(executable)
