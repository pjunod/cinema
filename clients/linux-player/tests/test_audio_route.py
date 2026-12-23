"""PipeWire route reading and local mpv playback changes."""

import io
import json
import subprocess
import threading
import unittest
from pathlib import Path
from unittest.mock import Mock, patch

import support
from support import FILE_ID, LauncherCase, transcode_decision
from plurx_player.audio_route import NO_ROUTE, Route, RouteMonitor, read_route, route_from_dump
from plurx_player.caps import SAMPLE_RATES_HZ, device_caps
from plurx_player.mpv import Mpv, MpvError
from plurx_player.playback import Playback as SessionPlayback, claim_key, route_reopen_action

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
# The same receiver with the IEC carrier rates that let mpv claim passthrough.
PROVED = Route("hdmi", 8, ["AC3", "EAC3", "DTS", "TrueHD"],
               [("ac3", 48000), ("eac3", 192000), ("dts", 48000), ("truehd", 192000)])
SPEAKERS = Route("speakers", 2, [])


class RouteReading(unittest.TestCase):
    def test_shared_route_fixtures(self):
        cases = json.loads((Path(__file__).parent / "fixtures/pipewire-audio-routes.json").read_text())
        for name, case in cases.items():
            with self.subTest(name=name):
                route = route_from_dump(case["objects"])
                self.assertEqual(route.sink, case["sink"])
                self.assertEqual(route.pcm_channels, case["pcm_channels"])
                self.assertEqual(route.mpv_audio_spdif, case["audio_spdif"])

    def test_receiver(self):
        route = route_from_dump([metadata("hdmi"), sink(5, "speakers", [RAW_2]), sink(6, "hdmi", [RAW_8, IEC])])
        self.assertEqual(route, RECEIVER)
        self.assertEqual(route.mpv_audio_spdif, "ac3,eac3,dts,dts-hd,truehd")

    def test_iec958_ranges_select_only_supported_muxed_carriers(self):
        for rate, expected in (
            ({"default": 48000, "min": 32000, "max": 192000}, {"truehd", "dts"}),
            ({"default": 48000, "min": 32000, "max": 96000}, {"dts"}),
            ({"default": 48000, "min": 48000, "max": 192000, "step": 32000}, {"dts"}),
            ({"default": 48000, "alt1": 96000}, {"dts"}),
            ({"default": 48000, "alt1": 192000}, {"truehd", "dts"}),
        ):
            with self.subTest(rate=rate):
                objects = [metadata("receiver"), sink(6, "receiver", [RAW_8, dict(IEC, rate=rate)])]
                route = route_from_dump(objects)
                caps = device_caps("test", split_truehd=True, route=route)
                self.assertEqual({entry["codec"] for entry in caps["hls_audio_sinks"]}, expected)

    def test_speakers_pass_nothing(self):
        route = route_from_dump([metadata("speakers"), sink(5, "speakers", [RAW_2]),
                                 sink(6, "hdmi", [RAW_8, IEC])])
        self.assertEqual(route, SPEAKERS)
        self.assertEqual(route.mpv_audio_spdif, "")

    def test_ac3_only_receiver(self):
        iec = dict(IEC, iec958Codec={"default": "PCM", "alt1": "PCM", "alt2": "AC3"})
        route = route_from_dump([metadata("tv"), sink(6, "tv", [RAW_2, iec])])
        self.assertEqual(route.mpv_audio_spdif, "ac3")

    def test_pcm_ceiling_uses_each_advertised_raw_format(self):
        route = route_from_dump([metadata("receiver"), sink(6, "receiver", [RAW_2, IEC, RAW_8])])
        self.assertEqual(route.pcm_channels, 8)

    def test_no_pipewire_means_no_passthrough(self):
        def missing(*args, **kwargs):
            raise FileNotFoundError("pw-dump")
        self.assertIs(read_route(run=missing), NO_ROUTE)
        failed = lambda *a, **k: subprocess.CompletedProcess(a, 1, "", "no daemon")  # noqa: E731
        self.assertIs(read_route(run=failed), NO_ROUTE)

    def test_stream_metadata_does_not_clear_the_default_sink(self):
        nodes = [sink(5, "speakers", [RAW_2]), sink(6, "hdmi", [RAW_8, IEC])]
        initial = [metadata("hdmi"), *nodes]
        stream = {"subject": 124, "key": "target.object", "value": 35491}
        other = {"subject": 124, "key": "default.audio.sink", "value": {"name": "speakers"}}
        changed = metadata("speakers")
        cleared = dict(changed, metadata=[])
        frames = [initial, dict(changed, metadata=[stream, other]), cleared, changed,
                  cleared, metadata("hdmi"), {"id": 6, "info": None}, nodes[1],
                  {"id": 1, "info": None}]
        # The empty list can mean either stream cleanup or a real default deletion.
        snapshots = [[dict(initial[0], metadata=[other, *initial[0]["metadata"]])], initial, [cleared]]
        read = Mock(side_effect=[subprocess.CompletedProcess([], 0, json.dumps(v), "") for v in snapshots])
        seen = []
        monitor = RouteMonitor(seen.append, run=read)
        monitor._proc = Mock(stdout=io.StringIO("".join(json.dumps(frame) for frame in frames)))
        monitor._run()
        self.assertEqual(seen, [RECEIVER, SPEAKERS, NO_ROUTE, RECEIVER, NO_ROUTE, RECEIVER, NO_ROUTE])
        self.assertEqual(read.call_count, len(snapshots))

    def test_monitor_recovers_after_an_ambiguous_update_times_out(self):
        start = [metadata("hdmi"), sink(6, "hdmi", [RAW_8, IEC])]
        frames = [start, {"id": 1, "metadata": []}, metadata("hdmi")]
        read = Mock(side_effect=subprocess.TimeoutExpired("pw-dump", 2))
        seen = []
        monitor = RouteMonitor(seen.append, run=read)
        monitor._proc = Mock(stdout=io.StringIO("".join(json.dumps(frame) for frame in frames)))
        monitor._run()
        self.assertEqual(seen, [RECEIVER, NO_ROUTE, RECEIVER, NO_ROUTE])

    def test_monitor_decodes_each_complete_frame_once(self):
        node = sink(6, "hdmi", [RAW_8, IEC])
        node["info"]["props"]["node.description"] = 'brackets }] "[ \\'
        frames = [[metadata("hdmi"), node], {"id": 6, "info": None}]
        stream = io.StringIO("\n".join(json.dumps(frame, indent=2) for frame in frames))
        seen = []
        monitor = RouteMonitor(seen.append)
        monitor._proc = Mock(stdout=stream)
        with patch("plurx_player.audio_route.json.loads", wraps=json.loads) as decode:
            monitor._run()
        self.assertEqual(decode.call_count, len(frames))
        self.assertEqual(seen, [RECEIVER, NO_ROUTE])

    def test_monitor_stop_discards_inflight_snapshot_and_queued_updates(self):
        initial = [metadata("hdmi"), sink(6, "hdmi", [RAW_8, IEC]), sink(5, "speakers", [RAW_2])]
        delta = {"id": 1, "metadata": []}
        frames = [initial, [delta, delta], delta]
        proc = Mock(stdout=io.StringIO("".join(json.dumps(frame) for frame in frames)))
        proc.poll.return_value = None
        reading = threading.Event()
        released = threading.Event()
        proc.terminate.side_effect = released.set

        def snapshot(*args, **kwargs):
            reading.set()
            if not released.wait(3):
                raise subprocess.TimeoutExpired("pw-dump", 3)
            return subprocess.CompletedProcess([], 0, json.dumps([metadata("speakers")]), "")

        seen = []
        read = Mock(side_effect=snapshot)
        monitor = RouteMonitor(seen.append, run=read)
        monitor._proc = proc
        monitor._thread = threading.Thread(target=monitor._run)
        monitor._thread.start()
        try:
            self.assertTrue(reading.wait(3))
        finally:
            monitor.stop()
        self.assertFalse(monitor._thread.is_alive())
        self.assertEqual(read.call_count, 1)
        self.assertEqual(seen, [RECEIVER, NO_ROUTE])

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
        monitor._thread.join(timeout=3)
        monitor.stop()
        self.assertEqual(seen, [SPEAKERS, RECEIVER, NO_ROUTE])
        self.assertIs(monitor.current, NO_ROUTE)

    def test_monitor_launch_failure_discards_snapshot(self):
        objects = [metadata("hdmi"), sink(6, "hdmi", [RAW_8, IEC])]

        def missing(*args, **kwargs):
            raise FileNotFoundError("pw-dump")

        def read(*args, **kwargs):
            return subprocess.CompletedProcess(args, 0, json.dumps(objects), "")

        monitor = RouteMonitor(self.fail, popen=missing, run=read)
        self.assertFalse(monitor.start())
        self.assertIs(monitor.current, NO_ROUTE)


