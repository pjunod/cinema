#!/bin/sh
# Rebuilds the boards with build.py, then renders each one to
# renderings/<name>.png with headless Chrome. An optional argument limits the
# run to boards whose name contains it.
cd "$(dirname "$0")" || exit 1
C="/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
PROFILE="${TMPDIR:-/tmp}/playback-info-shoot-chrome"
mkdir -p renderings
python3 build.py | tail -n +2 | while IFS="$(printf '\t')" read -r name size; do
  [ -n "$1" ] && ! echo "$name" | grep -q "$1" && continue
  w=${size%x*}; h=${size#*x}
  out=$name; [ "$name" = "Main" ] && out=WebOverview
  "$C" --headless=new --disable-gpu --hide-scrollbars --force-device-scale-factor=1 \
    --window-size="$w,$h" --virtual-time-budget=4000 --user-data-dir="$PROFILE" \
    --screenshot="renderings/$out.png" "file://$PWD/standalone/$name.html" >/dev/null 2>&1
done
ls renderings | wc -l
