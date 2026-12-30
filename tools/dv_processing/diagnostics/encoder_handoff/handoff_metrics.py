"""Metrics and the arm comparison for the §5.6 encoder-handoff experiment.

A run record (schema RUN_SCHEMA) is what one arm produced on one node:

    {"schema": "plurx-encoder-handoff-run/2",
     "run_id": "<unique capture identifier>",
     "arm": "baseline" | "candidate",
     "route": one of handoff_model.ROUTES,
     "subtitle_burn": false,
     "controls": {"node", "codec", "encoder", "grade", "segment_seconds",
                  "bitrate_kbps", "width", "height", "fps_num", "fps_den",
                  "source_sha256", "start_frame", "frames"},
     "streams": [{"id", "started_ns", "first_segment_ns", "ended_ns",
                  "frame_done_ns": [...], "peak_rss_bytes",
                  "input_sha256": [...], "output_sha256": [...],
                  "peak_device_bytes" (optional: GPU memory, where the node reports it)}],
     "traffic": {"<counter>": {"bytes": int, "source": "<how it was read>"}},
     "build_sha256": "<identity of the helper and encoder builds>" (optional; required by
                     compare(..., input_capture=...))}

Astra's design (§5.6): same node, codec, grade, segment and bitrate; p95
frame time, first-segment latency, sustained speed, peak memory,
simultaneous streams, pixel equivalence. compare() refuses arms whose
controls differ, refuses subtitle-burn runs mixed with FEL runs, and claims
a gain on a metric only when it is established conservatively (GAIN_RULE).
"""

from fractions import Fraction
import math
import re

import handoff_model

RUN_SCHEMA = "plurx-encoder-handoff-run/2"
CONTROL_KEYS = ("node", "codec", "encoder", "grade", "segment_seconds", "bitrate_kbps",
                "width", "height", "fps_num", "fps_den", "source_sha256", "start_frame", "frames")
MIN_REPEATS = 3
GAIN_RULE = (f"at least {MIN_REPEATS} runs per arm, pixel equivalence passed, and every candidate "
             "run better than every baseline run on that metric")
EXACT = "exact"
INPUT_BY_CAPTURE = "exact output; input by untimed capture"
# Opt-in evidence mode (compare(..., input_capture=...)). Hashing encoder input
# inside a timed run paces the producer, and a device-resident candidate's
# encoder input exists only in a GPU surface. The input report may then come
# from an untimed capture of the same builds, tied to every timed stream by
# its decoded output (always checked per stream) and an encoder determinism
# attestation. Results say which mode established them.
INPUT_BY_CAPTURE_RULE = ("encoder-input equivalence from an untimed capture of the same builds "
                         "(build_sha256 per arm), every timed stream's decoded output equal to the "
                         "output report, and the encoder attested deterministic")
# metric -> True when lower is better
METRICS = {
    "frame_time_p95_s": True,
    "first_segment_latency_max_s": True,
    "sustained_speed_min": False,
    "peak_rss_max_bytes": True,
    "simultaneous_streams_realtime": False,
}


class RunError(ValueError):
    pass


def percentile(values, q):
    """Nearest-rank percentile: the smallest value with at least q% at or below it."""
    if not values:
        raise RunError("percentile of no values")
    if not 0 < q <= 100:
        raise RunError("percentile must be in (0, 100]")
    ordered = sorted(values)
    rank = math.ceil(q / 100 * len(ordered))
    return ordered[max(rank, 1) - 1]


