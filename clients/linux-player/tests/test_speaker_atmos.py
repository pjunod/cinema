"""Source track and route controls for automatic object-rendered speaker PCM."""

import unittest

import support
from plurx_player.audio_route import Route, route_from_dump
from plurx_player.mpv import MpvError
from plurx_player.speaker_atmos import SINK, SpeakerAtmos


class Player:
    def __init__(self):
        self.device = "auto"
        self.aid = 1
        self.render = None
        self.commands = []
        self.fail_property = None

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
        if name == "get_property":
            if args[0] == self.fail_property:
                raise MpvError("property read timed out")
            return self.get(args[0])
        self.commands.append((name, *args))
        if name == "audio-remove":
            self.render = None
        else:
            self.render = {"type": "audio", "id": 2, "external": True, "external-filename": args[0],
                           "codec": "pcm_f32le", "demux-channel-count": 2, "demux-samplerate": 48000}


class Http:
    status = 200
    range_status = 200

    def request(self, method, path, timeout, auth=True):
        assert auth
        if method == "HEAD":
            assert path == "/api/v1/files/7/speaker-atmos/0/" + "a" * 64
            return self.range_status, None
        assert (method, path, timeout) == ("GET", "/api/v1/files/7/speaker-atmos/0", 2.0)
        return self.status, {"version": "a" * 64}

    def url(self, path):
        return "http://fixture.invalid" + path


class SpeakerRouteTests(unittest.TestCase):
    def setUp(self):
        self.mpv, self.http = Player(), Http()
        self.atmos = SpeakerAtmos(self.mpv, self.http, 7, lambda _: None)
        self.speakers = Route(SINK, 2, speaker_atmos_sink=SINK)
        self.decision = {"audio": [{"index": 0, "codec": "truehd"}]}
        self.url = "http://fixture.invalid/api/v1/files/7/direct"

    def prepare(self, route=None):
        return self.atmos.prepare_direct(self.url, route or self.speakers, self.decision, 0)

    def test_automatic_once_on_speaker_and_fallback_on_hdmi(self):
        self.assertEqual(self.prepare(), self.url + "?speaker_source=" + "a" * 64)
        self.atmos.follow(self.speakers)
        self.atmos.follow(self.speakers)
        self.assertEqual(self.mpv.aid, 2)
        self.assertEqual(len(self.mpv.commands), 1)
        self.atmos.follow(Route("hdmi", 8))
        self.assertEqual(self.mpv.aid, 1)
        self.assertIsNone(self.mpv.render)

    def test_unavailable_and_other_route_keep_original(self):
        self.http.status = 404
        self.assertEqual(self.prepare(), self.url)
        self.atmos.follow(self.speakers)
        self.assertEqual(self.mpv.aid, 1)
        self.assertEqual(self.mpv.commands, [])
        self.atmos.follow(Route("hdmi", 8))
        self.http.status = 200
        self.mpv.device = "pipewire/headphones"
        self.assertEqual(self.prepare(), self.url)
        self.atmos.follow(self.speakers)
        self.assertEqual(self.mpv.commands, [])

    def test_alternate_user_track_is_preserved_at_detach(self):
        self.prepare()
        self.atmos.follow(self.speakers)
        self.mpv.aid = 3
        self.atmos.follow(Route("headphones", 2))
        self.assertEqual(self.mpv.aid, 3)
        self.assertIsNone(self.mpv.render)

    def test_pins_onboard_route_for_this_player_and_restores_auto(self):
        route = Route("onboard", 2, speaker_atmos_sink=SINK)
        self.prepare(route)
        self.atmos.follow(route)
        self.assertEqual(self.mpv.device, f"pipewire/{SINK}")
        self.atmos.follow(Route("headphones", 2))
        self.assertEqual(self.mpv.device, "auto")
        self.assertEqual(self.mpv.aid, 1)

    def test_rejected_range_at_seek_restores_native_track_and_device(self):
        route = Route("onboard", 2, speaker_atmos_sink=SINK)
        self.prepare(route)
        self.atmos.follow(route)
        self.assertEqual(self.mpv.aid, 2)
        self.http.range_status = 404
        self.atmos.seek()
        self.assertEqual((self.mpv.aid, self.mpv.device), (1, "auto"))
        self.assertIsNone(self.mpv.render)

    def test_virtual_default_requires_the_active_speaker_port(self):
        def sink(name, **props):
            return {"type": "PipeWire:Interface:Node",
                    "info": {"props": {"media.class": "Audio/Sink", "node.name": name, **props}}}
        route = {"device": 7, "direction": "Output", "name": "analog-output-speaker"}
        objects = [
            {"type": "PipeWire:Interface:Metadata", "props": {"metadata.name": "default"},
             "metadata": [{"key": "default.audio.sink", "value": {"name": SINK}}]},
            sink(SINK),
            sink("alsa_output.pci-0000_00_1f.3.analog-stereo", **{"device.id": 48, "card.profile.device": 7}),
            {"type": "PipeWire:Interface:Device", "id": 48,
             "info": {"params": {"Route": [route]}}},
        ]
        self.assertEqual(route_from_dump(objects).speaker_atmos_sink, SINK)
        route["name"] = "analog-output-headphones"
        self.assertIsNone(route_from_dump(objects).speaker_atmos_sink)

    def test_timed_out_device_read_preserves_restoration_ownership(self):
        route = Route("onboard", 2, speaker_atmos_sink=SINK)
        self.prepare(route)
        self.atmos.follow(route)
        self.mpv.fail_property = "audio-device"
        self.assertFalse(self.atmos.detach())
        self.assertEqual((self.mpv.aid, self.mpv.device), (1, f"pipewire/{SINK}"))
        self.mpv.fail_property = None
        self.assertTrue(self.atmos.detach())
        self.assertEqual(self.mpv.device, "auto")

    def test_attach_failure_leaves_regular_audio(self):
        def fail(*args):
            raise MpvError("unavailable")
        self.mpv.command = fail
        self.prepare()
        self.atmos.follow(self.speakers)
        self.assertEqual(self.mpv.aid, 1)


