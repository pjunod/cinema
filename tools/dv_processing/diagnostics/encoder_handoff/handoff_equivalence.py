"""Pixel equivalence between two arms' 4:2:0 10-bit frames.

Compares the baseline's frames with the candidate's, frame by frame. Either
side may be yuv420p10le (planar, ten significant low bits in 16-bit
little-endian containers, as the helper exports) or p010le (ten significant
high bits, interleaved CbCr, as the encoder uploads). p010le is unpacked
losslessly first; a p010le sample with any of its six low bits set is
refused, since no 10-bit picture produces it.

Use it at two points:
- encoder input: the bytes the candidate hands the encoder against the
  baseline's p010le after its repack (the repack itself is checked by
  handoff_bench against ffmpeg's format=p010le);
- encoder output: both arms' decoded segments, as yuv420p10le.

The default tolerance is zero: a device-resident handoff moves the same
samples and must not change one. The verdict is "equivalent" only when every
frame is within tolerance, both streams have the same whole number of frames
and every sample is a valid 10-bit code.

usage: handoff_equivalence.py BASELINE[:FORMAT] CANDIDATE[:FORMAT] WIDTH HEIGHT [--tolerance N]
Prints one JSON report; exits 1 unless the verdict is "equivalent".
"""

from array import array
import argparse
import hashlib
import json
import sys

FORMATS = ("yuv420p10le", "p010le")
LIMITED = {"luma": (64, 940), "chroma": (64, 960)}


def frame_bytes(width, height):
    if width <= 0 or height <= 0 or width % 2 or height % 2:
        raise ValueError("4:2:0 needs positive even dimensions")
    return width * height * 3


def _samples(raw):
    values = array("H")
    values.frombytes(raw)
    if sys.byteorder != "little":
        values.byteswap()
    return values


def to_planes(raw, width, height, fmt):
    """(Y, Cb, Cr) sample arrays of one frame, ten significant low bits."""
    if fmt not in FORMATS:
        raise ValueError(f"unknown format {fmt}")
    if len(raw) != frame_bytes(width, height):
        raise ValueError("frame size does not match the raster")
    s = _samples(raw)
    luma = width * height
    if fmt == "yuv420p10le":
        q = luma // 4
        return s[:luma], s[luma:luma + q], s[luma + q:]
    if any(v & 0x3F for v in s):
        raise ValueError("p010le sample with low bits set")
    y = array("H", (v >> 6 for v in s[:luma]))
    uv = s[luma:]
    return y, array("H", (v >> 6 for v in uv[0::2])), array("H", (v >> 6 for v in uv[1::2]))


def from_planes(planes, fmt):
    """Bytes of one frame in `fmt` from ten-bit (Y, Cb, Cr) planes."""
    y, cb, cr = planes
    if fmt == "yuv420p10le":
        out = array("H", y)
        out.extend(cb)
        out.extend(cr)
    elif fmt == "p010le":
        out = array("H", (v << 6 for v in y))
        uv = array("H", bytes(4 * len(cb)))
        uv[0::2] = array("H", (v << 6 for v in cb))
        uv[1::2] = array("H", (v << 6 for v in cr))
        out.extend(uv)
    else:
        raise ValueError(f"unknown format {fmt}")
    if sys.byteorder != "little":
        out.byteswap()
    return out.tobytes()


def canonical_frame(raw, width, height, fmt):
    """The frame as yuv420p10le bytes: the form hashes are taken over."""
    if fmt == "yuv420p10le":
        return raw
    return from_planes(to_planes(raw, width, height, fmt), "yuv420p10le")


def frame_check(planes, width, limited=True):
    """Invalid codes in one frame: over ten bits, or outside limited range."""
    problems = []
    for name, plane in zip(("Y", "Cb", "Cr"), planes):
        top = max(plane)
        if top > 1023:
            problems.append(f"{name} sample {top} exceeds ten bits")
        if limited:
            lo, hi = LIMITED["luma" if name == "Y" else "chroma"]
            low = min(plane)
            if low < lo or top > hi:
                problems.append(f"{name} codes {low}..{top} outside limited range {lo}..{hi}")
    return problems


def frame_difference(a, b, width):
    """Largest difference per plane, differing sample count, first difference."""
    report = {"max_abs": {}, "differing": 0, "first": None}
    for name, pa, pb in zip(("Y", "Cb", "Cr"), a, b):
        plane_width = width if name == "Y" else width // 2
        worst = 0
        for i, (x, y) in enumerate(zip(pa, pb)):
            if x != y:
                d = abs(x - y)
                worst = max(worst, d)
                report["differing"] += 1
                if report["first"] is None:
                    report["first"] = {"plane": name, "x": i % plane_width, "y": i // plane_width,
                                       "baseline": x, "candidate": y}
        report["max_abs"][name] = worst
    return report


def compare_streams(baseline, candidate, width, height, baseline_fmt="yuv420p10le",
                    candidate_fmt="yuv420p10le", tolerance=0, limited=True):
    """Compare two readable binary streams of whole frames."""
    size = frame_bytes(width, height)
    frames, problems = [], []
    exact = within = 0
    index = 0
    while True:
        a, b = baseline.read(size), candidate.read(size)
        if not a and not b:
            break
        if len(a) != size or len(b) != size:
            problems.append(f"frame {index}: streams end at different frames or mid-frame")
            break
        try:
            pa = to_planes(a, width, height, baseline_fmt)
            pb = to_planes(b, width, height, candidate_fmt)
        except ValueError as error:
            problems.append(f"frame {index}: {error}")
            break
        for side, planes in (("baseline", pa), ("candidate", pb)):
            for problem in frame_check(planes, width, limited):
                problems.append(f"frame {index} {side}: {problem}")
        ha = hashlib.sha256(canonical_frame(a, width, height, baseline_fmt)).hexdigest()
        hb = hashlib.sha256(canonical_frame(b, width, height, candidate_fmt)).hexdigest()
        record = {"frame": index, "baseline_sha256": ha, "candidate_sha256": hb}
        if ha == hb:
            exact += 1
            within += 1
        else:
            diff = frame_difference(pa, pb, width)
            record.update(diff)
            if max(diff["max_abs"].values()) <= tolerance:
                within += 1
        frames.append(record)
        index += 1
    if index == 0 and not problems:
        problems.append("no frames")
    verdict = "equivalent" if not problems and within == index else "different"
    return {
        "verdict": verdict,
        "width": width, "height": height,
        "baseline_format": baseline_fmt, "candidate_format": candidate_fmt,
        "tolerance": tolerance,
        "frames": index, "exact_frames": exact, "frames_within_tolerance": within,
        "problems": problems,
        "per_frame": frames,
    }


def _spec(text):
    path, _, fmt = text.partition(":")
    return path, fmt or "yuv420p10le"


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("baseline")
    parser.add_argument("candidate")
    parser.add_argument("width", type=int)
    parser.add_argument("height", type=int)
    parser.add_argument("--tolerance", type=int, default=0)
    parser.add_argument("--full-range", action="store_true", help="do not require limited-range codes")
    args = parser.parse_args(argv)
    (bp, bf), (cp, cf) = _spec(args.baseline), _spec(args.candidate)
    with open(bp, "rb") as b, open(cp, "rb") as c:
        report = compare_streams(b, c, args.width, args.height, bf, cf, args.tolerance, not args.full_range)
    json.dump(report, sys.stdout, indent=1)
    print()
    return 0 if report["verdict"] == "equivalent" else 1


if __name__ == "__main__":
    sys.exit(main())