def validate_run(run):
    if run.get("schema") != RUN_SCHEMA:
        raise RunError("unknown run schema")
    if run.get("arm") not in ("baseline", "candidate"):
        raise RunError("arm must be baseline or candidate")
    route = run.get("route")
    if route not in handoff_model.ROUTES:
        raise RunError(f"unknown route {route!r}")
    burn = run.get("subtitle_burn")
    if not isinstance(burn, bool):
        raise RunError("subtitle_burn must be stated")
    if burn != (route in handoff_model.BURN_ROUTES):
        raise RunError("subtitle-burn runs belong on the burn route and only there")
    controls = run.get("controls", {})
    missing = [k for k in CONTROL_KEYS if k not in controls]
    if missing:
        raise RunError(f"missing controls: {', '.join(missing)}")
    for field in ("frames", "fps_num", "fps_den", "width", "height", "bitrate_kbps", "start_frame"):
        if type(controls[field]) is not int or controls[field] < (0 if field == "start_frame" else 1):
            raise RunError(f"invalid {field}")
    if not re.fullmatch(r"[0-9a-f]{64}", str(controls["source_sha256"])):
        raise RunError("invalid source_sha256")
    for field in ("node", "codec", "encoder", "grade"):
        if not isinstance(controls[field], str) or not controls[field].strip():
            raise RunError(f"missing {field}")
    seconds = controls["segment_seconds"]
    if type(seconds) not in (int, float) or not math.isfinite(seconds) or seconds <= 0:
        raise RunError("invalid segment_seconds")
    if "build_sha256" in run and not re.fullmatch(r"[0-9a-f]{64}", str(run["build_sha256"])):
        raise RunError("invalid build_sha256")
    if not isinstance(run.get("run_id"), str) or not run["run_id"].strip():
        raise RunError("a capture needs a unique run_id")
    streams = run.get("streams")
    if not streams:
        raise RunError("a run needs at least one stream")
    ids = set()
    for stream in streams:
        identity = stream.get("id")
        if not isinstance(identity, str) or not identity.strip() or identity in ids:
            raise RunError("stream IDs must be present and unique")
        ids.add(identity)
        done = stream.get("frame_done_ns", [])
        if len(done) != controls["frames"]:
            raise RunError("frame count differs from controls")
        for key in ("started_ns", "first_segment_ns", "ended_ns", "peak_rss_bytes", "peak_device_bytes"):
            if key == "peak_device_bytes" and key not in stream:
                continue
            if type(stream.get(key)) is not int or stream[key] < 0:
                raise RunError(f"missing or invalid {key}")
        if any(type(t) is not int for t in done):
            raise RunError("invalid frame timestamps")
        if len(done) < 2:
            raise RunError(f"stream {stream.get('id')} needs at least two frames")
        if any(b <= a for a, b in zip(done, done[1:])):
            raise RunError(f"stream {stream.get('id')} frame completions are not increasing")
        if not stream["started_ns"] <= stream["first_segment_ns"] <= stream["ended_ns"]:
            raise RunError(f"stream {stream.get('id')} start, first segment and end are out of order")
        if not (stream["started_ns"] <= done[0] and done[-1] <= stream["ended_ns"]):
            raise RunError(f"stream {stream.get('id')} frames fall outside the stream")
    for name, counter in run.get("traffic", {}).items():
        if not isinstance(counter.get("bytes"), int) or counter["bytes"] < 0 or not counter.get("source"):
            raise RunError(f"traffic counter {name} needs bytes and its source")
    return run


def max_overlap(intervals):
    """Largest number of [start, end) intervals open at one instant."""
    events = sorted([(s, 1) for s, _ in intervals] + [(e, -1) for _, e in intervals],
                    key=lambda ev: (ev[0], ev[1]))
    live = peak = 0
    for _, delta in events:
        live += delta
        peak = max(peak, live)
    return peak


