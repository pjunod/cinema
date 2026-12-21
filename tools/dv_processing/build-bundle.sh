#!/bin/sh
# Install renderer-only libraries, provenance, licenses and source for relinking.
set -eu
[ "$#" -eq 2 ] || { echo 'usage: build-bundle.sh DEPENDENCY_PREFIX OUTPUT_ROOT' >&2; exit 2; }
deps=$1
out=$2
case "$deps:$out" in /*:/*) ;; *) echo 'bundle paths must be absolute' >&2; exit 2 ;; esac
source_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
mkdir -p "$out/bin" "$out/lib" "$out/licenses/plurx" "$out/sources"
notices=${PLURX_DV_PROJECT_NOTICES:-"$source_dir/../.."}
if [ ! -f "$notices/LICENSE" ]; then notices="$source_dir/../licenses/plurx"; fi
cp "$notices/LICENSE" "$notices/NOTICE" "$out/licenses/plurx/"
placebo_pc=$(find "$deps/placebo/lib" -name libplacebo.pc -print)
[ "$(printf '%s\n' "$placebo_pc" | wc -l)" -eq 1 ] && [ -f "$placebo_pc" ]
sh "$source_dir/build.sh" "$deps/ffmpeg" "$(dirname "$placebo_pc")" "$deps" "$out/bin"
placebo_lib=$(PKG_CONFIG_PATH="$(dirname "$placebo_pc")" pkg-config --variable=libdir libplacebo)
cp -L "$placebo_lib/libplacebo.so.387" "$out/lib/libplacebo.so.387"
cp "$deps/lib/libdovi.a" "$out/sources/libdovi.a"
# Static FFmpeg decode libraries must never resolve against Jellyfin/system headers.
ffmpeg_flags=$(PKG_CONFIG_PATH="$deps/ffmpeg/lib/pkgconfig" pkg-config --static --cflags --libs libavformat libavcodec libavutil)
placebo_flags=$(PKG_CONFIG_PATH="$(dirname "$placebo_pc")" pkg-config --cflags --libs libplacebo)
cat > "$out/sources/abi.c" <<'C'
#include <stdio.h>
#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/avutil.h>
#include <libplacebo/config.h>
int main(void) {
    printf("{\"libplacebo\":%u,\"avcodec\":%u,\"avformat\":%u,\"avutil\":%u}\n", PL_API_VER,
        avcodec_version() >> 16, avformat_version() >> 16, avutil_version() >> 16);
    return 0;
}
C
cc -std=c11 -Wall -Wextra -Werror "$out/sources/abi.c" -o "$out/sources/abi" $ffmpeg_flags $placebo_flags -lm -lpthread -ldl
LD_LIBRARY_PATH="$out/lib" "$out/sources/abi" > "$out/sources/abi.json"
rm "$out/sources/abi"
LD_LIBRARY_PATH="$out/lib" ldd "$out/bin/segment_decode_render" \
    | sed -E 's/ \(0x[0-9a-f]+\)//g' > "$out/sources/runtime-dependencies.txt"
! grep -Eq 'not found|libav(codec|format|util)\.so' "$out/sources/runtime-dependencies.txt"
for archive in ffmpeg-source.tar.gz dovi-source.tar.gz libplacebo-source.tar.gz vulkan-headers-source.tar.gz \
    glslang-source.tar.gz spirv-tools-source.tar.gz spirv-headers-source.tar.gz; do
    cp "$deps/sources/$archive" "$out/sources/$archive"
done
cp "$deps/include/libdovi/rpu_parser.h" "$out/sources/rpu_parser.h"
cp "$source_dir/dovi_tool.Cargo.lock" "$out/sources/resolved-Cargo.lock"
cp -R "$deps/ffmpeg/lib" "$out/sources/ffmpeg-static-libraries"
cp "$source_dir"/*.c "$source_dir"/*.h "$source_dir"/*.sh "$source_dir"/bundle-manifest.py "$out/sources/"
cp "$source_dir"/*.patch "$out/sources/"
cp "$source_dir/build-requirements.txt" "$out/sources/build-requirements.txt"
mkdir -p "$out/sources/build-inputs/dovi" "$out/sources/build-inputs/libplacebo"
cp "$source_dir/prepare-dovi-source.sh" "$source_dir/dovi_tool.Cargo.lock" "$out/sources/build-inputs/dovi/"
cp "$source_dir/fetch_renderer_sources.py" "$out/sources/build-inputs/libplacebo/"
cp -R "$deps/licenses/rust-crates" "$out/licenses/"
for component in "FFmpeg-bf1b838f2ab88b4f8fd83443325c782ea0e0f7fa" "dovi_tool-d1abe0e27ff2c7ab3339614d06db9f8a058af6b2" "dovi_tool-d1abe0e27ff2c7ab3339614d06db9f8a058af6b2/dolby_vision" "bitvec_helpers" "libplacebo-v7.387.0" "Vulkan-Headers-74d8a6cb930c68ef617b202c3ff3c59d919e086b" \
    "glslang-16.6.0" "SPIRV-Tools-ef96ed763b43b59b33b31b362f09a02b729fa1c9" \
    "SPIRV-Headers-496543121ce6419f23d6fa5d7194ba66c36212d2"; do
    mkdir -p "$out/licenses/$component"
    find "$deps/sources/$component" -maxdepth 1 -type f \
        \( -iname 'license*' -o -iname 'copying*' \) -exec cp {} "$out/licenses/$component/" \;
done
for package in libxxhash-dev libvulkan-dev; do
    cp "/usr/share/doc/$package/copyright" "$out/licenses/$package-copyright"
done
python3 "$source_dir/bundle-manifest.py" "$source_dir" "$out"
