"""The television route's pieces: probe, command line, key forwarding, the
saved choice and Cinema's menu message (tv_route.py, control_window.py).

The display tools are stand-in scripts here; their own behaviour is tested
in the display-stack project (rog_hdr_dv tests/test_dv_hdmi_*.py).
"""

import json
import os
from pathlib import Path
import sys
import tempfile
import unittest
from unittest import mock

from plurx_player import tv_route
from plurx_player.cinema import Preferences
from plurx_player.control_window import mpv_key
from plurx_player.playback import Playback

PAYLOAD = "46d00003" + "00" * 23
LLDV_RGB = {"status": 1, "block_version": 2, "standard": False, "low_latency": True, "low_latency_444": True,
            "low_latency_444_bits": 10, "yuv422_12bit": True, "global_dimming": False, "min_nits": 0.005,
            "max_nits": 1000.0, "xy": [0.68, 0.32, 0.265, 0.69, 0.15, 0.06, 0.3127, 0.329],
            "luminance_source": "block", "xy_source": "block"}


class ProbeTests(unittest.TestCase):
    def setUp(self):
        self.dir = tempfile.mkdtemp(prefix="tvroute")
        self.bin = Path(self.dir, "bin")
        self.bin.mkdir()
        self.sysfs = Path(self.dir, "sys")
        self.sysfs.mkdir()
        # As at the desktop: Mutter offers no connector until one is marked
        # for lease, so the candidates come from the monitors.
        self.status = {"lease_devices": [[]], "saved_configuration": False,
                       "monitors": {"eDP-1": {"desktop": True, "for_lease": False},
                                    "HDMI-1": {"desktop": True, "for_lease": False}}}
        self.sink = dict(LLDV_RGB)
        self.output = "pass"  # dv-hdmi-output --check: the driver has 4:2:2
        self.options = "--drm-lease-fd\n--drm-vsif-metadata\n--drm-hdr-metadata\n"
        self.edid("HDMI-1")

    def tearDown(self):
        import shutil
        shutil.rmtree(self.dir, ignore_errors=True)

    def edid(self, connector, data=b"\0" * 256, card="card1"):
        # The kernel's HDMI-A-1 is HDMI-1 to GNOME, whose names the rest uses.
        kernel = connector.replace("HDMI-", "HDMI-A-")
        Path(self.sysfs, f"{card}-{kernel}").mkdir()
        Path(self.sysfs, f"{card}-{kernel}", "edid").write_bytes(data)

    def script(self, name, body):
        path = self.bin / name
        path.write_text(f"#!{sys.executable}\nimport sys\n{body}\n")
        path.chmod(0o755)
        return str(path)

    def probe(self, preferred=None, controls=True):
        self.script("dv-hdmi-lease", f"print({json.dumps(json.dumps(self.status))})")
        self.script("dv-sink-json", f"print({json.dumps(json.dumps(self.sink))})")
        self.script("dv-vsif", f"print({PAYLOAD!r})")
        self.script("dv-hdmi-reset", "pass")
        if self.output is not None:
            self.script("dv-hdmi-output", self.output)
        mpv = self.script("mpv", f"print({self.options!r})")
        return tv_route.probe(mpv, dict(os.environ), preferred,
                              which=lambda name: str(self.bin / name) if (self.bin / name).exists() else None,
                              edid_glob=str(self.sysfs / "card*-{connector}" / "edid"),
                              controls=lambda env: controls)

    def test_a_low_latency_rgb_sink_on_an_offered_connector_is_a_route(self):
        found = self.probe()
        self.assertIsNone(found.reason)
        self.assertEqual(found.route.connector, "HDMI-1")
        self.assertEqual(found.route.max_nits, 1000.0)
        self.assertEqual(found.route.payload, PAYLOAD)
        self.assertTrue(found.route.reset.endswith("dv-hdmi-reset"))

    def test_a_sink_that_takes_only_yuv422_is_a_route_through_the_output_tool(self):
        self.sink.update(low_latency_444=False, low_latency_444_bits=0)
        self.output = 'sys.exit(sys.argv[1:] != ["--check", "HDMI-A-1", "YCbCr422", "10"])'
        found = self.probe()
        self.assertIsNone(found.reason)
        self.assertTrue(found.route.output.endswith("/dv-hdmi-output"))

    def test_an_rgb_sink_needs_neither_the_output_tool_nor_the_driver_property(self):
        for self.output in ("sys.exit(69)", None):
            (self.bin / "dv-hdmi-output").unlink(missing_ok=True)
            self.assertIsNone(self.probe().route.output)

    def test_each_missing_piece_has_its_own_reason(self):
        cases = [
            ("tools", lambda: (self.bin / "dv-vsif").unlink(), "not installed (dv-vsif)"),
            ("renderer", lambda: setattr(self, "options", "--vo\n"), "cannot drive a leased"),
            ("lease", lambda: self.status.update(lease_devices=[], lease_error="no wp_drm_lease_device_v1"),
             "offers no DRM lease"),
            ("alone", lambda: self.status["monitors"].pop("eDP-1"), "No external display"),
            ("laptop only", lambda: self.status["monitors"].pop("HDMI-1"), "No external display"),
            ("dolby", lambda: self.sink.update(status=0), "does not advertise Dolby Vision"),
            ("tv-led", lambda: self.sink.update(low_latency=False), "only TV-led"),
            ("4:2:2 driver", lambda: (self.sink.update(low_latency_444=False), setattr(self, "output", "sys.exit(69)")),
             "a newer NVIDIA driver"),
            ("4:2:2 tools", lambda: (self.sink.update(low_latency_444=False), setattr(self, "output", None)),
             "newer display tools (dv-hdmi-output)"),
            ("peak", lambda: self.sink.update(max_nits=0), "no usable peak"),
        ]
        for name, breaks, reason in cases:
            with self.subTest(name):
                self.setUp()
                if name == "tools":
                    self.probe()  # writes the scripts
                    breaks()
                    found = tv_route.probe(str(self.bin / "mpv"), dict(os.environ),
                                           which=lambda n: str(self.bin / n) if (self.bin / n).exists() else None,
                                           controls=lambda env: True)
                else:
                    breaks()
                    found = self.probe()
                self.assertIsNone(found.route)
                self.assertIn(reason, found.reason)

    def test_an_edid_attribute_reporting_size_zero_is_still_read(self):
        # The kernel's edid sysfs attribute stats as 0 bytes whatever it holds.
        with mock.patch("os.path.getsize", return_value=0):
            self.assertIsNotNone(self.probe().route)

    def test_a_second_card_with_the_same_connector_name_counts_only_with_a_display(self):
        self.edid("HDMI-1", b"", card="card0")
        self.assertIsNotNone(self.probe().route)
        Path(self.sysfs, "card0-HDMI-A-1", "edid").write_bytes(b"\0" * 256)
        self.assertIn("More than one graphics card", self.probe().reason)

    def test_no_control_window_means_no_route(self):
        found = self.probe(controls=False)
        self.assertIsNone(found.route)
        self.assertIn("GTK 4", found.reason)

    def test_the_remembered_connector_is_preferred_and_one_without_edid_is_skipped(self):
        for name in ("DP-2", "HDMI-2"):
            self.status["monitors"][name] = {"desktop": True, "for_lease": False}
        self.edid("HDMI-2")
        self.assertEqual(self.probe().route.connector, "HDMI-1")  # DP-2 has no EDID
        self.assertEqual(self.probe("HDMI-2").route.connector, "HDMI-2")
        self.assertEqual(self.probe("HDMI-9").route.connector, "HDMI-1")


