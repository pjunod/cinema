"""Offline measurement of the host-side stages of the FEL encoder handoff.

The streaming route moves each composed frame through host memory twice
after its download: the helper writes it into the encoder pipe, and the
encoder repacks planar yuv420p10le to p010le before its upload (README
"Current route"). Those two stages run on the CPU and can be measured on
any machine without a GPU, a source title or the daemon:

- `pipe`: deterministic synthetic frames written into a pipe and read by a
  separate process, as the helper writes and ffmpeg reads fd3;
- `repack`: the same frames through ffmpeg's `format=p010le`, the filter the
  reconstructed recipe uses, with each verified frame checked sample for
  sample against an independent unpacking (handoff_equivalence).

What this does not measure: the GPU download and upload, the encoder, the
NUT framing (a packet header per frame, negligible beside 25 MB), the
daemon's process setup, contention with decode, or any node. Those need the
lab run that handoff_metrics compares. The output is labelled so it cannot
be read as an arm run.

usage: handoff_bench.py [--width 3840 --height 2160 --fps 24/1 --frames 48]
                        [--stage pipe|repack|all] [--verify-frames K] [--out FILE]
"""

from array import array
import argparse
from fractions import Fraction
import hashlib
import json
import os
import platform
import resource
import shutil
import subprocess
import sys
import threading
import time

import handoff_equivalence
import handoff_metrics

SCHEMA = "plurx-encoder-handoff-host-stage/1"


