"""scripts/start-matrix: the path a start took, and the matrix built from them."""

import contextlib
import importlib.machinery
import importlib.util
import io
import json
import tempfile
import unittest
from pathlib import Path
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
LOADER = importlib.machinery.SourceFileLoader("start_matrix", str(ROOT / "scripts" / "start-matrix"))
SPEC = importlib.util.spec_from_loader(LOADER.name, LOADER)
MATRIX = importlib.util.module_from_spec(SPEC)
LOADER.exec_module(MATRIX)

NOW = 1_800_000_000_000


def start(attempt, **fields):
    row = {
        "attempt": attempt,
        "node_id": "node-a",
        "at_unix_ms": NOW - 1000,
        "client_build": "tvos/300",
        "route": "vod",
        "engine": "copy",
        "outcome": "presented",
        "ttff_ms": 2000,
        "source": {"video_codec": "h264", "hdr": None, "hdr_format": None},
    }
    row.update(fields)
    return row


class PathTests(unittest.TestCase):
    def test_the_path_names_the_engine_not_only_the_route(self):
        self.assertEqual(MATRIX.path_of(start("a")), "indexed copy")
        self.assertEqual(MATRIX.path_of(start("a", route="rolling")), "rolling copy")
        self.assertEqual(MATRIX.path_of(start("a", engine="transcode")), "indexed encode")
        self.assertEqual(MATRIX.path_of(start("a", route="direct", engine=None)), "direct")
        # A row from a node that predates the engine field still has a path.
        self.assertEqual(MATRIX.path_of(start("a", engine=None)), "indexed session")
        self.assertEqual(MATRIX.path_of(start("a", outcome="refused", route=None)), "refused")

    def test_media_kind_separates_sdr_from_each_dolby_vision_profile(self):
        self.assertEqual(MATRIX.media_of(start("a")), "sdr-h264")
        dolby = {"video_codec": "hevc", "hdr": "dolby_vision", "hdr_format": "Dolby Vision · Profile 7 (FEL)"}
        self.assertEqual(MATRIX.media_of(start("a", source=dolby)), "dv-p7")
        hdr10 = {"video_codec": "hevc", "hdr": "hdr10", "hdr_format": "HDR10"}
        self.assertEqual(MATRIX.media_of(start("a", source=hdr10)), "hdr10-hevc")
        self.assertEqual(MATRIX.media_of(start("a", source=None)), "unknown")

    def test_a_harness_is_not_a_client(self):
        self.assertEqual(MATRIX.client_of(start("a")), "tvos")
        self.assertEqual(MATRIX.client_of(start("a", client_build="Python-urllib/3.15")), "tool")
        self.assertEqual(MATRIX.client_of(start("a", client_build="HDR-Acceptance/1")), "tool")

    def test_a_direct_start_is_placed_by_its_user_agent(self):
        # A direct or progressive start carries the request's User-Agent.
        agent = lambda text: MATRIX.client_of(start("a", client_build=text))
        self.assertEqual(agent("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) Ap"), "web")
        self.assertEqual(agent("okhttp/4.12.0"), "android")
        self.assertEqual(agent("Cinema Android offline"), "android")
        self.assertEqual(agent("AppleCoreMedia/1.0.0.23K71 (Apple TV; U; CPU OS"), "apple")
        self.assertEqual(agent("unknown"), "other")


