"""The audio output decides passthrough: route reading, claims and mpv.

Background (rog_audio docs/MEDIA_AUDIO.md section 14.3): WirePlumber links
an encoded stream to another sink that takes it when the default does not,
and mpv on PipeWire does not decode instead when no sink takes it, so the
player passes through exactly what the current default sink accepts.
"""

import io
import json
import subprocess
import unittest

import support
from support import FILE_ID, LauncherCase, transcode_decision
from plurx_player.audio_route import NO_ROUTE, Route, RouteMonitor, read_route, route_from_dump
from plurx_player.caps import device_caps

RAW_2 = {"mediaType": "audio", "mediaSubtype": "raw", "channels": 2, "position": ["FL", "FR"]}
RAW_8 = {"mediaType": "audio", "mediaSubtype": "raw", "channels": 8}
IEC = {"mediaType": "audio", "mediaSubtype": "iec958",
       "iec958Codec": {"default": "PCM", "alt1": "PCM", "alt2": "AC3", "alt3": "EAC3",
                       "alt4": "DTS", "alt5": "TrueHD", "alt6": "DTS-HD"}}


def metadata(name):
    return {"id": 1, "type": "PipeWire:Interface:Metadata", "props": {"metadata.name": "default"},
            "metadata": [{"subject": 0, "key": "default.audio.sink",
                          "type": "Spa:String:JSON", "value": {"name": name}}]}


def sink(node_id, name, formats):
    return {"id": node_id, "type": "PipeWire:Interface:Node",
            "info": {"props": {"node.name": name, "media.class": "Audio/Sink"},
                     "params": {"EnumFormat": formats}}}


RECEIVER = Route("hdmi", 8, ["AC3", "EAC3", "DTS", "TrueHD", "DTS-HD"])
SPEAKERS = Route("speakers", 2, [])


class RouteReading(unittest.TestCase):
    def test_receiver(self):
        route = route_from_dump([metadata("hdmi"), sink(5, "speakers", [RAW_2]), sink(6, "hdmi", [RAW_8, IEC])])
        self.assertEqual(route, RECEIVER)
        self.assertEqual(route.passthrough_codecs, ["ac3", "dts", "eac3", "truehd"])
        self.assertEqual(route.mpv_audio_spdif, "ac3,eac3,dts,dts-hd,truehd")

    def test_speakers_pass_nothing(self):
        route = route_from_dump([metadata("speakers"), sink(5, "speakers", [RAW_2]),
                                 sink(6, "hdmi", [RAW_8, IEC])])
        self.assertEqual(route, SPEAKERS)
        self.assertEqual((route.passthrough_codecs, route.mpv_audio_spdif), ([], ""))

    def test_ac3_only_receiver(self):
        iec = dict(IEC, iec958Codec={"default": "PCM", "alt1": "PCM", "alt2": "AC3"})
        route = route_from_dump([metadata("tv"), sink(6, "tv", [RAW_2, iec])])
        self.assertEqual((route.passthrough_codecs, route.mpv_audio_spdif), (["ac3"], "ac3"))

    def test_no_pipewire_means_no_passthrough(self):
        def missing(*args, **kwargs):
            raise FileNotFoundError("pw-dump")
        self.assertIs(read_route(run=missing), NO_ROUTE)
        failed = lambda *a, **k: subprocess.CompletedProcess(a, 1, "", "no daemon")  # noqa: E731
        self.assertIs(read_route(run=failed), NO_ROUTE)

    def test_monitor_reports_each_change_once(self):
        frames = [[metadata("speakers"), sink(5, "speakers", [RAW_2]), sink(6, "hdmi", [RAW_8, IEC])],
                  [{"id": 5, "type": "PipeWire:Interface:Node", "info": {"params": {"EnumFormat": [RAW_2]}}}],
                  [metadata("hdmi")]]
        text = "".join(json.dumps(frame, indent=1) + "\n" for frame in frames)

        class Proc:
            stdout = io.StringIO(text)

            def poll(self):
                return 0

        seen = []
        once = lambda *a, **k: subprocess.CompletedProcess(a, 1, "", "")  # noqa: E731
        monitor = RouteMonitor(seen.append, popen=lambda *a, **k: Proc(), run=once)
        self.assertTrue(monitor.start())
        monitor.stop()
        self.assertEqual(seen, [SPEAKERS, RECEIVER])
        self.assertEqual(monitor.current, RECEIVER)


