#!/usr/bin/env python3
"""Check that every RPU in a stream still carries the synthetic CM v4.0
extension blocks no parser has a type for, byte for byte.

    check_unknown_levels.py MANIFEST STREAM [--order presentation]

MANIFEST is a SYNTHETIC-cm4plus-*.manifest.json from
crates/plurx-core/tests/fixtures/dv-synthetic. STREAM is Annex B: an HEVC
elementary stream, or the RPU file `dovi_tool extract-rpu` writes. The Nth
Dolby Vision RPU of STREAM (a NAL unit of type 62, or in an RPU file a
unit that starts with the 0x19 RPU prefix and no NAL header) must carry each block the manifest
lists for frame N as untyped (L11 in a shape upstream cannot type, L15, L18
and an unassigned level): ue(length), the level byte and its payload bits, in
the order the manifest lists them.

The check reads bits itself and shares no code with plurx or dolby_vision, so
it can judge the tools built from them (dovi_tool and libdovi). A stream that
keeps the blocks only in some RPUs, drops an RPU or changes a payload bit
fails. Exit status 0 means every RPU kept every block.
"""

import argparse
import json
import sys


def nal_units(stream):
    """Split Annex B on 3- and 4-byte start codes."""
    starts = []
    i = 0
    while True:
        i = stream.find(b"\x00\x00\x01", i)
        if i < 0:
            break
        starts.append(i + 3)
        i += 3
    units = []
    for n, start in enumerate(starts):
        end = starts[n + 1] - 3 if n + 1 < len(starts) else len(stream)
        unit = stream[start:end]
        # Trailing zero bytes belong to the next 4-byte start code.
        while n + 1 < len(starts) and unit.endswith(b"\x00"):
            unit = unit[:-1]
        units.append(unit)
    return units


def rbsp(unit):
    """Remove emulation-prevention bytes (00 00 03 -> 00 00)."""
    out = bytearray()
    zeros = 0
    for byte in unit:
        if zeros >= 2 and byte == 3:
            zeros = 0
            continue
        out.append(byte)
        zeros = zeros + 1 if byte == 0 else 0
    return bytes(out)


def bits(data):
    return "".join(format(b, "08b") for b in data)


def ue(value):
    """Exp-Golomb code of an unsigned value, as a bit string."""
    code = format(value + 1, "b")
    return "0" * (len(code) - 1) + code


def block_bits(block):
    payload = bytes.fromhex(block["payload"])
    return ue(len(payload)) + format(block["level"], "08b") + bits(payload)


def check(manifest, stream, order="decode"):
    units = [u for u in nal_units(stream) if u]
    rpus = [rbsp(u[2:]) for u in units if (u[0] >> 1) & 0x3F == 62]
    if not rpus:
        # `dovi_tool extract-rpu` writes each RPU without its NAL header.
        rpus = [rbsp(u) for u in units if u[0] == 0x19]
    expected = sorted(manifest["frames"], key=lambda f: int(f["decode_time"]))
    if order == "presentation":
        expected = sorted(expected, key=lambda f: int(f["presentation_time"]))
    failures = []
    if len(rpus) != len(expected):
        failures.append(f"{len(rpus)} RPUs, the manifest lists {len(expected)} frames")
    for index, (frame, rpu) in enumerate(zip(expected, rpus)):
        untyped = [b for b in frame["blocks"] if not b["typed"]]
        if not untyped:
            failures.append(f"frame {frame['frame']}: the manifest lists no untyped block")
            continue
        haystack = bits(rpu)
        at = 0
        for block in untyped:
            found = haystack.find(block_bits(block), at)
            if found < 0:
                failures.append(
                    f"RPU {index} (frame {frame['frame']}): L{block['level']} payload {block['payload']} missing"
                    + (" or out of order" if haystack.find(block_bits(block)) >= 0 else "")
                )
                continue
            at = found + len(block_bits(block))
    return len(rpus), failures


def main():
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("manifest")
    parser.add_argument("stream")
    parser.add_argument("--order", choices=("decode", "presentation"), default="decode")
    args = parser.parse_args()
    with open(args.manifest, encoding="utf-8") as handle:
        manifest = json.load(handle)
    if manifest.get("synthetic") is not True:
        sys.exit(f"{args.manifest}: not a SYNTHETIC vector manifest")
    with open(args.stream, "rb") as handle:
        stream = handle.read()
    count, failures = check(manifest, stream, args.order)
    for failure in failures:
        print(f"{args.stream}: {failure}", file=sys.stderr)
    if failures:
        sys.exit(1)
    print(f"{args.stream}: {count} RPUs keep every untyped extension block")


if __name__ == "__main__":
    main()
