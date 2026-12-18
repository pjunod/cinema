#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
"""Encode the small HEVC streams test_real_decoders.c decodes.

Every picture is a flat 64x64 10-bit frame whose luma level is its position
in presentation order, so a decoded frame says which picture it is without
any help from timestamps or decoder side data. Each stream is one layer; the
test pairs two of them access unit by access unit.

Usage: make_real_streams.py NEW_OUTPUT_DIR
       make_real_streams.py --probe
Needs an ffmpeg whose libx265 encodes 10-bit pictures, on PATH or named by
FFMPEG. --probe encodes nothing to disk: it exits 0 where the streams can be
made, and prints what is missing and exits 3 where they cannot.
"""
import os
import shutil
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


UNSUPPORTED = 3


def source_frames(count=FRAMES):
    chroma = struct.pack('<H', 512) * (WIDTH * HEIGHT // 4)
    for n in range(count):
        yield struct.pack('<H', LUMA_BASE + LUMA_STEP * n) * (WIDTH * HEIGHT)
        yield chroma + chroma


def encode(ffmpeg, source, params, target):
    return [ffmpeg, '-nostdin', '-v', 'error', '-f', 'rawvideo', '-pix_fmt',
            'yuv420p10le', '-s', f'{WIDTH}x{HEIGHT}', '-r', '25', '-i', source,
            '-an', '-c:v', 'libx265', '-pix_fmt', 'yuv420p10le', '-threads', '1',
            '-x265-params', f'{COMMON}:{params}', '-f', 'hevc', target]


def missing():
    """What this host lacks to make the streams, or None."""
    name = os.environ.get('FFMPEG', 'ffmpeg')
    ffmpeg = shutil.which(name)
    if not ffmpeg:
        return f'no {name} to encode with'
    # An ffmpeg that is asked for a pixel format its encoder lacks may encode
    # another one instead, so ask what the encoder supports.
    described = subprocess.run([ffmpeg, '-hide_banner', '-h', 'encoder=libx265'],
                               stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    formats = [line.split(':', 1)[1].split() for line in described.stdout.splitlines()
               if line.strip().startswith('Supported pixel formats:')]
    if described.returncode or not formats:
        return f'{ffmpeg} has no libx265 encoder'
    if 'yuv420p10le' not in formats[0]:
        return f'the libx265 of {ffmpeg} does not encode 10-bit pictures'
    pictures = b''.join(source_frames(4))
    for stream, params in STREAMS.items():
        tried = subprocess.run(encode(ffmpeg, 'pipe:0', params, 'pipe:1'), input=pictures,
                               stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        if tried.returncode or not tried.stdout:
            said = tried.stderr.decode(errors='replace').strip().splitlines()
            return (f'the libx265 of {ffmpeg} does not encode {stream}'
                    + (f': {said[-1]}' if said else ''))
    return None


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    if sys.argv[1] == '--probe':
        lacking = missing()
        if lacking:
            print(lacking)
            sys.exit(UNSUPPORTED)
        return
    out = Path(sys.argv[1])
    out.mkdir()
    raw = out / 'source.yuv'
    raw.write_bytes(b''.join(source_frames()))
    ffmpeg = os.environ.get('FFMPEG', 'ffmpeg')
    for name, params in STREAMS.items():
        subprocess.run(encode(ffmpeg, str(raw), params, str(out / f'{name}.hevc')),
                       check=True)
    raw.unlink()


if __name__ == '__main__':
    main()
