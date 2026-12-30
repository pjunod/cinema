"""Refusal classes for EL pairing, in the title pass and a served window; CPU only, no GPU.

`refit-paired.mkv` and `refit-missing-el.mkv` are this directory's 64x64
Profile 7 sources: `make_movie bl.mkv el.mkv valid/rpus OUT normal` and
`... missing-el` (replay.sh builds the same rpus with the generator). They
differ only in the access unit at 83/1000, which the missing-el copy carries
without its enhancement-layer picture.

- The paired source is refused as content (exit 3): its enhancement layer is
  full resolution. The helper requires half resolution. Its pictures pair.
- The missing-el source is refused as a pairing (exit 4,
  DV_EXIT_PAIRING) at that access unit, before any decoder sees the gap. Left
  to the EL decoder, the gap surfaced as a generic decode error (exit 1) on
  the next EL picture, whose reference it removed, and the daemon retried a
  title whose bits refuse the same way every time.

Each refusal writes exactly one stderr line and no statistics.

`refit-late-el.mkv` (`... late-el`) carries every enhancement picture and its
metadata one access unit late, as a title does after it loses a base picture.
A served window that starts there is refused as a pairing (exit 4) before a
decoder or the GPU starts, so its export stays empty. It used to reach the
enhancement decoder, whose generic error (exit 1) reads as retryable.

    python3 test_refit_pairing_exit.py --helper PATH
"""
import argparse
import subprocess
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
CASES = (
    ("refit-paired.mkv", 3, "Segment refused: half-resolution enhancement layer"),
    ("refit-missing-el.mkv", 4,
     "Segment refused: missing enhancement-layer picture in coded AU"),
)


def test_title_pass_refusals(helper):
    for name, status, reason in CASES:
        for threads in ("1", "4"):
            p = subprocess.run(
                [helper, "--refit-stats", str(HERE / name), "0", "--threads", threads],
                capture_output=True)
            got = (p.returncode, p.stderr.decode(), p.stdout)
            assert got == (status, reason + "\n", b""), (name, threads, got)


def served_window(helper, source, work):
    return subprocess.run(
        [helper, str(HERE / source), ".", "0", "64", "64", "64", "64", "64", "0",
         "bt2020-pq-master-clip", "out.nut", "0/1", "1/2", "512"], cwd=work, capture_output=True)


def test_served_window_refuses_a_displaced_layer(helper):
    with tempfile.TemporaryDirectory() as work:
        p = served_window(helper, "refit-late-el.mkv", work)
        assert (p.returncode, p.stderr.decode()) == (
            4, "Segment refused: enhancement layer does not restart with the base layer\n"), p
        assert b"window_complete" not in p.stdout, p.stdout
        assert (Path(work) / "out.nut").read_bytes() == b""


def test_served_window_accepts_paired_layers(helper):
    with tempfile.TemporaryDirectory() as work:
        p = served_window(helper, "refit-paired.mkv", work)
        # Without a Vulkan device the window ends there, past the pairing check.
        assert p.returncode != 4 and b"Segment refused" not in p.stderr, p


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--helper", required=True)
    helper = str(Path(parser.parse_args().helper).resolve())
    test_title_pass_refusals(helper)
    test_served_window_refuses_a_displaced_layer(helper)
    test_served_window_accepts_paired_layers(helper)
    print(f"refit pairing exit controls: {len(CASES) + 2} cases pass")


if __name__ == "__main__":
    main()
