"""RPU padding through the helpers' FFmpeg; CPU only.

Each original sample of tests/operations/dovi_rpu_samples.py replaces every RPU
of a Profile 5 clip, and test_rpu_padding.c decodes the clip with the
renderer's strict settings. A valid RPU, one whole zero alignment byte
included, must arrive on every picture. A malformed one must not.

    python3 test_rpu_padding.py --samples tests/operations --clip CLIP --decoder PATH
"""
import argparse
from pathlib import Path
import subprocess
import sys
import tempfile


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--samples", type=Path, required=True)
    parser.add_argument("--clip", type=Path, required=True)
    parser.add_argument("--decoder", type=Path, required=True)
    args = parser.parse_args()
    sys.path.insert(0, str(args.samples))
    import dovi_rpu_samples
    clip = args.clip.read_bytes()
    samples = dovi_rpu_samples.document()["samples"]
    assert {sample["ffmpeg_accepts"] for sample in samples} == {True, False}
    failures, cases = [], 0
    with tempfile.TemporaryDirectory() as directory:
        source = Path(directory) / "in.mp4"
        for sample in samples:
            source.write_bytes(dovi_rpu_samples.with_rpu(clip, bytes.fromhex(sample["nal"])))
            # The renderer's flags, and the CRC check the diagnostics add.
            for detect in ("explode", "crccheck+explode"):
                if detect == "explode" and sample["name"].endswith("bad-crc"):
                    continue  # CRC checking is what `crccheck` selects
                run = subprocess.run([args.decoder.resolve(), source, detect],
                                     capture_output=True, text=True, timeout=60)
                cases += 1
                if run.returncode != (0 if sample["ffmpeg_accepts"] else 3):
                    failures.append(f"{sample['name']} ({detect}): exit {run.returncode}; "
                                    f"{sample['why']}\n{run.stderr[-600:]}")
    if failures:
        sys.exit("\n".join(failures))
    print(f"RPU padding controls: {cases} cases pass")


if __name__ == "__main__":
    main()
