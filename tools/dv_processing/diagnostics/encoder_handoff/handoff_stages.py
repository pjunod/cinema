"""Where a streaming FEL window's frame time went, from the helper's frame_stages.tsv.

The window helper (segment_decode_render.c) writes one `frame` row per emitted
frame and one closing `gpu` row, tab separated:

    frame <index> <pts ticks> <between_us> <submit_us> <handoff_us> <gpu_wait_us> <write_us>
    gpu   <v_luma_ns> <n> <v_chroma_ns> <n> <luma_ns> <n> <chroma_ns> <n>

Render thread, per frame: `between` is decode, pairing and bookkeeping since the
previous frame's handoff; `submit` is GPU submission up to the export handoff;
`handoff` is waiting for the writer to finish the frame before. Writer thread:
`gpu_wait` is waiting for this frame's download to complete, `write` the
blocking NUT write into the encoder pipe. The two threads overlap, so a
window's pace is set by the slower of them, and a render thread that waits in
`handoff` is being paced by the writer. The `gpu` row gives composition's GPU
pass totals and how many timer queries the GPU answered.

These are wall-clock spans observed by the helper. They attribute time to
stages of one process; they do not measure bus traffic or encoder internals.
"""

import re
import statistics

import handoff_metrics

RENDER_SPANS = ("between_us", "submit_us", "handoff_us")
WRITER_SPANS = ("gpu_wait_us", "write_us")
SPANS = RENDER_SPANS + WRITER_SPANS
COMPOSE_PASSES = ("v_luma", "v_chroma", "luma", "chroma")
# A render thread whose median handoff wait is at least this share of its
# median cycle is waiting on the writer, not setting the pace itself.
WRITER_PACED_SHARE = 0.1
PACE_STAGES = {
    "between_us": "decode",
    "submit_us": "gpu_submission",
    "gpu_wait_us": "gpu",
    "write_us": "encoder_pipe",
}


class StageError(ValueError):
    pass

INTEGER = re.compile(r"-?[0-9]+")


def parse(text):
    """Frame rows (in emission order) and the gpu row, refusing malformed input."""
    frames, gpu = [], None
    for number, line in enumerate(text.splitlines(), 1):
        if not line:
            continue
        fields = line.split("\t")
        if not all(INTEGER.fullmatch(field) for field in fields[1:]):
            raise StageError(f"line {number}: non-integer field")
        values = [int(field) for field in fields[1:]]
        if gpu is not None:
            raise StageError(f"line {number}: row after the gpu row")
        if fields[0] == "frame":
            if len(values) != 2 + len(SPANS):
                raise StageError(f"line {number}: frame row needs {2 + len(SPANS)} fields")
            if any(value < 0 for value in values[2:]):
                raise StageError(f"line {number}: negative span")
            if values[0] != len(frames):
                raise StageError(f"line {number}: frame {values[0]} out of order")
            frames.append({"frame": values[0], "pts": values[1], **dict(zip(SPANS, values[2:]))})
        elif fields[0] == "gpu":
            if gpu is not None:
                raise StageError(f"line {number}: second gpu row")
            if len(values) != 2 * len(COMPOSE_PASSES) or any(value < 0 for value in values):
                raise StageError(f"line {number}: gpu row needs {2 * len(COMPOSE_PASSES)} counts")
            gpu = {name: {"ns": values[2 * i], "samples": values[2 * i + 1]}
                   for i, name in enumerate(COMPOSE_PASSES)}
        else:
            raise StageError(f"line {number}: unknown row {fields[0]!r}")
    if not frames:
        raise StageError("no frame rows")
    return frames, gpu


def attribute(text, warmup_frames=1):
    """Per-span median, p95 and total over the steady frames, and the pacing stage."""
    if warmup_frames < 0:
        raise StageError("warmup frames must not be negative")
    frames, gpu = parse(text)
    steady = frames[warmup_frames:]
    if not steady:
        raise StageError("no frames after warmup")
    spans = {}
    for span in SPANS:
        values = [frame[span] for frame in steady]
        spans[span] = {"median_us": statistics.median(values),
                       "p95_us": handoff_metrics.percentile(values, 95),
                       "total_us": sum(values)}
    render_cycle = statistics.median(sum(f[s] for s in RENDER_SPANS) for f in steady)
    writer_cycle = statistics.median(sum(f[s] for s in WRITER_SPANS) for f in steady)
    handoff_share = spans["handoff_us"]["median_us"] / render_cycle if render_cycle else 0.0
    paced_by_writer = handoff_share >= WRITER_PACED_SHARE
    candidates = WRITER_SPANS if paced_by_writer else ("between_us", "submit_us")
    pace = max(candidates, key=lambda span: spans[span]["median_us"])
    compose = None
    if gpu is not None:
        compose = {name: (round(entry["ns"] / entry["samples"] / 1000, 1) if entry["samples"] else None)
                   for name, entry in gpu.items()}
    return {
        "frames": len(frames),
        "steady_frames": len(steady),
        "spans": spans,
        "render_cycle_median_us": render_cycle,
        "writer_cycle_median_us": writer_cycle,
        "handoff_share": round(handoff_share, 3),
        "paced_by": "writer" if paced_by_writer else "render",
        "pace_stage": PACE_STAGES[pace],
        "compose_gpu_mean_us": compose,
    }
