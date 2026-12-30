"""The shared per-test evidence frames (validation/evidence.py)."""

import unittest

from validation import evidence


class FramesTests(unittest.TestCase):
    def test_a_frame_reads_back_as_exactly_its_outcomes(self):
        frames = evidence.Frames("cargo-contracts")
        outcomes = {"plurx-core::store a::passes": "PASS", "plurx-core::store a::fails": "FAIL",
                    "plurx-core::store a::skipped": "SKIP"}
        log = "\n".join(frames.frame(outcomes))
        self.assertEqual(frames.outcomes(log), outcomes)
        self.assertIn('[100,3,"', log.splitlines()[-1])

    def test_suites_never_read_each_others_evidence(self):
        units, contracts = evidence.Frames("rust-units"), evidence.Frames("cargo-contracts")
        log = "\n".join([*units.frame({"app t::a": "FAIL"}), contracts.pass_line("app t::b")])
        self.assertEqual(units.outcomes(log), {"app t::a": "FAIL"})
        self.assertEqual(contracts.outcomes(log), {"app t::b": "PASS"})

    def test_trailing_checkpoints_count_only_standalone(self):
        frames = evidence.Frames("rust-units")
        log = "2026-12-13T00:00:00.000Z " + frames.pass_line("app t::a")
        self.assertEqual(frames.outcomes(log), {"app t::a": "PASS"})
        self.assertEqual(frames.outcomes(log, standalone=False), {})

    def test_a_broken_summary_is_rejected(self):
        frames = evidence.Frames("rust-units")
        with self.assertRaises(evidence.EvidenceError):
            frames.outcomes("\n".join([frames.case + '["app t::a","PASS"]', frames.broken(0)]))

    def test_a_suite_name_cannot_carry_another_prefix(self):
        for suite in ("", "Rust", "rust units", "rust-units case", None, 5):
            with self.subTest(suite=suite), self.assertRaises(evidence.EvidenceError):
                evidence.Frames(suite)


if __name__ == "__main__":
    unittest.main()
