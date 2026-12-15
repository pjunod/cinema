#!/bin/sh
# Print the identity of every file that defines the published DV build
# dependencies. The dependency image records this at publication; an
# application build compares its own tree and refuses a dependency prefix
# that was built from different inputs.
set -eu
[ "$#" -eq 0 ] || { echo 'usage: dependency-inputs.sh' >&2; exit 2; }
LC_ALL=C
export LC_ALL
source_dir=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd)
vendor=${PLURX_DV_VENDOR:-"$source_dir/../../vendor"}
cd "$source_dir"
sha256sum build-dependencies.sh build-requirements.txt dovi_tool.Cargo.lock \
    fetch_renderer_sources.py prepare-dovi-source.sh *.patch
# Every file of the vendored parser crates libdovi.a is built from. Markdown
# is left out: it is documentation, and editing it must not call for a new
# dependency publication. An assignment keeps find's exit status, which a
# pipe would lose.
cd "$vendor"
files=$(find dolby_vision bitvec_helpers -type f ! -name '*.md')
[ -n "$files" ] || { echo "no vendored parser files in $vendor" >&2; exit 2; }
printf '%s\n' "$files" | sort | while IFS= read -r file; do
    sha256sum "$file"
done
