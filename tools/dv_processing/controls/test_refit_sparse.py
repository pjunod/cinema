"""F+ statistics: the sparse pass against the full decode; no GPU.

On one real Profile 7 FEL source, under two minutes long and
starting at a random access picture, segment_decode_render --refit-stats
SOURCE 0 --sparse:
- finds the full run's scenes: the same frames, presentation times and RPU
  scene lengths;
- with every interval validated (--sparse-stride 1) decodes every picture,
  and a scene's sampled and validation statistics add up to the full run's
  for that scene: counts and integer sums exactly. One scene's fitted
  statistics equal those of full runs of its sampled pictures alone;
- with packets left out (--sparse-stride 2 to 5) writes the very lines the
  first run writes for the pictures it does decode;
- writes the same lines with --threads 1.
The same holds for the source with one CRA picture turned into a broken
link, whose skipped leading pictures are not the title's. When that picture
also drops the ones the decoder still holds, the pass refuses the title.

Not covered: the stride a title's length gives, its doubling, and a random
access picture that follows another's leading pictures directly.

Run it on a source with open GOPs, and on one where an IDR picture directly
follows a CRA picture. Without open GOPs it leaves out the broken link.

Usage: python3 test_refit_sparse.py HELPER SOURCE.mkv WORK_DIR
(HELPER may be a wrapper that sets the helper's library path. ffmpeg reads
the source's packets for the broken link.)
"""
import json
import subprocess
import sys
import time
from pathlib import Path

SPAN = ("first_frame", "frames", "first_pts", "end_pts", "time_base", "rpu_scene_frames")


def run(helper, source, *extra):
    started = time.monotonic()
    p = subprocess.run([str(helper), "--refit-stats", str(source), "0", *extra], capture_output=True)
    assert p.returncode == 0 and not p.stderr, (extra, p.returncode, p.stderr.decode())
    return [json.loads(line) for line in p.stdout.decode().splitlines()], time.monotonic() - started


def add(total, stats):
    """Statistics add field by field."""
    if total is None:
        return stats
    if isinstance(stats, dict):
        assert total.keys() == stats.keys()
        return {key: add(total[key], stats[key]) for key in stats}
    if isinstance(stats, list):
        assert len(total) == len(stats)
        return [add(a, b) for a, b in zip(total, stats)]
    if isinstance(stats, bool):
        assert total == stats
        return stats
    return total + stats


def same(a, b):
    """Counts and integer sums exactly; binary64 sums to their rounding."""
    if isinstance(a, dict):
        return a.keys() == b.keys() and all(same(a[key], b[key]) for key in a)
    if isinstance(a, list):
        return len(a) == len(b) and all(map(same, a, b))
    if isinstance(a, float) or isinstance(b, float):
        return abs(a - b) <= 1e-9 * max(abs(a), abs(b), 1.0)
    return a == b


def of(lines, kind):
    return [line for line in lines if line["kind"] == kind]


def frame(line):
    return line["frame"] if line["kind"] == "sparse_picture" else line["first_frame"]


def compare(helper, source):
    full, whole = run(helper, source)
    every, _ = run(helper, source, "--sparse", "--sparse-stride", "1")
    scenes, summary = of(full, "refit_scene"), full[-1]
    pictures, pieces = of(every, "sparse_picture"), of(every, "sparse_validation")
    assert len(pictures) + sum(v["pictures"] for v in pieces) == summary["frames"]
    for want, found in zip(scenes, of(every, "sparse_scene"), strict=True):
        first, end = want["first_frame"], want["first_frame"] + want["frames"]
        sampled = total = None
        for part in pictures + pieces:
            if first <= frame(part) < end:
                total = add(total, part["held_out"])
                if part["kind"] == "sparse_picture":
                    sampled = add(sampled, part["held_out"])
        assert sampled is None or same(sampled, found["held_out"]), ("sampled", first)
        assert same(total, want["held_out"]), ("scene", first)
    # The statistics the curves are fitted to: a full run of each sampled
    # picture alone, for the scene with the fewest.
    inside = {scene["first_frame"]: [frame(p) for p in pictures
              if scene["first_frame"] <= frame(p) < scene["first_frame"] + scene["frames"]]
              for scene in of(every, "sparse_scene")}
    first = min((k for k in inside if inside[k]), key=lambda k: len(inside[k]))
    fit = None
    for at in inside[first]:
        alone = of(run(helper, source, "--frames", str(at), str(at))[0], "refit_scene")
        assert len(alone) == 1
        fit = add(fit, alone[0]["fit"])
    assert same(fit, next(s["fit"] for s in of(every, "sparse_scene") if s["first_frame"] == first))
    known = {(line["kind"], frame(line)): line for line in pictures + pieces}
    decoded = {}
    for stride in range(1, 6):
        lines, took = run(helper, source, "--sparse", "--sparse-stride", str(stride))
        tail = lines[-1]
        for key in ("frames", "scenes", "rpu_scenes", "median_scene_frames", "degenerate",
                    "first_pts", "end_pts", "time_base"):
            assert tail[key] == summary[key], (stride, key)
        for want, found in zip(scenes, of(lines, "sparse_scene"), strict=True):
            assert all(want[key] == found[key] for key in SPAN), (stride, want["first_frame"])
        assert len(of(lines, "sparse_picture")) == len(pictures) == tail["sampled"], stride
        for line in of(lines, "sparse_picture") + of(lines, "sparse_validation"):
            assert line == known[line["kind"], frame(line)], (stride, line["kind"], frame(line))
        assert of(lines, "sparse_scene") == of(every, "sparse_scene"), stride
        pieces_now = of(lines, "sparse_validation")
        assert pieces_now, stride
        decoded[stride] = tail["sampled"] + sum(v["pictures"] for v in pieces_now)
    assert decoded[1] == summary["frames"] > decoded[5]
    assert run(helper, source, "--sparse", "--sparse-stride", "3", "--threads", "1")[0] == \
        run(helper, source, "--sparse", "--sparse-stride", "3")[0], "--threads 1"
    return {"scenes": len(scenes), "frames": summary["frames"], "sampled": len(pictures),
            "decoded_by_stride": decoded, "full_seconds": round(whole, 2)}


