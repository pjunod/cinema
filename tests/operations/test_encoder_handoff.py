"""The §5.6 encoder-handoff harness keeps its three quantities apart and its
verdicts conservative.

tools/dv_processing/diagnostics/encoder_handoff models the traffic of each
route that hands composed frames to an encoder, computes Astra's metrics
from lab run records, compares arms only under identical controls, and
checks pixel equivalence. These tests pin: the logical payload figure and
its separation from modelled copies and measured counters; subtitle burn
kept off the FEL routes; the metric definitions; the refusals; the gain
rule; equivalence across yuv420p10le and p010le; the offline host-stage
runner's fidelity on a tiny raster; and the attribution of the window
helper's frame_stages.tsv rows.
"""
import contextlib
import copy
import itertools
from fractions import Fraction
import io
from pathlib import Path
import shutil
import sys
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "tools/dv_processing/diagnostics/encoder_handoff"))
import handoff_bench  # noqa: E402
import handoff_equivalence as eq  # noqa: E402
import handoff_metrics as hm  # noqa: E402
import handoff_model as model  # noqa: E402
import handoff_stages as stages  # noqa: E402

UHD24 = model.Raster(3840, 2160, Fraction(24))


class ModelTests(unittest.TestCase):
    def test_logical_payload_is_the_proposal_figure(self):
        m = model.route_model("fel-streaming-nvenc", UHD24)
        self.assertEqual(m.logical_payload_bytes_per_frame(), 24_883_200)
        self.assertEqual(m.logical_payload_bytes_per_second(), 597_196_800)
        self.assertEqual(UHD24.yuv420_packed10_bytes(), 15_552_000)

    def test_streaming_route_crosses_the_bus_twice_and_copies_four_times(self):
        for route in ("fel-streaming-nvenc", "fel-streaming-vaapi"):
            m = model.route_model(route, UHD24)
            frame = UHD24.yuv420_16bit_bytes()
            self.assertEqual(m.bytes_per_frame("device_to_host"), frame)
            self.assertEqual(m.bytes_per_frame("host_to_device"), frame)
            self.assertEqual(m.bytes_per_frame("host_copy"), 4 * frame)

    def test_unmapped_download_adds_an_assumed_host_copy(self):
        mapped = model.route_model("fel-streaming-vaapi", UHD24)
        unmapped = model.route_model("fel-streaming-vaapi", UHD24, mapped=False)
        extra = [s for s in unmapped.stages if s not in mapped.stages]
        self.assertEqual([s.certainty for s in extra], ["assumed"])
        self.assertEqual(unmapped.bytes_per_frame("host_copy") - mapped.bytes_per_frame("host_copy"),
                         UHD24.yuv420_16bit_bytes())

    def test_device_resident_candidates_move_no_frame_over_the_bus(self):
        for route in ("device-vaapi-dmabuf", "device-nvenc-cuda"):
            m = model.route_model(route, UHD24)
            self.assertEqual(m.bytes_per_frame("device_to_host"), 0)
            self.assertEqual(m.bytes_per_frame("host_to_device"), 0)
            self.assertEqual(m.bytes_per_frame("host_copy"), 0)
            self.assertTrue(all(s.certainty == "assumed" for s in m.stages))

    def test_burn_stays_off_fel_routes(self):
        for route in model.FEL_ROUTES:
            with self.assertRaises(ValueError):
                model.route_model(route, UHD24, subtitle_burn=True)
        with self.assertRaises(ValueError):
            model.route_model("burn-cpu-overlay", UHD24)
        burn = model.route_model("burn-cpu-overlay", UHD24, subtitle_burn=True)
        self.assertTrue(burn.summary()["subtitle_burn"])

    def test_summary_labels_payload_and_model(self):
        s = model.route_model("fel-finite-rgb48", UHD24).summary()
        self.assertIn("not bus traffic", s["logical_payload"]["kind"])
        self.assertIn("not a measurement", s["modelled_copies"]["kind"])
        self.assertEqual(s["logical_payload"]["bytes_per_frame"], UHD24.rgb48_bytes())

    def test_odd_raster_refused(self):
        with self.assertRaises(ValueError):
            model.Raster(3841, 2160, Fraction(24))


