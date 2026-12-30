"""Only a proven exact-head manual gate can suppress duplicate automatic work."""
from validation import mirror_guard
import unittest
from unittest.mock import patch
from pathlib import Path
from validation import manual_source as route
from validation import nextest_shard_continuation as source
from validation import python_unit_receipts as r

class ManualSourceGuardTests(unittest.TestCase):
    def test_missing_claim_preserves_default_scope_exactly(self):
        lines = ['rust=true', 'apple=true']
        with patch.object(route, 'authenticate_manual_source') as authenticate:
            self.assertEqual(route.authenticated_manual_scope(lines, {'pull_request': {'body': 'ordinary'}}), lines)
        authenticate.assert_not_called()

    def test_claim_alone_never_suppresses_unproven_or_wrong_head_gate(self):
        event = {'pull_request': {'body': 'Manual-Source-Gate: 12'}}
        with patch.object(route, 'authenticate_manual_source', side_effect=r.ReceiptError('stale head/base')), \
                self.assertRaises(r.ReceiptError):
            route.authenticated_manual_scope(['rust=true'], event)
        for body in ('Manual-Source-Gate: fake', 'Manual-Source-Gate: 12\nManual-Source-Gate: 13'):
            with self.subTest(body=body), self.assertRaises(r.ReceiptError):
                route.authenticated_manual_scope(['rust=true'], {'pull_request': {'body': body}})

    def test_actual_authenticated_gate_omits_only_duplicate_lane_and_prints_real_provenance(self):
        proof = {'run': 12, 'job': 13, 'url': 'https://forge/actual-ci/12'}
        with patch.object(route, 'authenticate_manual_source', return_value=proof) as authenticate:
            result = dict(line.split('=', 1) for line in route.authenticated_manual_scope(
                ['rust=true', 'apple=true', 'lane_requested=true'], {'pull_request': {'body': 'Manual-Source-Gate: 12'}}))
        self.assertEqual(result['lane_requested'], 'false')
        self.assertEqual(result['rust'], 'false')
        self.assertEqual(result['rust_units'], 'false')
        self.assertEqual(result['worker_control'], 'false')
        authenticate.assert_called_once()

    def test_projection_removes_only_scope_token_plumbing_not_test_recipe(self):
        raw = mirror_guard.read_file('.forgejo/workflows/main-fast-lane.yml', binary=True)
        projected = source.projected_main_workflow(raw)
        self.assertEqual(
            source.projected_main_workflow(Path('.forgejo/workflows/main-fast-lane.yml').read_bytes()),
            projected,
        )
        with self.assertRaises(r.ReceiptError):
            source.projected_main_workflow(raw + b'\nenv:\n  RUSTFLAGS: -Copt-level=0\n')
        with self.assertRaises(r.ReceiptError):
            source.projected_main_workflow(raw.replace(b'\n  rust_units:\n', b'\n  rust_units:\n    continue-on-error: true\n', 1))
        with self.assertRaises(r.ReceiptError):
            source.projected_main_workflow(raw.replace(b'GITHUB_TOKEN:', b'OTHER_TOKEN:'))

    def test_every_reviewed_harness_pin_is_the_current_file(self):
        # A harness edit without its re-pin refuses every source-gate and
        # nextest continuation on the next PR (b4a5d0517).
        for path in source.HARNESS:
            current_path = mirror_guard.workflow_path(path, forgejo_layout=True)
            raw = (mirror_guard.read_file(current_path, binary=True) if mirror_guard.is_ci_workflow(path)
                   else Path(current_path).read_bytes())
            with self.subTest(path=current_path):
                if current_path == '.forgejo/workflows/main-fast-lane.yml':
                    source.projected_main_workflow(raw)
                    continue
                source.require_reviewed_harness(path, raw, 'HEAD')
                with self.assertRaises(r.ReceiptError):
                    source.require_reviewed_harness(path, raw + b'unreviewed: change\n', 'HEAD')
