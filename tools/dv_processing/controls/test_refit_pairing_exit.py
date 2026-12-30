"""F+ statistics refusal classes for EL pairing; CPU only, no GPU.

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

    python3 test_refit_pairing_exit.py --helper PATH
"""
import argparse
import subprocess
from pathlib import Path

HERE = Path(__file__).resolve().parent
CASES = (
    ("refit-paired.mkv", 3, "Segment refused: half-resolution enhancement layer"),
    ("refit-missing-el.mkv", 4,
     "Segment refused: missing enhancement-layer picture in coded AU"),
)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--helper", required=True)
    helper = parser.parse_args().helper
    for name, status, reason in CASES:
        for threads in ("1", "4"):
            p = subprocess.run(
                [helper, "--refit-stats", str(HERE / name), "0", "--threads", threads],
                capture_output=True)
            got = (p.returncode, p.stderr.decode(), p.stdout)
            assert got == (status, reason + "\n", b""), (name, threads, got)
    print(f"refit pairing exit controls: {len(CASES)} cases pass")


if __name__ == "__main__":
    main()
