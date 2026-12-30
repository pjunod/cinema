#!/bin/sh
# Prepare the one Dolby Vision RPU parser source every product binary is built
# from: dovi_tool 2.3.3 at a pinned commit, with its in-tree dolby_vision
# (byte-identical to crates.io 3.4.0) replaced by plurx's vendored, patched
# copy and bitvec_helpers patched to plurx's vendored copy.
#
# Both the DV helper bundle's libdovi.a (build-dependencies.sh, through the
# crate's C API) and the runtime's dovi_tool binary (Dockerfile.media-runtime,
# used by the disk conversion) are built from this tree, so neither can drift
# from the parser plurxd itself links: vendor/dolby_vision/PLURX-PATCH.md.
#
#   prepare-dovi-source.sh SOURCES_DIR VENDOR_DIR
#
# Prints the prepared tree's path. The workspace lock is dovi_tool.Cargo.lock
# beside this script: dovi_tool 2.3.3's own lock with bitvec_helpers resolved
# to the vendored path, so `cargo --locked` builds exactly what was reviewed.
set -eu
sources=${1:?usage: prepare-dovi-source.sh SOURCES_DIR VENDOR_DIR}
vendor=${2:?usage: prepare-dovi-source.sh SOURCES_DIR VENDOR_DIR}
source_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
revision=d1abe0e27ff2c7ab3339614d06db9f8a058af6b2
for crate in dolby_vision bitvec_helpers; do
    [ -f "$vendor/$crate/Cargo.toml" ] || { echo "missing vendored $crate in $vendor" >&2; exit 2; }
done
mkdir -p "$sources"
archive="$sources/dovi_tool-$revision.tar.gz"
[ -f "$archive" ] || curl --proto '=https' --tlsv1.2 --fail --location --retry 2 \
    "https://codeload.github.com/quietvoid/dovi_tool/tar.gz/$revision" -o "$archive"
printf '%s  %s\n' 0ebd39fa1ff4c5e74df6fab2695876aa145365beb4be93b153144358a282dbe9 "$archive" \
    | sha256sum -c - >&2
tree="$sources/dovi_tool-$revision"
rm -rf "$tree" "$sources/bitvec_helpers"
tar -xzf "$archive" -C "$sources"
rm -rf "$tree/dolby_vision"
cp -R "$vendor/dolby_vision" "$tree/dolby_vision"
cp -R "$vendor/bitvec_helpers" "$sources/bitvec_helpers"
grep -q '^\[\(patch\.crates-io\|workspace\)\]' "$tree/Cargo.toml" && {
    echo 'dovi_tool already declares [workspace] or [patch.crates-io]' >&2; exit 2; }
# dolby_vision joins the workspace so its C API builds from the same lock.
printf '\n[workspace]\nmembers = ["dolby_vision"]\n\n[patch.crates-io]\nbitvec_helpers = { path = "../bitvec_helpers" }\n' >> "$tree/Cargo.toml"
cp "$source_dir/dovi_tool.Cargo.lock" "$tree/Cargo.lock"
printf '%s\n' "$tree"