class MatrixTests(unittest.TestCase):
    def rows(self):
        return [
            start("fast", ttff_ms=1500, start_kind="cold-start"),
            start("slow", ttff_ms=4000, start_kind="resume"),
            start("silent", outcome="unobserved", ttff_ms=None),
            start(
                "rolling",
                route="rolling",
                ttff_ms=21000,
                rolling_reason="vod_index_pending",
                start_kind="cold-start",
            ),
            start("old-rolling", route="rolling", ttff_ms=9000),
            start("no", outcome="refused", route=None, engine=None, ttff_ms=None, refusal="startup_timeout"),
        ]

    def test_an_unobserved_start_is_counted_and_never_timed(self):
        reading = MATRIX.build(self.rows(), 14, NOW)
        indexed = reading["by_path"]["indexed copy"]
        self.assertEqual((indexed["starts"], indexed["presented"], indexed["unobserved"]), (3, 2, 1))
        self.assertEqual(indexed["p50_ms"], 1500)
        self.assertEqual(indexed["p90_ms"], 4000)
        self.assertEqual(indexed["over_budget"], 1)
        self.assertNotIn("refused", reading["by_path"])
        self.assertEqual(reading["refusals"], {"startup_timeout": 1})

    def test_a_rolling_start_is_split_into_server_time_and_the_remainder(self):
        rows = self.rows() + [
            start(
                "published",
                route="rolling",
                ttff_ms=21000,
                first_publication_ms=9000,
                startup_policy="native",
                first_publication_bytes=54_000_000,
            ),
            start(
                "never-seen",
                route="rolling",
                outcome="unobserved",
                ttff_ms=None,
                first_publication_ms=3000,
                startup_policy="native",
                first_publication_bytes=60_000_000,
            ),
            start(
                "inconsistent",
                route="rolling",
                ttff_ms=2000,
                first_publication_ms=3000,
                startup_policy="hlsjs",
            ),
        ]
        reading = MATRIX.build(rows, 14, NOW)
        native = reading["rolling_server_share"]["native"]
        self.assertEqual(native["starts"], 2)
        self.assertEqual(native["paired"], 1)
        self.assertEqual(native["rated"], 2)
        self.assertEqual((native["server_p50_ms"], native["server_p90_ms"]), (3000, 9000))
        self.assertEqual(native["outside_server_p50_ms"], 12000)
        self.assertIsNone(reading["rolling_server_share"]["hlsjs"]["outside_server_p50_ms"])
        self.assertEqual(reading["rolling_server_share"]["hlsjs"]["paired"], 0)
        self.assertEqual(reading["rolling_server_share"]["hlsjs"]["rated"], 0)
        self.assertEqual(native["output_p10_bytes_per_s"], 6_000_000)
        self.assertIn("server time to the first playlist (3/5 observed)", MATRIX.render(reading))
        # Rows from before the field carry no share and add no table.
        self.assertEqual(MATRIX.build(self.rows(), 14, NOW)["rolling_server_share"], {})
        self.assertNotIn("first playlist", MATRIX.render(MATRIX.build(self.rows(), 14, NOW)))

    def test_a_rolling_start_names_why_the_index_did_not_serve_it(self):
        reading = MATRIX.build(self.rows(), 14, NOW)
        self.assertEqual(reading["rolling_reasons"], {"vod_index_pending": 1, "not recorded": 1})
        self.assertIn("rolling copy | sdr-h264 | tvos", reading["by_path_media_client"])
        self.assertEqual(reading["by_path_start_kind"]["indexed copy | resume"]["p50_ms"], 4000)
        self.assertEqual(MATRIX.percentile([1, 2, 3, 4, 5, 6, 7, 8, 9, 10], 0.9), 9)

    def test_a_comparison_shows_each_path_against_the_saved_reading(self):
        before = MATRIX.build([start("was", ttff_ms=5000)], 14, NOW)
        after = MATRIX.build([start("now", ttff_ms=2000)], 14, NOW)
        text = MATRIX.render(after, json.loads(json.dumps(before)))
        self.assertIn("median before", text)
        self.assertIn("5.0 s (-3.0 s)", text)

    def test_a_comparison_keeps_paths_seen_only_in_the_saved_reading(self):
        before = MATRIX.build(
            [start(f"was-{i}", route="rolling", ttff_ms=5000) for i in range(3)], 14, NOW
        )
        after = MATRIX.build([start("now")], 14, NOW)
        text = MATRIX.render(after, before)
        row = next(line for line in text.splitlines() if "rolling copy | sdr-h264 | tvos" in line)
        self.assertEqual(row.split()[-9:], ["tvos", "0", "0", "-", "-", "0", "3", "5.0", "s"])

    def test_a_comparison_shows_current_and_saved_fleet_coverage(self):
        before = MATRIX.build(self.rows(), 14, NOW)
        after = MATRIX.build(self.rows(), 14, NOW)
        before["coverage"] = {"unavailable": ["node-c"], "directory_unavailable": False}
        after["coverage"] = {"unavailable": [], "directory_unavailable": True}
        text = MATRIX.render(after, json.loads(json.dumps(before)))
        self.assertIn("Current reading: the fleet directory did not answer.", text)
        self.assertIn("Baseline reading: 1 node(s) did not answer.", text)
        del before["coverage"]
        self.assertIn("Baseline fleet coverage was not recorded.", MATRIX.render(after, before))

    def test_paging_stops_at_the_window_and_drops_tools(self):
        pages = [
            {
                "rows": [start("new"), start("tool", client_build="curl/8")],
                "next_before": NOW - 2000,
                "unavailable": ["node-c"],
            },
            {
                "rows": [start("ancient", at_unix_ms=NOW - 40 * 86_400_000)],
                "next_before": 5,
                "directory_unavailable": True,
            },
        ]
        asked = []

        def opener(request, timeout):
            asked.append(request.full_url)
            self.assertEqual(request.get_header("Authorization"), "Bearer t")
            return io.BytesIO(json.dumps(pages[len(asked) - 1]).encode())

        original = MATRIX.time.time
        MATRIX.time.time = lambda: NOW / 1000
        try:
            rows, _, coverage = MATRIX.fetch("http://node:1/", "t", 14, False, opener)
        finally:
            MATRIX.time.time = original
        self.assertEqual([row["attempt"] for row in rows], ["new"])
        self.assertEqual(coverage, {"unavailable": ["node-c"], "directory_unavailable": True})
        self.assertEqual(len(asked), 2)
        self.assertTrue(asked[1].endswith(f"&before={NOW - 2000}"))