class SessionPlayer(Player):
    """mpv over a muxed HLS session: one internal track, the delivered codec."""

    def __init__(self, codec="eac3"):
        super().__init__()
        self.codec = codec

    def get(self, name):
        tracks = super().get(name)
        if name == "track-list":
            tracks[0]["codec"] = self.codec
        return tracks


class SessionHttp:
    def __init__(self):
        self.status, self.range_status = 200, 200
        self.versions = {"s-1": "b" * 64, "s-2": "c" * 64}
        self.calls = []

    def request(self, method, path, timeout, auth=True):
        self.calls.append((method, path, auth))
        assert not auth and timeout == (2.0 if method == "HEAD" else 0.5)
        if method == "HEAD":
            return self.range_status, None
        session = path.split("/")[4]
        assert path == f"/api/v1/hls/{session}/speaker-atmos/0"
        return self.status, {"version": self.versions[session]}

    def url(self, path):
        return "http://fixture.invalid" + path


class SpeakerSessionTests(unittest.TestCase):
    def setUp(self):
        self.mpv, self.http = SessionPlayer(), SessionHttp()
        self.atmos = SpeakerAtmos(self.mpv, self.http, 7, lambda _: None)
        self.speakers = Route(SINK, 2, speaker_atmos_sink=SINK)
        self.decision = {"audio": [{"index": 0, "codec": "truehd"}]}

    def session(self, sid="s-1", codec="eac3", kind="copy"):
        return {"session_id": sid, "delivered_audio": {"action": {"kind": kind, "codec": codec}}}

    def load(self, session, route=None):
        """What Playback.load does for every session it plays."""
        self.assertTrue(self.atmos.detach())
        self.atmos.reset()
        self.atmos.prepare_session(route or self.speakers, self.decision, 0, session)

    def test_session_render_is_selected_against_the_delivered_track(self):
        self.load(self.session())
        self.assertEqual(self.atmos.asset, "/api/v1/hls/s-1/speaker-atmos/0/" + "b" * 64)
        self.assertIsNone(self.atmos.pin)
        self.atmos.follow(self.speakers)
        self.assertEqual(self.mpv.aid, 2)
        self.assertEqual(self.mpv.commands[0][1], "http://fixture.invalid" + self.atmos.asset)
        self.atmos.seek()
        self.assertEqual(self.http.calls[-1], ("HEAD", self.atmos.asset, False))
        self.assertEqual(self.mpv.aid, 2)

    def test_session_needs_an_object_source_and_a_known_delivery(self):
        self.load(self.session(), route=Route("hdmi", 8))
        self.load(self.session(kind="none"))
        self.decision = {"audio": [{"index": 0, "codec": "aac"}]}
        self.load(self.session())
        self.assertIsNone(self.atmos.asset)
        self.assertEqual(self.http.calls, [])

    def test_encoded_session_matches_its_delivered_codec_only(self):
        self.mpv.codec = "aac"
        self.load(self.session(codec="aac", kind="encode"))
        self.atmos.follow(self.speakers)
        self.assertEqual(self.mpv.aid, 2)
        self.load(self.session(codec="eac3"))
        self.atmos.follow(self.speakers)
        self.assertEqual(self.mpv.aid, 1)
        self.assertIsNone(self.mpv.render)

    def test_session_404_keeps_ordinary_audio(self):
        self.http.status = 404
        self.load(self.session())
        self.assertIsNone(self.atmos.asset)
        self.atmos.follow(self.speakers)
        self.assertEqual((self.mpv.aid, self.mpv.commands), (1, []))

    def test_stale_version_at_seek_falls_back(self):
        self.load(self.session())
        self.atmos.follow(self.speakers)
        self.http.range_status = 404
        self.atmos.seek()
        self.assertEqual(self.mpv.aid, 1)
        self.assertIsNone(self.mpv.render)

    def test_replacement_rebinds_its_own_version(self):
        self.load(self.session("s-1"))
        self.atmos.follow(self.speakers)
        self.assertEqual(self.mpv.aid, 2)
        self.load(self.session("s-2"))
        self.assertEqual((self.mpv.aid, self.mpv.render), (1, None))
        self.assertEqual(self.atmos.asset, "/api/v1/hls/s-2/speaker-atmos/0/" + "c" * 64)
        self.atmos.follow(self.speakers)
        self.assertEqual(self.mpv.aid, 2)
        self.assertEqual(self.mpv.render["external-filename"], "http://fixture.invalid" + self.atmos.asset)


if __name__ == "__main__":
    unittest.main()