def units(data):
    """(offset, size, type, wrapped, first slice) of each NAL, 4-byte lengths."""
    at = 0
    while at < len(data):
        size = int.from_bytes(data[at:at + 4], "big")
        kind, wrapped = data[at + 4] >> 1 & 63, False
        if kind == 63:
            kind, wrapped = data[at + 6] >> 1 & 63, True
        yield at + 4, size, kind, wrapped, bool(data[at + (8 if wrapped else 6)] & 128)
        at += 4 + size


def broken_link(source, work):
    """SOURCE with one CRA that has RASL pictures turned into BLA_W_LP."""
    raw = subprocess.run(["ffmpeg", "-v", "error", "-i", str(source), "-map", "0:v:0", "-c", "copy",
                          "-f", "data", "-"], check=True, capture_output=True).stdout
    # Each picture's NALs: a base slice with first_slice_segment_in_pic starts one.
    pictures = []
    for at, size, kind, wrapped, first in units(raw):
        if kind < 32 and not wrapped and first:
            pictures.append((kind, []))
        if kind < 32 and pictures:
            lead = 2 if wrapped else 0
            pictures[-1][1].append((at + lead, size - lead, kind))
    def once(index):
        at, size, _ = pictures[index][1][0]
        return raw.count(raw[at:at + min(size, 4096)]) == 1

    middle = [i for i, (kind, _) in enumerate(pictures[:-1])
              if kind == 21 and i > len(pictures) // 3 and pictures[i + 1][0] in (8, 9) and once(i)]
    if not middle:
        return None
    index = middle[0]
    skipped = 0
    for kind, _ in pictures[index + 1:]:
        if kind >= 16:
            break
        skipped += kind in (8, 9)
    out = bytearray(Path(source).read_bytes())
    found, slices = 0, []
    for at, size, kind in pictures[index][1]:
        assert kind == 21, "both layers' pictures are CRA"
        needle = raw[at:at + min(size, 4096)]
        # The picture's slices lie in order, so each is sought after the last.
        assert found or out.find(needle, out.find(needle) + 1) < 0, "one copy of the first slice"
        found = out.find(needle, found)
        assert found > 0, "the slice in the source"
        out[found] = out[found] & 0x81 | 16 << 1
        slices.append(found + 2)
    path, drops = Path(work) / "broken-link.mkv", Path(work) / "drops-prior.mkv"
    path.write_bytes(out)
    for at in slices:
        out[at] |= 0x40  # no_output_of_prior_pics_flag
    drops.write_bytes(out)
    return path, drops, skipped


def test_refit_sparse(helper, source, work):
    whole = compare(helper, source)
    made = broken_link(source, work)
    if made is None:
        print(json.dumps({"source": whole, "broken_link": None}))
        return
    path, drops, skipped = made
    cut = compare(helper, path)
    assert skipped and cut["frames"] == whole["frames"] - skipped, (whole, cut, skipped)
    refused = subprocess.run([str(helper), "--refit-stats", str(drops), "0", "--sparse"],
                             capture_output=True)
    assert refused.returncode == 3, (refused.returncode, refused.stderr)
    path.unlink()
    drops.unlink()
    print(json.dumps({"source": whole, "broken_link": cut}))


if __name__ == "__main__":
    test_refit_sparse(*sys.argv[1:4])