class Claims(unittest.TestCase):
    def sinks(self, route):
        return {s["codec"]: s["passthrough"] for s in device_caps("t", route=route)["audio_sinks"]}

    def test_receiver_claims_its_bitstreams(self):
        claims = self.sinks(RECEIVER)
        self.assertTrue(all(claims[c] for c in ("ac3", "eac3", "dts", "truehd")))
        self.assertFalse(any(claims[c] for c in ("aac", "flac", "opus")))

    def test_speakers_claim_decoding_only(self):
        self.assertFalse(any(self.sinks(SPEAKERS).values()))
        self.assertEqual(device_caps("t")["audio_sinks"], device_caps("t", route=SPEAKERS)["audio_sinks"])


class Playback(LauncherCase):
    def direct(self):
        self.server.decision = transcode_decision(method="direct_play", delivery={
            "mode": "direct", "url": f"/api/v1/files/{FILE_ID}/direct"})

    def spdif_before_loads(self):
        values, current = [], None
        for command in self.mpv.commands():
            if command[:2] == ["set_property", "audio-spdif"]:
                current = command[2]
            elif command[0] == "loadfile":
                values.append(current)
        return values

    def test_claims_and_mpv_follow_the_receiver(self):
        self.close_at(6)
        self.assertEqual(self.run_launcher(routes=support.FakeRoutes(RECEIVER)), 0)
        caps = self.server.calls("POST", pattern=r"/decision$")[0]["body"]["caps"]
        self.assertTrue(next(s for s in caps["audio_sinks"] if s["codec"] == "truehd")["passthrough"])
        self.assertEqual(self.spdif_before_loads(), ["ac3,eac3,dts,dts-hd,truehd"])
        self.assertTrue(self.routes.started and self.routes.stopped)

    def test_speakers_decode_everything(self):
        self.close_at(6)
        self.assertEqual(self.run_launcher(routes=support.FakeRoutes(SPEAKERS)), 0)
        caps = self.server.calls("POST", pattern=r"/decision$")[0]["body"]["caps"]
        self.assertFalse(any(s["passthrough"] for s in caps["audio_sinks"]))
        self.assertEqual(self.spdif_before_loads(), [""])

    def test_direct_play_reselects_audio_when_the_output_changes(self):
        self.direct()
        routes = support.FakeRoutes(RECEIVER)
        self.mpv.state.setdefault("props", {})["aid"] = 1
        self.mpv._write_state()
        self.clock.at(4, lambda: setattr(routes, "current", SPEAKERS))
        self.close_at(8)
        self.assertEqual(self.run_launcher(routes=routes), 0)
        commands = [c for c in self.mpv.commands() if c[0] != "get_property"]
        change = next(i for i, c in enumerate(commands) if c == ["set_property", "audio-spdif", ""])
        self.assertEqual(commands[change + 1:change + 3],
                         [["set_property", "aid", "no"], ["set_property", "aid", 1]])
        self.assertEqual(sum(1 for c in commands if c[0] == "loadfile"), 1, "no reload for direct play")

    def test_session_is_recreated_for_the_new_output(self):
        routes = support.FakeRoutes(SPEAKERS)
        self.clock.at(4, lambda: setattr(routes, "current", RECEIVER))
        self.close_at(8)
        self.assertEqual(self.run_launcher(routes=routes), 0)
        created = self.server.calls("POST", pattern=r"/sessions$")
        self.assertEqual(len(created), 2)
        claims = [{s["codec"]: s["passthrough"] for s in c["body"]["caps"]["audio_sinks"]} for c in created]
        self.assertEqual((claims[0]["truehd"], claims[1]["truehd"]), (False, True))
        self.assertEqual(self.spdif_before_loads(), ["", "ac3,eac3,dts,dts-hd,truehd"])


if __name__ == "__main__":
    unittest.main()