CONTROLS = {"node": "lab-node-a", "codec": "hevc", "encoder": "hevc_nvenc", "grade": "hdr10",
            "segment_seconds": 4, "bitrate_kbps": 40000, "width": 64, "height": 32,
            "fps_num": 24, "fps_den": 1, "source_sha256": "ab" * 32, "start_frame": 0, "frames": 6}
SECOND = 1_000_000_000
RUN_IDS = itertools.count()


def evidence(offset):
    samples = b"".join(handoff_bench.synthetic_frame(64, 32, offset + i) for i in range(6))
    return eq.compare_streams(io.BytesIO(samples), io.BytesIO(samples), 64, 32)


PASS = {"input": evidence(0), "output": evidence(1)}


def stream(name, start, interval_s, frames=6, latency_s=0.5, rss=100):
    first = start + int(latency_s * SECOND)
    done = [first + int(i * interval_s * SECOND) for i in range(frames)]
    hashes = {k + "_sha256": [frame["baseline_sha256"] for frame in v["per_frame"]]
              for k, v in PASS.items()}
    return {**hashes, "id": name, "started_ns": start, "first_segment_ns": first, "ended_ns": done[-1],
            "frame_done_ns": done, "peak_rss_bytes": rss}


def run(arm="baseline", route="fel-streaming-nvenc", interval=1 / 30, streams=None, **controls):
    return {"schema": hm.RUN_SCHEMA, "run_id": str(next(RUN_IDS)), "arm": arm, "route": route,
            "subtitle_burn": route in model.BURN_ROUTES,
            "controls": {**CONTROLS, **controls},
            "streams": streams or [stream("s0", 0, interval)]}


class MetricTests(unittest.TestCase):
    def test_nearest_rank_percentile(self):
        values = list(range(1, 21))
        self.assertEqual(hm.percentile(values, 95), 19)
        self.assertEqual(hm.percentile(values, 100), 20)
        self.assertEqual(hm.percentile(values, 50), 10)
        self.assertEqual(hm.percentile([7], 95), 7)
        with self.assertRaises(hm.RunError):
            hm.percentile([], 95)

    def test_frame_time_speed_latency_memory(self):
        r = run(streams=[stream("s0", 0, 1 / 48, latency_s=0.25, rss=300),
                         stream("s1", 0, 1 / 24, latency_s=0.75, rss=200)])
        m = hm.run_metrics(r)
        self.assertEqual(m["run_id"], r["run_id"])
        self.assertAlmostEqual(m["frame_time_p95_s"], 1 / 24, places=6)
        self.assertAlmostEqual(m["frame_time_p50_s"], 1 / 48, places=6)
        self.assertAlmostEqual(m["sustained_speed_min"], 1.0, places=4)
        self.assertAlmostEqual(m["first_segment_latency_max_s"], 0.75)
        self.assertEqual(m["peak_rss_max_bytes"], 300)
        self.assertEqual(m["peak_rss_sum_bytes"], 500)
        self.assertEqual(m["simultaneous_streams"], 1)
        self.assertFalse(m["shared_steady_window"])
        self.assertEqual(m["simultaneous_streams_realtime"], 0)
        self.assertEqual(m["peak_device_max_bytes"], "unmeasured")
        for s in r["streams"]:
            s["peak_device_bytes"] = 1000
        self.assertEqual(hm.run_metrics(r)["peak_device_max_bytes"], 1000)

    def test_simultaneous_streams_count_only_when_realtime_held(self):
        slow = run(streams=[stream("s0", 0, 1 / 12), stream("s1", 0, 1 / 30)])
        self.assertEqual(hm.run_metrics(slow)["simultaneous_streams"], 2)
        self.assertEqual(hm.run_metrics(slow)["simultaneous_streams_realtime"], 0)

    def test_overlap_counts_concurrency_not_streams(self):
        self.assertEqual(hm.max_overlap([(0, 10), (10, 20), (20, 30)]), 1)
        self.assertEqual(hm.max_overlap([(0, 10), (5, 20), (6, 7)]), 3)

    def test_traffic_kept_measured_or_unmeasured(self):
        m = hm.run_metrics(run())
        self.assertEqual(m["measured_traffic"], "unmeasured")
        self.assertIn("not bus traffic", m["logical_payload"]["kind"])
        measured = run()
        measured["traffic"] = {"pcie_rx": {"bytes": 600, "source": "nvidia-smi dmon"}}
        t = hm.run_metrics(measured)["measured_traffic"]["pcie_rx"]
        self.assertEqual(t["bytes_per_frame"], 100)
        self.assertEqual(t["source"], "nvidia-smi dmon")
        unlabelled = run()
        unlabelled["traffic"] = {"pcie_rx": {"bytes": 600}}
        with self.assertRaises(hm.RunError):
            hm.validate_run(unlabelled)

    def test_malformed_runs_refused(self):
        backwards = run()
        backwards["streams"][0]["frame_done_ns"][3] = 0
        unstated = run()
        del unstated["subtitle_burn"]
        burn_on_fel = run()
        burn_on_fel["subtitle_burn"] = True
        missing = run()
        del missing["controls"]["bitrate_kbps"]
        for bad in (backwards, unstated, burn_on_fel, missing):
            with self.assertRaises(hm.RunError):
                hm.validate_run(bad)