class Claims(unittest.TestCase):
    def test_audio_claims_describe_decoders(self):
        caps = device_caps("t")
        self.assertIn("truehd", caps["audio"])
        self.assertIn("dts", caps["audio"])
        self.assertNotIn("hls_truehd_sample_entry", caps)
        self.assertNotIn("hls_audio_sample_entries", caps)
        self.assertIn("hls-split-av-v1", caps["transports"])
        self.assertFalse(any(s["passthrough"] for s in caps["audio_sinks"]))

    def test_decode_ceiling_does_not_follow_the_output_route(self):
        # Stereo speakers bound max_channels, never what mpv decodes: the
        # server plans surround for the decoder and mpv folds it.
        caps = device_caps("t", split_truehd=True, route=SPEAKERS)
        for sink in caps["audio_sinks"]:
            self.assertEqual(sink["max_channels"], 2)
            self.assertEqual(sink["evidence"]["decode_max_channels"],
                             {"ac3": 6, "mp3": 2}.get(sink["codec"], 8))

    def test_codec_ceiling_bounds_receiver_and_pcm_claims(self):
        for route in (Route("pcm", 16), Route("iec", 8, ("AC3", "MPEG"),
                                               (("ac3", 48000), ("mp3", 48000)))):
            sinks = {s["codec"]: s for s in device_caps("t", route=route)["audio_sinks"]}
            for codec, limit in (("ac3", 6), ("mp3", 2)):
                self.assertEqual(sinks[codec]["max_channels"], limit)
                self.assertEqual(sinks[codec]["evidence"]["decode_max_channels"], limit)
                self.assertEqual(sinks[codec]["passthrough"], route.sink == "iec")
            self.assertEqual(sinks["truehd"]["evidence"]["decode_max_channels"], 8)
            self.assertEqual(sinks["flac"]["max_channels"], route.pcm_channels)

    def test_companion_claim_requires_an_explicit_iec958_rate(self):
        unknown_rate = Route("receiver", 6, ("TrueHD",))
        only_48k = Route("receiver", 6, ("TrueHD",), (("truehd", 48000),))
        proved = Route("receiver", 6, ("TrueHD",), (("truehd", 192000),))
        for route, passthrough, pcm_channels in [
            (unknown_rate, False, 6), (only_48k, False, 6), (proved, True, 6),
            (SPEAKERS, False, 2), (NO_ROUTE, False, 2),
        ]:
            with self.subTest(route=route, passthrough=passthrough):
                caps = device_caps("t", split_truehd=True, route=route)
                self.assertIn("truehd", caps["audio"])
                self.assertEqual(caps["hls_truehd_sample_entry"], "mlpa")
                self.assertIn("hls-split-av-v1", caps["transports"])
                truehd = next(s for s in caps["audio_sinks"] if s["codec"] == "truehd")
                aac = next(s for s in caps["audio_sinks"] if s["codec"] == "aac")
                self.assertFalse(aac["passthrough"])
                self.assertEqual(aac["max_channels"], pcm_channels)
                self.assertEqual(truehd["passthrough"], passthrough)
                self.assertEqual(truehd["max_channels"], 8 if passthrough else pcm_channels)
                # The output route never lowers what mpv decodes: on stereo
                # speakers the server still sends the surround layout.
                for sink in caps["audio_sinks"]:
                    self.assertEqual(sink["evidence"]["decode_max_channels"],
                                     {"ac3": 6, "mp3": 2}.get(sink["codec"], 8))
                if passthrough:
                    self.assertEqual(truehd["sample_rates_hz"], [48000])

    def test_eac3_requires_its_own_192khz_carrier_for_48khz_source(self):
        for rate, expected in (
            (None, False), (48000, False), (96000, False), (192000, True),
            ([48000, 192000], True), ({"default": 48000, "alt1": 192000}, True),
            ({"min": 48000, "max": 192000, "step": 48000}, True),
            ({"min": 48000, "max": 192000, "step": 32000}, False),
        ):
            with self.subTest(rate=rate):
                fmt = dict(IEC, iec958Codec="EAC3")
                if rate is not None:
                    fmt["rate"] = rate
                formats = [RAW_2, fmt, dict(IEC, iec958Codec="TrueHD", rate=192000)]
                route = route_from_dump([metadata("hdmi"), sink(6, "hdmi", formats)])
                self.assertEqual(route.mpv_audio_spdif, "eac3,truehd")
                caps = device_caps("t", split_truehd=True, route=route)
                self.assertIn("eac3", caps["audio"])
                entry = next(s for s in caps["audio_sinks"] if s["codec"] == "eac3")
                self.assertEqual(entry["passthrough"], expected)
                self.assertEqual(entry["evidence"]["passthrough"], expected)
                self.assertTrue(entry["evidence"]["decode"])
                self.assertFalse(entry["evidence"]["objects"])
                self.assertEqual(entry["max_channels"], 8 if expected else 2)
                self.assertEqual(entry["sample_rates_hz"], [48000] if expected else SAMPLE_RATES_HZ)
                self.assertEqual([s["codec"] for s in caps["hls_audio_sinks"]], ["truehd"])

    def test_companion_muxed_claim_separates_demux_from_receiver_ability(self):
        route = Route("bench", 6, ("TrueHD", "DTS", "DTS-HD"),
                      (("truehd", 192000), ("dts", 48000)))
        caps = device_caps("t", split_truehd=True, route=route)
        self.assertEqual(caps["hls_audio_sample_entries"], ["mlpa", "mp4a.A9"])
        self.assertEqual(
            caps["hls_audio_sinks"],
            [{"codec": codec, "max_channels": 6, "passthrough": True, "sample_rates_hz": [48000]}
             for codec in ("truehd", "dts")],
        )
        pcm = device_caps("t", split_truehd=True, route=Route("pcm", 8))
        self.assertEqual(pcm["hls_audio_sample_entries"], caps["hls_audio_sample_entries"])
        self.assertEqual(pcm["hls_audio_sinks"], [])


