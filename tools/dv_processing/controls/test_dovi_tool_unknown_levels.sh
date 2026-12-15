#!/bin/sh
# dovi_tool keeps the CM v4.0 extension blocks no parser has a type for,
# byte for byte, through every command the disk conversion runs
# (crates/plurxd-media-core/src/dv_disk.rs): extract-rpu, info, `-m 2 convert --discard`
# and inject-rpu, then extract-rpu again for the read-back. The inputs are the
# SYNTHETIC CM4+ vectors; check_unknown_levels.py, which shares no code with
# dovi_tool, judges every RPU. extract-rpu writes RPUs in presentation order.
#
#   test_dovi_tool_unknown_levels.sh DOVI_TOOL VECTORS_DIR WORK_DIR
set -eu
dovi=${1:?usage: test_dovi_tool_unknown_levels.sh DOVI_TOOL VECTORS_DIR WORK_DIR}
vectors=${2:?usage: test_dovi_tool_unknown_levels.sh DOVI_TOOL VECTORS_DIR WORK_DIR}
work=${3:?usage: test_dovi_tool_unknown_levels.sh DOVI_TOOL VECTORS_DIR WORK_DIR}
here=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
oracle() { python3 "$here/check_unknown_levels.py" "$@"; }
mkdir -p "$work"
for name in p81 p7-fel; do
    manifest="$vectors/SYNTHETIC-cm4plus-$name.manifest.json"
    stream="$vectors/SYNTHETIC-cm4plus-$name.hevc"
    out="$work/$name"
    mkdir -p "$out"
    # The vector itself, so a failure below is dovi_tool's.
    oracle "$manifest" "$stream"
    "$dovi" extract-rpu -i "$stream" -o "$out/RPU.bin"
    oracle --order presentation "$manifest" "$out/RPU.bin"
    "$dovi" info -i "$out/RPU.bin" --summary > "$out/summary.txt"
    grep -q 'Frames: *[1-9]' "$out/summary.txt" \
        || { echo "dovi_tool info read no frames from $name" >&2; cat "$out/summary.txt" >&2; exit 1; }
    "$dovi" -m 2 convert --discard -i "$stream" -o "$out/converted.hevc"
    oracle "$manifest" "$out/converted.hevc"
    # inject-rpu as the F+ path runs it (dv_disk.rs): into the source stream,
    # whose own RPUs (and, for FEL, enhancement layer) it replaces. Then into
    # a base layer with no RPUs left, the other path inject-rpu takes.
    "$dovi" remove -i "$stream" -o "$out/base.hevc"
    for target in source base; do
        input=$stream
        [ "$target" = base ] && input=$out/base.hevc
        "$dovi" inject-rpu -i "$input" --rpu-in "$out/RPU.bin" -o "$out/injected-$target.hevc"
        oracle "$manifest" "$out/injected-$target.hevc"
        "$dovi" extract-rpu -i "$out/injected-$target.hevc" -o "$out/readback-$target.bin"
        oracle --order presentation "$manifest" "$out/readback-$target.bin"
        cmp "$out/RPU.bin" "$out/readback-$target.bin" \
            || { echo "$name: RPUs changed through inject-rpu into the $target stream" >&2; exit 1; }
    done
done
echo "dovi_tool keeps every unknown extension level"
