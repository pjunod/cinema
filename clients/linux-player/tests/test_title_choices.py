"""Linux title identity, track remapping and local preference boundaries."""
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import support
from plurx_player.cinema import Preferences
from plurx_player.output_chain import output_chain
from plurx_player.title_choices import (TitleChoices, embedded_ids, output_menu, quality_menu, range_menu,
                                        resolve_track, source_index, title_key, track_ref, valid_choices)


def edid(name=b"TV", serial=7, address=(0x10, 0x00), colour=0):
    """One base block and one CTA extension with an HDMI vendor block."""
    base = bytearray(128)
    base[:8] = b"\x00\xff\xff\xff\xff\xff\xff\x00"
    base[8:18] = bytes([0x20, 0xA3, 1, 0, serial, 0, 0, 0, 1, 34])
    base[24], base[126] = colour, 1
    base[72:90] = b"\x00\x00\x00\xfc\x00" + name.ljust(13, b"\n")
    audio = bytes([0x23, 0x09, 0x07, colour])
    hdmi = bytes([0x65, 0x03, 0x0C, 0x00, *address])
    extension = bytearray(128)
    extension[:4] = bytes([2, 3, 4 + len(audio + hdmi), 0])
    extension[4:4 + len(audio + hdmi)] = audio + hdmi
    for block in (base, extension):
        block[127] = -sum(block) % 256
    return bytes(base + extension)


class OutputChain(unittest.TestCase):
    def connect(self, root, entry, data, status="connected"):
        directory = Path(root) / entry
        directory.mkdir(exist_ok=True)
        (directory / "status").write_text(status + "\n")
        (directory / "edid").write_bytes(data)

    def test_receiver_on_the_same_port_is_another_chain(self):
        with tempfile.TemporaryDirectory() as root:
            def chain(data):
                self.connect(root, "card1-HDMI-A-1", data)
                return output_chain(["HDMI-A-1"], root)
            direct = chain(edid())
            self.assertRegex(direct, "^[a-f0-9]{64}$")
            self.assertEqual(direct, chain(edid(colour=9)), "a picture setting is not other equipment")
            self.assertNotEqual(direct, chain(edid(address=(0x12, 0x00))), "a receiver copying the TV's name")
            self.assertNotEqual(direct, chain(edid(name=b"AVR")))
            self.assertNotEqual(direct, chain(edid(serial=8)))
            self.assertEqual(direct, chain(edid() + bytes(128)), "HDMI 2.1 declares one block and has more")

    def test_unidentified_equipment_has_no_chain(self):
        with tempfile.TemporaryDirectory() as root:
            self.connect(root, "card1-HDMI-A-1", edid())
            self.connect(root, "card0-eDP-1", edid(name=b"PANEL"))
            self.assertIsNotNone(output_chain(["HDMI-A-1", "eDP-1"], root))
            self.assertEqual(output_chain(["HDMI-A-1", "eDP-1"], root), output_chain(["eDP-1", "HDMI-A-1"], root))
            for displays in (None, [], "HDMI-A-1", [3], ["HDMI-A-1", "DP-9"], ["A-1"], ["card1-HDMI-A-1"], ["../x"]):
                self.assertIsNone(output_chain(displays, root), displays)
            self.assertIsNone(output_chain(["HDMI-A-1"], root + "/missing"))
            self.assertIsNotNone(output_chain(["HDMI-1"], root), "GNOME's name for the same connector")
            self.assertIsNone(output_chain(["HDMI-2"], root))
            self.connect(root, "card2-HDMI-A-1", edid(serial=9))
            self.assertIsNone(output_chain(["HDMI-A-1"], root), "two GPUs share the name")
            self.connect(root, "card2-HDMI-A-1", b"", "disconnected")
            self.assertIsNotNone(output_chain(["HDMI-A-1"], root))
            for bad in (b"", edid()[:100], edid()[:128], edid()[:-1] + b"\x01", b"\x01" + edid()[1:], edid()[:20] + b"\x55" + edid()[21:]):
                self.connect(root, "card1-HDMI-A-1", bad)
                self.assertIsNone(output_chain(["HDMI-A-1"], root))


class TitlePolicy(unittest.TestCase):
    def test_no_shared_bucket_for_unknown_or_changed_identity(self):
        identity = ["https://media1", {"id": 4}, 10, 20, 0, ["monitor", "projector"], "receiver", "tv"]
        key = title_key(*identity)
        for i, other in enumerate(["https://media2", {"id": 3}, 12, 21, 1, ["monitor"], "headphones", "avr"]):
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

    def test_authored_hdr10plus_choice_follows_the_servers_fact_and_decision(self):
        def decision(authored, profile=8, **delivery):
            source = {"hdr": "dolby_vision", "dv_profile": profile}
            if authored is not None:
                source["hdr10plus_authored"] = authored
            return {"source": source, "delivered_dynamic_range": "dolby_vision", **delivery}

        def reason(rows):
            return next(row["reason"] for row in rows if row["id"] == "hdr10plus")

        self.assertEqual(range_menu({"source": {"hdr": "hdr10", "hdr_format": "HDR10+"}}, True, "direct"), [])
        self.assertEqual(range_menu(decision(True, profile=5), True, "direct"), [], "no HDR10 base")
        self.assertEqual(reason(range_menu(decision(None), True, "remux")), "Not checked yet")
        self.assertEqual(reason(range_menu(decision(False), True, "remux")), "No HDR10+ of its own")
        self.assertEqual(reason(range_menu(decision(True), True, "transcode")), "Original quality only")
        self.assertEqual(reason(range_menu(decision(True), False, "direct")), "Needs Cinema’s DV renderer")
        self.assertIsNone(reason(range_menu(decision(True), False, "remux")), "a remux needs no local filter")
        rows = range_menu(decision(True), True, "direct")
        self.assertEqual([(row["id"], row["selected"]) for row in rows], [("auto", True), ("hdr10plus", False)],
                         "a saved choice is not what plays until the decision says so")
        self.assertTrue(all(row["choice"] == "range" for row in rows))
        playing = decision(True, delivered_dynamic_range="hdr10", delivered_hdr10plus="copied")
        self.assertEqual([row["selected"] for row in range_menu(playing, True, "direct")], [False, True])
        self.assertEqual(valid_choices({"range": "hdr10plus"}), {"range": "hdr10plus"})
        self.assertEqual(valid_choices({"range": "dolby_vision"}), {})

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