class RouteReopenDecision(unittest.TestCase):
    INSTALLED = device_caps("t", split_truehd=True, route=SPEAKERS)
    NEW = device_caps("t", split_truehd=True, route=PROVED)

    def action(self, **overrides):
        args = dict(installed_caps=self.INSTALLED, route_caps=self.NEW, session_id="s1", mode="transcode",
                    ready=True, in_flight=False, refused=None)
        args.update(overrides)
        return route_reopen_action(**args)

    def test_a_changed_claim_on_a_steady_server_session_reopens(self):
        self.assertEqual(self.action(), f"s1|{claim_key(self.NEW)}")
        self.assertEqual(self.action(mode="remux"), f"s1|{claim_key(self.NEW)}")

    def test_nothing_to_renegotiate(self):
        same = device_caps("t", split_truehd=True, route=SPEAKERS)
        for label, overrides in [
            ("claim unchanged", {"route_caps": same}),
            ("route-independent claim", {"route_caps": None}),
            ("direct play", {"mode": "direct", "session_id": None}),
            ("no session", {"session_id": None}),
            ("still opening", {"ready": False}),
            ("replacement in flight", {"in_flight": True}),
            ("refused for this session and claim", {"refused": f"s1|{claim_key(self.NEW)}"}),
        ]:
            with self.subTest(label):
                self.assertIsNone(self.action(**overrides))

    def test_a_refusal_binds_only_its_session_and_claim(self):
        refused = f"s1|{claim_key(self.NEW)}"
        self.assertEqual(self.action(session_id="s2", refused=refused), f"s2|{claim_key(self.NEW)}")
        other = device_caps("t", split_truehd=True, route=Route("pcm", 6))
        self.assertEqual(self.action(route_caps=other, refused=refused), f"s1|{claim_key(other)}")

    def test_key_order_does_not_count_as_a_change(self):
        reordered = dict(reversed(list(self.INSTALLED.items())))
        self.assertIsNone(self.action(route_caps=reordered))


