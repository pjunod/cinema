"""Original Dolby Vision RPU samples for the end-of-RPU rules.

Written bit by bit from the syntax Dolby published in US 10,701,399 B2,
annex A (tables A-1-1 to A-1-8 and A-3-1 to A-3-3). No sample comes from a
film, from another player's test vectors or from an RPU library's writer.

`python3 tests/operations/dovi_rpu_samples.py --write` regenerates
`tests/playback/dv-rpu-padding.json`, which the Rust parser's test reads too.
"""
import argparse
import json
from pathlib import Path
import struct

ROOT = Path(__file__).resolve().parents[2]
SAMPLES = ROOT / "tests/playback/dv-rpu-padding.json"
RPU_NAL_TYPE = 62


class Bits:
    def __init__(self):
        self.bits = []

    def u(self, width, value):
        assert 0 <= value < 1 << width
        self.bits += [(value >> shift) & 1 for shift in reversed(range(width))]

    def ue(self, value):
        width = (value + 1).bit_length()
        self.u(2 * width - 1, value + 1)

    def se(self, value):
        self.ue(2 * value - 1 if value > 0 else -2 * value)

    def align(self, bit=0):
        while len(self.bits) % 8:
            self.bits.append(bit)

    def bytes(self):
        assert len(self.bits) % 8 == 0
        return bytes(int("".join(map(str, self.bits[at:at + 8])), 2)
                     for at in range(0, len(self.bits), 8))


def crc32_mpeg2(data):
    """The CRC model of ISO/IEC 13818-1 annex A, which the RPU syntax cites."""
    crc = 0xFFFFFFFF
    for byte in data:
        crc ^= byte << 24
        for _ in range(8):
            crc = ((crc << 1) ^ (0x04C11DB7 if crc >> 31 else 0)) & 0xFFFFFFFF
    return crc


def ext_block(bits, level, fields, length):
    bits.ue(length)
    bits.u(8, level)
    start = len(bits.bits)
    for width, value in fields:
        bits.u(width, value)
    bits.u(8 * length - (len(bits.bits) - start), 0)


L1 = (1, [(12, 0), (12, 2081), (12, 1024)], 5)
L2 = (2, [(12, 2081), (12, 2048), (12, 2048), (12, 2048), (12, 2048), (12, 2048), (13, 2048)], 11)
L3 = (3, [(12, 2048), (12, 2048), (12, 2048)], 5)
L254 = (254, [(8, 0), (8, 2)], 2)
# What each shape's payload ends on, before any alignment bit.
SHAPES = {
    "cm29-unaligned": ([L1], None),
    "cm29-aligned": ([L1] + [L2] * 5, None),
    "cm40-unaligned": ([L1], [L254]),
    "cm40-aligned": ([L1], [L3, L254]),
}


