"""Read-only HEVC source observations and dual-track Matroska seeks for local clips."""
import argparse
from fractions import Fraction
import json
import os
from pathlib import Path
import select
import subprocess
import time

SAMPLE_PACKETS = 16
INDEX_PACKETS = 8192
PREROLL_SECONDS = 30
MAX_REPORT = 4 << 20
MAX_SECONDS = 20
MAX_ELEMENTS = 65536
SEGMENT = 0x18538067
CLUSTER = 0x1F43B675


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def probe(path, entries, selector="V", packets=None, start=0):
    args = ["ffprobe", "-v", "error", "-protocol_whitelist", "file",
            "-format_whitelist", "matroska,webm,mov,mp4,m4a,3gp,3g2,mj2,hevc,mpegts",
            "-threads", "1", "-max_pixels", "33554432", "-probesize", "8388608",
            "-analyzeduration", "3000000", "-err_detect", "crccheck+explode",
            "-select_streams", selector, "-show_entries", entries, "-of", "json"]
    if packets is not None:
        args.extend(["-read_intervals", f"{start or ''}%+#{packets}"])
    # A CRC error can accompany exit 0 and valid JSON for the remaining
    # pictures. Refuse any diagnostic, including one from initial discovery.
    deadline = time.monotonic() + MAX_SECONDS
    output = bytearray()
    with subprocess.Popen([*args, "-i", str(path)], stdin=subprocess.DEVNULL,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE) as child:
        try:
            pipes = [child.stdout, child.stderr]
            while pipes:
                remaining = deadline - time.monotonic()
                require(remaining > 0, "probe timed out")
                ready, _, _ = select.select(pipes, [], [], remaining)
                for pipe in ready:
                    data = os.read(pipe.fileno(), 65536)
                    if not data:
                        pipes.remove(pipe)
                        continue
                    require(pipe is child.stdout, "ffprobe reported a media error")
                    output.extend(data)
                    require(len(output) <= MAX_REPORT, "probe report too large")
            require(child.wait(timeout=max(0, deadline - time.monotonic())) == 0,
                    "ffprobe refused input")
        finally:
            if child.poll() is None:
                child.kill()
    return json.loads(output)


def profile(frame):
    """Validate the parsed RPU against the decoded picture, never the codec tag."""
    sides = frame.get("side_data_list", [])
    types = [item.get("side_data_type") for item in sides]
    if types.count("Dolby Vision RPU Data") != 1 or types.count("Dolby Vision Metadata") != 1:
        return None
    header = sides[types.index("Dolby Vision Metadata")]
    # Match the pinned RpuDataHeader constraints. This diagnostic only
    # verifies fixed-point coefficients with an explicit denominator.
    denominator = header.get("coef_log2_denom")
    if (frame.get("pix_fmt") != "yuv420p10le" or header.get("rpu_type") != 2
            or header.get("rpu_format") != 18 or header.get("bl_bit_depth") != 10
            or header.get("vdr_rpu_level") != 0 or header.get("el_bit_depth") != 10
            or header.get("vdr_bit_depth") != 12 or header.get("coef_data_type") != 0
            or type(denominator) is not int or not 0 <= denominator <= 23):
        return None
    syntax = tuple(header.get(key) for key in (
        "vdr_rpu_profile", "bl_video_full_range_flag",
        "el_spatial_resampling_filter_flag", "disable_residual_flag"))
    if syntax == (0, 1, 0, 1) and frame.get("color_range") == "pc":
        return 5
    if frame.get("color_range") != "tv":
        return None
    if syntax == (1, 0, 1, 0) and frame.get("color_transfer") == "smpte2084":
        return 7
    if syntax == (1, 0, 0, 1) and frame.get("color_transfer") in (
            "smpte2084", "arib-std-b67", "bt709"):
        return 8
    return None


