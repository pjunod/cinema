"""Source track and route controls for automatic object-rendered speaker PCM."""

import unittest

import support
from plurx_player.audio_route import Route
from plurx_player.mpv import MpvError
from plurx_player.speaker_atmos import SINK, SpeakerAtmos


class Player:
    def __init__(self):
        self.device = "auto"
        self.aid = 1
        self.render = None
        self.commands = []

    def get(self, name):
        if name == "audio-device":
            return self.device
        if name == "aid":
            return self.aid
        tracks = [{"type": "audio", "id": 1, "codec": "truehd", "selected": self.aid == 1}]
        if self.render:
            tracks.append(self.render)
        return tracks

    def set(self, name, value):
        if name == "audio-device":
            self.device = value
        else:
            assert name == "aid"
            self.aid = value

    def command(self, name, *args):
        self.commands.append((name, *args))
        if name == "audio-remove":
            self.render = None
        else:
            self.render = {"type": "audio", "id": 2, "external": True, "external-filename": args[0],
                           "codec": "pcm_f32le", "demux-channel-count": 2, "demux-samplerate": 48000}


class Http:
    status = 200

    def request(self, method, path, timeout):
        assert (method, path, timeout) == ("GET", "/api/v1/files/7/speaker-atmos/0", 2.0)
        return self.status, {"version": "a" * 64}

    def url(self, path):
        return "http://fixture.invalid" + path


class SpeakerRouteTests(unittest.TestCase):
    def setUp(self):
        self.mpv, self.http = Player(), Http()
        self.atmos = SpeakerAtmos(self.mpv, self.http, 7, lambda _: None)
        self.speakers = Route(SINK, 2)
        self.decision = {"audio": [{"index": 0, "codec": "truehd"}]}

    def test_automatic_once_on_speaker_and_fallback_on_hdmi(self):
        self.atmos.follow(self.speakers, self.decision, 0)
        self.atmos.follow(self.speakers, self.decision, 0)
        self.assertEqual(self.mpv.aid, 2)
        self.assertEqual(len(self.mpv.commands), 1)
        self.atmos.follow(Route("hdmi", 8), self.decision, 0)
        self.assertEqual(self.mpv.aid, 1)
        self.assertIsNone(self.mpv.render)

    def test_unavailable_and_other_route_keep_original(self):
        self.http.status = 404
        self.atmos.follow(self.speakers, self.decision, 0)
        self.assertEqual(self.mpv.aid, 1)
        self.assertEqual(self.mpv.commands, [])
        self.atmos.follow(Route("hdmi", 8), self.decision, 0)
        self.http.status = 200
        self.mpv.device = "pipewire/headphones"
        self.atmos.follow(self.speakers, self.decision, 0)
        self.assertEqual(self.mpv.commands, [])

    def test_alternate_user_track_is_preserved_at_detach(self):
        self.atmos.follow(self.speakers, self.decision, 0)
        self.mpv.aid = 3
        self.atmos.follow(Route("headphones", 2), self.decision, 0)
        self.assertEqual(self.mpv.aid, 3)
        self.assertIsNone(self.mpv.render)

    def test_pins_onboard_route_for_this_player_and_restores_auto(self):
        route = Route("onboard", 2, speaker_atmos_sink=SINK)
        self.atmos.follow(route, self.decision, 0)
        self.assertEqual(self.mpv.device, f"pipewire/{SINK}")
        self.atmos.follow(Route("headphones", 2), self.decision, 0)
        self.assertEqual(self.mpv.device, "auto")
        self.assertEqual(self.mpv.aid, 1)

    def test_attach_failure_leaves_regular_audio(self):
        def fail(*args):
            raise MpvError("unavailable")
        self.mpv.command = fail
        self.atmos.follow(self.speakers, self.decision, 0)
        self.assertEqual(self.mpv.aid, 1)


if __name__ == "__main__":
    unittest.main()