def payload(shape, source_max_pq):
    """rpu_data() up to, not including, rpu_alignment_zero_bit: Profile 5."""
    bits = Bits()
    # rpu_data_header()
    bits.u(6, 2)            # rpu_type
    bits.u(11, 18)          # rpu_format
    bits.u(4, 0)            # vdr_rpu_profile
    bits.u(4, 0)            # vdr_rpu_level
    bits.u(1, 1)            # vdr_seq_info_present_flag
    bits.u(1, 0)            # chroma_resampling_explicit_filter_flag
    bits.u(2, 0)            # coefficient_data_type: fixed point
    bits.ue(23)             # coefficient_log2_denom
    bits.u(2, 1)            # vdr_rpu_normalized_idc
    bits.u(1, 1)            # BL_video_full_range_flag
    for depth in (10, 10, 12):
        bits.ue(depth - 8)  # BL, EL, VDR bit depths
    bits.u(1, 0)            # spatial_resampling_filter_flag
    bits.u(3, 0)            # reserved_zero_3bits
    bits.u(1, 0)            # el_spatial_resampling_filter_flag
    bits.u(1, 1)            # disable_residual_flag
    bits.u(1, 1)            # vdr_dm_metadata_present_flag
    bits.u(1, 0)            # use_prev_vdr_rpu_flag
    for _ in range(3):
        bits.ue(0)          # vdr_rpu_id, mapping_color_space, chroma_format_idc
    for _ in range(3):
        bits.ue(0)          # num_pivots_minus2
        bits.u(10, 0)
        bits.u(10, 1023)
    bits.ue(0)              # num_x_partitions_minus1
    bits.ue(0)              # num_y_partitions_minus1
    # rpu_data_mapping(): the identity polynomial for each component
    for _ in range(3):
        bits.ue(0)          # mapping_idc
        bits.ue(0)          # poly_order_minus1
        bits.u(1, 0)        # linear_interp_flag
        for coefficient in (0, 1):
            bits.se(coefficient)
            bits.u(23, 0)
    # vdr_dm_data_payload()
    for _ in range(3):
        bits.ue(0)          # affected and current metadata ids, scene_refresh_flag
    for coefficient in (8192, 799, 1681, 8192, 65536 - 933, 1091, 8192, 267, 65536 - 5545):
        bits.u(16, coefficient)
    for offset in (0, 1 << 27, 1 << 27):
        bits.u(32, offset)
    for coefficient in (17081, 65536 - 349, 65536 - 349, 65536 - 349, 17081,
                        65536 - 349, 65536 - 349, 65536 - 349, 17081):
        bits.u(16, coefficient)
    bits.u(16, 65535)       # signal_eotf
    bits.u(16, 0)
    bits.u(16, 0)
    bits.u(32, 0)
    bits.u(5, 12)           # signal_bit_depth
    bits.u(2, 2)            # signal_color_space
    bits.u(2, 0)            # signal_chroma_format
    bits.u(2, 1)            # signal_full_range_flag
    bits.u(12, 7)           # source_min_PQ
    bits.u(12, source_max_pq)
    bits.u(10, 42)          # source_diagonal
    for blocks in SHAPES[shape]:
        if blocks is not None:
            bits.ue(len(blocks))
            bits.align()    # dm_alignment_zero_bit
            for level, fields, length in blocks:
                ext_block(bits, level, fields, length)
    return bits


def escape(rbsp):
    """H.265 7.3.1.1, with the final 0x03 of 7.4.2 when the RBSP ends in 0x00
    after another zero."""
    out = bytearray()
    zeros = 0
    for byte in rbsp:
        if zeros == 2 and byte <= 3:
            out.append(3)
            zeros = 0
        out.append(byte)
        zeros = zeros + 1 if byte == 0 else 0
    if zeros == 2:
        out.append(3)
    return bytes(out)


def nal(shape, *, padding=b"", tail=b"", alignment=0, source_max_pq=3079,
        crc_xor=0, terminator=b"\x80"):
    bits = payload(shape, source_max_pq)
    assert (len(bits.bits) % 8 == 0) == shape.endswith("-aligned"), shape
    bits.align(alignment)
    data = bits.bytes() + padding
    crc = (crc32_mpeg2(data) ^ crc_xor).to_bytes(4, "big")
    return b"\x7c\x01" + escape(b"\x19" + data + crc + terminator) + tail


def crc_of(sample):
    return sample[-5:-1]


def first(predicate, **options):
    """The first source peak whose CRC meets `predicate`."""
    for peak in range(2081, 4096):
        sample = nal("cm40-aligned", source_max_pq=peak, **options)
        if predicate(crc_of(sample)):
            return sample
    raise AssertionError("no such CRC")


