"""Parse the pinned sequential XCTest navigation transcript."""

import re

_CASE = re.compile(r"^Test Case '-\[plurx_tvOSUITests\.([A-Za-z0-9_]+) ([A-Za-z0-9_]+)\]' (.+)$")
_FINISH = re.compile(r'(passed|failed|skipped) \([0-9]+(?:\.[0-9]+)? seconds\)\.')
_TIMEOUT = re.compile(
    r'exceeded execution time allowance of ([1-9][0-9]*) minutes?\. '
    r"The test may have hung; check Xcode's test report for additional diagnostics\. "
    r'If the test requires additional time, use -\[XCTestCase executionTimeAllowance\] '
    r"or one of xcodebuild's command-line overrides\."
)
_SUMMARY_TIMEOUT = re.compile(r'Test exceeded execution time allowance of ([1-9][0-9]*) minutes?')
_SUMMARY_TERMINATION = re.compile(r'Test crashed with signal ([a-z0-9]+)\.')
_RESTART = 'Restarting after unexpected exit, crash, or test timeout; summary will include totals from previous launches.'


def case_events(log, selected):
    """Return named outcomes and interruptions, rejecting ambiguous executions."""
    if (not isinstance(selected, list) or any(not isinstance(test, str) for test in selected)
            or len(selected) != len(set(selected))):
        raise ValueError('Invalid native selection')
    selected = set(selected)
    active = None
    awaiting_restart = False
    outcomes, interruptions = {}, {}
    for line in log.splitlines():
        if line == _RESTART:
            if active is not None:
                # The XCTest summary must independently identify which
                # selected case was terminated before any evidence is used.
                outcomes[active] = 'failed'
                interruptions[active] = None
                active = None
            elif not awaiting_restart:
                raise ValueError('Unexplained native test restart')
            awaiting_restart = False
            continue
        if not line.startswith('Test Case '):
            continue
        event = _CASE.fullmatch(line)
        if event is None:
            raise ValueError('Unrecognized native test event')
        test = event[1] + '/' + event[2]
        if test not in selected:
            raise ValueError('Unexpected native test identity: ' + test)
        if awaiting_restart:
            raise ValueError('Native timeout lacked a following restart')
        if event[3] == 'started.':
            if active is not None or test in outcomes:
                raise ValueError('Overlapping or repeated native test start: ' + test)
            active = test
            continue
        if active != test:
            raise ValueError('Ambiguous native test outcome: ' + test)
        if finish := _FINISH.fullmatch(event[3]):
            outcomes[test] = finish[1]
        elif timeout := _TIMEOUT.fullmatch(event[3]):
            outcomes[test] = 'failed'
            interruptions[test] = timeout[1]
            awaiting_restart = True
        else:
            raise ValueError('Unrecognized native test event')
        active = None
    if active is not None or awaiting_restart:
        raise ValueError('Incomplete native test transcript')
    return outcomes, interruptions


def summary_matches_timeouts(summary, interruptions):
    """Reconcile interrupted cases with exact timeout or termination diagnostics."""
    failures = summary.get('testFailures', [])
    if not isinstance(failures, list):
        return False
    result = {}
    for failure in failures:
        if not isinstance(failure, dict) or not isinstance(failure.get('failureText'), str):
            return False
        message = failure['failureText']
        timeout = _SUMMARY_TIMEOUT.fullmatch(message)
        termination = _SUMMARY_TERMINATION.fullmatch(message)
        if timeout is None and termination is None:
            continue
        identity = failure.get('testIdentifierString')
        if (failure.get('targetName') != 'plurx-tvOSUITests' or not isinstance(identity, str)
                or not identity.endswith('()') or identity[:-2] in result):
            return False
        if termination is not None and termination[1] != 'term':
            return False
        result[identity[:-2]] = timeout[1] if timeout else None
    return result == interruptions