def run_metrics(run, warmup_frames=1):
    """Metrics of one validated run. The first warmup_frames intervals of each
    stream are startup, reported by first-segment latency, not frame time."""
    validate_run(run)
    c = run["controls"]
    fps = Fraction(c["fps_num"], c["fps_den"])
    latencies, windows = [], []
    for stream in run["streams"]:
        done = stream["frame_done_ns"]
        if len(done) - 1 <= warmup_frames:
            raise RunError(f"stream {stream['id']} is shorter than its warmup")
        windows.append(done[warmup_frames:])
        latencies.append((stream["first_segment_ns"] - stream["started_ns"]) / 1e9)
    # Open sessions can overlap solely in startup or drain. Require a full
    # timed interval from every stream in the same post-warmup window.
    simultaneous = max_overlap([(w[0], w[-1]) for w in windows])
    start, end = max(w[0] for w in windows), min(w[-1] for w in windows)
    shared = [[t for t in w if start <= t <= end] for w in windows]
    concurrent = all(len(w) >= 2 for w in shared)
    timed = shared if concurrent else windows
    intervals = [(b - a) / 1e9 for w in timed for a, b in zip(w, w[1:])]
    speeds = [(len(w) - 1) * 1e9 / (w[-1] - w[0]) / float(fps) for w in timed]
    realtime = concurrent and min(speeds) >= 1.0
    wall = (max(s["ended_ns"] for s in run["streams"]) - min(s["started_ns"] for s in run["streams"])) / 1e9
    frames = sum(len(s["frame_done_ns"]) for s in run["streams"])
    measured = {
        name: {"bytes": counter["bytes"], "source": counter["source"],
               "bytes_per_second": counter["bytes"] / wall if wall > 0 else None,
               "bytes_per_frame": counter["bytes"] / frames}
        for name, counter in run.get("traffic", {}).items()
    }
    raster = handoff_model.Raster(c["width"], c["height"], fps)
    model = handoff_model.route_model(run["route"], raster, subtitle_burn=run["subtitle_burn"]).summary()
    return {
        "run_id": run["run_id"],
        "arm": run["arm"],
        "route": run["route"],
        "subtitle_burn": run["subtitle_burn"],
        "streams": len(run["streams"]),
        "frame_time_p50_s": percentile(intervals, 50),
        "frame_time_p95_s": percentile(intervals, 95),
        "frame_time_p99_s": percentile(intervals, 99),
        "first_segment_latency_max_s": max(latencies),
        "first_segment_latency_p50_s": percentile(latencies, 50),
        "sustained_speed_min": min(speeds),
        "peak_rss_max_bytes": max(s["peak_rss_bytes"] for s in run["streams"]),
        "peak_rss_sum_bytes": sum(s["peak_rss_bytes"] for s in run["streams"]),
        # A device-resident handoff moves encoder surfaces into GPU memory, so
        # host memory alone could show a gain that is only a relocation.
        "peak_device_max_bytes": (max(s["peak_device_bytes"] for s in run["streams"])
                                  if all("peak_device_bytes" in s for s in run["streams"]) else "unmeasured"),
        "shared_steady_window": concurrent,
        "simultaneous_streams": simultaneous,
        "simultaneous_streams_realtime": simultaneous if realtime else 0,
        "logical_payload": model["logical_payload"],
        "modelled_copies": model["modelled_copies"],
        "measured_traffic": measured or "unmeasured",
    }


def _controls(run):
    return {k: run["controls"][k] for k in CONTROL_KEYS}


def _input_capture_holds(baseline_runs, candidate_runs, capture):
    """The untimed input capture used the timed runs' builds; the encoder is deterministic."""
    if not isinstance(capture, dict):
        return False
    builds, det = capture.get("builds"), capture.get("determinism")
    if not isinstance(builds, dict) or not isinstance(det, dict):
        return False
    for arm, runs in (("baseline", baseline_runs), ("candidate", candidate_runs)):
        build = builds.get(arm)
        if not isinstance(build, str) or not re.fullmatch(r"[0-9a-f]{64}", build):
            return False
        if any(r.get("build_sha256") != build for r in runs):
            return False
    encodes = det.get("encodes")
    distinct = det.get("distinct_bitstreams")
    return (det.get("encoder") == baseline_runs[0]["controls"]["encoder"]
            and type(encodes) is int and encodes >= 2 and type(distinct) is int and distinct == 1)


def _exact_samples(runs, reports, optional=()):
    """Match independent canonical hashes at both boundaries on every stream.
    Every report is checked. A stage in `optional` excuses streams that carry
    no digests for it, never digests that disagree."""
    if not isinstance(reports, dict):
        return False
    c = runs[0]["controls"]
    for stage in ("input", "output"):
        report = reports.get(stage)
        if not isinstance(report, dict):
            return False
        expected = {"width": c["width"], "height": c["height"], "frames": c["frames"],
                    "exact_frames": c["frames"], "tolerance": 0, "problems": [], "verdict": "equivalent"}
        if any(report.get(k) != v for k, v in expected.items()):
            return False
        records = report.get("per_frame")
        if not isinstance(records, list) or len(records) != c["frames"]:
            return False
        hashes = []
        for i, frame in enumerate(records):
            if not isinstance(frame, dict) or frame.get("frame") != i:
                return False
            digest = frame.get("baseline_sha256")
            if not isinstance(digest, str) or not re.fullmatch(r"[0-9a-f]{64}", digest):
                return False
            if frame.get("candidate_sha256") != digest:
                return False
            hashes.append(digest)
        key = stage + "_sha256"
        if any(s.get(key) != hashes for r in runs for s in r["streams"]
               if not (stage in optional and key not in s)):
            return False
    return True