class CompareTests(unittest.TestCase):
    def arms(self, base_interval=1 / 20, cand_interval=1 / 40, n=3):
        return ([run("baseline", interval=base_interval) for _ in range(n)],
                [run("candidate", "device-nvenc-cuda", interval=cand_interval) for _ in range(n)])

    def test_gain_established_only_under_the_rule(self):
        base, cand = self.arms()
        report = hm.compare(base, cand, PASS)
        self.assertTrue(report["metrics"]["frame_time_p95_s"]["established"])
        self.assertTrue(report["metrics"]["sustained_speed_min"]["established"])
        self.assertFalse(report["metrics"]["peak_rss_max_bytes"]["established"])
        self.assertTrue(report["gain_established"])

    def test_no_gain_without_equivalence(self):
        base, cand = self.arms()
        for equivalence in (None, {"verdict": "different"}):
            report = hm.compare(base, cand, equivalence)
            self.assertFalse(report["gain_established"])
            self.assertIn("pixel equivalence missing or failed", report["why_not"])

    def test_gain_requires_both_exact_reports_bound_to_each_stream_and_frame(self):
        base, cand = self.arms()
        for stage in ("input", "output"):
            for key, value in (("width", 128), ("frames", 1), ("tolerance", 1),
                               ("exact_frames", 0), ("problems", ["truncated"]), ("per_frame", [])):
                bad = copy.deepcopy(PASS)
                bad[stage][key] = value
                self.assertFalse(hm.compare(base, cand, bad)["gain_established"])
            bad = copy.deepcopy(PASS)
            bad[stage]["per_frame"][0]["candidate_sha256"] = "aa" * 32
            self.assertFalse(hm.compare(base, cand, bad)["gain_established"])
            bad_cand = copy.deepcopy(cand)
            bad_cand[-1]["streams"][0][stage + "_sha256"].reverse()
            self.assertFalse(hm.compare(base, bad_cand, PASS)["gain_established"])
            del bad_cand[-1]["streams"][0][stage + "_sha256"]
            self.assertFalse(hm.compare(base, bad_cand, PASS)["gain_established"])
        for evidence in ({"verdict": "equivalent"}, {"output": PASS["output"]}):
            self.assertFalse(hm.compare(base, cand, evidence)["gain_established"])

    def test_input_by_untimed_capture_is_opt_in_labelled_and_bound(self):
        base, cand = self.arms()
        builds = {"baseline": "b1" * 32, "candidate": "c1" * 32}
        for arm, runs in (("baseline", base), ("candidate", cand)):
            for r in runs:
                r["build_sha256"] = builds[arm]
                for s in r["streams"]:
                    del s["input_sha256"]
        capture = {"builds": builds,
                   "determinism": {"encoder": "hevc_nvenc", "encodes": 6, "distinct_bitstreams": 1}}
        # The strict default still refuses timed runs without input digests.
        strict = hm.compare(base, cand, PASS)
        self.assertFalse(strict["gain_established"])
        self.assertEqual(strict["equivalence"], "missing or failed")
        report = hm.compare(base, cand, PASS, input_capture=capture)
        self.assertTrue(report["gain_established"])
        self.assertEqual(report["equivalence"], hm.INPUT_BY_CAPTURE)
        self.assertIn(hm.INPUT_BY_CAPTURE_RULE, report["gain_rule"])
        refusals = []
        for path, value in ((("builds", "candidate"), "dd" * 32), (("builds", "baseline"), None),
                            (("determinism", "encoder"), "hevc_vaapi"), (("determinism", "encodes"), 1),
                            (("determinism", "distinct_bitstreams"), 2),
                            (("determinism", "distinct_bitstreams"), 0),
                            (("determinism", "distinct_bitstreams"), True),
                            (("determinism", "distinct_bitstreams"), 1.0),
                            (("determinism", "encodes"), True)):
            bad = copy.deepcopy(capture)
            bad[path[0]][path[1]] = value
            refusals.append(bad)
        refusals += [{"builds": builds}, {"determinism": capture["determinism"]}, "x",
                     {"builds": "x", "determinism": capture["determinism"]},
                     {"builds": builds, "determinism": ["x"]}]
        for bad in refusals:
            self.assertFalse(hm.compare(base, cand, PASS, input_capture=bad)["gain_established"], bad)
        # The input report must still be exact, and every timed output bound.
        bad = copy.deepcopy(PASS)
        bad["input"]["per_frame"][0]["candidate_sha256"] = "aa" * 32
        self.assertFalse(hm.compare(base, cand, bad, input_capture=capture)["gain_established"])
        bad_cand = copy.deepcopy(cand)
        bad_cand[0]["streams"][0]["output_sha256"].reverse()
        self.assertFalse(hm.compare(base, bad_cand, PASS, input_capture=capture)["gain_established"])
        # The mode excuses missing input digests, never contradicting ones.
        bad_cand = copy.deepcopy(cand)
        bad_cand[2]["streams"][0]["input_sha256"] = ["ee" * 32] * 6
        self.assertFalse(hm.compare(base, bad_cand, PASS, input_capture=capture)["gain_established"])
        bad_cand[2]["streams"][0]["input_sha256"] = [f["baseline_sha256"] for f in PASS["input"]["per_frame"]]
        self.assertTrue(hm.compare(base, bad_cand, PASS, input_capture=capture)["gain_established"])
        bad_cand = copy.deepcopy(cand)
        del bad_cand[1]["build_sha256"]
        self.assertFalse(hm.compare(base, bad_cand, PASS, input_capture=capture)["gain_established"])
        bad_cand[1]["build_sha256"] = "not-a-hash"
        with self.assertRaisesRegex(hm.RunError, "build_sha256"):
            hm.compare(base, bad_cand, PASS, input_capture=capture)

    def test_refuse_duplicate_runs_partial_frames_and_mismatched_load(self):
        base, cand = self.arms()
        with self.assertRaisesRegex(hm.RunError, "duplicate"):
            hm.compare(base, [cand[0]] * 3, PASS)
        cand[0]["streams"][0]["frame_done_ns"].pop()
        with self.assertRaisesRegex(hm.RunError, "frame count"):
            hm.compare(base, cand, PASS)
        base, cand = self.arms()
        for r in base:
            r["streams"].append(stream("s1", 0, 1 / 20))
        with self.assertRaisesRegex(hm.RunError, "stream count"):
            hm.compare(base, cand, PASS)
        for r in cand:
            r["streams"].append(stream("s1", SECOND, 1 / 40))
        with self.assertRaisesRegex(hm.RunError, "shared steady"):
            hm.compare(base, cand, PASS)
        for r in cand:
            r["streams"][1] = stream("s1", 0, 1 / 40)
        self.assertTrue(hm.compare(base, cand, PASS)["gain_established"])
        cand[1]["streams"][1]["id"] = "s0"
        with self.assertRaisesRegex(hm.RunError, "unique"):
            hm.compare(base, cand, PASS)

    def test_no_gain_with_too_few_repeats(self):
        base, cand = self.arms(n=2)
        self.assertFalse(hm.compare(base, cand, PASS)["gain_established"])

    def test_overlapping_repeats_do_not_establish(self):
        base, cand = self.arms()
        cand[0] = run("candidate", "device-nvenc-cuda", interval=1 / 19)
        report = hm.compare(base, cand, PASS)
        self.assertFalse(report["metrics"]["frame_time_p95_s"]["established"])

    def test_controls_must_match(self):
        base, cand = self.arms()
        for key, value in (("node", "lab-node-b"), ("bitrate_kbps", 30000), ("grade", "sdr"),
                           ("segment_seconds", 6), ("codec", "h264")):
            changed = list(cand)
            changed[0] = run("candidate", "device-nvenc-cuda", **{key: value})
            with self.assertRaisesRegex(hm.RunError, key):
                hm.compare(base, changed, PASS)

    def test_burn_runs_never_mix_with_fel_runs(self):
        base, _ = self.arms()
        burn = [run("candidate", "burn-cpu-overlay") for _ in range(3)]
        with self.assertRaisesRegex(hm.RunError, "subtitle-burn"):
            hm.compare(base, burn, PASS)

    def test_comparison_requires_a_matched_encoder_route(self):
        base, cand = self.arms()
        for r in cand:
            r["route"] = "device-vaapi-dmabuf"
        with self.assertRaisesRegex(hm.RunError, "matching streaming"):
            hm.compare(base, cand, PASS)
        for r in base:
            r["route"] = "fel-streaming-vaapi"
        for r in base + cand:
            r["controls"]["encoder"] = "hevc_vaapi"
        self.assertTrue(hm.compare(base, cand, PASS)["gain_established"])

    def test_arm_labels_and_single_route(self):
        base, cand = self.arms()
        with self.assertRaises(hm.RunError):
            hm.compare(cand, base, PASS)
        mixed = list(cand)
        mixed[1] = run("candidate", "device-vaapi-dmabuf", interval=1 / 40)
        with self.assertRaises(hm.RunError):
            hm.compare(base, mixed, PASS)


