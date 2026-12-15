#!/bin/bash
# SPDX-License-Identifier: AGPL-3.0-only
# Build only the pinned filters and the coded fixture's input/output components.
set -euo pipefail

usage() {
    echo "usage: $0 PINNED_ARCHIVE NEW_EXTERNAL_BUILD_DIRECTORY [--runtime-metal]" >&2
    exit 2
}
[[ $# == 2 || ( $# == 3 && $3 == --runtime-metal ) ]] || usage
[[ $1 == /* && $2 == /Volumes/Untitled/agent/* && ! -e $2 ]] || usage

control=$(cd "$(dirname "$0")" && pwd)
repo=$(cd "$control/../../../.." && pwd)
archive=$1
output=$2
mkdir -p "$output/build" "$output/tmp"
export TMPDIR="$output/tmp"
export PYTHONDONTWRITEBYTECODE=1

"$repo/scripts/prepare-macos-video-ffmpeg" --source-archive "$archive" \
    --output "$output/prepared" --jobs 4 > "$output/prepare.log"
source_dir=$output/prepared/source
build=$output/build
peak_patch=$output/prepared/local-patches/0008-recover-unusable-dolby-scene-peaks.patch
host=$source_dir/libavfilter/vf_tonemap_videotoolbox.m
metal_args=()
if [[ $# == 3 ]]; then
    # A local-only loader substitution for hosts without the offline compiler.
    # Compile FFmpeg's original shader through Metal on the same device.
    export CINEMA_PEAK_METAL_SOURCE="$source_dir/libavfilter/metal/vf_tonemap_videotoolbox.metal"
    python3 "$control/runtime-metal-loader.py" "$source_dir"
    metal_args=(--metalcc=/usr/bin/true "--extra-libs=-framework Foundation")
fi

cd "$build"
"$source_dir/configure" --disable-everything --disable-doc --disable-network \
    --disable-autodetect --disable-ffprobe --disable-ffplay --disable-avdevice \
    --enable-videotoolbox --enable-metal ${metal_args[@]+"${metal_args[@]}"} \
    --enable-filter=tonemapx,tonemap_videotoolbox,hwupload,hwdownload,format,scale,setparams \
    --enable-protocol=file --enable-demuxer=mov --enable-decoder=hevc \
    --enable-hwaccel=hevc_videotoolbox \
    --enable-encoder=rawvideo --enable-muxer=framehash > "$output/configure.log" 2>&1

fixture=$repo/crates/plurxd/fixtures/macos-processing/strict_p5_fresh.mp4
run_cases() {
    local version=$1
    local route grade graph params filters
    local -a hw_args
    make -j4 > "$output/$version-build.log" 2>&1
    clang -std=c17 -Wall -Wextra -Werror -I "$build" -I "$source_dir" "$control/render.c" \
        libavfilter/libavfilter.a libswscale/libswscale.a libavcodec/libavcodec.a libavutil/libavutil.a \
        -framework Foundation -framework Metal -framework VideoToolbox -framework CoreFoundation \
        -framework CoreMedia -framework CoreVideo -framework CoreServices -o "$output/render-$version"

    for route in cpu metal; do
        "$output/render-$version" "$route" > "$output/$version-$route.tsv" 2> "$output/$version-$route.log"
    done
    for route in cpu metal videotoolbox; do
        for grade in sdr pq; do
            if [[ $grade == pq ]]; then
                params=tonemap=none:transfer=smpte2084:matrix=bt2020:primaries=bt2020
                filters=yuv420p10le
            else
                params=tonemap=bt2390:transfer=bt709:matrix=bt709:primaries=bt709
                filters=yuv420p
            fi
            hw_args=()
            if [[ $route == cpu ]]; then
                graph="format=yuv420p10le,tonemapx=$params:range=tv:format=$filters:apply_dovi=1:require_dovi=1"
            else
                if [[ $grade == pq ]]; then filters=p010le; else filters=nv12; fi
                if [[ $route == metal ]]; then
                    hw_args=(-init_hw_device videotoolbox=metal -filter_hw_device metal)
                    graph="format=yuv420p10le,setparams=colorspace=unknown,format=p010le,hwupload,"
                else
                    hw_args=(-hwaccel videotoolbox -hwaccel_output_format videotoolbox_vld -hwaccel_flags +require_hardware)
                    graph=""
                fi
                graph+="tonemap_videotoolbox=$params:range=tv:format=$filters:apply_dovi=1:require_dovi=1"
                graph+=",hwdownload,format=$filters"
            fi
            ./ffmpeg -nostdin -v error -xerror ${hw_args[@]+"${hw_args[@]}"} -strict_dovi 1 -err_detect explode \
                -threads 1 -i "$fixture" -map 0:v:0 -filter_threads 1 -vf "$graph" -an \
                -c:v rawvideo -threads:v 1 -f framehash "$output/$version-$route-$grade.framehash" \
                2> "$output/$version-$route-$grade.log"
        done
    done
}

# The production preparer already applied the entire release series. Remove
# just the peak repair for the baseline and restore the prepared source verbatim.
cp "$host" "$output/tonemap_videotoolbox-candidate.m"
patch -d "$source_dir" -p1 --batch --reverse -i "$peak_patch" > "$output/baseline-patch.log"
run_cases baseline
cp "$output/tonemap_videotoolbox-candidate.m" "$host"
run_cases candidate
python3 "$control/verify.py" "$output"
