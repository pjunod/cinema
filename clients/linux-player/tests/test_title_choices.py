"""Linux title identity, track remapping and local preference boundaries."""
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import support
from plurx_player.cinema import Preferences
from plurx_player.title_choices import (TitleChoices, embedded_ids, output_menu, quality_menu, resolve_track,
                                        source_index, title_key, track_ref)


class TitlePolicy(unittest.TestCase):
    def test_no_shared_bucket_for_unknown_or_changed_identity(self):
        identity = ["https://media1", {"id": 4}, 10, 20, 0, ["monitor", "projector"], "receiver"]
        key = title_key(*identity)
        for i, other in enumerate(["https://media2", {"id": 3}, 12, 21, 1, ["monitor"], "headphones"]):
            changed = identity.copy()
            changed[i] = other
            self.assertNotEqual(key, title_key(*changed))
            changed[i] = None
            self.assertIsNone(title_key(*changed))
        identity[5].reverse()
        self.assertEqual(key, title_key(*identity))

    def test_atomic_private_record_ignores_global_quality_and_corrupt_fields(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "playback.json").write_text('{"quality":"720","autoplay_next":false}')
            self.assertFalse(Preferences(root).autoplay_next)
            choices = TitleChoices(root, "fixture")
            self.assertEqual(choices.values, {})
            choices.save(audio=track_ref({"index": 1, "language": "fr-CA", "title": support.TOKEN}),
                         zoom=0.5, audio_delay=0.2, quality="720", url=support.TOKEN)
            self.assertNotIn(support.TOKEN, choices.path.read_text())
            self.assertEqual(choices.path.stat().st_mode & 0o077, 0)
            with patch("plurx_player.cinema.os.replace", side_effect=OSError):
                with self.assertRaises(OSError):
                    choices.save(quality="1080")
            self.assertEqual(TitleChoices(root, "fixture").values, choices.values)
            choices.path.write_text(json.dumps({"zoom": 100, "sub_delay": True, "quality": "bad", "audio": []}))
            self.assertEqual(TitleChoices(root, "fixture").values, {})
            choices.path.write_text("{")
            self.assertEqual(TitleChoices(root, "fixture").values, {})

    def test_regional_script_and_programme_survive_index_moves(self):
        for language, other in (("zh_Hant", "zh-Hans"), ("pt-BR", "pt-PT")):
            ref = track_ref({"index": 0, "language": language})
            tracks = [{"index": 0, "language": other}, {"index": 1, "language": language, "title": "Commentary"},
                      {"index": 2, "language": language.lower().replace("_", "-")}]
            self.assertEqual(resolve_track(ref, tracks), 2)
            self.assertIsNone(resolve_track(ref, tracks[:2]))
            self.assertIsNone(resolve_track(ref, tracks + [{"index": 3, "language": language}]))
        self.assertEqual(resolve_track(-1, []), -1)

    def test_local_track_ids_are_never_library_indexes(self):
        decision = support.transcode_decision()
        tracks = [{"type": "audio", "id": 8}, {"type": "audio", "id": 9},
                  {"type": "sub", "id": 10, "external": True, "title": "plurx"}]
        self.assertEqual(source_index("audio", 9, tracks, decision, True, None, None), 1)
        self.assertIsNone(source_index("audio", 9, tracks, decision, False, None, None))
        self.assertEqual(source_index("sub", 10, tracks, decision, False, None, {10: 2}), 2)
        self.assertEqual(source_index("sub", -1, tracks, decision, False, None, {10: 2}), -1)

    def test_ambiguous_direct_catalogue_rejects_positional_guesses(self):
        tracks = [{"type": "audio", "id": 3}, {"type": "audio", "id": 7},
                  {"type": "audio", "id": 9, "external": True}]
        decision = support.transcode_decision()
        self.assertEqual(embedded_ids("audio", tracks, decision), {3: 0, 7: 1})
        self.assertEqual(embedded_ids("audio", tracks[:1], decision), {})
        self.assertEqual(embedded_ids("audio", [tracks[0], tracks[0]], decision), {})
        self.assertIsNone(source_index("sub", 10, [{"type": "sub", "id": 10, "external": True,
                                                   "title": "plurx"}], decision, False, None, {}))

    def test_unavailable_routes_and_unadvertised_rungs_have_reasons(self):
        tracks = [{"type": "video", "selected": True, "dolby-vision-profile": 7}]
        self.assertIsNone(output_menu(True, tracks, "relative", "auto")[1]["reason"])
        for native, videos, default in ((False, tracks, "relative"), (True, [], "relative"), (True, tracks, None)):
            rows = output_menu(native, videos, default, "auto")
            self.assertIsNone(rows[0]["reason"])
            self.assertTrue(all(row["reason"] for row in rows[1:]))
        rows = quality_menu({"quality_candidates": [{"route": "encode", "target_height": 1080,
                                                     "decoder_compatible": False}]}, [], "720", False)
        self.assertEqual([row["id"] for row in rows], ["1080", "720"])
        self.assertTrue(all(row["reason"] for row in rows))