class MuxedSession(unittest.TestCase):
    def playback(self, codec, replies):
        controller = SessionPlayback(
            Mock(), Mock(), {"file_id": FILE_ID, "audio": 3},
            device_caps("t", split_truehd=True, route=Route("pcm", 8)), Mock(), Mock(),
        )
        controller.decision = {"convert_dolby_vision": False,
                               "audio": [{"index": 3, "codec": codec}]}
        controller.mode = "remux"
        controller.delivery = {"sessions_url": "/sessions"}
        controller._call = Mock(side_effect=replies)
        return controller

    def test_direct_route_refreshes_the_next_decision_without_a_reload(self):
        controller = self.playback("eac3", [])
        controller.mode = "direct"
        controller.caps_for = lambda route: device_caps("stock", route=route)
        controller.routes = support.FakeRoutes(PROVED)
        controller.clock = Mock(side_effect=[0, 10])
        controller.replace_session = Mock()
        controller.follow_route_claim()
        controller.follow_route_claim()
        controller.replace_session.assert_not_called()
        self.assertEqual(controller.caps, device_caps("stock", route=PROVED))

    def test_muxed_hls_requests_copy_for_the_selected_soundtrack(self):
        for codec in ("truehd", "dts"):
            with self.subTest(codec=codec):
                reply = {"session_id": "muxed", "playlist_url": "/index.m3u8",
                         "delivered_audio": {"action": {"kind": "copy", "codec": codec}}}
                controller = self.playback(codec, [(201, reply)])
                self.assertEqual(controller.create_session(0), reply)
                body = controller._call.call_args.args[2]
                self.assertIs(body["split_audio"], False)
                self.assertEqual(body["audio"], 3)

    def test_muxed_hls_releases_an_encoded_answer_and_retries_split(self):
        muxed = {"session_id": "muxed", "playlist_url": "/index.m3u8",
                 "delivered_audio": {"action": {"kind": "encode", "codec": "aac"}}}
        split = {"session_id": "split", "playlist_url": "/master.m3u8"}
        controller = self.playback("truehd", [(201, muxed), (201, split)])
        self.assertEqual(controller.create_session(0), split)
        controller.http.request.assert_called_once_with("DELETE", "/api/v1/hls/muxed", auth=False, timeout=5)
        first, second = [call.args[2] for call in controller._call.call_args_list]
        self.assertNotIn("split_audio", second)
        self.assertNotEqual(first["request_id"], second["request_id"])
        self.assertEqual(first["playback_id"], second["playback_id"])

    def test_muxed_hls_pins_the_policy_selected_default_soundtrack(self):
        reply = {"session_id": "muxed", "playlist_url": "/index.m3u8",
                 "delivered_audio": {"action": {"kind": "copy", "codec": "truehd"}}}
        controller = self.playback("truehd", [(201, reply)])
        controller.requested_audio = None
        controller.audio = None
        controller.decision["audio"][0]["default"] = True
        controller.apply_policy_defaults()
        self.assertEqual(controller.create_session(0), reply)
        self.assertEqual(controller._call.call_args.args[2]["audio"], 3)

    def test_multi_soundtrack_titles_keep_split_switching(self):
        reply = {"session_id": "split", "playlist_url": "/master.m3u8"}
        controller = self.playback("truehd", [(201, reply)])
        controller.decision["audio"].append({"index": 4, "codec": "aac"})
        self.assertEqual(controller.create_session(0), reply)
        self.assertIn("hls-split-av-v1", controller.caps["transports"])
        self.assertNotIn("split_audio", controller._call.call_args.args[2])

    def test_dolby_vision_conversion_declares_the_same_transport_in_plan_and_start(self):
        decision = {"convert_dolby_vision": True,
                    "delivery": {"mode": "remux", "sessions_url": "/sessions"},
                    "audio": [{"index": 3, "codec": "truehd"}]}
        reply = {"session_id": "copy", "playlist_url": "/master.m3u8"}
        controller = self.playback("truehd", [(200, decision), (201, reply)])
        controller.decide()
        self.assertEqual(controller.create_session(0), reply)
        self.assertIn("transport=mpv", controller._call.call_args_list[0].args[1])
        self.assertEqual(controller._call.call_args.args[2]["transport"], "mpv")
        self.assertNotIn("split_audio", controller._call.call_args.args[2])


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

    def test_mpv_follows_the_receiver_without_claiming_passthrough(self):
        self.close_at(6)
        self.assertEqual(self.run_launcher(routes=support.FakeRoutes(RECEIVER)), 0)
        caps = self.server.calls("POST", pattern=r"/decision$")[0]["body"]["caps"]
        self.assertEqual(caps, device_caps(caps["client"]["build"], native_dovi=caps["display"]["dolby_vision"], route=RECEIVER))
        self.assertFalse(any(s["passthrough"] for s in caps["audio_sinks"]))
        self.assertEqual(self.spdif_before_loads(), ["ac3,eac3,dts,dts-hd,truehd"])
        self.assertTrue(self.routes.started and self.routes.stopped)

    def test_speakers_decode_everything(self):
        self.close_at(6)
        self.assertEqual(self.run_launcher(routes=support.FakeRoutes(SPEAKERS)), 0)
        caps = self.server.calls("POST", pattern=r"/decision$")[0]["body"]["caps"]
        self.assertFalse(any(s["passthrough"] for s in caps["audio_sinks"]))
        self.assertEqual(self.spdif_before_loads(), [""])

    def test_direct_play_follows_output_without_reselecting_audio(self):
        self.direct()
        routes = support.FakeRoutes(RECEIVER)
        self.mpv.state.setdefault("props", {})["aid"] = 1
        self.mpv._write_state()
        self.clock.at(4, lambda: setattr(routes, "current", SPEAKERS))
        self.close_at(8)
        self.assertEqual(self.run_launcher(routes=routes), 0)
        commands = [c for c in self.mpv.commands() if c[0] != "get_property"]
        change = next(i for i, c in enumerate(commands) if c == ["set_property", "audio-spdif", ""])
        self.assertFalse(any(c[:2] == ["set_property", "aid"] for c in commands[change + 1:]))
        self.assertEqual(sum(1 for c in commands if c[0] == "loadfile"), 1, "no reload for direct play")

    def test_audio_policy_retries_after_ipc_failure(self):
        routes = support.FakeRoutes(RECEIVER)
        attempts = []
        original = Mpv.set

        def set_property(mpv, name, value):
            if name == "audio-spdif" and value == "":
                attempts.append(value)
                if len(attempts) == 1:
                    raise MpvError("brief IPC failure")
            return original(mpv, name, value)

        self.clock.at(4, lambda: setattr(routes, "current", SPEAKERS))
        self.close_at(8)
        with patch.object(Mpv, "set", set_property):
            self.assertEqual(self.run_launcher(routes=routes), 0)
        # The failed write is retried locally. Once the new PCM width
        # settles, the replacement load applies the output policy again.
        self.assertEqual(attempts, ["", "", ""])
        self.assertEqual(self.spdif_before_loads(), [RECEIVER.mpv_audio_spdif, ""])
        self.assertEqual(len(self.server.calls("POST", pattern=r"/hls/sessions$")), 2)
        self.assertFalse(any(c[:3] == ["set_property", "aid", "no"] for c in self.mpv.commands()))

    def test_audio_policy_is_reasserted_if_a_timed_out_write_applied(self):
        routes = support.FakeRoutes(RECEIVER)
        original = Mpv.set

        def set_property(mpv, name, value):
            result = original(mpv, name, value)
            if name == "audio-spdif" and value == "":
                routes.current = RECEIVER
                raise MpvError("reply timed out")
            return result

        self.clock.at(4, lambda: setattr(routes, "current", SPEAKERS))
        self.close_at(8)
        with patch.object(Mpv, "set", set_property):
            self.assertEqual(self.run_launcher(routes=routes), 0)
        writes = [c[2] for c in self.mpv.commands() if c[:2] == ["set_property", "audio-spdif"]]
        self.assertEqual(writes, [RECEIVER.mpv_audio_spdif, "", RECEIVER.mpv_audio_spdif])

    def ao_writes(self):
        commands = [c for c in self.mpv.commands() if c[0] != "get_property"]
        return commands, [c[2] for c in commands if c[:2] == ["set_property", "ao"]]

    def test_a_route_that_appears_moves_mpv_onto_pipewire_before_its_codecs(self):
        routes = support.FakeRoutes()
        self.clock.at(4, lambda: setattr(routes, "current", RECEIVER))
        self.close_at(8)
        self.assertEqual(self.run_launcher(routes=routes), 0)
        self.assertFalse([a for a in self.mpv.argv() if a.startswith("--ao")],
                         "no route at launch: mpv keeps its own driver list")
        commands, writes = self.ao_writes()
        self.assertEqual(writes, ["pipewire"])
        self.assertLess(commands.index(["set_property", "ao", "pipewire"]),
                        commands.index(["set_property", "audio-spdif", RECEIVER.mpv_audio_spdif]),
                        "the codec policy reopens on PipeWire, never on a probed driver")

    def test_a_route_that_disappears_returns_mpv_to_its_driver_list(self):
        routes = support.FakeRoutes(RECEIVER)
        self.clock.at(4, lambda: setattr(routes, "current", NO_ROUTE))
        self.close_at(8)
        self.assertEqual(self.run_launcher(routes=routes), 0)
        self.assertIn("--ao=pipewire", self.mpv.argv())
        self.assertEqual(self.ao_writes()[1], [""], "PipeWire gone: pinning it would be silent")

    def test_a_pcm_route_that_appears_moves_mpv_onto_pipewire_alone(self):
        # Both routes decode everything: only the driver differs.
        routes = support.FakeRoutes()
        self.clock.at(4, lambda: setattr(routes, "current", SPEAKERS))
        self.close_at(8)
        self.assertEqual(self.run_launcher(routes=routes), 0)
        self.assertEqual(self.ao_writes()[1], ["pipewire"])

    def test_a_failed_driver_write_is_retried(self):
        routes = support.FakeRoutes()
        attempts = []
        original = Mpv.set

        def set_property(mpv, name, value):
            if name == "ao":
                attempts.append(value)
                if len(attempts) == 1:
                    raise MpvError("brief IPC failure")
            return original(mpv, name, value)

        self.clock.at(4, lambda: setattr(routes, "current", SPEAKERS))
        self.close_at(8)
        with patch.object(Mpv, "set", set_property):
            self.assertEqual(self.run_launcher(routes=routes), 0)
        self.assertEqual(attempts, ["pipewire", "pipewire"])

    def test_an_mpv_without_pipewire_output_is_never_pinned(self):
        self.mpv.state["pipewire_output"] = False
        self.mpv._write_state()
        routes = support.FakeRoutes(SPEAKERS)
        self.clock.at(4, lambda: setattr(routes, "current", RECEIVER))
        self.close_at(8)
        self.assertEqual(self.run_launcher(routes=routes), 0)
        self.assertFalse([a for a in self.mpv.argv() if a.startswith("--ao")])
        self.assertEqual(self.ao_writes()[1], [])

    def test_monitor_stop_failure_still_releases_session_and_token(self):
        class FailingStop(support.FakeRoutes):
            def stop(self):
                raise RuntimeError("monitor stop")

        self.close_at(6)
        with self.assertRaisesRegex(RuntimeError, "monitor stop"):
            self.run_launcher(routes=FailingStop(RECEIVER))
        self.assertTrue(self.server.calls("DELETE", "/api/v1/hls/"))
        self.assertTrue(self.server.revoked)

    def test_hls_follows_output_without_reselecting_audio_or_recreating_session(self):
        # Equal PCM widths and no proven IEC rates keep the server claim
        # unchanged even though mpv can now use the receiver locally.
        routes = support.FakeRoutes(Route("speakers", 8))
        self.mpv.state.setdefault("props", {})["aid"] = 2
        self.mpv._write_state()
        self.clock.at(4, lambda: setattr(routes, "current", RECEIVER))
        self.close_at(8)
        self.assertEqual(self.run_launcher(routes=routes), 0)
        created = self.server.calls("POST", pattern=r"/sessions$")
        self.assertEqual(len(created), 1)
        decided = self.server.calls("POST", pattern=r"/decision$")
        self.assertEqual(len(decided), 1)
        self.assertEqual(created[0]["body"]["caps"], decided[0]["body"]["caps"])
        self.assertEqual(self.spdif_before_loads(), [""])
        commands = [c for c in self.mpv.commands() if c[0] != "get_property"]
        change = commands.index(["set_property", "audio-spdif", RECEIVER.mpv_audio_spdif])
        self.assertFalse(any(c[:2] == ["set_property", "aid"] for c in commands[change + 1:]))