class CheckTests(unittest.TestCase):
    """What `--check` calls worse, and what it leaves alone as chance."""

    def reading(self, *groups, days=14, at=NOW):
        rows = [
            start(f"{number}-{index}", **fields)
            for number, (count, fields) in enumerate(groups)
            for index in range(count)
        ]
        reading = MATRIX.build(rows, days, at)
        reading["coverage"] = {"unavailable": [], "directory_unavailable": False}
        return reading

    def worse(self, before, after):
        return MATRIX.check(self.reading(*after), self.reading(*before))[0]

    def test_the_same_reading_twice_is_not_worse(self):
        both = [(20, {}), (12, {"route": "rolling", "ttff_ms": 9000})]
        self.assertEqual(self.worse(both, both), [])
        self.assertEqual(self.worse([], []), [])

    def test_a_slower_path_is_reported_only_on_enough_starts(self):
        def found(count, before, after):
            return self.worse([(count, {"ttff_ms": before})], [(count, {"ttff_ms": after})])

        line = "slower: indexed copy | sdr-h264 | tvos: median 2.0 s -> 2.6 s"
        self.assertEqual(found(20, 2000, 2600), [line])
        self.assertEqual(found(20, 2000, 2400), [])
        self.assertEqual(found(20, 400, 800), [])
        self.assertEqual(found(19, 2000, 2600), [])
        self.assertEqual(len(found(10, 2000, 3500)), 1)
        self.assertEqual(found(9, 2000, 30000), [])
        self.assertEqual(found(20, 3500, 2000), [])

    def test_more_starts_over_budget_are_reported_when_the_median_holds(self):
        before = [(20, {"ttff_ms": 2000})]
        after = [(16, {"ttff_ms": 2000}), (4, {"ttff_ms": 9000})]
        self.assertEqual(
            self.worse(before, after),
            ["slower: indexed copy | sdr-h264 | tvos: over budget 0% -> 20%"],
        )

    def test_clients_too_rare_to_judge_alone_are_judged_together(self):
        def split(ms):
            return [
                (7, {"client_build": f"{client}/1", "ttff_ms": ms, "start_kind": "resume"})
                for client in ("tvos", "ios", "web")
            ]

        self.assertEqual(
            self.worse(split(2000), split(4000)),
            ["slower: indexed copy | resume: median 2.0 s -> 4.0 s"],
        )

    def test_a_move_to_a_worse_path_is_reported_and_to_a_better_one_is_not(self):
        rolling = {"route": "rolling", "rolling_reason": "vod_index_pending"}
        encode, direct = {"engine": "transcode"}, {"route": "direct", "engine": None}
        kind = "fell back: sdr-h264 | tvos:"
        for better, worse, line in (
            ({}, rolling, "a copy from the index or better 90% -> 60%"),
            ({}, encode, "a copy from the index or better 90% -> 60%"),
            (direct, {}, "direct play 90% -> 60%"),
            (encode, dict(rolling, engine="transcode"), "the index at all 90% -> 60%"),
        ):
            before, after = [(18, better), (2, worse)], [(12, better), (8, worse)]
            self.assertEqual(self.worse(before, after), [f"{kind} {line} of starts"])
            self.assertEqual(self.worse(after, before), [])
        # Ten starts a side say so only when most of them moved.
        self.assertEqual(self.worse([(10, {})], [(6, {}), (4, encode)]), [])
        self.assertEqual(len(self.worse([(10, {})], [(5, {}), (5, encode)])), 1)
        self.assertEqual(self.worse([(9, {})], [(9, encode)]), [])

    def test_failures_silence_and_new_reasons_are_reported(self):
        good = [(40, {})]
        refused = {"outcome": "refused", "route": None, "refusal": "http_500", "ttff_ms": None}
        self.assertEqual(
            self.worse(good, [(35, {}), (5, refused)]), ["not started: 0% -> 12% of starts"]
        )
        silent = {"outcome": "unobserved", "ttff_ms": None}
        self.assertEqual(
            self.worse(good, [(30, {}), (10, silent)]), ["unobserved: 0% -> 25% of starts"]
        )
        rolling = {"route": "rolling", "rolling_reason": "new_refusal"}
        self.assertEqual(
            self.worse([(100, {})], [(95, {}), (5, rolling)]),
            ["new rolling reason: new_refusal: 5 starts"],
        )

    def test_a_partial_or_overlapping_reading_gives_no_verdict(self):
        fortnight = 14 * 86_400_000
        before, after = self.reading((20, {})), self.reading((20, {}), at=NOW + fortnight)
        self.assertIsNone(MATRIX.unjudgeable(after, before))
        self.assertIn("same starts", MATRIX.unjudgeable(after, dict(before, taken_at_ms=NOW + 2 * MATRIX.SLACK_MS)))
        silent = {"unavailable": ["node-b"], "directory_unavailable": False}
        early = dict(after, taken_at_ms=NOW + fortnight - 60_000)
        self.assertIsNone(MATRIX.unjudgeable(early, before))
        self.assertIn("this reading", MATRIX.unjudgeable(dict(after, coverage=silent), before))
        self.assertIn("baseline", MATRIX.unjudgeable(after, dict(before, coverage=None)))

    def test_the_verdict_is_the_exit_code(self):
        fortnight = 14 * 86_400_000
        before = self.reading((20, {"ttff_ms": 2000}))
        with tempfile.TemporaryDirectory() as directory:
            saved = Path(directory, "before.json")
            saved.write_text(json.dumps(before), encoding="utf-8")

            def run(ms, unavailable=(), count=20):
                rows = [start(f"n{index}", ttff_ms=ms) for index in range(count)]
                coverage = {"unavailable": list(unavailable), "directory_unavailable": False}
                quiet = io.StringIO()
                with (
                    mock.patch.object(MATRIX, "fetch", return_value=(rows, NOW + fortnight, coverage)),
                    mock.patch.dict("os.environ", {"PLURX_ADMIN_TOKEN": "test"}),
                    contextlib.redirect_stdout(quiet),
                    contextlib.redirect_stderr(quiet),
                ):
                    return MATRIX.main(["--base", "http://node", "--compare", str(saved), "--check"])

            self.assertEqual(run(2000), 0)
            self.assertEqual(run(5000), 1)
            self.assertEqual(run(5000, unavailable=["node-b"]), 2)
            # Too little to judge is not "nothing got worse".
            self.assertEqual(run(5000, count=9), 2)
            self.assertEqual(run(5000, count=0), 2)
            for unreadable in ("not json", "[]", json.dumps({"rows": []})):
                saved.write_text(unreadable, encoding="utf-8")
                self.assertEqual(run(2000), 2)
            saved.unlink()
            self.assertEqual(run(2000), 2)


if __name__ == "__main__":
    unittest.main()
