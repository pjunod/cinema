"""Run a local, software-only edition round trip with ffmpeg and system mpv."""

from pathlib import Path
import subprocess
import sys
import tempfile
import time
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from plurx_player.cinema import Preferences
from plurx_player.mpv import Mpv
from plurx_player.playback import Playback


def element(tag, data):
    """Small EBML elements in the synthetic Chapters block fit a two-byte size."""
    if isinstance(data, int):
        data = data.to_bytes(max(1, (data.bit_length() + 7) // 8), "big")
    return bytes.fromhex(tag) + (0x4000 + len(data)).to_bytes(2, "big") + data


def edition(uid, start, end):
    chapter = element("B6", element("73C4", uid) + element("91", start * 10**9)
                      + element("92", end * 10**9))
    return element("45B9", element("45BC", uid) + element("45DB", int(uid == 1))
                   + element("45DD", 1) + chapter)


def make_fixture(path):
    # A live Matroska segment has no seek index to invalidate when inserting
    # two ordered editions immediately before the first Cluster.
    raw = subprocess.check_output([
        "ffmpeg", "-loglevel", "error", "-f", "lavfi", "-i", "color=black:size=32x32:rate=5:duration=20",
        "-f", "lavfi", "-i", "anullsrc=r=8000:cl=mono:d=20", "-map", "0:v", "-map", "1:a", "-map", "1:a",
        "-metadata:s:a:0", "language=por", "-metadata:s:a:1", "language=fra", "-c:v", "ffv1", "-g", "1",
        "-threads", "1", "-c:a", "pcm_s16le", "-f", "matroska", "-live", "1", "pipe:1",
    ])
    cluster = raw.index(bytes.fromhex("1F43B675"))
    chapters = element("1043A770", edition(1, 0, 10) + edition(2, 10, 18))
    path.write_bytes(raw[:cluster] + chapters + raw[cluster:])


class NullMpv(Mpv):
    def args(self):
        return [self.binary, "--no-config", "--no-terminal", "--idle=yes", "--pause=yes",
                "--keep-open=yes", "--vo=null", "--ao=null", "--hwdec=no", "--force-window=no",
                "--ytdl=no", "--load-scripts=no", "--input-ipc-server=" + self.socket_path]


class LocalMedia:
    origin = "http://fixture.invalid"
    token = "fixture"

    def __init__(self, path):
        self.path = path
        self.progress = []

    def url(self, path):
        return str(self.path)

    def request(self, method, path, body=None, **kwargs):
        if "/decision?" in path:
            return 200, {"method": "direct_play", "delivery": {"mode": "direct", "url": "/clip"},
                         "audio": [{"index": 0, "language": "por", "default": True},
                                   {"index": 1, "language": "fra"}]}
        if path.endswith("/progress"):
            self.progress.append(body["position_ms"])
            return 200, {}
        if path.endswith("client-log"):
            return 200, {}
        raise AssertionError(path)


class EditionPlayback(unittest.TestCase):
    def wait_for_cut(self, player, cut, expected_ms, audio):
        mpv = player.mpv
        deadline = time.monotonic() + 5
        restarted = False
        while time.monotonic() < deadline:
            for event in mpv.events():
                self.assertTrue(player.on_event(event))
                if event.get("event") == "playback-restart":
                    restarted = True
            player.title.restore()
            position = player.position_ms()
            if (restarted and player.title.edition == cut and not player.title.edition_change
                    and not player.loading and not player.seeking and not mpv.get("seeking")
                    and position is not None and abs(position - expected_ms) <= 40):
                self.assertTrue(mpv.get("pause"))
                self.assertFalse(mpv.get("eof-reached"))
                self.assertEqual(mpv.get("current-edition"), cut)
                self.assertEqual(mpv.get("aid"), audio)
                return
            time.sleep(0.01)
        self.fail(f"Expected cut {cut} at {expected_ms} ms, got {player.title.edition} "
                  f"at {position} ms, player error {player.chrome_error!r}")

    def test_edition_round_trip(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        path = Path(temp.name) / "cuts.mkv"
        make_fixture(path)
        mpv = NullMpv("mpv", str(path.parent / "ipc"))
        self.addCleanup(mpv.quit)
        mpv.start(connect_timeout=3)
        context = {"item_id": 3, "file_id": 1}
        handoff = dict(context, cinema_context=context, user={"id": 4}, start_ms=9000)
        player = Playback(LocalMedia(path), mpv, handoff, {}, time.monotonic, time.sleep,
                          preferences=Preferences(temp.name))
        player.start()
        self.wait_for_cut(player, 0, 9000, 1)
        self.assertEqual(mpv.get("edition"), "auto")
        player.cinema_action(["cinema-title", "edition:1"])
        self.wait_for_cut(player, 1, 0, 1)
        self.assertEqual(player.duration_ms(), 8000)
        mpv.command("seek", 4, "absolute+exact")
        self.wait_for_cut(player, 1, 4000, 1)
        mpv.set("aid", 2)
        player.cinema_action(["cinema-title", "audio:2"])
        player.cinema_action(["cinema-title", "edition:0"])
        self.wait_for_cut(player, 0, 9000, 1)
        player.cinema_action(["cinema-title", "edition:1"])
        self.wait_for_cut(player, 1, 4000, 2)
        self.assertEqual(set(player.http.progress), {9000})

        # Reuse the process, as the launcher does when advancing to Next.
        player.title.prepare_next()
        handoff["start_ms"] = 1000
        following = Playback(LocalMedia(path), mpv, handoff, {}, time.monotonic, time.sleep,
                             preferences=player.preferences)
        following.start()
        self.wait_for_cut(following, 0, 1000, 1)
        print(mpv.get("mpv-version"), "restored each cut and reset before Next")


if __name__ == "__main__":
    unittest.main()
