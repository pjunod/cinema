"""Author Cinema's local setup clips. Run from a checkout with FFmpeg + x265.

Only the RPU and configuration record come from our libdovi-authored P7
fixture. Both pictures are new. No encoder or fixture needed at runtime.
"""
import array
import math
from pathlib import Path
import re
import struct
import subprocess
import sys
import tempfile

ROOT = Path(__file__).resolve().parents[1]
OUT = ROOT / "plurx_player" / "checks"
P7 = ROOT.parents[1] / "crates/plurx-core/tests/fixtures/dv-synthetic/source-p7-fel.mp4"


def ff(*args, data=None):
    return subprocess.check_output(["ffmpeg", "-v", "error", "-nostdin", "-y", *args], input=data)


def speakers(name, layout, order):
    # Slots move clockwise from front left. Play the subwoofer last.
    channels = len(order)
    rate = 48000
    samples = bytearray((3 + channels) * rate * channels * 2)
    for slot, channel in enumerate(order):
        for i in range(rate // 2):
            t = i / rate
            envelope = math.sin(2 * math.pi * t) ** 2
            hz = 65 if channel == 3 else 440 + slot * 55
            sample = round(2600 * envelope * math.sin(math.tau * hz * t))
            index = ((3 + slot) * rate + i) * channels + channel
            struct.pack_into("<h", samples, index * 2, sample)
    codec = ["-c:a", "eac3", "-b:a", "192k", "-f", "mp4"] if name.endswith(".m4a") else ["-c:a", "flac"]
    ff("-f", "s16le", "-ar", str(rate), "-ch_layout", layout,
       "-i", "-", *codec, OUT / name, data=samples)


def pq(nits):
    y = (nits / 10000) ** (2610 / 16384)
    return round(64 + 876 * ((3424 / 4096 + 2413 / 128 * y) / (1 + 2392 / 128 * y)) ** (2523 / 32))


def levels(x, y):
    if y < 120:
        return [64, 68, 72, 80, 96, 128][x // 120]
    if y >= 280:
        return [876, 908, 924, 932, 936, 940][x // 120]
    return round(64 + 876 * x / 719)


def windows(x, y):
    if 80 <= y < 320 and 12 <= x % 120 < 108:
        return pq([100, 200, 400, 600, 1000, 2000][x // 120])
    return 64


def grid(x, y):
    if min(x, y, 719 - x, 399 - y) < 4 or x % 40 < 2 or y % 40 < 2:
        return 940, 512, 512
    # Rec.709 limited range red, green, blue.
    return [(250, 409, 960), (691, 167, 105), (127, 960, 471)][x // 240]


def layer(path, w, h, pixel, hdr=True):
    def plane(component, step):
        def value(x, y):
            p = pixel(x, y)
            return p[component] if isinstance(p, tuple) else (512 if component else p)
        words = array.array("H", (value(x, y) for y in range(0, h, step) for x in range(0, w, step)))
        if sys.byteorder == "big":
            words.byteswap()
        return words.tobytes()
    frame = plane(0, 1) + plane(1, 2) + plane(2, 2)
    ff("-f", "rawvideo", "-pix_fmt", "yuv420p10le", "-s", f"{w}x{h}", "-r", "24", "-i", "-",
       "-vf", "loop=191:1:0", "-frames:v", "192", "-c:v", "libx265", "-preset", "ultrafast",
       "-x265-params", "pools=none:frame-threads=1:log-level=error:crf=1:bframes=0:aud=1:info=0:"
       + ("colorprim=9:transfer=16:colormatrix=9" if hdr else "colorprim=1:transfer=1:colormatrix=1"),
       "-color_range", "tv", "-color_primaries", "bt2020" if hdr else "bt709",
       "-color_trc", "smpte2084" if hdr else "bt709", "-colorspace", "bt2020nc" if hdr else "bt709",
       path, data=frame)


def nals(path):
    stream = ff("-i", path, "-c:v", "copy", "-bsf:v", "hevc_mp4toannexb", "-f", "hevc", "-")
    return [n for n in re.split(b"\x00\x00+\x01", stream) if n]


def pictures(path):
    picture = []
    for n in nals(path):
        if n[0] >> 1 == 35 and picture:
            yield picture
            picture = []
        picture.append(n)
    yield picture


def box(data, tag):
    start = data.index(tag) - 4
    return data[start:start + int.from_bytes(data[start:start+4], "big")]


def residual(tmp):
    # The identity RPU's linear dead zone centres at 512. Only the half-size
    # enhancement luma encodes the plus. Base-only and metadata-only are flat.
    base, el = tmp / "base.mp4", tmp / "el.mp4"
    layer(base, 512, 512, lambda x, y: 360)
    layer(el, 256, 256, lambda x, y: 640 if (48 <= x < 208 and 112 <= y < 144)
          or (48 <= y < 208 and 112 <= x < 144) else 512)
    rpu = next(n for n in nals(P7) if n[0] >> 1 == 62)
    stream = bytearray()
    for bl, enhancement in zip(pictures(base), pictures(el), strict=True):
        for nal in [*bl, *(b"\x7e\x01" + n for n in enhancement), rpu]:
            stream.extend(b"\0\0\0\1" + nal)
    result = tmp / "combined.mp4"
    ff("-r", "24", "-f", "hevc", "-i", "-", "-c", "copy", "-tag:v", "hvc1", result, data=stream)
    data = bytearray(result.read_bytes())
    # The moov follows mdat, so adding sample-entry boxes leaves chunk offsets intact.
    assert data.index(b"mdat") < data.index(b"moov")
    extra = box(P7.read_bytes(), b"dvcC") + box(el.read_bytes(), b"hvcC").replace(b"hvcC", b"hvcE", 1)
    pos = data.index(b"stsd")
    for tag in (b"moov", b"trak", b"mdia", b"minf", b"stbl", b"stsd", b"hvc1"):
        index = data.index(tag, pos if tag == b"hvc1" else 0) - 4
        size, = struct.unpack_from(">I", data, index)
        struct.pack_into(">I", data, index, size + len(extra))
    data[index+4:index+8] = b"dvh1"
    data[index+size:index+size] = extra
    (OUT / "residual.mp4").write_bytes(data)


if __name__ == "__main__":
    OUT.mkdir(exist_ok=True)
    with tempfile.TemporaryDirectory() as directory:
        residual(Path(directory))
    for name, pattern in [("levels", levels), ("alignment", grid), ("peak", windows)]:
        layer(OUT / (name + ".mp4"), 720, 400, pattern, hdr=name == "peak")
    speakers("stereo.flac", "stereo", [0, 1])
    speakers("surround.m4a", "5.1(side)", [0, 2, 1, 5, 4, 3])
    speakers("six.flac", "5.1(side)", [0, 2, 1, 5, 4, 3])
    speakers("eight.flac", "7.1", [0, 2, 1, 7, 5, 4, 6, 3])