def compare(baseline_runs, candidate_runs, equivalence=None, input_capture=None):
    """Compare two arms. `equivalence` is a mapping of input and output
    to exact handoff_equivalence reports. Both must match every capture.

    `input_capture` opts into INPUT_BY_CAPTURE: {"builds": {"baseline": sha,
    "candidate": sha}, "determinism": {"encoder", "encodes", "distinct_bitstreams"}}.
    Then the input report must still be exact, but the timed streams need only
    decoded-output digests, and every timed run's build_sha256 must equal its
    arm's build in the untimed capture."""
    runs = list(baseline_runs) + list(candidate_runs)
    if not baseline_runs or not candidate_runs:
        raise RunError("both arms need runs")
    for run in runs:
        validate_run(run)
    if any(r["arm"] != "baseline" for r in baseline_runs) or any(r["arm"] != "candidate" for r in candidate_runs):
        raise RunError("runs filed under the wrong arm")
    if len({r["run_id"] for r in runs}) != len(runs):
        raise RunError("duplicate run_id cannot count as a repeat")
    if len({len(r["streams"]) for r in runs}) != 1:
        raise RunError("compare one stream count at a time")
    reference = _controls(runs[0])
    for run in runs[1:]:
        diff = sorted(k for k, v in _controls(run).items() if reference[k] != v)
        if diff:
            raise RunError(f"arms differ in controls: {', '.join(diff)}")
    burns = {r["subtitle_burn"] for r in runs}
    if len(burns) != 1:
        raise RunError("subtitle-burn runs are measured apart from FEL runs; do not mix them")
    for arm in (baseline_runs, candidate_runs):
        if len({r["route"] for r in arm}) != 1:
            raise RunError("one arm, one route")
    pairs = {"fel-streaming-nvenc": ("device-nvenc-cuda", "hevc_nvenc"),
             "fel-streaming-vaapi": ("device-vaapi-dmabuf", "hevc_vaapi")}
    if not runs[0]["subtitle_burn"] and pairs.get(runs[0]["route"]) != (
            candidate_runs[0]["route"], reference["encoder"]):
        raise RunError("comparison needs matching streaming and device routes for this encoder")
    base = [run_metrics(r) for r in baseline_runs]
    cand = [run_metrics(r) for r in candidate_runs]
    if not all(m["shared_steady_window"] for m in base + cand):
        raise RunError("streams need complete intervals in a shared steady window")
    if input_capture is None:
        equivalent = _exact_samples(runs, equivalence)
    else:
        equivalent = (_input_capture_holds(baseline_runs, candidate_runs, input_capture)
                      and _exact_samples(runs, equivalence, optional=("input",)))
    mode = EXACT if input_capture is None else INPUT_BY_CAPTURE
    enough = len(base) >= MIN_REPEATS and len(cand) >= MIN_REPEATS
    metrics = {}
    for name, lower in METRICS.items():
        b, k = [m[name] for m in base], [m[name] for m in cand]
        separated = max(k) < min(b) if lower else min(k) > max(b)
        metrics[name] = {"lower_is_better": lower, "baseline": b, "candidate": k,
                         "established": enough and equivalent and separated}
    reasons = []
    if not equivalent:
        reasons.append("pixel equivalence missing or failed")
    if not enough:
        reasons.append(f"fewer than {MIN_REPEATS} runs in an arm")
    if not reasons and not any(m["established"] for m in metrics.values()):
        reasons.append("no metric separates across all repeats")
    return {
        "controls": reference,
        "subtitle_burn": burns.pop(),
        "baseline_route": baseline_runs[0]["route"],
        "candidate_route": candidate_runs[0]["route"],
        "gain_rule": GAIN_RULE if input_capture is None else f"{GAIN_RULE}; {INPUT_BY_CAPTURE_RULE}",
        "equivalence": mode if equivalent else "missing or failed",
        "metrics": metrics,
        "gain_established": any(m["established"] for m in metrics.values()),
        "why_not": reasons,
        "baseline_runs": base,
        "candidate_runs": cand,
    }