def synthetic_frame(width, height, index):
    """A valid limited-range yuv420p10le frame, distinct for each index."""
    handoff_equivalence.frame_bytes(width, height)
    def plane(w, h, lo, span, salt):
        rows = []
        for r in range(2):
            rows.append(array("H", (lo + (x * 3 + r * 5 + index * 7 + salt) % span for x in range(w))))
        pair = rows[0].tobytes() + rows[1].tobytes()
        return pair * (h // 2) + (rows[0].tobytes() if h % 2 else b"")
    y = plane(width, height, 64, 877, 0)
    cb = plane(width // 2, height // 2, 64, 897, 11)
    cr = plane(width // 2, height // 2, 64, 897, 23)
    raw = y + cb + cr
    if sys.byteorder != "little":
        values = array("H")
        values.frombytes(raw)
        values.byteswap()
        raw = values.tobytes()
    return raw


def _rss_bytes(maxrss):
    return maxrss if platform.system() == "Darwin" else maxrss * 1024


def _summary(stage, size, done_ns, started_ns, peak_rss, verified, extra):
    intervals = [(b - a) / 1e9 for a, b in zip(done_ns[1:], done_ns[2:])]  # first interval is startup
    wall = (done_ns[-1] - started_ns) / 1e9
    moved = size * len(done_ns)
    return {
        "stage": stage,
        "frames": len(done_ns),
        "frame_bytes": size,
        "bytes_moved": moved,
        "wall_s": wall,
        "bytes_per_second": moved / wall if wall > 0 else None,
        "frame_time_p50_s": handoff_metrics.percentile(intervals, 50) if intervals else None,
        "frame_time_p95_s": handoff_metrics.percentile(intervals, 95) if intervals else None,
        "first_frame_s": (done_ns[0] - started_ns) / 1e9,
        "consumer_peak_rss_bytes": peak_rss,
        "verified_frames": verified,
        **extra,
    }


def _child_reader(width, height, frames, hash_all):
    """Runs in the reading process: read whole frames, report times and hashes."""
    size = handoff_equivalence.frame_bytes(width, height)
    buffer = bytearray(size)
    view = memoryview(buffer)
    done, hashes = [], {}
    source = sys.stdin.buffer.raw
    for index in range(frames):
        got = 0
        while got < size:
            n = source.readinto(view[got:])
            if not n:
                raise SystemExit("pipe ended mid-stream")
            got += n
        done.append(time.monotonic_ns())
        if hash_all or index in (0, frames - 1):
            hashes[index] = hashlib.sha256(buffer).hexdigest()
    peak = _rss_bytes(resource.getrusage(resource.RUSAGE_SELF).ru_maxrss)
    json.dump({"done_ns": done, "hashes": hashes, "peak_rss_bytes": peak}, sys.stdout)


def measure_pipe(width, height, frames, hash_all=False, source_frames=None):
    size = handoff_equivalence.frame_bytes(width, height)
    data = source_frames or [synthetic_frame(width, height, i) for i in range(min(frames, 2))]
    child = subprocess.Popen(
        [sys.executable, os.path.abspath(__file__), "--child-reader",
         str(width), str(height), str(frames)] + (["--hash-all"] if hash_all else []),
        stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    started = time.monotonic_ns()
    for index in range(frames):
        child.stdin.write(data[index % len(data)])
    child.stdin.close()
    with child.stdout:
        report = json.loads(child.stdout.read())
    if child.wait() != 0:
        raise RuntimeError("pipe reader failed")
    verified = 0
    for index, digest in report["hashes"].items():
        if digest != hashlib.sha256(data[int(index) % len(data)]).hexdigest():
            raise RuntimeError(f"pipe changed frame {index}")
        verified += 1
    return _summary("pipe", size, report["done_ns"], started, report["peak_rss_bytes"], verified,
                    {"consumer": "separate process, readinto a frame buffer",
                     "copies_per_frame": "user to kernel, kernel to user"})


def measure_repack(width, height, frames, fps, verify_frames=2, threads=None, ffmpeg="ffmpeg"):
    if not shutil.which(ffmpeg):
        raise RuntimeError("ffmpeg is required for the repack stage")
    size = handoff_equivalence.frame_bytes(width, height)
    distinct = min(frames, 2)
    data = [synthetic_frame(width, height, i) for i in range(distinct)]
    command = [ffmpeg, "-nostdin", "-v", "error", "-f", "rawvideo", "-pix_fmt", "yuv420p10le",
               "-s", f"{width}x{height}", "-framerate", f"{fps.numerator}/{fps.denominator}",
               "-i", "pipe:0", "-vf", "format=p010le", "-f", "rawvideo", "-pix_fmt", "p010le", "pipe:1"]
    if threads is not None:
        command[1:1] = ["-filter_threads", str(threads)]
    # Prepare the independent reference before either process is timed.
    check = set(range(min(verify_frames, frames))) | ({frames - 1} if verify_frames else set())
    expected = {}
    for key in {index % distinct for index in check}:
        planes = handoff_equivalence.to_planes(data[key], width, height, "yuv420p10le")
        expected[key] = handoff_equivalence.from_planes(planes, "p010le")
    child = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE)
    started = time.monotonic_ns()

    def feed():
        try:
            for index in range(frames):
                child.stdin.write(data[index % distinct])
        finally:
            child.stdin.close()

    writer = threading.Thread(target=feed, daemon=True)
    writer.start()
    done, verified = [], 0
    for index in range(frames):
        out = child.stdout.read(size)
        if len(out) != size:
            raise RuntimeError(f"repack ended at frame {index}")
        done.append(time.monotonic_ns())
        if index in check:
            key = index % distinct
            if out != expected[key]:
                raise RuntimeError(f"format=p010le changed the samples of frame {index}")
            verified += 1
    writer.join()
    child.stdout.close()
    _, status, usage = os.wait4(child.pid, 0)
    child.returncode = os.waitstatus_to_exitcode(status)
    if child.returncode != 0:
        raise RuntimeError("ffmpeg repack failed")
    version = subprocess.run([ffmpeg, "-version"], capture_output=True, text=True).stdout.split("\n")[0]
    return _summary("repack", size, done, started, _rss_bytes(usage.ru_maxrss), verified,
                    {"consumer": "ffmpeg -vf format=p010le", "ffmpeg": version,
                     "filter_threads": threads, "includes": "pipe in and out of ffmpeg"})


def run(width, height, fps, frames, stages, verify_frames=2, threads=None):
    results = []
    if "pipe" in stages:
        results.append(measure_pipe(width, height, frames))
    if "repack" in stages:
        results.append(measure_repack(width, height, frames, fps, verify_frames, threads))
    payload = width * height * 3
    return {
        "schema": SCHEMA,
        "kind": "offline host-stage measurement; not an arm run, no GPU stage, no node",
        "machine": {"system": platform.system(), "machine": platform.machine(),
                    "python": platform.python_version(), "cpus": os.cpu_count()},
        "raster": {"width": width, "height": height, "fps": f"{fps.numerator}/{fps.denominator}"},
        "logical_payload_bytes_per_second": float(payload * fps),
        "realtime_bytes_per_second": float(payload * fps),
        "stages": results,
    }


def main(argv=None):
    argv = sys.argv[1:] if argv is None else argv
    if argv and argv[0] == "--child-reader":
        _child_reader(int(argv[1]), int(argv[2]), int(argv[3]), "--hash-all" in argv)
        return 0
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--width", type=int, default=3840)
    parser.add_argument("--height", type=int, default=2160)
    parser.add_argument("--fps", type=Fraction, default=Fraction(24))
    parser.add_argument("--frames", type=int, default=48)
    parser.add_argument("--stage", choices=("pipe", "repack", "all"), default="all")
    parser.add_argument("--verify-frames", type=int, default=2)
    parser.add_argument("--threads", type=int)
    parser.add_argument("--out")
    args = parser.parse_args(argv)
    if args.frames < 3:
        parser.error("at least three frames: the first interval is startup")
    stages = ("pipe", "repack") if args.stage == "all" else (args.stage,)
    report = run(args.width, args.height, args.fps, args.frames, stages, args.verify_frames, args.threads)
    text = json.dumps(report, indent=1)
    if args.out:
        with open(args.out, "w") as f:
            f.write(text + "\n")
    print(text)
    return 0


if __name__ == "__main__":
    sys.exit(main())
