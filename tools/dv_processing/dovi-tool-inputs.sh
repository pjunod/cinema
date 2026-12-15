#!/bin/sh
# Print the identity of every file the runtime's dovi_tool is built from:
# prepare-dovi-source.sh, its lock and the vendored parser crates
# (Markdown left out: documentation, not build input).
#
#   dovi-tool-inputs.sh TOOLS_DIR VENDOR_DIR
#
# The media runtime records this beside the binary at publication
# (Dockerfile.media-runtime, dovi-tool-build). The application image prints
# it again from its own tree and refuses a runtime whose dovi_tool was built
# from another parser: the answer is a new runtime publication.
set -eu
tools=$(CDPATH= cd -- "${1:?usage: dovi-tool-inputs.sh TOOLS_DIR VENDOR_DIR}" && pwd)
vendor=$(CDPATH= cd -- "${2:?usage: dovi-tool-inputs.sh TOOLS_DIR VENDOR_DIR}" && pwd)
LC_ALL=C
export LC_ALL
cd "$tools"
sha256sum prepare-dovi-source.sh dovi_tool.Cargo.lock
cd "$vendor"
# An assignment keeps find's exit status, which a pipe would lose.
files=$(find dolby_vision bitvec_helpers -type f ! -name '*.md')
[ -n "$files" ] || { echo "no vendored parser files in $vendor" >&2; exit 2; }
printf '%s\n' "$files" | sort | while IFS= read -r file; do
    sha256sum "$file"
done
