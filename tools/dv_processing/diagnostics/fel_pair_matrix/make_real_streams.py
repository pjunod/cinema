#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Encode the small HEVC streams test_real_decoders.c decodes.

Every picture is a flat 64x64 10-bit frame whose luma level is its position
in presentation order, so a decoded frame says which picture it is without
any help from timestamps or decoder side data. Each stream is one layer; the
test pairs two of them access unit by access unit.

Usage: make_real_streams.py NEW_OUTPUT_DIR
Needs an ffmpeg with libx265 on PATH (or named by FFMPEG).
"""
import os
import struct
import subprocess
import sys
from pathlib import Path

WIDTH = HEIGHT = 64
FRAMES = 32
LUMA_BASE, LUMA_STEP = 100, 16  # Keep in step with test_real_decoders.c.

# The picture structure is pinned so that the test's cases mean what their
# names say; the test still reads the structure back from the bitstream.
COMMON = ('qp=12:pools=none:frame-threads=1:b-adapt=0:b-pyramid=0:scenecut=0:'
          'rc-lookahead=8:ref=2:repeat-headers=1:info=0:log-level=error')
STREAMS = {
    # Closed groups of eight, three B pictures between references.
    'closed_b3_k8': 'bframes=3:keyint=8:min-keyint=8:open-gop=0',
    # The same pictures with no reordering at all.
    'closed_b0_k8': 'bframes=0:keyint=8:min-keyint=8:open-gop=0',
    'closed_b0_k16': 'bframes=0:keyint=16:min-keyint=16:open-gop=0',
    # Random access half as often.
    'closed_b3_k16': 'bframes=3:keyint=16:min-keyint=16:open-gop=0',
    # Closed groups whose IDR is followed by three decodable leading pictures.
    'radl_b3_k8': 'bframes=3:keyint=8:min-keyint=8:open-gop=0:radl=3',
    # Open groups: a CRA every eight pictures with leading pictures.
    'open_b3_k8': 'bframes=3:keyint=8:min-keyint=8:open-gop=1',
}


def source_frames():
    chroma = struct.pack('<H', 512) * (WIDTH * HEIGHT // 4)
    for n in range(FRAMES):
        yield struct.pack('<H', LUMA_BASE + LUMA_STEP * n) * (WIDTH * HEIGHT)
        yield chroma + chroma


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    out = Path(sys.argv[1])
    out.mkdir()
    raw = out / 'source.yuv'
    raw.write_bytes(b''.join(source_frames()))
    ffmpeg = os.environ.get('FFMPEG', 'ffmpeg')
    for name, params in STREAMS.items():
        subprocess.run(
            [ffmpeg, '-nostdin', '-v', 'error', '-f', 'rawvideo', '-pix_fmt',
             'yuv420p10le', '-s', f'{WIDTH}x{HEIGHT}', '-r', '25', '-i', str(raw),
             '-an', '-c:v', 'libx265', '-pix_fmt', 'yuv420p10le', '-threads', '1',
             '-x265-params', f'{COMMON}:{params}', '-f', 'hevc', str(out / f'{name}.hevc')],
            check=True)
    raw.unlink()


if __name__ == '__main__':
    main()
