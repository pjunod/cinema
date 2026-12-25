"""The picture over the Linux player's seek bar: what is fetched, and when."""

import http.client
import os
import tempfile
import threading
import time
import unittest
from unittest import mock

from support import *  # noqa: F401,F403  (puts plurx_player on the path)
from plurx_player import scrub
from plurx_player.api import ApiError
from plurx_player.mpv import MpvError

GENERATION = "00112233aabbccdd"


def manifest(ready=720, generation=GENERATION):
    return {"generation": generation, "interval_ms": 10_000, "tile_width": 4, "tile_height": 2,
            "columns": 5, "rows": 5, "tile_count": 720, "ready_tiles": ready}


class Http:
    def __init__(self):
        self.manifest, self.manifests, self.sheets, self.body = manifest(), 0, [], b"\xff\xd8\xff"

    def request(self, method, path, timeout=None):
        assert (method, path) == ("GET", "/api/v1/files/7/scrub-previews")
        self.manifests += 1
        return 200, self.manifest

    def read_file(self, path, limit):
        self.sheets.append(path)
        if isinstance(self.body, Exception):
            raise self.body
        return self.body


class Mpv:
    binary = "mpv"

    def __init__(self, directory):
        self.socket_path, self.published = os.path.join(directory, "mpv.sock"), []

    def set(self, name, value):
        assert name == "user-data/cinema-scrub"
        self.published.append(value)


class ScrubPreviewTests(unittest.TestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        self.directory, self.now = directory.name, 100.0
        self.http, self.mpv, self.lines = Http(), Mpv(directory.name), []
        self.scrub = scrub.ScrubPreviews(self.http, self.mpv, 7, lambda: self.now, self.lines.append)
        self.size = 4 * 5 * 2 * 5 * 4

        def decode(_binary, _jpeg, raw):
            with open(raw, "wb") as handle:
                handle.write(bytes(self.size))
        patch = mock.patch.object(scrub, "decode", decode)
        patch.start()
        self.addCleanup(patch.stop)

    def settle(self):
        for _ in range(8):
            self.scrub.observe()
            if self.scrub.job is None:
                return
            deadline = time.monotonic() + 5
            while not self.scrub.job[-1].done() and time.monotonic() < deadline:
                time.sleep(0.001)

    def test_nothing_is_asked_before_the_first_picture(self):
        self.scrub.want("0")
        self.settle()
        self.assertEqual((self.http.manifests, self.http.sheets, self.mpv.published), (0, [], []))

    def test_a_wanted_sheet_is_fetched_once_and_published_as_a_file(self):
        self.scrub.open()
        self.scrub.want("3")
        self.settle()
        self.assertEqual(self.http.sheets, [f"/api/v1/files/7/scrub-previews/{GENERATION}/3"])
        raw = self.mpv.published[-1]["sheets"]["3"]
        self.assertEqual(os.path.getsize(raw), self.size)
        self.assertEqual(os.listdir(self.directory), [os.path.basename(raw)])
        self.scrub.want("3")
        self.settle()
        self.assertEqual(len(self.http.sheets), 1)

    def test_a_fast_scrub_fetches_only_where_the_viewer_is_by_then(self):
        self.scrub.open()
        self.settle()
        for sheet in range(28):
            self.scrub.want(str(sheet))
        self.settle()
        self.assertEqual([path.rsplit("/", 1)[1] for path in self.http.sheets], ["27"])

    def test_only_a_few_sheets_stay_on_disk(self):
        self.scrub.open()
        for sheet in range(scrub.SHEETS_KEPT + 2):
            self.scrub.want(str(sheet))
            self.settle()
        self.assertEqual(len(os.listdir(self.directory)), scrub.SHEETS_KEPT)
        self.assertEqual(sorted(self.mpv.published[-1]["sheets"]), ["2", "3", "4", "5"])

    def test_a_failure_is_left_alone_for_a_while_and_never_stops_playback(self):
        self.http.body = ApiError("gone")
        self.scrub.open()
        self.scrub.want("0")
        self.settle()
        self.settle()
        self.assertEqual(len(self.http.sheets), 1)
        self.now += scrub.RETRY_S
        self.settle()
        self.assertEqual(len(self.http.sheets), 2)

    def test_a_failing_sheet_is_not_asked_for_once_the_viewer_lets_go(self):
        self.http.body = ApiError("gone")
        self.scrub.open()
        self.scrub.want("0")
        self.settle()
        self.scrub.want("none")
        self.now += scrub.RETRY_S
        self.settle()
        self.assertEqual(len(self.http.sheets), 1)

    def test_a_reply_cut_short_does_not_end_the_pictures(self):
        self.http.body = http.client.IncompleteRead(b"")
        self.scrub.open()
        self.scrub.want("0")
        self.settle()
        self.http.body = b"\xff\xd8\xff"
        self.scrub.want("1")
        self.settle()
        self.assertEqual(list(self.mpv.published[-1]["sheets"]), ["1"])

    def test_closing_removes_every_file_even_one_still_being_made(self):
        self.scrub.open()
        self.scrub.want("0")
        self.settle()
        self.assertEqual(len(os.listdir(self.directory)), 1)
        go, body = threading.Event(), self.http.body

        def slow(path, limit):
            go.wait(5)
            return body
        self.http.read_file = slow
        self.scrub.want("1")
        self.scrub.observe()
        late = self.scrub.job[-1]
        done = threading.Event()
        self.scrub.close()
        late.add_done_callback(lambda _: done.set())  # after the one that removes it
        self.assertEqual(os.listdir(self.directory), [])
        go.set()
        self.assertTrue(done.wait(5))
        self.assertEqual(os.listdir(self.directory), [])

    def test_a_sheet_of_another_size_is_refused(self):
        self.size -= 1
        self.scrub.open()
        self.scrub.want("0")
        self.settle()
        self.assertEqual(self.mpv.published[-1]["sheets"], {})
        self.assertEqual(os.listdir(self.directory), [])

    def test_an_unfinished_set_is_asked_about_again_only_while_scrubbing(self):
        self.http.manifest = manifest(ready=25)
        self.scrub.open()
        self.settle()
        self.now += scrub.REFRESH_S
        self.settle()
        self.assertEqual(self.http.manifests, 1)
        self.scrub.want("-1")
        self.scrub.want("1")
        self.settle()
        self.assertEqual(self.http.manifests, 2)
        self.assertEqual(self.http.sheets, [], "sheet 1 has no tiles yet")

    def test_a_changed_file_drops_the_old_pictures(self):
        self.http.manifest = manifest(ready=100)
        self.scrub.open()
        self.scrub.want("0")
        self.settle()
        self.http.manifest = manifest(generation="ffeeddccbbaa0011")
        self.now += scrub.REFRESH_S
        self.scrub.want("-1")
        self.settle()
        self.assertEqual(self.mpv.published[-1]["sheets"], {})
        self.assertEqual(os.listdir(self.directory), [])

    def test_a_manifest_that_cannot_be_drawn_from_is_nothing(self):
        for change in ({"ready_tiles": 0}, {"ready_tiles": 721}, {"columns": 0}, {"interval_ms": True},
                       {"tile_width": 5000}, {"generation": "../../etc"}):
            self.assertIsNone(scrub.usable({**manifest(), **change}), change)
        self.assertIsNone(scrub.usable(None))
        self.assertEqual(scrub.usable(manifest()), manifest())

    def test_closing_after_mpv_has_gone_is_quiet(self):
        self.mpv.set = mock.Mock(side_effect=MpvError("mpv is not running"))
        self.scrub.close()


if __name__ == "__main__":
    unittest.main()
