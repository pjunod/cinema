"""Exercise Cinema Setup from launcher to redacted result without hardware."""
import contextlib
import io
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import Mock, patch, call

import support
from plurx_player import launcher, setup_check as checks, setup_guide as guide
from plurx_player.audio_route import Route
from plurx_player.mpv import MpvError, MpvTooOld


class Setup(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.route = Route("private-name", 6, ("EAC3",), (("eac3", 192000),))
        self.routes = support.FakeRoutes(self.route)
        self.deps = launcher.Deps(audio_routes=lambda: self.routes, sleep=Mock(),
                                  config_dir=temp.name, runtime_dir=temp.name,
                                  session_environment=lambda: "", error=self.fail)
        self.mpv = Mock(closed=False)
        self.params = {"format": "floatp", "channel-count": 2, "samplerate": 48000}
        self.props = {"current-ao": "pipewire", "audio-out-params": self.params,
                      "display-names": ["private-screen"]}
        self.mpv.get.side_effect = self.props.get
        self.mpv.events.side_effect = [[{"event": "playback-restart"}],
                                      [{"event": "property-change", "name": "eof-reached", "data": True}]]
        self.mpv_type = self.enter_patch(checks, "Mpv", return_value=self.mpv)
        self.renderer = self.enter_patch(checks, "resolve_renderer", return_value=("cinema", True))

    def enter_patch(self, module, name, **kwargs):
        edit = patch.object(module, name, **kwargs)
        self.addCleanup(edit.stop)
        return edit.start()

    def play(self, check=checks.CHECKS[1], trace=False):
        return checks.play(check, None, self.root, str(self.root), self.deps, trace)

    def test_setup_opens_audio_on_the_driver_playback_uses(self):
        from plurx_player.mpv import audio_driver_for
        with patch.object(checks, "pipewire_output", return_value=True) as probe:
            self.play()
        probe.assert_called_once_with("cinema")
        self.assertEqual(self.mpv_type.call_args.kwargs["audio_driver"],
                         audio_driver_for(self.routes.current, True))

    def test_setup_plays_known_clip_without_handoff_or_implicit_confirmation(self):
        # Select surround, play, skip viewer answer, close results and exit.
        with patch.object(guide, "dialog", side_effect=["1", "", None, None, None]) as dialogs, \
                patch.object(launcher, "Http") as http:
            self.assertEqual(launcher.main(["--mpv", "chosen", "--check-setup"], self.deps), 0)
        http.assert_not_called()
        self.renderer.assert_called_once_with("chosen")
        self.assertEqual(self.mpv_type.call_args.kwargs["config_dir"], str(self.root / "mpv"))
        self.assertIn(call("audio-spdif", "eac3"), self.mpv.set.call_args_list)
        self.assertIn(call("start", "0"), self.mpv.set.call_args_list)
        self.mpv.command.assert_any_call("loadfile", str(checks.MEDIA / "surround.m4a"), "replace")
        self.mpv.quit.assert_called_once()
        self.assertTrue(self.routes.stopped)
        details = str(dialogs.call_args_list[3])
        for item in ["eac3 192000 Hz", "floatp", "2 output channels", "unmeasured", "unanswered"]:
            self.assertIn(item, details)
        self.assertEqual(list(self.root.iterdir()), [])

    def test_setup_cannot_take_a_url(self):
        with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            launcher.parse_args(["--check-setup", "plurx-player://play"])

    def test_only_independent_reading_describes_transmission(self):
        self.params["format"] = "spdif-eac3"
        result = self.play()
        self.assertIn("spdif-eac3", result.player)
        self.assertEqual(result.transmitted, "unmeasured")
        self.assertEqual(result.trace, [])
        with patch.object(guide, "dialog", side_effect=["1", "1", "2", None]):
            self.assertFalse(guide.review(result))
        self.assertEqual(result.viewer, result.check.miss)
        self.assertIn("E-AC-3 (viewer-entered analyzer reading)", result.summary())
        self.assertIn(result.check.advice, result.summary())

    def assert_missing_output(self, file):
        self.mpv.get.side_effect = lambda _: None
        check = next(c for c in checks.CHECKS if c.file == file)
        result = self.play(check, trace=True)
        self.assertEqual(result.player, checks.UNKNOWN)
        self.assertEqual(result.trace, [])
        self.assertIn("No output samples", result.failure)
        with patch.object(guide, "dialog", return_value=None) as dialog:
            self.assertFalse(guide.review(result))
        dialog.assert_called_once()
        self.assertEqual(result.viewer, "unanswered")

    def test_audio_eof_without_output_is_inconclusive(self):
        self.assert_missing_output("stereo.flac")

    def test_video_eof_without_output_is_inconclusive(self):
        self.assert_missing_output("levels.mp4")

    def test_same_format_device_change_invalidates_run_without_exporting_ids(self):
        self.props["audio-device"] = "pipewire/private-first"
        self.deps.sleep.side_effect = lambda _: self.props.update({"audio-device": "pipewire/private-next"})
        result = self.play(trace=True)
        self.assertIn("Output changed", result.failure)
        self.assertNotIn("private", guide.report([result]))
        self.assertEqual(result.viewer, "unanswered")

    def test_transient_device_change_between_samples_invalidates_run(self):
        self.props["audio-device"] = "pipewire/private-first"
        self.mpv.events.side_effect = [
            [{"event": "playback-restart"}],
            [{"event": "property-change", "name": "audio-device", "data": "pipewire/private-next"},
             {"event": "property-change", "name": "audio-device", "data": "pipewire/private-first"},
             {"event": "end-file", "reason": "eof"}]]
        result = self.play()
        self.mpv.command.assert_any_call("observe_property", 2, "audio-device")
        self.assertIn("Output changed", result.failure)
        self.assertNotIn("private", result.summary())

    def test_automatic_device_does_not_prove_continuity(self):
        self.props["audio-device"] = "auto"
        result = self.play()
        self.assertFalse(result.failure)
        self.assertIn("continuity unverified", result.summary())

    def test_route_loss_invalidates_recovered_output_and_allows_retry(self):
        # Equal capabilities after reconnect still belong to a fresh monitor epoch.
        self.deps.sleep.side_effect = lambda _: setattr(
            self.routes, "current", Route("private-name", 6, ("EAC3",), (("eac3", 192000),)))
        result = self.play()
        self.assertIn("Output changed", result.failure)
        self.assertEqual(self.routes.current, self.route)
        with patch.object(guide, "dialog", return_value="0") as dialog:
            self.assertTrue(guide.review(result))
        self.assertEqual(dialog.call_count, 1)
        self.assertEqual(result.viewer, "unanswered")
        self.mpv.quit.assert_called_once()

    def test_ipc_failure_releases_resources_and_excludes_raw_errors(self):
        self.mpv.command.side_effect = MpvError("file:///private-name")
        result = self.play()
        self.assertTrue(result.failure)
        self.assertNotIn("private-name", result.summary())
        self.assertTrue(self.routes.stopped)
        self.mpv.quit.assert_called_once()

    def test_an_mpv_too_old_says_its_release_but_not_its_path(self):
        self.mpv.start.side_effect = MpvTooOld("/home/private-name/bin/mpv is mpv 0.35.1; ...", (0, 35))
        result = self.play()
        self.assertIn("This mpv is 0.35; Cinema needs mpv 0.36 or newer", result.failure)
        self.assertNotIn("private-name", result.summary())
        self.assertTrue(self.routes.stopped)
        self.mpv.quit.assert_called_once()

    def test_native_metadata_and_layer_facts_do_not_answer_the_pattern(self):
        native = {"active": True, "enhancement-layer-composed": True, "enhancement-layer-nlq-active": True}
        self.props.update({"current-vo": "gpu-next", "native-dovi-target-state": native,
                           "video-params": {"colormatrix": "dolbyvision"},
                           "video-target-params": {"gamma": "pq", "primaries": "bt.2020"}})
        self.assertNotIn("residual enabled", checks.output(self.mpv, False))
        native["generation"] = 9
        result = self.play(checks.CHECKS[-1])
        self.assertIn("residual enabled", result.player)
        self.assertIn("RPU metadata", result.summary())
        self.assertEqual(result.viewer, "unanswered")
        self.assertEqual(result.transmitted, "unmeasured")
        native["active"] = False
        self.assertNotIn("layer composed", checks.output(self.mpv, False))
        native["physical-mapped"] = False
        details = checks.output(self.mpv, False)
        self.assertIn("physical mapping skipped", details)
        self.assertIn("layer composed", details)
        self.assertIn("residual enabled", details)
        self.assertNotIn("native DV active", details)
        self.props["video-params"] = {}
        self.assertNotIn("layer composed", checks.output(self.mpv, False))

    def test_trace_is_opt_in_and_preview_export_uses_only_redacted_fields(self):
        self.props["current-ao"] = "private-backend"
        self.mpv.events.side_effect = [[{"event": "playback-restart"}], [], [{"event": "end-file", "reason": "eof"}]]
        self.deps.sleep.side_effect = lambda _: self.params.update(format="private-format")
        result = self.play(trace=True)
        self.assertEqual(len(result.trace), 2)
        dest = self.root / "report.txt"
        with patch.object(guide, "dialog", return_value=None):
            guide.preview([result])
        self.assertFalse(dest.exists())
        with patch.object(guide, "dialog", side_effect=["", str(dest)]) as dialog:
            guide.preview([result])
        text = dest.read_text()
        self.assertEqual(text.strip(), dialog.call_args_list[0].kwargs["input_text"])
        self.assertNotIn("private", text)
        self.assertEqual(dest.stat().st_mode & 0o777, 0o600)
        with patch.object(guide, "dialog", side_effect=["", str(dest), ""]):
            guide.preview([])
        self.assertEqual(dest.read_text(), text)

    def test_profile_reset_preserves_other_displays_and_account(self):
        path = self.root / "display-measurements.json"
        trust = self.root / "servers.json"
        trust.write_text("{}")
        for name in ("Lounge", "Office"):
            with patch.object(guide, "dialog", side_effect=["0", name, "130|0.02|Rec.709|Projector"]):
                guide.profiles(path)
        with patch.object(guide, "dialog", side_effect=["1", "1", ""]):
            guide.profiles(path)
        self.assertEqual(json.loads(path.read_text()), {
            "Office": {"peak_nits": 130, "black_nits": 0.02, "gamut": "Rec.709", "mode": "Projector"}})
        self.assertEqual(trust.read_text(), "{}")
        for peak, black in [("nan", "1"), ("inf", "1"), ("10", "10"), ("100", "-1")]:
            with self.assertRaises(ValueError):
                guide.measurements(peak, black, "Rec.709", "Display")

    def test_desktop_entry_and_complete_clip_set(self):
        self.assertIn("Exec=/usr/bin/plurx-player --check-setup",
                      (Path(support.PACKAGE_ROOT) / "plurx-setup.desktop").read_text())
        self.assertEqual({c.file for c in checks.CHECKS}, {p.name for p in checks.MEDIA.iterdir()})
        for check in checks.CHECKS:
            self.assertGreater((checks.MEDIA / check.file).stat().st_size, 1024)