W, H = 8, 4


def frame(index):
    return handoff_bench.synthetic_frame(W, H, index)


def stream_of(*frames):
    return io.BytesIO(b"".join(frames))


class EquivalenceTests(unittest.TestCase):
    def test_synthetic_frames_are_valid_and_distinct(self):
        planes = eq.to_planes(frame(0), W, H, "yuv420p10le")
        self.assertEqual(eq.frame_check(planes, W), [])
        self.assertNotEqual(frame(0), frame(1))
        self.assertEqual(len(frame(0)), eq.frame_bytes(W, H))

    def test_identical_streams_are_equivalent(self):
        report = eq.compare_streams(stream_of(frame(0), frame(1)), stream_of(frame(0), frame(1)), W, H)
        self.assertEqual(report["verdict"], "equivalent")
        self.assertEqual(report["exact_frames"], 2)

    def test_p010_roundtrip_and_cross_format_comparison(self):
        planes = eq.to_planes(frame(3), W, H, "yuv420p10le")
        p010 = eq.from_planes(planes, "p010le")
        self.assertEqual(eq.to_planes(p010, W, H, "p010le"), planes)
        report = eq.compare_streams(stream_of(frame(3)), stream_of(p010), W, H, candidate_fmt="p010le")
        self.assertEqual(report["verdict"], "equivalent")
        self.assertEqual(report["per_frame"][0]["baseline_sha256"], report["per_frame"][0]["candidate_sha256"])

    def test_p010_with_low_bits_refused(self):
        p010 = bytearray(eq.from_planes(eq.to_planes(frame(0), W, H, "yuv420p10le"), "p010le"))
        p010[0] |= 1
        report = eq.compare_streams(stream_of(frame(0)), io.BytesIO(bytes(p010)), W, H, candidate_fmt="p010le")
        self.assertEqual(report["verdict"], "different")
        self.assertIn("low bits", report["problems"][0])

    def test_one_code_difference_located(self):
        changed = bytearray(frame(0))
        offset = (W * H + 3) * 2  # Cb sample 3: x=3, y=0
        changed[offset] += 1
        report = eq.compare_streams(stream_of(frame(0)), io.BytesIO(bytes(changed)), W, H)
        self.assertEqual(report["verdict"], "different")
        record = report["per_frame"][0]
        self.assertEqual(record["differing"], 1)
        self.assertEqual(record["first"]["plane"], "Cb")
        self.assertEqual((record["first"]["x"], record["first"]["y"]), (3, 0))
        tolerant = eq.compare_streams(stream_of(frame(0)), io.BytesIO(bytes(changed)), W, H, tolerance=1)
        self.assertEqual(tolerant["verdict"], "equivalent")

    def test_invalid_codes_and_truncation(self):
        high = bytearray(frame(0))
        high[1] = 0x04  # luma sample 0 becomes >= 1024
        report = eq.compare_streams(stream_of(frame(0)), io.BytesIO(bytes(high)), W, H, tolerance=2000)
        self.assertEqual(report["verdict"], "different")
        self.assertTrue(any("exceeds ten bits" in p for p in report["problems"]))
        short = eq.compare_streams(stream_of(frame(0), frame(1)), stream_of(frame(0)), W, H)
        self.assertEqual(short["verdict"], "different")
        empty = eq.compare_streams(io.BytesIO(), io.BytesIO(), W, H)
        self.assertEqual(empty["verdict"], "different")

    def test_cli_exit_status(self):
        import tempfile
        with tempfile.TemporaryDirectory() as scratch:
            a, b = Path(scratch, "a.yuv"), Path(scratch, "b.yuv")
            a.write_bytes(frame(0))
            b.write_bytes(frame(1))
            with contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(eq.main([str(a), str(a), str(W), str(H)]), 0)
                self.assertEqual(eq.main([str(a), str(b), str(W), str(H)]), 1)