class WrapTests(unittest.TestCase):
    def test_a_yuv422_route_sets_the_output_before_mpv_and_nothing_else_differs(self):
        desktop = ["/usr/bin/mpv", "--idle=yes", "--vo=gpu-next"]
        rgb = tv_route.TvRoute("HDMI-A-1", 578.31, PAYLOAD, "/l", "/r")
        yuv = tv_route.TvRoute("HDMI-A-1", 578.31, PAYLOAD, "/l", "/r", "/usr/bin/dv-hdmi-output")
        plain, wrapped = tv_route.wrap(desktop, rgb), tv_route.wrap(desktop, yuv)
        at = plain.index("--") + 1
        self.assertEqual(wrapped[at:at + 5],
                         ["/usr/bin/dv-hdmi-output", "{lease_fd}", "YCbCr422", "10", "/usr/bin/mpv"])
        self.assertEqual(wrapped[:at] + wrapped[at + 4:], plain)

    def test_the_desktop_video_arguments_become_the_leased_ones(self):
        route = tv_route.TvRoute("HDMI-A-1", 1499.5, PAYLOAD, "/usr/bin/dv-hdmi-lease", "/usr/bin/dv-hdmi-reset")
        desktop = ["/usr/bin/mpv", "--idle=yes", "--force-window=yes", "--input-ipc-server=/run/s",
                   "--vo=gpu-next", "--gpu-api=vulkan", "--hwdec=auto-safe", "--target-colorspace-hint=yes",
                   "--osc=no"]
        args = tv_route.wrap(desktop, route)
        self.assertEqual(args[:7], ["/usr/bin/dv-hdmi-lease", "run", "--connector", "HDMI-A-1",
                                    "--reset-command", "/usr/bin/dv-hdmi-reset {lease_fd}", "--"])
        spaced = tv_route.wrap(desktop, tv_route.TvRoute("HDMI-A-1", 1000, PAYLOAD, "/l", "/home/a b/dv-hdmi-reset"))
        self.assertEqual(spaced[5], "'/home/a b/dv-hdmi-reset' {lease_fd}")
        mpv = args[7:]
        self.assertEqual(mpv[0], "/usr/bin/mpv")
        self.assertEqual([a for a in mpv if a.startswith(("--vo=", "--gpu-api=", "--gpu-context="))],
                         ["--vo=gpu-next", "--gpu-api=opengl", "--gpu-context=drm"])
        for option in ("--drm-lease-fd={lease_fd}", f"--drm-vsif-metadata={PAYLOAD}", "--drm-hdr-metadata=no",
                       "--target-prim=bt.2020", "--target-trc=pq", "--target-peak=1499.5",
                       "--input-ipc-server=/run/s", "--hwdec=auto-safe", "--force-window=immediate", "--osc=no"):
            self.assertIn(option, mpv)
        self.assertNotIn("--force-window=yes", mpv)
        self.assertNotIn("--target-colorspace-hint=yes", mpv)


