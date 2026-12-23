"""Presentation evidence from synthetic mpv replies and Linux procfs records."""

import io
import json
import socket
import sys
from pathlib import Path
import tempfile
import unittest
from unittest import mock

import support
from plurx_player import presentation as probe


def replies(before=None, after=None, event="tick"):
    lines = [{"event": event, "data": support.TOKEN}]
    for i, name in enumerate(probe.PROPERTIES, 1):
        if name == probe.CONTROLS:
            lines.append({"request_id": i, "error": "success", "data": before if i == 1 else after})
        else:
            lines.append({"request_id": i, "error": "property unavailable", "data": support.TOKEN})
    return io.BytesIO(b"".join(json.dumps(line).encode() + b"\n" for line in lines))


class Presentation(unittest.TestCase):
    def test_pass_percentiles_are_neither_flips_nor_frame_times(self):
        fresh = {"desc": support.TOKEN, "count": 100, "samples": list(range(100, 0, -1)), "last": 1}
        redraw = {"count": 2, "samples": [250, 10], "last": 10}
        result = probe.observations({"vo-passes": {"fresh": [fresh, {"count": 0, "samples": []}],
                                                  "redraw": [redraw]},
                                     "frame-drop-count": 0, "decoder-frame-drop-count": 3,
                                     "display-sync-active": True, "vo-delayed-frame-count": 4,
                                     "mistimed-frame-count": 1, "paused-for-cache": True})
        history = result["vo_pass_history"]
        self.assertEqual(history["fresh"], [{"samples": 100, "last_ns": 1, "p95_ns": 95, "p99_ns": 99}, None])
        self.assertEqual(history["redraw"], [{"samples": 2, "last_ns": 10, "p95_ns": 250, "p99_ns": 250}])
        self.assertEqual((result["vo_drops"], result["decoder_drops"]), (0, 3))
        self.assertEqual((result["estimated_delayed"], result["sync_mistimed"]), (4, 1))
        self.assertIs(result["paused_for_cache"], True)
        self.assertTrue({"flips", "missed_refreshes", "gpu_frame_time", "presented_frame_time"}
                        .issubset(result["unmeasured"]))
        self.assertNotIn(support.TOKEN, json.dumps(result))

    def test_missing_or_invalid_evidence_never_becomes_zero(self):
        result = probe.observations({
            "display-sync-active": False, "estimated-display-fps": 60, "display-fps": float("inf"),
            "vo-delayed-frame-count": 0, "mistimed-frame-count": 0, "frame-drop-count": -1,
            "decoder-frame-drop-count": False, "paused-for-cache": 0,
            "display-names": ["https://example.invalid/" + support.TOKEN],
            "vo-passes": {"fresh": [{"count": 1, "samples": [False]}, {"count": 2, "samples": [1]},
                                    {"count": 1, "samples": [-1]}], "redraw": []},
        })
        for key in ("estimated_display_hz", "display_hz", "estimated_delayed", "sync_mistimed",
                    "vo_drops", "decoder_drops", "paused_for_cache", "outputs", "el_composed"):
            self.assertIsNone(result[key], key)
        self.assertEqual(result["vo_pass_history"], {"fresh": [None, None, None], "redraw": None})

    def test_native_composition_and_interop_do_not_prove_imports(self):
        native = {"generation": 4, "active": True, "enhancement-layer-composed": True,
                  "enhancement-layer-nlq-active": False}
        props = {"native-dovi-target-state": native, "current-vo": "gpu-next", "hwdec-current": "vaapi",
                 "hwdec-interop": "vaapi,vulkan", "display-names": ["DP-2", "HDMI-A-1"]}
        result = probe.observations(props)
        self.assertEqual(result["outputs"], ["DP-2", "HDMI-A-1"])
        self.assertEqual(result["loaded_interop"], "vaapi,vulkan")
        self.assertEqual((result["el_composed"], result["el_nlq_active"]), (True, False))
        self.assertTrue({"base_direct_import", "enhancement_direct_import", "composition_count",
                         "decoder_device", "renderer_device"}.issubset(result["unmeasured"]))
        native["enhancement-layer-composed"] = False
        self.assertIsNone(probe.observations(props)["el_nlq_active"])
        self.assertIs(probe.observations(props)["el_composed"], False)
        native["active"] = False
        self.assertIsNone(probe.observations(props)["el_composed"])
        native.update(active=True, generation=True)
        self.assertIsNone(probe.observations(props)["el_composed"])

    def test_reconstruction_without_physical_mapping(self):
        native = {"active": False, "generation": 0, "enhancement-layer-composed": True,
                  "enhancement-layer-nlq-active": True, "physical-mapped": False}
        props = {"native-dovi-target-state": native}
        result = probe.observations(props)
        self.assertIs(result["physical_mapped"], False)
        self.assertIs(result["el_composed"], True)
        self.assertIs(result["el_nlq_active"], True)
        for invalid in (0, None, "false", True):
            native["physical-mapped"] = invalid
            self.assertIsNone(probe.observations(props)["el_composed"])
        native.update({"physical-mapped": True, "active": True, "enhancement-layer-composed": False})
        result = probe.observations(props)
        self.assertIs(result["physical_mapped"], True)
        self.assertIs(result["el_composed"], False)
        self.assertIsNone(result["el_nlq_active"])

    def test_renderer_import_paths_and_counters_are_reported_as_read(self):
        state = {"generation": 3, "renders": 900, "composed-fresh": 400, "composed-reused": 380,
                 "base-path": "hwdec", "base-hwdec": "vaapi", "base-source-format": "vaapi",
                 "base-source-subformat": "p010", "base-acquired": True,
                 "base-mapped-format": "p010", "base-width": 3840, "base-height": 2160,
                 "enhancement-path": "upload", "enhancement-source-format": "yuv420p10",
                 "enhancement-mapped-format": "yuv420p10", "enhancement-width": 1920,
                 "enhancement-height": 1080, "enhancement-hwdec": "vaapi"}
        result = probe.observations({"native-dovi-import-state": state})
        layers = result["renderer_import"]
        self.assertEqual((layers["generation"], layers["renders"], layers["composed_fresh"],
                          layers["composed_reused"]), (3, 900, 400, 380))
        self.assertEqual(layers["base"], {"path": "hwdec", "hwdec": "vaapi", "acquired": True, "source_format": "vaapi",
                                          "source_subformat": "p010", "mapped_format": "p010", "width": 3840, "height": 2160})
        self.assertIsNone(layers["enhancement"]["hwdec"])  # only a hwdec path names an interop
        # An attached hwdec enhancement layer the renderer never acquired says so.
        unused = dict(state, **{"enhancement-path": "hwdec", "enhancement-acquired": False})
        unused = probe.observations({"native-dovi-import-state": unused})["renderer_import"]
        self.assertIs(unused["enhancement"]["acquired"], False)
        # A failed enhancement-layer setup keeps what the decoder delivered, nothing mapped.
        state.update({"enhancement-path": "failed", "enhancement-source-format": "vaapi"})
        failed = probe.observations({"native-dovi-import-state": state})["renderer_import"]["enhancement"]
        self.assertEqual(failed, {"path": "failed", "hwdec": None, "acquired": None, "source_format": "vaapi",
                                  "source_subformat": None, "mapped_format": None,
                                  "width": None, "height": None})
        self.assertNotIn("composition_count", result["unmeasured"])
        # A mapping path never stands in for a direct import.
        self.assertTrue({"base_direct_import", "enhancement_direct_import", "plane_layouts",
                         "modifiers"}.issubset(result["unmeasured"]))

    def test_missing_renderer_import_evidence_stays_unmeasured(self):
        for state in (None, {}, {"generation": -1}, {"generation": True, "renders": 1}):
            result = probe.observations({"native-dovi-import-state": state})
            self.assertIsNone(result["renderer_import"])
            self.assertIn("composition_count", result["unmeasured"])
        layers = probe.observations({"native-dovi-import-state": {
            "generation": 1, "renders": 5, "composed-fresh": -1, "base-path": "copy",
            "enhancement-path": "none", "enhancement-width": 1920}})
        imported = layers["renderer_import"]
        self.assertIsNone(imported["composed_fresh"])
        self.assertIsNone(imported["base"])
        self.assertEqual(imported["enhancement"], {"path": "none", "hwdec": None, "acquired": None, "source_format": None,
                                                   "source_subformat": None, "mapped_format": None, "width": None, "height": None})
        self.assertIn("composition_count", layers["unmeasured"])

    def test_read_only_batch_with_no_session_or_media_metadata(self):
        state = {"shown": False, "transition": 2}
        sock = mock.Mock()
        order = []
        sock.sendall.side_effect = lambda data: order.append("batch")
        with mock.patch.object(probe, "process_stats", side_effect=lambda _: order.append("proc") or {}):
            result = probe._sample(sock, replies(state, state), None)
        self.assertEqual(order, ["batch", "proc", "batch"])
        self.assertIs(result["controls_shown"], False)
        self.assertNotIn(support.TOKEN, json.dumps(result))
        batch, fence = sock.sendall.call_args_list
        self.assertEqual(json.loads(fence.args[0])["command"], ["get_property", probe.CONTROLS])
        commands = [json.loads(line)["command"] for call in (batch, fence)
                    for line in call.args[0].splitlines()]
        self.assertEqual(commands, [["get_property", name] for name in probe.PROPERTIES])
        self.assertEqual(sum(name == "vo-passes" for _, name in commands), 1)
        self.assertFalse({"path", "filename", "http-header-fields", "user-data/cinema", "perf-info"}
                         .intersection(probe.PROPERTIES))

    def test_transitions_and_interrupted_snapshots(self):
        state = {"shown": True, "transition": 1}
        for after in (None, {"shown": False, "transition": 2}, {"shown": True, "transition": 3}):
            self.assertIsNone(probe._sample(mock.Mock(), replies(state, after), None)["controls_shown"])
        for stream in (replies(event="end-file"), replies(event="seek"), io.BytesIO(b"{}"),
                       io.BytesIO(b'{"request_id": 999}\n')):
            with self.assertRaises(ValueError):
                probe._sample(mock.Mock(), stream, None)

    def test_linux_client_identity_and_memory_units(self):
        with tempfile.TemporaryDirectory() as directory:
            proc = Path(directory)
            self.assertEqual(probe.process_stats(proc), {"rss_kib": None, "drm_clients": None})
            (proc / "status").write_text("VmRSS:\t  27042 kB\n")
            (proc / "fd").mkdir()
            (proc / "fdinfo").mkdir()
            for fd, slot in (("6", "01"), ("8", "01"), ("9", "05")):
                (proc / "fd" / fd).symlink_to("/dev/dri/renderD128")
                (proc / "fdinfo" / fd).write_text(
                    f"drm-driver:\ttest\ndrm-pdev: 0000:{slot}:00.0\ndrm-client-id: 10\n"
                    "drm-engine-render: 6000 ns\ndrm-engine-capacity-render: 2\ndrm-engine-video: 0 ns\n"
                    "drm-resident-local: 4 MiB\ndrm-resident-system: 8 KiB\ndrm-resident-vram: 19\n"
                    "drm-client-name: " + support.TOKEN)
            stats = probe.process_stats(proc)
        self.assertEqual(stats["rss_kib"], 27042)
        self.assertCountEqual([r["pci"] for r in stats["drm_clients"]], ["0000:01:00.0", "0000:05:00.0"])
        for record in stats["drm_clients"]:
            self.assertEqual(record["engine_busy_ns"], {"render": 6000, "video": 0})
            self.assertEqual(record["resident_bytes"], {"local": 4194304, "system": 8192, "vram": 19})
        self.assertNotIn(support.TOKEN, json.dumps(stats))

    def test_device_power_is_optional_and_never_summed_per_client(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            device = root / "0000:01:00.0"
            sensors = device / "hwmon/hwmon4"
            sensors.mkdir(parents=True)
            (device / "power").mkdir()
            (device / "driver/module").mkdir(parents=True)
            (device / "driver/module/version").write_text("123.4\n")
            (sensors / "power1_input").write_text("0\n")
            (sensors / "power1_average").write_text("8734000\n")
            (sensors / "power1_average_interval").write_text("3000\n")
            (sensors / "power2_input").write_text("unavailable\n")
            clients = [{"pci": device.name}, {"pci": device.name}, {"pci": None}]
            status = device / "power/runtime_status"
            self.assertIsNone(probe.device_stats(clients, root)[0]["device_power_uw"])
            status.write_text("suspended\n")
            self.assertIsNone(probe.device_stats(clients, root)[0]["device_power_uw"])
            status.write_text("active\n")
            record, = probe.device_stats(clients, root)
        self.assertEqual(record["driver_module_version"], "123.4")
        self.assertEqual(record["device_power_uw"], {"hwmon4/power1_input": 0,
                                                      "hwmon4/power1_average": 8734000})

    def test_linux_peer_credentials_observe_live_process_memory(self):
        # Socket pair avoids a filesystem pathname limit on long build paths.
        client, server = socket.socketpair()
        with client, server, mock.patch.object(probe.socket, "socket") as factory:
            connected = factory.return_value.__enter__.return_value
            connected.getsockopt.side_effect = client.getsockopt
            connected.makefile.side_effect = client.makefile
            connected.sendall.side_effect = client.sendall
            server.sendall(replies().getvalue())
            result = probe.snapshot("connected")
        if sys.platform.startswith("linux"):
            self.assertGreater(result["rss_kib"], 0)
            self.assertTrue(result["kernel_release"])
        else:
            self.assertIsNone(result["rss_kib"])
        self.assertGreater(result["sample_duration_ns"], 0)