def sample_evidence(rows, stream=None):
    packets = [row for row in rows if row["type"] == "packet"]
    frames = [row for row in rows if row["type"] == "frame"]
    require(max(len(packets), len(frames)) <= SAMPLE_PACKETS, "packet sample exceeded bound")
    positions = {int(row.get("pos", -1)) for row in packets}
    displayed = {int(row.get("pkt_pos", -1)) for row in frames}
    observed = [profile(frame) for frame in frames]
    stream = stream or {}
    consistent = all(len({item[field] for item in [stream, *frames]
                          if item.get(field) not in (None, "unknown", "unspecified")}) <= 1
                     for field in ("pix_fmt", "color_transfer", "color_range"))
    # Require a complete one-to-one sample even with decode reordering.
    # Never infer a compatibility id, track association or FEL from an RPU.
    verified = (len(packets) == len(frames) == len(positions) >= 2
                and min(positions) >= 0 and positions == displayed
                and all("flags" in row and not set("CD").intersection(row["flags"])
                        for row in packets)
                and consistent and None not in observed and len(set(observed)) == 1)
    raw = sum(any(side.get("side_data_type") == "Dolby Vision RPU Data"
                  for side in frame.get("side_data_list", [])) for frame in frames)
    return {"packets": len(packets), "frames": len(frames), "frames_with_rpu": raw,
            "parsed_profiles": observed, "verified_profile": observed[0] if verified else None}


def metadata(path, stream, rebuilt):
    declared = any(side.get("side_data_type") == "DOVI configuration record"
                   for side in stream.get("side_data_list", []))
    result = {"stream": stream, "origin": "rebuilt_from_measured_hdr10" if rebuilt else "source"}
    if declared or rebuilt:
        return {**result, "basis": "container" if declared else "unverified"}
    sample = probe(path, "packet=pos,flags:frame=pkt_pos,pix_fmt,color_transfer,color_range:"
                   "frame_side_data=side_data_type,rpu_type,rpu_format,vdr_rpu_profile,"
                   "vdr_rpu_level,coef_data_type,coef_log2_denom,el_bit_depth,"
                   "bl_video_full_range_flag,bl_bit_depth,vdr_bit_depth,"
                   "el_spatial_resampling_filter_flag,disable_residual_flag",
                   str(stream["index"]), SAMPLE_PACKETS)
    evidence = sample_evidence(sample.get("packets_and_frames", []), stream)
    return {**result, "basis": "packet_sample" if evidence["verified_profile"] else "unverified",
            "sample": evidence}


def vint(source, is_id):
    first = source.read(1)
    require(first and first[0], "missing EBML integer")
    width = 9 - first[0].bit_length()
    require(width <= (4 if is_id else 8), "invalid EBML integer width")
    data = first + source.read(width - 1)
    require(len(data) == width, "truncated EBML integer")
    value = int.from_bytes(data, "big")
    if is_id:
        return value
    mask = (1 << (7 * width)) - 1
    return None if value & mask == mask else value & mask


def seek_cluster(source, positions):
    """Leave the reader at the first required Cluster, walking headers only."""
    end = source.seek(0, os.SEEK_END)
    source.seek(0)
    inside = False
    found = {}
    for _ in range(MAX_ELEMENTS):
        offset = source.tell()
        require(offset < end, "keyframe outside Matroska segment")
        kind = vint(source, True)
        size = vint(source, False)
        start = source.tell()
        if not inside and kind == SEGMENT:
            inside = True
            if size is not None:
                require(start + size <= end, "truncated segment")
                end = start + size
            continue
        require(size is not None and start + size <= end, "unknown or truncated element")
        if inside and kind == CLUSTER:
            for pos in positions:
                if start <= pos < start + size:
                    found[pos] = offset
            if len(found) == len(positions):
                source.seek(min(found.values()))
                return found
        source.seek(start + size)
    raise ValueError("Matroska element budget exhausted")