class HostStageTests(unittest.TestCase):
    def test_pipe_stage_delivers_every_frame_unchanged(self):
        result = handoff_bench.measure_pipe(W, H, 5, hash_all=True)
        self.assertEqual(result["frames"], 5)
        self.assertEqual(result["verified_frames"], 5)
        self.assertEqual(result["bytes_moved"], 5 * eq.frame_bytes(W, H))

    def test_repack_references_ready_before_starting_ffmpeg(self):
        with mock.patch.object(handoff_bench.shutil, "which", return_value="ffmpeg"), \
                mock.patch.object(eq, "from_planes", wraps=eq.from_planes) as convert, \
                mock.patch.object(handoff_bench.subprocess, "Popen", side_effect=OSError("launch")):
            with self.assertRaisesRegex(OSError, "launch"):
                handoff_bench.measure_repack(W, H, 4, Fraction(24))
            self.assertEqual(convert.call_count, 2)

    @unittest.skipUnless(shutil.which("ffmpeg"), "ffmpeg performs the production repack")
    def test_repack_stage_matches_independent_p010(self):
        result = handoff_bench.measure_repack(W, H, 4, Fraction(24), verify_frames=4)
        self.assertEqual(result["verified_frames"], 4)
        report = handoff_bench.run(W, H, Fraction(24), 4, ("pipe",))
        self.assertIn("not an arm run", report["kind"])


