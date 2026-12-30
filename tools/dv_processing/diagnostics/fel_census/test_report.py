import unittest

from report import instant, report


CAPTURE = "2026-12-11T20:00:00-05:00"
FRESH = instant("2026-12-11T00:00:00-05:00")
SOURCE = {"source_size": 400, "source_mtime": 120, "video_index": 1, "probe_revision": 9}
TARGET = {
    "helper_identity": "a" * 64, "fit_version": "fixture-v1", "producer_sha256": "b" * 64,
    "missing_el_typed": True, "missing_el_evidence_sha256": "c" * 64,
}
MISSING = "dv_el_pairing_refused: missing enhancement-layer picture in coded AU"
TIMING = "dv_el_pairing_refused: unmatched or ambiguous BL/EL PTS/duration"
WINDOW = {
    "window": "epoch-1", "trace_sha256": "d" * 64,
    "shared_random_access": True, "complete_epoch": True,
    # One common epoch. EL slots for POC 1 and 2 have been swapped as pairs.
    "bl": [[0, 0, 40], [1, 40, 30], [2, 70, 50]],
    "el": [[0, 0, 40], [2, 40, 30], [1, 70, 50]],
}


def file(number, kind="fel", *, title=None, profile=7, present=True, source=SOURCE):
    return {
        "file_id": f"f-{number}", "title_id": title or f"t-{number}",
        "profile": profile, "el_kind": kind, "el_present": present, "refit_source": source,
    }


def row(number, reason=None, **overrides):
    return {
        "file_id": f"f-{number}", **SOURCE,
        **{key: TARGET[key] for key in ("helper_identity", "fit_version", "producer_sha256")},
        "created_at": CAPTURE, "superseded_at": None,
        "verdict": "refused" if reason else "fitted", "reason": reason,
        "frames": 0 if reason else 29,
        **overrides,
    }


def snapshot(files, rows=None, **overrides):
    return {
        "version": 1, "captured_at": CAPTURE, "scope": "fixtures", "catalog_complete": True,
        "files": files,
        "refit": None if rows is None else {"target": dict(TARGET), "rows": rows, "complete": True},
        **overrides,
    }


