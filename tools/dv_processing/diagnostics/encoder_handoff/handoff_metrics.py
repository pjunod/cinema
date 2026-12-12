"""Metrics and the arm comparison for the §5.6 encoder-handoff experiment.

A run record (schema RUN_SCHEMA) is what one arm produced on one node:

    {"schema": "plurx-encoder-handoff-run/1",
     "arm": "baseline" | "candidate",
     "route": one of handoff_model.ROUTES,
     "subtitle_burn": false,
     "controls": {"node", "codec", "encoder", "grade", "segment_seconds",
                  "bitrate_kbps", "width", "height", "fps_num", "fps_den",
                  "source_sha256", "start_frame", "frames"},
     "streams": [{"id", "started_ns", "first_segment_ns", "ended_ns",
                  "frame_done_ns": [...], "peak_rss_bytes",
                  "peak_device_bytes" (optional: GPU memory, where the node reports it)}],
     "traffic": {"<counter>": {"bytes": int, "source": "<how it was read>"}},
     "output_sha256": ["<decoded frame hash>", ...]}

Astra's design (§5.6): same node, codec, grade, segment and bitrate; p95
frame time, first-segment latency, sustained speed, peak memory,
simultaneous streams, pixel equivalence. compare() refuses arms whose
controls differ, refuses subtitle-burn runs mixed with FEL runs, and claims
a gain on a metric only when it is established conservatively (GAIN_RULE).
"""

from fractions import Fraction
import math

import handoff_model

RUN_SCHEMA = "plurx-encoder-handoff-run/1"
CONTROL_KEYS = ("node", "codec", "encoder", "grade", "segment_seconds", "bitrate_kbps",
                "width", "height", "fps_num", "fps_den", "source_sha256", "start_frame", "frames")
MIN_REPEATS = 3
GAIN_RULE = (f"at least {MIN_REPEATS} runs per arm, pixel equivalence passed, and every candidate "
             "run better than every baseline run on that metric")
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
    if controls["fps_num"] <= 0 or controls["fps_den"] <= 0:
        raise RunError("frame rate must be positive")
    streams = run.get("streams")
    if not streams:
        raise RunError("a run needs at least one stream")
    for stream in streams:
        done = stream.get("frame_done_ns", [])
        if len(done) < 2:
            raise RunError(f"stream {stream.get('id')} needs at least two frames")
        if any(b <= a for a, b in zip(done, done[1:])):
            raise RunError(f"stream {stream.get('id')} frame completions are not increasing")
        if not stream["started_ns"] <= stream["first_segment_ns"] <= stream["ended_ns"]:
            raise RunError(f"stream {stream.get('id')} start, first segment and end are out of order")
        if not (stream["started_ns"] <= done[0] and done[-1] <= stream["ended_ns"]):
            raise RunError(f"stream {stream.get('id')} frames fall outside the stream")
        if stream.get("peak_rss_bytes", -1) < 0:
            raise RunError(f"stream {stream.get('id')} has no peak memory")
        if "peak_device_bytes" in stream and stream["peak_device_bytes"] < 0:
            raise RunError(f"stream {stream.get('id')} has a negative device memory peak")
    for name, counter in run.get("traffic", {}).items():
        if not isinstance(counter.get("bytes"), int) or counter["bytes"] < 0 or not counter.get("source"):
            raise RunError(f"traffic counter {name} needs bytes and its source")
    return run


def max_overlap(intervals):
    """Largest number of [start, end] intervals open at one instant."""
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
    intervals, speeds, latencies = [], [], []
    for stream in run["streams"]:
        done = stream["frame_done_ns"]
        if len(done) - 1 <= warmup_frames:
            raise RunError(f"stream {stream['id']} is shorter than its warmup")
        steady = done[warmup_frames:]
        intervals += [(b - a) / 1e9 for a, b in zip(steady, steady[1:])]
        achieved = (len(steady) - 1) / ((steady[-1] - steady[0]) / 1e9)
        speeds.append(achieved / float(fps))
        latencies.append((stream["first_segment_ns"] - stream["started_ns"]) / 1e9)
    simultaneous = max_overlap([(s["started_ns"], s["ended_ns"]) for s in run["streams"]])
    realtime = min(speeds) >= 1.0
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
        "simultaneous_streams": simultaneous,
        "simultaneous_streams_realtime": simultaneous if realtime else 0,
        "logical_payload": model["logical_payload"],
        "modelled_copies": model["modelled_copies"],
        "measured_traffic": measured or "unmeasured",
    }


def _controls(run):
    return {k: run["controls"][k] for k in CONTROL_KEYS}


def compare(baseline_runs, candidate_runs, equivalence=None):
    """Compare two arms. `equivalence` is a handoff_equivalence report of the
    candidate's output against the baseline's; without a passing one no gain
    is claimed."""
    runs = list(baseline_runs) + list(candidate_runs)
    if not baseline_runs or not candidate_runs:
        raise RunError("both arms need runs")
    for run in runs:
        validate_run(run)
    if any(r["arm"] != "baseline" for r in baseline_runs) or any(r["arm"] != "candidate" for r in candidate_runs):
        raise RunError("runs filed under the wrong arm")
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
    base = [run_metrics(r) for r in baseline_runs]
    cand = [run_metrics(r) for r in candidate_runs]
    equivalent = bool(equivalence) and equivalence.get("verdict") == "equivalent"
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
    return {
        "controls": reference,
        "subtitle_burn": burns.pop(),
        "baseline_route": baseline_runs[0]["route"],
        "candidate_route": candidate_runs[0]["route"],
        "gain_rule": GAIN_RULE,
        "equivalence": equivalence.get("verdict") if equivalence else "missing",
        "metrics": metrics,
        "gain_established": any(m["established"] for m in metrics.values()),
        "why_not": reasons,
        "baseline_runs": base,
        "candidate_runs": cand,
    }
