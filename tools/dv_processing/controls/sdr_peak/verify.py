#!/usr/bin/env python3
# SPDX-License-Identifier: AGPL-3.0-only
"""Verify the FFmpeg CPU and Metal SDR peak experiment's before/after renders."""

import argparse
from collections import defaultdict
from pathlib import Path


FRAME_COUNTS = {
    "valid": 1,
    "no_l1": 1,
    "corrupt_l1": 5,
    "corrupt_first": 3,
    "ordered_but_stale": 3,
    "low_repair": 2,
    "both_missing": 2,
    "low_light": 3,
    "dim_light": 2,
    "dim_disordered": 2,
    "dim_nominal": 2,
    "black": 2,
    "low_title": 2,
    "cll": 2,
    "mastering": 2,
    "bad_cll": 2,
    "nominal": 2,
    "missing": 2,
    "override": 5,
    "hable": 5,
    "pq_out": 5,
    "pq_out_missing": 2,
}


def read_frames(path):
    cases = defaultdict(list)
    for line in path.read_text().splitlines():
        case, pts, pixel_hash, *luma = line.split()
        assert int(pts) == len(cases[case]) and len(luma) == 12, line
        cases[case].append((pixel_hash, tuple(map(int, luma))))
    assert {case: len(rows) for case, rows in cases.items()} == FRAME_COUNTS, path
    return cases


def matches(rows, expected):
    return all(row == expected for row in rows)


def near_black_levels(frame):
    return len(set(frame[1][:7]))


def temporal_jump(frames):
    return max(
        max(abs(a - b) for a, b in zip(previous[1], current[1]))
        for previous, current in zip(frames, frames[1:])
    )


def test_sdr_peak_recovery(directory):
    baseline_cpu = read_frames(directory / "baseline-cpu.tsv")
    candidate_cpu = read_frames(directory / "candidate-cpu.tsv")
    before = read_frames(directory / "baseline-metal.tsv")
    after = read_frames(directory / "candidate-metal.tsv")
    assert baseline_cpu == candidate_cpu, "CPU regression"
    assert matches(baseline_cpu["corrupt_l1"], baseline_cpu["valid"][0])
    assert matches(baseline_cpu["missing"], baseline_cpu["nominal"][0])

    for case in ("valid", "no_l1", "low_light", "dim_light", "dim_disordered", "dim_nominal",
                 "black", "low_title", "ordered_but_stale",
                 "override", "hable", "nominal", "pq_out", "pq_out_missing"):
        assert after[case] == before[case], f"unexpected change to {case}"
    assert matches(after["low_light"], after["low_light"][0])
    assert matches(after["black"], after["black"][0])
    assert after["black"][0][1] == (16,) * 12
    assert after["dim_light"][1] != after["dim_nominal"][1], "a 1000-nit default changes the dim grade"
    assert after["dim_disordered"] == after["dim_light"], "a usable peak survives swapped min and avg"
    assert matches(after["pq_out"], after["pq_out_missing"][0])
    assert matches(after["pq_out_missing"], after["pq_out"][0])

    valid = before["valid"][0]
    nominal = before["nominal"][0]
    assert valid != nominal, "must be able to distinguish L0 and nominal"
    for case in ("corrupt_l1", "corrupt_first", "cll", "mastering", "bad_cll"):
        assert matches(after[case], valid), f"{case} must match the 600-nit reference"
    for case in ("both_missing", "missing"):
        assert matches(after[case], nominal), f"{case} must match the 1000-nit reference"
    assert matches(after["low_repair"], after["low_light"][0])

    corrupt_before = before["corrupt_l1"][1]
    corrupt_after = after["corrupt_l1"][1]
    assert corrupt_before != valid, "the baseline corruption must reproduce"
    assert near_black_levels(corrupt_before) == 4
    assert near_black_levels(corrupt_after) == 7
    assert before["missing"][1][1] == (16,) * 12
    assert temporal_jump(before["corrupt_l1"]) > 0
    assert temporal_jump(after["corrupt_l1"]) == 0
    assert after["ordered_but_stale"][1] != valid

    for route in ("cpu", "metal", "videotoolbox"):
        for variant in ("sdr", "pq"):
            baseline = directory / f"baseline-{route}-{variant}.framehash"
            candidate = directory / f"candidate-{route}-{variant}.framehash"
            frames = [line for line in baseline.read_text().splitlines() if not line.startswith("#")]
            assert len(frames) == 24, baseline
            assert baseline.read_bytes() == candidate.read_bytes(), f"{route} {variant} coded fixture changed"

    print("Near-black Y′ levels (0–1 nit), corrupt scene:",
          near_black_levels(corrupt_before), "→", near_black_levels(corrupt_after))
    print("Maximum frame-to-frame Y′ jump, corrupt scene:",
          temporal_jump(before["corrupt_l1"]), "→", temporal_jump(after["corrupt_l1"]))
    print("Analytic controls and 24-frame coded Profile 5 SDR/PQ comparisons passed with software and VideoToolbox decode.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    test_sdr_peak_recovery(parser.parse_args().output)
