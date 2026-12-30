"""Synthetic client protocol events, independent of any renderer implementation."""

import json
import unittest

import support
from plurx_player.wayland_presentation import summarize


def trace(*events):
    return summarize(f"[ 123.456] {{Queue}} {event}\n" for event in events)


def request(feedback, surface=7):
    return (f" -> wp_presentation#3.feedback(wl_surface#{surface}, "
            f"new id wp_presentation_feedback#{feedback})")


def sync(feedback, output=5):
    return f"wp_presentation_feedback#{feedback}.sync_output(wl_output#{output})"


def presented(feedback, ns, flags=7, seq=0):
    return f"wp_presentation_feedback#{feedback}.presented(1, 1, {ns}, 0, 0, {seq}, {flags})"


COMMIT = " -> wl_surface#7.commit()"


class WaylandPresentation(unittest.TestCase):
    def test_hardware_intervals_use_feedback_not_retrace_gaps_or_log_time(self):
        events = []
        timestamp = 0
        for i in range(101):
            timestamp += i * 1000
            events.extend([request(9), COMMIT, sync(9), presented(9, timestamp, seq=i * 3)])
        result = trace(*events)
        row, = result["surfaces"]
        self.assertEqual(row["hardware_completions"], 101)
        self.assertEqual(row["hardware_intervals"], 100)
        self.assertEqual((row["p95_interval_ns"], row["p99_interval_ns"]), (95000, 99000))
        self.assertEqual(row["sync_output_ids"], [5])
        self.assertIn("missed_deadlines", result["unmeasured"])

    def test_duplicate_requests_and_unresolved_updates_are_not_extra_frames(self):
        result = trace(request(8), request(9), COMMIT, sync(8), sync(9),
                       presented(9, 20), presented(8, 20), request(9), COMMIT,
                       "wp_presentation_feedback#9.discarded()", request(8), COMMIT,
                       request(9), COMMIT, sync(9), presented(9, 80))
        row, = result["surfaces"]
        self.assertEqual((row["feedback_commits"], row["presented"]), (4, 2))
        self.assertEqual((row["discarded"], row["unresolved"]), (1, 1))
        self.assertIsNone(row["p95_interval_ns"])

    def test_software_completions_missing_feedback_and_output_changes_break_intervals(self):
        events = []
        for i, flags in enumerate([7, 3, 7, 5, 7, 7, 7, 7]):
            events.extend([request(9), COMMIT])
            if i != 5:
                events.append(sync(9, 6 if i == 7 else 5))
            events.append(presented(9, i * 40, flags))
        events.extend([COMMIT, request(9), COMMIT, sync(9, 6), presented(9, 350)])
        row, = trace(*events)["surfaces"]
        self.assertEqual(row["hardware_intervals"], 0)
        self.assertEqual(row["hardware_completions"], 8)
        self.assertEqual(row["sync_output_ids"], [5, 6])

    def test_client_output_planes_only_count_after_presentation(self):
        events = [
            " -> zwp_linux_buffer_params_v1#17.add(fd 12, 1, 8192, 64, 0, 0)",
            " -> zwp_linux_buffer_params_v1#17.add(fd 11, 0, 0, 128, 2, 23)",
            " -> zwp_linux_buffer_params_v1#17.create_immed(new id wl_buffer#11, 32, 64, 42, 0)",
            request(8), " -> wl_surface#7.attach(wl_buffer#11, 0, 0)", COMMIT,
            " -> wl_buffer#11.destroy()", sync(8), presented(8, 100, 15),
            request(9), " -> wl_surface#7.attach(wl_buffer#11, 0, 0)", COMMIT,
            sync(9), presented(9, 120),
        ]
        result = trace(*(event.replace("#", "@") for event in events))
        row, = result["surfaces"]
        layout, = row["output_dmabufs"]
        self.assertEqual(layout["presented"], 1)
        self.assertEqual(layout["planes"], [
            {"offset": 0, "stride": 128, "modifier": "0x0000000200000017"},
            {"offset": 8192, "stride": 64, "modifier": "0x0000000000000000"}])
        self.assertEqual(row["zero_copy_presentations"], 1)
        self.assertIn("decoder_layer_imports", result["unmeasured"])

    def test_async_buffer_implicit_modifier_and_reused_surface(self):
        result = trace("zwp_linux_buffer_params_v1#8.add(fd 2, 0, 0, 8, 16777215, 4294967295)",
                       "zwp_linux_buffer_params_v1#8.create(2, 2, 42, 0)",
                       "zwp_linux_buffer_params_v1#8.created(new id wl_buffer#9)",
                       request(14), "wl_surface#7.attach(wl_buffer#9, 0, 0)", COMMIT,
                       sync(14), presented(14, 70), "wl_surface#7.destroy()",
                       request(14), COMMIT, sync(14), presented(14, 80))
        first, second = result["surfaces"]
        self.assertIsNone(first["output_dmabufs"][0]["planes"][0]["modifier"])
        self.assertIsNone(second["output_dmabufs"])
        self.assertIsNone(second["p99_interval_ns"])

    def test_absent_and_malformed_feedback_and_private_data(self):
        result = trace(f'xdg_toplevel#13.set_title("{support.TOKEN}")', COMMIT, presented(8, 10))
        self.assertIsNone(result["surfaces"])
        self.assertNotIn(support.TOKEN, json.dumps(result))
        row, = trace(request(9), COMMIT, sync(9), presented(9, 1_000_000_000))["surfaces"]
        self.assertEqual((row["unresolved"], row["presented"]), (1, 0))

    def test_output_release_during_feedback_does_not_join_reused_id(self):
        row, = trace(request(8), COMMIT, sync(8), " -> wl_output#5.release()",
                     presented(8, 100), request(9), COMMIT, sync(9), presented(9, 9100),
                     request(10), COMMIT, sync(10), presented(10, 9300))["surfaces"]
        self.assertEqual(row["hardware_completions"], 3)
        self.assertEqual(row["hardware_intervals"], 1)
        self.assertEqual(row["p99_interval_ns"], 200)

    def test_malformed_feedback_cannot_consume_valid_duplicate(self):
        row, = trace(request(7), COMMIT, sync(7), presented(7, 10),
                     request(8), request(9), COMMIT, sync(8), sync(9),
                     presented(8, 1_000_000_000), presented(9, 40))["surfaces"]
        self.assertEqual((row["presented"], row["unresolved"]), (2, 0))
        self.assertEqual(row["p95_interval_ns"], 30)
