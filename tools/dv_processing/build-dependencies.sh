#!/bin/sh
# Source-only helper dependencies. Does not build or replace the media encoder.
set -eu
root=${1:?usage: build-dependencies.sh ABSOLUTE_PREFIX}
case "$root" in /*) ;; *) echo 'dependency prefix must be absolute' >&2; exit 2 ;; esac
source_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
# The vendored, patched dolby_vision and bitvec_helpers that plurxd links
# (vendor/dolby_vision/PLURX-PATCH.md); libdovi is built from them, never
# from an unpatched upstream parser.
vendor=${PLURX_DV_VENDOR:-"$source_dir/../../vendor"}
jobs=${PLURX_DV_BUILD_JOBS:-2}
case "$jobs" in 1|2|3|4) ;; *) echo 'helper build jobs must be 1-4' >&2; exit 2 ;; esac
rustc --version | grep -q '^rustc 1\.97\.1 '
mkdir -p "$root/sources" "$root/include/libdovi" "$root/lib"
dovi=$(sh "$source_dir/prepare-dovi-source.sh" "$root/sources" "$vendor")
# The exact parser source libdovi.a is built from, shipped for relinking.
# Sorted, with fixed times and owners, so the same sources make the same bytes.
tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner -cf "$root/sources/dovi-source.tar" \
    -C "$root/sources" "$(basename "$dovi")" bitvec_helpers
gzip -n "$root/sources/dovi-source.tar"
# The C API header the helpers compile against: DoViBaker's reviewed copy of
# the dolby_vision 3.x header (its ABI is unchanged in the vendored 3.4.0).
curl --proto '=https' --tlsv1.2 --fail --location --retry 2 \
    https://raw.githubusercontent.com/erazortt/DoViBaker/ffba39830b694ddca0bf5f73dcf1b462713bb7f4/include/dovi/rpu_parser.h \
    -o "$root/include/libdovi/rpu_parser.h"
printf '%s  %s\n' 77e130d174a285ec4d141a88245f12b068606174a745f39f7aca54a2c1439f82 \
    "$root/include/libdovi/rpu_parser.h" | sha256sum -c -
python3 "$source_dir/fetch_renderer_sources.py" "$root/sources"
ffmpeg_revision=bf1b838f2ab88b4f8fd83443325c782ea0e0f7fa
archive="$root/sources/ffmpeg-source.tar.gz"
curl --proto '=https' --tlsv1.2 --fail --location --retry 2 \
    "https://codeload.github.com/FFmpeg/FFmpeg/tar.gz/$ffmpeg_revision" -o "$archive"
printf '%s  %s\n' fb1931fd4eb29297ee1c1017a24f800c4d8fbea35b4f2aaeb28308a48a9149b4 "$archive" | sha256sum -c -
tar -xzf "$archive" -C "$root/sources"
# Only the helper's pinned static decoder needs this multi-slice CRA seek fix.
# Strict decoding and the helper's complete requested-picture checks remain.
patch --fuzz=0 --directory="$root/sources/FFmpeg-$ffmpeg_revision" -p1 < "$source_dir/hevc-rasl-frame-thread.patch"
# FFmpeg's own 5e95a3ddfb and 22b96de803, which this pin predates. It dropped an
# RPU with one whole zero byte before the CRC when the payload is already
# aligned, and a CM v2.9 RPU with zeros after its terminator. FFmpeg 8.1.3
# carries the second; scripts/linux-video-ffmpeg-patches adds the first there.
patch --fuzz=0 --directory="$root/sources/FFmpeg-$ffmpeg_revision" -p1 < "$source_dir/dovi-full-alignment-byte.patch"
patch --fuzz=0 --directory="$root/sources/FFmpeg-$ffmpeg_revision" -p1 < "$source_dir/dovi-strip-zero-padding.patch"
cargo rustc --locked --release --jobs "$jobs" --manifest-path "$dovi/Cargo.toml" \
    -p dolby_vision --features dolby_vision/capi --crate-type staticlib
cp "$dovi/target/release/libdolby_vision.a" "$root/lib/libdovi.a"
# The shader compiler libplacebo embeds, static and position independent,
# with its SPIRV-Tools optimizer (fetch_renderer_sources.py pins all three).
cmake -S "$root/sources/glslang-16.6.0" -B "$root/glslang-build" -G Ninja \
    -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX="$root/glslang" \
    -DCMAKE_INSTALL_LIBDIR=lib -DBUILD_SHARED_LIBS=OFF -DCMAKE_POSITION_INDEPENDENT_CODE=ON \
    -DENABLE_OPT=ON -DGLSLANG_TESTS=OFF -DENABLE_GLSLANG_BINARIES=OFF \
    -DSPIRV_SKIP_TESTS=ON -DSPIRV_SKIP_EXECUTABLES=ON -DSPIRV_WERROR=OFF
cmake --build "$root/glslang-build" -j "$jobs"
cmake --install "$root/glslang-build"
# libplacebo finds glslang with the compiler's own search paths; only its static
# search (prefer_static) adds the SPIRV-Tools optimizer libraries to the link.
LIBRARY_PATH="$root/glslang/lib" CPATH="$root/glslang/include" \
meson setup "$root/placebo-build" "$root/sources/libplacebo-v7.387.0" \
    --prefix="$root/placebo" --buildtype=release -Dvulkan=enabled -Dopengl=disabled \
    -Dd3d11=disabled -Dglslang=enabled -Dshaderc=disabled -Ddovi=enabled \
    -Dlibdovi=disabled -Ddemos=false -Dtests=false -Dxxhash=enabled -Dprefer_static=true
LIBRARY_PATH="$root/glslang/lib" CPATH="$root/glslang/include" \
meson compile -C "$root/placebo-build" -j "$jobs"
meson install -C "$root/placebo-build"
# The pinned compiler, never a distribution copy, is what libplacebo linked.
if ! grep -q "$root/glslang/lib/libSPIRV-Tools-opt.a" "$root/placebo-build/build.ninja" ||
    grep -Eq '/usr/lib/[^ ]*lib(glslang|SPIRV)' "$root/placebo-build/build.ninja"; then
    echo 'libplacebo did not link the pinned glslang and SPIRV-Tools' >&2
    exit 1
fi
mkdir "$root/ffmpeg-build"
cd "$root/ffmpeg-build"
"$root/sources/FFmpeg-$ffmpeg_revision/configure" --prefix="$root/ffmpeg" \
    --disable-autodetect --disable-doc --disable-debug --disable-programs \
    --disable-everything --disable-network --disable-avdevice --disable-avfilter \
    --disable-swresample --disable-swscale --enable-static --disable-shared \
    --enable-avcodec --enable-avformat --enable-avutil --enable-decoder=hevc \
    --enable-parser=hevc --enable-bsf=dovi_split,hevc_mp4toannexb,extract_extradata \
    --enable-demuxer=matroska,hevc,mov --enable-muxer=matroska,nut,mp4 --enable-protocol=file \
    --enable-libdrm --enable-vaapi --enable-hwaccel=hevc_vaapi
make -j "$jobs"
make install

# Preserve the license texts of fetched Rust code linked into libdovi.
mkdir -p "$root/licenses/rust-crates"
registry=${CARGO_HOME:-"$HOME/.cargo"}/registry/src
find "$registry" -mindepth 2 -maxdepth 2 -type d | while IFS= read -r package; do
    name=$(basename "$package")
    mkdir -p "$root/licenses/rust-crates/$name"
    find "$package" -maxdepth 1 -type f \
        \( -iname 'license*' -o -iname 'copying*' -o -iname 'notice*' \) \
        -exec cp {} "$root/licenses/rust-crates/$name/" \;
done