def seek_layers(source, packets, clocks, target):
    require(len(clocks) == 2 and all(clock > 0 for clock in clocks.values()),
            "need two distinct layers and positive clocks")
    require(len(packets) <= INDEX_PACKETS + 1, "packet index exceeds bound")
    needed = {}
    for track, clock in clocks.items():
        layer = [row for row in packets if row["stream_index"] == track]
        require(layer and all("pts" in row for row in layer), "layer missing timestamps")
        # Packet order may differ from presentation order. Only keyframe
        # timestamps must advance. At the cap, bracket the target on both
        # tracks so the last observed key cannot be mistaken for the last needed.
        keys = [row for row in layer if "K" in row["flags"]]
        require(all(a["pts"] < b["pts"] for a, b in zip(keys, keys[1:])),
                "ambiguous keyframe order")
        preceding = [row for row in keys if row["pts"] * clock <= target]
        require(preceding, "no preceding layer keyframe")
        # A packet timestamp is the beginning of its presentation interval.
        # Use presentation order even when the decoder reads B frames later.
        tick = target / clock
        current = max((row for row in layer if row["pts"] <= tick), key=lambda row: row["pts"])
        duration = current.get("duration")
        require(type(duration) is int and duration > 0 and tick < current["pts"] + duration,
                "target past layer or missing picture coverage")
        require(len(packets) <= INDEX_PACKETS or len(keys) > len(preceding),
                "index incomplete at packet limit")
        row = preceding[-1]
        require("C" not in row["flags"] and "D" not in row["flags"] and "pos" in row,
                "unusable layer keyframe")
        needed[track] = {"pts": row["pts"], "time_base": str(clock), "pos": int(row["pos"])}
    positions = {row["pos"] for row in needed.values()}
    require(len(positions) == 2, "ambiguous layer positions")
    clusters = seek_cluster(source, positions)
    for row in needed.values():
        row["cluster"] = clusters[row["pos"]]
    return {"target_seconds": str(target), "offset": source.tell(), "layers": needed}


def inspect(path, base, enhancement, target, rebuilt):
    path = path.resolve(strict=True)
    require(path.is_file(), "local file required")
    before = path.stat()
    streams = probe(path, "format=format_name:stream=index,codec_name,time_base,pix_fmt,"
                    "color_transfer,color_primaries,color_space,color_range:stream_side_data")
    videos = {s["index"]: s for s in streams["streams"] if s.get("codec_name") == "hevc"}
    require(base in videos, "select an absolute HEVC stream index")
    report = {"base": metadata(path, videos[base], rebuilt)}
    if enhancement is not None:
        require("matroska" in streams["format"]["format_name"].split(","), "Matroska required")
        require(enhancement in videos and enhancement != base, "select a distinct HEVC layer")
        report["enhancement"] = metadata(path, videos[enhancement], rebuilt)
        clocks = {i: Fraction(videos[i]["time_base"]) for i in (base, enhancement)}
        # A direct seek to target can omit the other track’s preceding
        # cluster. Build an independent two-track index before selecting.
        start = max(0, int(target) - PREROLL_SECONDS)
        index = probe(path, "packet=stream_index,pts,duration,pos,flags",
                      packets=INDEX_PACKETS + 1, start=start)
        with path.open("rb") as source:
            report["seek"] = seek_layers(source, index["packets"], clocks, target)
    after = path.stat()
    require(os.path.samestat(before, after) and before.st_size == after.st_size
            and before.st_mtime_ns == after.st_mtime_ns, "source changed while probing")
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("file", type=Path)
    parser.add_argument("--base", type=int, required=True, help="absolute stream index")
    parser.add_argument("--enhancement", type=int, help="absolute stream index")
    parser.add_argument("--target", type=Fraction, help="source presentation time in seconds")
    parser.add_argument("--rebuilt-from-measured-hdr10", action="store_true",
                        help="label a derived input and suppress source inference")
    args = parser.parse_args()
    if (args.enhancement is None) != (args.target is None):
        parser.error("--enhancement and --target must be supplied together")
    try:
        report = inspect(args.file, args.base, args.enhancement, args.target,
                         args.rebuilt_from_measured_hdr10)
    except (OSError, ValueError, KeyError, ZeroDivisionError, subprocess.TimeoutExpired) as error:
        parser.error(str(error))
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