class RouteRenegotiation(LauncherCase):
    """The launcher replaces its session once when a settled route changes its claim."""

    def run_scoped(self, routes):
        with patch("plurx_player.launcher.scoped_cinema", return_value=True):
            return self.run_launcher(routes=routes)

    def burst_to(self, routes, when, final):
        # A receiver handshake: several updates before the route settles.
        for offset, route in ((0, RECEIVER), (0.3, Route("hdmi", 2)), (0.6, final)):
            self.clock.at(when + offset, lambda r=route: setattr(routes, "current", r))

    def test_route_change_replaces_the_session_once_with_the_new_claim(self):
        routes = support.FakeRoutes(SPEAKERS)
        self.burst_to(routes, 4, PROVED)
        self.close_at(14)
        self.assertEqual(self.run_scoped(routes), 0)
        creates = self.server.calls("POST", pattern=r"/hls/sessions$")
        self.assertEqual(len(creates), 2)
        first, second = (c["body"] for c in creates)
        build, dovi = first["caps"]["client"]["build"], first["caps"]["display"]["dolby_vision"]
        self.assertEqual(first["caps"], device_caps(build, native_dovi=dovi, split_truehd=True, route=SPEAKERS))
        self.assertEqual(second["caps"], device_caps(build, native_dovi=dovi, split_truehd=True, route=PROVED))
        self.assertTrue(next(s for s in second["caps"]["audio_sinks"] if s["codec"] == "truehd")["passthrough"])
        # The provisional replacement cannot name its predecessor: the server
        # binds a typed reopen to the predecessor's playback_id.
        self.assertNotEqual(first["playback_id"], second["playback_id"])
        self.assertNotIn("previous_session_id", second)
        self.assertNotIn("reopen_reason", second)
        self.assertEqual(second["start"], 65)
        decisions = self.server.calls("POST", pattern=r"/decision$")
        self.assertEqual(decisions[-1]["body"]["caps"], second["caps"])
        incumbent = self.server.sessions[0]["session_id"]
        self.assertEqual(self.server.calls("DELETE", pattern=r"/hls/[^/]+$")[0]["path"].rsplit("/", 1)[-1],
                         incumbent)
        self.assertEqual(sum(1 for c in self.mpv.commands() if c[0] == "loadfile"), 2)

    def test_eac3_rate_only_changes_replace_the_session_when_the_claim_changes(self):
        def receiver(*rates):
            return Route("hdmi", 8, ["EAC3"], [("eac3", rate) for rate in rates])

        routes = support.FakeRoutes(receiver(48000))
        for when, route in [(4, receiver(192000)), (9, receiver(48000, 192000)), (14, receiver(48000))]:
            self.clock.at(when, lambda r=route: setattr(routes, "current", r))
        self.close_at(20)
        self.assertEqual(self.run_scoped(routes), 0)
        creates = self.server.calls("POST", pattern=r"/hls/sessions$")
        claims = [s["passthrough"] for c in creates for s in c["body"]["caps"]["audio_sinks"]
                  if s["codec"] == "eac3"]
        self.assertEqual(claims, [False, True, False])

    def test_route_reversal_while_deciding_skips_creation(self):
        routes = support.FakeRoutes(SPEAKERS)
        self.burst_to(routes, 4, PROVED)
        self.close_at(14)
        decide = SessionPlayback.decide

        def deciding(player):
            decide(player)
            if player.changing:
                routes.current = SPEAKERS

        with patch.object(SessionPlayback, "decide", deciding):
            self.assertEqual(self.run_scoped(routes), 0)
        self.assertEqual(len(self.server.calls("POST", pattern=r"/decision$")), 2)
        self.assertEqual(len(self.server.sessions), 1)
        self.assertEqual(sum(c[0] == "loadfile" for c in self.mpv.commands()), 1)

    def test_reversed_route_during_create_discards_candidate_before_load(self):
        self.check_reversal("create", 1)

    def test_reversed_route_at_restart_restores_incumbent_without_refusal(self):
        self.check_reversal("restart", 3)

    def check_reversal(self, when, loads):
        routes = support.FakeRoutes(SPEAKERS)
        self.burst_to(routes, 4, PROVED)
        self.close_at(14)
        create = SessionPlayback.create_session
        settle = SessionPlayback.settle_quality
        attempts = []

        def creating(player, position, **options):
            result = create(player, position, **options)
            if player.changing:
                attempts.append(player)
                if when == "create":
                    routes.current = SPEAKERS
            return result

        def settling(player, error=None):
            if when == "restart" and player.pending_quality and not error:
                routes.current = SPEAKERS
            return settle(player, error)

        with patch.object(SessionPlayback, "create_session", creating), patch.object(
                SessionPlayback, "settle_quality", settling):
            self.assertEqual(self.run_scoped(routes), 0)
        self.assertEqual(len(attempts), 1)
        self.assertIsNone(attempts[0].route_refused)
        self.assertEqual(len(self.server.sessions), 2)
        deletes = self.server.calls("DELETE", pattern=r"/hls/[^/]+$")
        self.assertEqual([c["path"].rsplit("/", 1)[-1] for c in deletes],
                         [s["session_id"] for s in reversed(self.server.sessions)])
        self.assertEqual(sum(c[0] == "loadfile" for c in self.mpv.commands()), loads)

    def test_a_refused_replacement_keeps_the_incumbent_and_is_not_retried(self):
        routes = support.FakeRoutes(SPEAKERS)
        self.server.create_status = [200, 503]
        self.burst_to(routes, 4, PROVED)
        self.close_at(14)
        self.assertEqual(self.run_scoped(routes), 0)
        self.assertEqual(len(self.server.calls("POST", pattern=r"/hls/sessions$")), 2)
        self.assertEqual(len(self.server.sessions), 1)
        self.assertEqual(sum(1 for c in self.mpv.commands() if c[0] == "loadfile"), 1)

    def test_unscoped_mpv_refreshes_the_route_without_claiming_scoped_carriers(self):
        routes = support.FakeRoutes(SPEAKERS)
        self.burst_to(routes, 4, PROVED)
        self.close_at(14)
        self.assertEqual(self.run_launcher(routes=routes), 0)
        creates = self.server.calls("POST", pattern=r"/hls/sessions$")
        self.assertEqual(len(creates), 2)
        caps = creates[1]["body"]["caps"]
        self.assertEqual(caps, self.server.calls("POST", pattern=r"/decision$")[-1]["body"]["caps"])
        self.assertNotIn("hls_truehd_sample_entry", caps)
        self.assertNotIn("hls_audio_sample_entries", caps)
        self.assertNotIn("hls_audio_sinks", caps)
        self.assertEqual({s["codec"] for s in caps["audio_sinks"] if s["passthrough"]},
                         {"ac3", "eac3", "dts", "truehd"})
        writes = [c[2] for c in self.mpv.commands() if c[:2] == ["set_property", "audio-spdif"]]
        self.assertEqual(writes[-1], PROVED.mpv_audio_spdif)


if __name__ == "__main__":
    unittest.main()