def samples():
    """name -> (NAL, strict FFmpeg accepts, Rust parser accepts, why)."""
    pad = b"\0"
    out = {}
    for shape in SHAPES:
        out[shape] = (nal(shape), True, True, "published syntax, no padding")
    for shape in ("cm29-unaligned", "cm40-aligned"):
        out[f"{shape}-trailing-zero"] = (
            nal(shape, tail=b"\0"), True, True, "a zero byte after the terminator")
        out[f"{shape}-trailing-zero-words"] = (
            nal(shape, tail=b"\0\0\x03\0\0\x03"), True, True,
            "escaped zero words after the terminator")
    for shape in ("cm29-aligned", "cm40-aligned"):
        out[f"{shape}-full-padding-byte"] = (
            nal(shape, padding=pad), True, True,
            "an encoder that pads an already aligned payload with a whole zero byte")
    out["full-padding-byte-and-trailing-zeros"] = (
        nal("cm40-aligned", padding=pad, tail=b"\0"), True, True, "both kinds at once")
    # Either position could hold the terminator: only the CRC tells.
    out["full-padding-byte-crc-ends-80"] = (
        first(lambda crc: crc[3] == 0x80, padding=pad), True, True,
        "the padded CRC ends in the terminator's value")
    out["crc-starts-00"] = (
        first(lambda crc: crc[0] == 0), True, True, "an unpadded CRC that looks like padding")

    out["bad-crc"] = (nal("cm40-aligned", crc_xor=1), False, False, "CRC does not match")
    out["full-padding-byte-bad-crc"] = (
        nal("cm40-aligned", padding=pad, crc_xor=1), False, False,
        "padding does not excuse a CRC mismatch")
    out["bad-terminator"] = (
        nal("cm40-aligned", terminator=b"\x81"), False, False, "no 0x80 after the CRC")
    out["full-padding-byte-bad-terminator"] = (
        nal("cm40-aligned", padding=pad, terminator=b"\x81"), False, False,
        "padding does not excuse a missing terminator")
    out["truncated"] = (nal("cm40-aligned")[:-3], False, False, "the CRC is cut short")
    # The Rust parser keeps any bytes before the CRC as `remaining`. No
    # published syntax and no known encoder produces these.
    out["nonzero-padding-byte"] = (
        nal("cm40-aligned", padding=b"\x01"), False, True, "alignment bits must be zero")
    out["two-padding-bytes"] = (
        nal("cm40-aligned", padding=pad * 2), False, True, "more than one whole byte")
    out["padding-byte-after-alignment-bits"] = (
        nal("cm40-unaligned", padding=pad), False, True,
        "a whole byte on top of alignment bits")
    return out


def box(data, path, start=0, end=None):
    """(payload start, box end) of the first box at `path`."""
    end = len(data) if end is None else end
    at = start
    while at < end:
        size, kind = struct.unpack_from(">I4s", data, at)
        if kind == path[0]:
            return (at + 8, at + size) if len(path) == 1 else box(data, path[1:], at + 8, at + size)
        at += size
    raise AssertionError(f"no {path[0]} box")


def with_rpu(clip, rpu):
    """The clip with every access unit's RPU replaced, in a new trailing mdat."""
    out = bytearray(clip)
    table = [b"moov", b"trak", b"mdia", b"minf", b"stbl"]
    stsz = box(clip, table + [b"stsz"])[0]
    stsc = box(clip, table + [b"stsc"])[0]
    stco = box(clip, table + [b"stco"])[0]
    fixed, count = struct.unpack_from(">II", clip, stsz + 4)
    assert fixed == 0
    sizes = struct.unpack_from(f">{count}I", clip, stsz + 12)
    runs = [struct.unpack_from(">III", clip, stsc + 8 + 12 * n)
            for n in range(struct.unpack_from(">I", clip, stsc + 4)[0])]
    chunks = struct.unpack_from(">I", clip, stco + 4)[0]
    mdat = bytearray()
    base = len(clip) + 8
    sample = replaced = 0
    for chunk in range(chunks):
        at = struct.unpack_from(">I", clip, stco + 8 + 4 * chunk)[0]
        struct.pack_into(">I", out, stco + 8 + 4 * chunk, base + len(mdat))
        for _ in range([run[1] for run in runs if run[0] <= chunk + 1][-1]):
            start = len(mdat)
            end = at + sizes[sample]
            while at < end:
                length = struct.unpack_from(">I", clip, at)[0]
                unit = clip[at + 4:at + 4 + length]
                if (unit[0] >> 1) & 0x3F == RPU_NAL_TYPE:
                    unit = rpu
                    replaced += 1
                mdat += struct.pack(">I", len(unit)) + unit
                at += 4 + length
            struct.pack_into(">I", out, stsz + 12 + 4 * sample, len(mdat) - start)
            sample += 1
    # A fragmented clip has an empty table, and would pass with nothing replaced.
    assert sample == replaced == count > 0
    return bytes(out) + struct.pack(">I4s", len(mdat) + 8, b"mdat") + bytes(mdat)


def document():
    return {"license": "CC0-1.0",
            "syntax": "US 10,701,399 B2 annex A",
            "generator": "tests/operations/dovi_rpu_samples.py",
            "samples": [{"name": name, "why": why, "ffmpeg_accepts": ffmpeg,
                         "rust_accepts": rust, "nal": data.hex()}
                        for name, (data, ffmpeg, rust, why) in samples().items()]}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--write", action="store_true", required=True)
    parser.parse_args()
    SAMPLES.write_text(json.dumps(document(), indent=2) + "\n")
