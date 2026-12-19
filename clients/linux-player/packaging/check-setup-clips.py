"""Offline release check. Requires FFmpeg, FFprobe and mpv. No hardware outputs."""
import array
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from plurx_player import setup_check
from plurx_player.audio_route import NO_ROUTE
from plurx_player.launcher import Deps


def decode(*args, data=None):
    return subprocess.check_output(["ffmpeg", "-nostdin", "-v", "error", *args, "-"], input=data)


def samples(data):
    result = array.array("h", data)
    if sys.byteorder == "big":
        result.byteswap()
    return result


def audio(path, order):
    n = len(order)
    pcm = samples(decode("-i", path, "-f", "s16le"))
    # Lossy E-AC-3 decodes silent blocks with one bit of dither.
    assert max(map(abs, pcm[:48000 * n * 3])) <= (1 if path.suffix == ".m4a" else 0), "silent lead-in"
    for slot, expected in enumerate(order, 3):
        start = 48000 * slot * n
        peaks = [max(map(abs, pcm[start+c:start+48000*n:n])) for c in range(n)]
        assert peaks[expected] > 1500 and sum(peaks) - peaks[expected] < 150, peaks
    print(path.name, "silent lead-in and isolated channels", order)


def luma(stream, width):
    data = samples(decode("-f", "hevc", "-i", "-", "-frames:v", "1", "-f", "rawvideo",
                          "-pix_fmt", "yuv420p10le", data=stream))
    return data[:width*width]


def residual(path):
    stream = decode("-i", path, "-c", "copy", "-bsf:v", "hevc_mp4toannexb", "-f", "hevc")
    nals = [n for n in re.split(b"\x00\x00+\x01", stream) if n]
    assert sum(n[0] >> 1 == 62 for n in nals) == 192
    el = b"".join(b"\0\0\0\1" + n[2:] for n in nals if n[0] >> 1 == 63)
    base = luma(stream, 512)
    assert len(base) == 512**2 and max(base) - min(base) <= 2
    plus = luma(el, 256)
    assert len(plus) == 256**2
    for i, value in enumerate(plus):
        y, x = divmod(i, 256)
        assert (value > 576) == (max(abs(x-127.5), abs(y-127.5)) < 80
                                 and min(abs(x-127.5), abs(y-127.5)) < 16)
    print(path.name, "flat base, plus in enhancement luma only, 192 RPUs")


class Headless(setup_check.Mpv):
    def args(self):
        return super().args() + ["--vo=null", "--ao=null", "--hwdec=no", "--force-window=no",
                                 "--no-config"]


class NoHardware:
    current = NO_ROUTE

    def start(self):
        pass

    def stop(self):
        pass


def verify():
    media = setup_check.MEDIA
    audio(media / "stereo.flac", [0, 1])
    audio(media / "surround.m4a", [0, 2, 1, 5, 4, 3])
    audio(media / "six.flac", [0, 2, 1, 5, 4, 3])
    audio(media / "eight.flac", [0, 2, 1, 7, 5, 4, 6, 3])
    residual(media / "residual.mp4")
    binary = shutil.which("mpv")
    assert binary
    with tempfile.TemporaryDirectory() as tmp, patch.dict(os.environ, HOME=tmp), patch.object(
            setup_check, "Mpv", Headless):
        for check in setup_check.CHECKS:
            probe = subprocess.check_output(["ffprobe", "-v", "error", "-of", "json",
                                             "-show_streams", media / check.file])
            stream, = json.loads(probe)["streams"]
            if check.audio:
                assert stream["sample_rate"] == "48000"
                layout = {"stereo.flac": "stereo", "six.flac": "5.1(side)",
                          "eight.flac": "7.1", "surround.m4a": "5.1(side)"}
                assert stream["channel_layout"] == layout[check.file], stream["channel_layout"]
            else:
                assert stream["nb_frames"] == "192"
                if check.file == "residual.mp4":
                    config = next(x for x in stream["side_data_list"]
                                  if x["side_data_type"] == "DOVI configuration record")
                    assert config["dv_profile"] == 7 and config["rpu_present_flag"] and config["el_present_flag"]
                hdr = check.file in ("peak.mp4", "residual.mp4")
                assert stream["color_transfer"] == ("smpte2084" if hdr else "bt709")
            result = setup_check.play(check, binary, Path(tmp), tmp, Deps(audio_routes=NoHardware), True)
            print(check.file, result.player, flush=True)
            assert not result.failure and result.player.startswith("null"), result


if __name__ == "__main__":
    verify()