def _stage_rows(spans, gpu=None):
    rows = [f"frame\t{i}\t{i * 1000}\t" + "\t".join(str(v) for v in span) for i, span in enumerate(spans)]
    if gpu is not None:
        rows.append("gpu\t" + "\t".join(str(v) for v in gpu))
    return "\n".join(rows) + "\n"


class StageAttributionTests(unittest.TestCase):
    # between, submit, handoff, gpu_wait, write
    def test_writer_paced_by_encoder_pipe(self):
        text = _stage_rows([(90000, 1, 1, 1, 1)] + [(2000, 3000, 30000, 1000, 34000)] * 4)
        result = stages.attribute(text)
        self.assertEqual(result["steady_frames"], 4)
        self.assertEqual(result["paced_by"], "writer")
        self.assertEqual(result["pace_stage"], "encoder_pipe")
        self.assertEqual(result["spans"]["write_us"]["median_us"], 34000)
        self.assertIsNone(result["compose_gpu_mean_us"])

    def test_writer_paced_by_gpu_completion(self):
        result = stages.attribute(_stage_rows([(0, 0, 0, 0, 0)] + [(2000, 3000, 30000, 33000, 2000)] * 3))
        self.assertEqual((result["paced_by"], result["pace_stage"]), ("writer", "gpu"))

    def test_render_paced_by_decode_or_submission(self):
        decode = stages.attribute(_stage_rows([(0, 0, 0, 0, 0)] + [(40000, 3000, 100, 900, 9000)] * 3))
        self.assertEqual((decode["paced_by"], decode["pace_stage"]), ("render", "decode"))
        submit = stages.attribute(_stage_rows([(0, 0, 0, 0, 0)] + [(2000, 40000, 100, 900, 9000)] * 3))
        self.assertEqual(submit["pace_stage"], "gpu_submission")

    def test_warmup_excluded_and_p95_nearest_rank(self):
        rows = [(10 ** 6, 0, 0, 0, 0)] + [(0, 0, 0, 0, v) for v in range(1, 21)]
        result = stages.attribute(_stage_rows(rows))
        self.assertEqual(result["spans"]["write_us"]["p95_us"], 19)
        self.assertEqual(result["spans"]["between_us"]["total_us"], 0)

    def test_compose_gpu_means_skip_unanswered_passes(self):
        text = _stage_rows([(0, 0, 0, 0, 0), (1, 1, 1, 1, 1)], gpu=(4000000, 2, 0, 0, 900000, 3, 300000, 3))
        self.assertEqual(stages.attribute(text)["compose_gpu_mean_us"],
                         {"v_luma": 2000.0, "v_chroma": None, "luma": 300.0, "chroma": 100.0})

    def test_malformed_rows_refused(self):
        for text, why in (("", "no frame rows"),
                          ("frame\t1\t0\t1\t1\t1\t1\t1\n", "out of order"),
                          ("frame\t0\t0\t1\t1\n", "frame row needs"),
                          ("frame\t0\t0\t1\t-1\t1\t1\t1\n", "negative span"),
                          ("frame\t0\t0\tx\t1\t1\t1\t1\n", "non-integer"),
                          ("frame\t0\t0\t+1\t1\t1\t1\t1\n", "non-integer"),
                          ("frame\t0\t0\t1_0\t1\t1\t1\t1\n", "non-integer"),
                          ("stage\t0\n", "unknown row"),
                          (_stage_rows([(0,) * 5], gpu=(0,) * 8) + "gpu\t" + "\t".join("0" * 8) + "\n",
                           "row after the gpu row"),
                          (_stage_rows([(0,) * 5], gpu=(0,) * 8) + "frame\t1\t0\t0\t0\t0\t0\t0\n",
                           "row after the gpu row")):
            with self.subTest(why=why), self.assertRaisesRegex(stages.StageError, why):
                stages.attribute(text, warmup_frames=0)
        with self.assertRaisesRegex(stages.StageError, "no frames after warmup"):
            stages.attribute(_stage_rows([(0,) * 5]))
        with self.assertRaisesRegex(stages.StageError, "must not be negative"):
            stages.attribute(_stage_rows([(0,) * 5] * 2), warmup_frames=-1)

    def test_negative_pts_accepted(self):
        text = "frame\t0\t-3003\t0\t0\t0\t0\t0\nframe\t1\t0\t1\t1\t1\t1\t1\n"
        self.assertEqual(stages.attribute(text)["steady_frames"], 1)


if __name__ == "__main__":
    unittest.main()
