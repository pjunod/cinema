"""Source evidence and two-track random access, with local synthetic clips only."""
from fractions import Fraction
import io
import unittest
from unittest.mock import patch

from tools.dv_processing.diagnostics.source_evidence import probe as dv


def frame(pos):
    return {"type": "frame", "pkt_pos": pos, "color_range": "tv", "pix_fmt": "yuv420p10le",
            "color_transfer": "smpte2084", "side_data_list": [
                {"side_data_type": "Dolby Vision RPU Data"},
                {"side_data_type": "Dolby Vision Metadata", "rpu_type": 2, "rpu_format": 18,
                 "vdr_rpu_profile": 1, "bl_video_full_range_flag": 0, "bl_bit_depth": 10,
                 "vdr_rpu_level": 0, "el_bit_depth": 10, "coef_data_type": 0,
                 "coef_log2_denom": 23, "vdr_bit_depth": 12,
                 "el_spatial_resampling_filter_flag": 0,
                 "disable_residual_flag": 1}]}


class SourceEvidence(unittest.TestCase):
    def test_tags_unparsed_rpus_and_mixed_profiles_do_not_promote(self):
        packets = [{"type": "packet", "pos": i, "flags": "___"} for i in (0, 100)]
        rows = [*packets, frame(100), frame(0)]
        self.assertEqual(dv.sample_evidence(rows)["verified_profile"], 8)
        other = frame(100)
        other["side_data_list"][1].update(el_spatial_resampling_filter_flag=1,
                                          disable_residual_flag=0)
        self.assertEqual(dv.profile(other), 7)
        raw = frame(100)
        raw["side_data_list"].pop()
        self.assertEqual(dv.sample_evidence([*packets, frame(0), raw])["frames_with_rpu"], 2)
        for candidate in [other, raw, frame(0), {"codec_tag_string": "dvhe", "type": "frame"},
                          {**frame(100), "color_transfer": "unknown"}]:
            self.assertIsNone(dv.sample_evidence([*packets, frame(0), candidate])["verified_profile"])
        self.assertIsNone(dv.sample_evidence([packets[0], frame(0)])["verified_profile"])
        self.assertIsNone(dv.sample_evidence(rows[:-1])["verified_profile"])
        with self.assertRaisesRegex(ValueError, "packet sample"):
            dv.sample_evidence(packets * (dv.SAMPLE_PACKETS + 1))

    def test_invalid_or_missing_header_never_promotes_profile_seven(self):
        packets = [{"type": "packet", "pos": i, "flags": "___"} for i in (0, 100)]
        a, b = frame(0), frame(100)
        for picture in (a, b):
            picture["side_data_list"][1].update(el_spatial_resampling_filter_flag=1,
                                                disable_residual_flag=0)
        self.assertEqual(dv.sample_evidence([*packets, a, b])["verified_profile"], 7)
        for key, bad in (("vdr_rpu_level", 1), ("el_bit_depth", 12), ("coef_data_type", 2),
                         ("coef_log2_denom", 25), ("coef_log2_denom", -1),
                         ("coef_log2_denom", "23")):
            with self.subTest(key=key, value=bad):
                header = b["side_data_list"][1].copy()
                candidate = {**b, "side_data_list": [b["side_data_list"][0], header]}
                del header[key]
                self.assertIsNone(dv.profile(candidate))
                header[key] = bad
                sample = dv.sample_evidence([*packets, a, candidate])
                self.assertIsNone(sample["verified_profile"])
        # A common family is insufficient when base transfers disagree.
        a, b = frame(0), frame(100)
        stream = {"color_transfer": "arib-std-b67"}
        self.assertIsNone(dv.sample_evidence([*packets, a, b], stream)["verified_profile"])
        b["color_transfer"] = "arib-std-b67"
        self.assertIsNone(dv.sample_evidence([*packets, a, b])["verified_profile"])

    def test_full_range_and_transfer_must_match_profile(self):
        self.assertIsNone(dv.profile({**frame(0), "color_range": "pc"}))
        picture = frame(0)
        picture["side_data_list"][1].update(vdr_rpu_profile=0, bl_video_full_range_flag=1)
        self.assertIsNone(dv.profile(picture))
        picture["color_range"] = "pc"
        self.assertEqual(dv.profile(picture), 5)
        for transfer in ("arib-std-b67", "bt709"):
            self.assertEqual(dv.profile({**frame(0), "color_transfer": transfer}), 8)

    def test_declaration_or_reconstruction_never_invokes_fallback(self):
        stream = {"index": 2, "color_transfer": "smpte2084", "side_data_list": [
            {"side_data_type": "DOVI configuration record", "dv_profile": 0, "vendor": 42}]}
        with patch.object(dv, "probe") as reader:
            self.assertEqual(dv.metadata(None, stream, False),
                             {"stream": stream, "origin": "source", "basis": "container"})
            rebuilt = dv.metadata(None, {"index": 2}, True)
            self.assertEqual(rebuilt["origin"], "rebuilt_from_measured_hdr10")
            self.assertNotIn("sample", rebuilt)
            reader.assert_not_called()

    def test_seek_uses_physical_cluster_order_and_separate_clocks(self):
        # The earlier *time* lies later in the file. Payload also contains
        # the Cluster ID so scanning for a byte signature gives a false hit.
        marker = dv.CLUSTER.to_bytes(4, "big")
        cluster = marker + b"\x88" + marker + b"abcd"
        source = io.BytesIO(dv.SEGMENT.to_bytes(4, "big") + b"\xff" + cluster * 3)
        clocks = {3: Fraction(1, 1000), 6: Fraction(1, 90000)}
        packets = [
            {"stream_index": 3, "pts": 1000, "flags": "K", "pos": 11},
            {"stream_index": 3, "pts": 2000, "flags": "K", "pos": 27},
            {"stream_index": 6, "pts": 135000, "flags": "K", "pos": 38},
            {"stream_index": 6, "pts": 180000, "flags": "_", "pos": 40},
            {"stream_index": 6, "pts": 270000, "flags": "K", "pos": 41},
        ]
        for packet in packets:
            packet["duration"] = 100
        result = dv.seek_layers(source, packets, clocks, Fraction(2))
        self.assertEqual((result["offset"], source.tell()), (18, 18))
        self.assertEqual(result["layers"][6]["cluster"], 31)
        with self.assertRaisesRegex(ValueError, "no preceding"):
            dv.seek_layers(source, packets[:2] + packets[3:], clocks, Fraction(2))
        with self.assertRaisesRegex(ValueError, "ambiguous"):
            dv.seek_layers(source, packets + packets[:1], clocks, Fraction(2))
        with self.assertRaisesRegex(ValueError, "target past"):
            dv.seek_layers(source, packets, clocks, Fraction(5))
        with patch.object(dv, "INDEX_PACKETS", 4), self.assertRaisesRegex(ValueError, "incomplete"):
            dv.seek_layers(source, packets, clocks, Fraction(2))

    def test_seek_includes_last_picture_and_excludes_its_end(self):
        cluster = dv.CLUSTER.to_bytes(4, "big") + b"\x88abcdefgh"
        source = io.BytesIO(dv.SEGMENT.to_bytes(4, "big") + b"\xff" + cluster)
        clocks = {0: Fraction(1, 1000), 1: Fraction(1, 1000)}
        rows = [{"stream_index": i, "pts": 1000, "duration": 100,
                 "flags": "K", "pos": 11 + i} for i in clocks]
        for target in ("1", "1.05", "1.099999"):
            self.assertEqual(dv.seek_layers(source, rows, clocks, Fraction(target))["offset"], 5)
        with self.assertRaisesRegex(ValueError, "target past"):
            dv.seek_layers(source, rows, clocks, Fraction("1.1"))
        for duration in (50, 0, -1, None):
            rows[1]["duration"] = duration
            with self.assertRaisesRegex(ValueError, "target past"):
                dv.seek_layers(source, rows, clocks, Fraction("1.05"))
        del rows[1]["duration"]
        with self.assertRaisesRegex(ValueError, "target past"):
            dv.seek_layers(source, rows, clocks, Fraction("1.05"))

    def test_invalid_cluster_is_never_used(self):
        for data in (b"", b"\x18\x53", bytes.fromhex("18538067ff1f43b675ff"),
                     bytes.fromhex("18538067ff1f43b6758701")):
            with self.assertRaises(ValueError):
                dv.seek_cluster(io.BytesIO(data), {10, 11})