class CensusTests(unittest.TestCase):
    def test_file_denominators_and_title_rollup_exclude_superseded_rows(self):
        files = [
            file(1), file(2), file(3), file(4, title="t-1"), file(5), file(6),
            file(7, "mel"), file(8, None), file(9, None, present=False),
            file(10, profile=8), file(11, profile=None), file(12), file(13),
            file(14, "fel", present=False),
        ]
        rows = [
            row(1), row(2, MISSING), row(3, TIMING, timing_evidence=WINDOW),
            row(5, TIMING), row(6, "half-resolution enhancement layer"),
            row(7), row(12, "identity guards", verdict="identity", frames=18),
            row(1, MISSING, created_at="2026-12-11T19:00:00-05:00", superseded_at=CAPTURE),
            row(13, TIMING, created_at="2026-12-11T19:00:00-05:00", superseded_at=CAPTURE),
        ]
        result = report(snapshot(files, rows), FRESH)
        inventory, pairing = result["population"], result["pairing"]
        self.assertEqual(inventory, {
            "files": 14, "profile_7_files": 12,
            "files_by_kind": {"fel": 8, "mel": 1, "missing_el_flag": 1,
                              "unknown_el_kind": 2, "other": 1, "unknown_profile": 1},
            "profile_7_titles": 11, "known_profile_7_title_aliases": 11,
            "profile_7_files_without_title_alias": 0,
        })
        self.assertEqual(pairing["refit_measurement"], {"measured": 6, "settled_fel_files": 8})
        self.assertEqual(pairing["outcomes"], {
            "paired": 2, "missing_el": 1, "ambiguous_pairing": 1, "potentially_recoverable": 1,
            "other_refusal": 1, "unmeasured": 2,
        })
        self.assertEqual(pairing["observed_refusals"], {"refused": 3, "pairing_assessed": 5})
        self.assertEqual(pairing["known_fel_title_aliases"], 7)
        self.assertEqual(pairing["known_titles_with_unmeasured_fel"], 2)
        self.assertEqual(pairing["superseded_rows_excluded"], 2)
        self.assertEqual(pairing["active_non_fel_rows_excluded"], 1)
        self.assertEqual(pairing["unmeasured_files"], [
            {"file_id": "f-13", "title_id": "t-13", "reason": "no_exported_active_refit"},
            {"file_id": "f-4", "title_id": "t-1", "reason": "no_exported_active_refit"},
        ])
        self.assertEqual(pairing["candidates"], [{
            "file_id": "f-3", "title_id": "t-3", "window": "epoch-1",
            "trace_sha256": WINDOW["trace_sha256"],
        }])
        self.assertIsNone(pairing["scope_refusal_rate"])

    def test_coverage_fails_closed_for_each_stale_or_unattributed_identity(self):
        files = [file(n) for n in range(1, 9)] + [file(9, source=None)]
        rows = [
            row(1, source_size=399), row(2, source_mtime=119),
            row(3, video_index=0), row(4, probe_revision=8),
            row(5, helper_identity="f" * 64), row(6, fit_version="older"),
            row(7, producer_sha256=None, reason=TIMING, timing_evidence=WINDOW),
            row(8, producer_sha256="e" * 64), row(9),
        ]
        pairing = report(snapshot(files, rows), FRESH)["pairing"]
        self.assertEqual(pairing["unmeasured_reasons"], {
            "stale_source_identity": 4, "stale_refit_identity": 2,
            "producer_unverified": 1, "stale_producer": 1, "source_identity_unavailable": 1,
        })
        self.assertEqual(pairing["outcomes"]["unmeasured"], 9)
        self.assertEqual(pairing["candidates"], [])
        self.assertFalse(pairing["complete_for_scope"])

    def test_missing_or_partial_export_staleness_and_missing_fix_suppress_rate(self):
        no_title = {**file(1), "title_id": None}
        data = snapshot([no_title], catalog_complete=False)
        result = report(data, instant("2026-12-12T00:00:00-05:00"))
        self.assertFalse(result["snapshot"]["fresh"])
        self.assertFalse(result["snapshot"]["refit_export_available"])
        self.assertIsNone(result["population"]["profile_7_titles"])
        self.assertIsNone(result["pairing"]["superseded_rows_excluded"])
        self.assertIsNone(result["pairing"]["scope_refusal_rate"])
        self.assertEqual(result["pairing"]["unmeasured_reasons"], {"refit_export_unavailable": 1})
        current_api_only = report(snapshot([file(1)]), FRESH)
        self.assertIs(current_api_only["pairing"]["complete_for_scope"], False)

        data = snapshot([file(1), file(2, "mel")], [row(1)])
        pairing = report(data, FRESH)["pairing"]
        self.assertTrue(pairing["complete_for_scope"])
        self.assertEqual(pairing["scope_refusal_rate"], 0)
        self.assertIsNone(report(data, instant("2026-12-12T00:00:00-05:00"))
                          ["pairing"]["scope_refusal_rate"])
        data["refit"]["complete"] = False
        self.assertIsNone(report(data, FRESH)["pairing"]["scope_refusal_rate"])
        data["refit"]["complete"] = True
        data["refit"]["target"].update(missing_el_typed=False, missing_el_evidence_sha256=None)
        pairing = report(data, FRESH)["pairing"]
        self.assertEqual(pairing["missing_el_typing"], "missing")
        self.assertFalse(pairing["complete_for_scope"])
        self.assertIsNone(pairing["scope_refusal_rate"])

    def test_a_timing_reason_without_a_complete_permutation_stays_ambiguous(self):
        for bad in (
            None, {**WINDOW, "el": WINDOW["el"][:-1]},
            {**WINDOW, "el": [[0, 0, 40], [1, 40, 30], [1, 70, 50]]},
            {**WINDOW, "el": [[0, 0, 40], [2, 40, 50], [1, 70, 30]]},
            {**WINDOW, "el": [[0, 0, 40], [2, 0, 30], [1, 70, 50]]},
            {**WINDOW, "el": [[0, 0, 40], [2, 40, 0], [1, 70, 50]]},
            {**WINDOW, "el": WINDOW["bl"]},
            {**WINDOW, "el": [[0, 0, 40], [2, 40, 30], [3, 70, 50]]},
            {**WINDOW, "el": [WINDOW["el"][i] for i in (0, 2, 1)]},
            {**WINDOW, "bl": [[0, 0, 39], *WINDOW["bl"][1:]],
             "el": [[0, 0, 39], *WINDOW["el"][1:]]},
            {**WINDOW, "bl": [[0, -1, 41], *WINDOW["bl"][1:]],
             "el": [[0, -1, 41], *WINDOW["el"][1:]]},
            {**WINDOW, "bl": WINDOW["bl"] + [[i, i + 117, 1] for i in range(3, 34)],
             "el": WINDOW["el"] + [[i, i + 117, 1] for i in range(3, 34)]},
            {**WINDOW, "shared_random_access": False},
            {**WINDOW, "complete_epoch": False},
        ):
            with self.subTest(witness=bad):
                pairing = report(snapshot([file(1)], [row(1, TIMING, timing_evidence=bad)]),
                                 FRESH)["pairing"]
                self.assertEqual(pairing["outcomes"]["ambiguous_pairing"], 1)
                self.assertEqual(pairing["candidates"], [])

    def test_missing_picture_and_capacity_refusal_cannot_become_timing_candidates(self):
        rows = [
            row(1, MISSING, timing_evidence=WINDOW),
            row(2, "dv_el_pairing_refused: pair window capacity", timing_evidence=WINDOW),
        ]
        pairing = report(snapshot([file(1), file(2)], rows), FRESH)["pairing"]
        self.assertEqual(pairing["outcomes"]["missing_el"], 1)
        self.assertEqual(pairing["outcomes"]["ambiguous_pairing"], 1)
        self.assertEqual(pairing["candidates"], [])
        self.assertEqual(pairing["scope_refusal_rate"], 1)

    def test_conflicting_exports_are_rejected(self):
        cases = [
            (snapshot([file(1), file(1)]), "duplicate catalogue"),
            (snapshot([file(1)], [row(1), row(1)]), "multiple active"),
            (snapshot([file(1)], [row(2)]), "outside catalogue"),
            (snapshot([file(1)], [row(1, created_at="2026-12-12T20:00:00-05:00")]), "newer"),
            (snapshot([file(1)], [row(1, superseded_at="2026-12-11T19:00:00-05:00")]),
             "invalid refit supersession"),
        ]
        for data, error in cases:
            with self.subTest(error=error), self.assertRaisesRegex(ValueError, error):
                report(data, FRESH)


if __name__ == "__main__":
    unittest.main()