class RestoreTests(unittest.TestCase):
    def test_restore_runs_only_when_the_helper_is_installed(self):
        logs = []
        with mock.patch.object(tv_route, "_run") as run:
            tv_route.restore_stale({}, logs.append, which=lambda name: None)
            run.assert_not_called()
            run.return_value = mock.Mock(returncode=75)
            tv_route.restore_stale({}, logs.append, which=lambda name: "/usr/bin/" + name)
            run.assert_called_once_with(["/usr/bin/dv-hdmi-lease", "restore"], {}, timeout=15)
        self.assertIn("exited 75", logs[0])


class KeyTests(unittest.TestCase):
    def test_keys_reach_cinema_by_mpv_name(self):
        self.assertEqual(mpv_key("space", " "), "SPACE")
        self.assertEqual(mpv_key("Return", "\r"), "ENTER")
        self.assertEqual(mpv_key("Left", ""), "LEFT")
        self.assertEqual(mpv_key("Escape", "\x1b"), "ESC")
        self.assertEqual(mpv_key("f", "f"), "f")
        self.assertEqual(mpv_key("F", "F", shift=True), "F")
        self.assertEqual(mpv_key("Right", "", shift=True), "Shift+RIGHT")
        self.assertEqual(mpv_key("q", "q", ctrl=True), "Ctrl+q")
        self.assertEqual(mpv_key("numbersign", "#"), "SHARP")
        self.assertEqual(mpv_key("AudioPlay", ""), "PLAYPAUSE")
        self.assertEqual(mpv_key("F11", ""), "F11")

    def test_modifiers_alone_and_unknown_keys_are_ignored(self):
        self.assertIsNone(mpv_key("Shift_L", ""))
        self.assertIsNone(mpv_key("Control_R", ""))
        self.assertIsNone(mpv_key("XF86Unknown", ""))
        self.assertIsNone(mpv_key(None, ""))


class PreferenceTests(unittest.TestCase):
    def test_picture_output_and_autoplay_are_saved_together(self):
        with tempfile.TemporaryDirectory() as root:
            prefs = Preferences(root)
            self.assertEqual((prefs.picture_output, prefs.tv_connector), ("desktop", None))
            prefs.set_picture_output("tv", "HDMI-A-1")
            prefs.set_autoplay(False)
            again = Preferences(root)
            self.assertEqual((again.picture_output, again.tv_connector, again.autoplay_next),
                             ("tv", "HDMI-A-1", False))
            again.set_picture_output("desktop")
            self.assertEqual(Preferences(root).tv_connector, "HDMI-A-1")
            with self.assertRaises(ValueError):
                again.set_picture_output("projector")
            Path(root, "playback.json").write_text('{"picture_output": "projector", "tv_connector": 5}')
            self.assertEqual((Preferences(root).picture_output, Preferences(root).tv_connector), ("desktop", None))


class MenuTests(unittest.TestCase):
    def player(self, picture, root):
        mpv, http = mock.Mock(closed=False), mock.Mock()
        return Playback(http, mpv, {"file_id": 1, "item_id": 2}, {}, lambda: 0, lambda _: None,
                        preferences=Preferences(root), picture=picture)

    def test_choosing_the_television_is_saved_for_the_next_start(self):
        with tempfile.TemporaryDirectory() as root:
            player = self.player({"active": "desktop", "connector": "HDMI-A-1", "reason": None,
                                  "fallback": None}, root)
            player.cinema_action(["cinema-output", "tv"])
            self.assertEqual(Preferences(root).picture_output, "tv")
            self.assertEqual(Preferences(root).tv_connector, "HDMI-A-1")
            self.assertEqual(player.picture_chrome()["chosen"], "tv")
            self.assertEqual(player.picture_chrome()["active"], "desktop")
            player.cinema_action(["cinema-output", "desktop"])
            self.assertEqual(Preferences(root).picture_output, "desktop")

    def test_an_unavailable_television_cannot_be_chosen(self):
        with tempfile.TemporaryDirectory() as root:
            player = self.player({"active": "desktop", "connector": None,
                                  "reason": "No television output is offered for lease", "fallback": None}, root)
            player.cinema_action(["cinema-output", "tv"])
            self.assertEqual(Preferences(root).picture_output, "desktop")
            self.assertEqual(player.chrome_error, "No television output is offered for lease")


if __name__ == "__main__":
    unittest.main()
