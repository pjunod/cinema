#!/usr/bin/env bash
set -euo pipefail

: "${PLURX_FFMPEG:?set PLURX_FFMPEG to the shipped ffmpeg executable}"
PLURX_FFPROBE="${PLURX_FFPROBE:-ffprobe}"
work="$(mktemp -d "${TMPDIR:-/tmp}/plurx-interlace.XXXXXX")"
trap 'rm -rf "$work"' EXIT

make_interlaced() {
  name="$1" size="$2" source_rate="$3" interlace="$4" parity="$5"
  "$PLURX_FFMPEG" -hide_banner -loglevel error -y \
    -f lavfi -i "testsrc2=size=${size}:rate=${source_rate}:duration=4" \
    -vf "tinterlace=mode=${interlace},setfield=${parity}" -c:v ffv1 "$work/${name}.mkv"
}

verify_bwdif() {
  name="$1"
  input_rate="$($PLURX_FFPROBE -v error -select_streams v:0 \
    -show_entries stream=avg_frame_rate -of default=nw=1:nk=1 "$work/${name}.mkv")"
  "$PLURX_FFMPEG" -hide_banner -loglevel error -y -i "$work/${name}.mkv" \
    -vf "bwdif=mode=send_frame:parity=auto:deint=interlaced,scale=-2:'min(1080,ih)'" \
    -c:v libx264 -preset ultrafast -pix_fmt yuv420p "$work/${name}-out.mkv"
  output_rate="$($PLURX_FFPROBE -v error -select_streams v:0 \
    -show_entries stream=avg_frame_rate -of default=nw=1:nk=1 "$work/${name}-out.mkv")"
  test "$input_rate" = "$output_rate"

  summary="$($PLURX_FFMPEG -hide_banner -i "$work/${name}-out.mkv" \
    -vf idet -an -f null - 2>&1 | grep 'Multi frame detection' | tail -1)"
  counts="$(printf '%s\n' "$summary" | sed -E \
    's/.*TFF:[[:space:]]*([0-9]+).*BFF:[[:space:]]*([0-9]+).*Progressive:[[:space:]]*([0-9]+).*/\1 \2 \3/')"
  read -r tff bff progressive <<<"$counts"
  total=$((tff + bff + progressive))
  test "$total" -gt 0
  test $((progressive * 100)) -ge $((total * 95))
}

make_interlaced tff-480 720x480 60000/1001 interleave_top tff
make_interlaced tff-576 720x576 50 interleave_top tff
make_interlaced tff-1080 1920x1080 60000/1001 interleave_top tff
make_interlaced bff-480 720x480 60000/1001 interleave_bottom bff
for fixture in tff-480 tff-576 tff-1080 bff-480; do verify_bwdif "$fixture"; done

# The progressive control never receives bwdif in the production plan, so the
# pre-S-08 and S-08 command are deliberately the same bytes.
"$PLURX_FFMPEG" -hide_banner -loglevel error -y \
  -f lavfi -i "testsrc2=size=1920x1080:rate=60000/1001:duration=2" \
  -vf "scale=-2:'min(1080,ih)'" -c:v libx264 -preset ultrafast -pix_fmt yuv420p \
  -f h264 "$work/progressive-before.h264"
"$PLURX_FFMPEG" -hide_banner -loglevel error -y \
  -f lavfi -i "testsrc2=size=1920x1080:rate=60000/1001:duration=2" \
  -vf "scale=-2:'min(1080,ih)'" -c:v libx264 -preset ultrafast -pix_fmt yuv420p \
  -f h264 "$work/progressive-after.h264"
cmp "$work/progressive-before.h264" "$work/progressive-after.h264"

# Hard telecine (24p film carried as 60i with 3:2 pulldown). Cinema does not
# inverse-telecine (INTERLACE-IN-THE-MEDIA-CONTRACT.md §3.6 and §7): the
# production chain keeps the 29.97 frame grid and deinterlaces the combed
# frames. Its output must keep every frame and must not stay combed. The
# reference is the same pulldown with each frame's fields re-matched
# (fieldmatch without decimate), which yields clean film pictures on the same
# 3:2 grid, so frames line up one to one. The raw telecine is measured against
# the same reference to prove the bound separates combed from clean frames.
min_frame_psnr() {
  "$PLURX_FFMPEG" -hide_banner -i "$1" -i "$2" -filter_complex \
    "[0:v]format=yuv420p[a];[1:v]format=yuv420p[b];[a][b]psnr=stats_file=$work/psnr.log" \
    -an -f null - >/dev/null 2>&1
  awk '{ for (i = 1; i <= NF; i++) if ($i ~ /^psnr_y:/) {
           split($i, f, ":"); v = (f[2] == "inf") ? 99 : f[2] + 0
           if (min == "" || v < min) min = v } }
       END { print min }' "$work/psnr.log"
}
frame_count() {
  "$PLURX_FFPROBE" -v error -select_streams v:0 -count_frames \
    -show_entries stream=nb_read_frames -of default=nw=1:nk=1 "$1"
}
"$PLURX_FFMPEG" -hide_banner -loglevel error -y \
  -f lavfi -i "testsrc2=size=720x480:rate=24000/1001:duration=4" \
  -vf "telecine=pattern=32" -c:v ffv1 "$work/hard-telecine.mkv"
"$PLURX_FFMPEG" -hide_banner -loglevel error -y -i "$work/hard-telecine.mkv" \
  -vf fieldmatch -c:v ffv1 "$work/hard-telecine-reference.mkv"
verify_bwdif_cadence() {
  name="$1"
  "$PLURX_FFMPEG" -hide_banner -loglevel error -y -i "$work/${name}.mkv" \
    -vf "bwdif=mode=send_frame:parity=auto:deint=interlaced,scale=-2:'min(1080,ih)'" \
    -c:v libx264 -preset ultrafast -qp 0 -pix_fmt yuv420p "$work/${name}-out.mkv"
  test "$(frame_count "$work/${name}.mkv")" = "$(frame_count "$work/${name}-out.mkv")"
  input_rate="$($PLURX_FFPROBE -v error -select_streams v:0 \
    -show_entries stream=avg_frame_rate -of default=nw=1:nk=1 "$work/${name}.mkv")"
  output_rate="$($PLURX_FFPROBE -v error -select_streams v:0 \
    -show_entries stream=avg_frame_rate -of default=nw=1:nk=1 "$work/${name}-out.mkv")"
  test "$input_rate" = "$output_rate"
}
verify_bwdif_cadence hard-telecine
combed="$(min_frame_psnr "$work/hard-telecine.mkv" "$work/hard-telecine-reference.mkv")"
clean="$(min_frame_psnr "$work/hard-telecine-out.mkv" "$work/hard-telecine-reference.mkv")"
awk -v combed="$combed" -v clean="$clean" 'BEGIN { exit !(combed < 30 && clean >= 33) }'

# Mixed cadence: telecined film, native 60i video, then film again. The chain
# applies no decimation, so native video pictures are never dropped and the
# grid is unchanged across both cuts.
"$PLURX_FFMPEG" -hide_banner -loglevel error -y -i "$work/hard-telecine.mkv" \
  -i "$work/tff-480.mkv" -i "$work/hard-telecine.mkv" -filter_complex \
  "[1:v]trim=duration=2,setpts=PTS-STARTPTS[n];[0:v][n][2:v]concat=n=3:v=1[v]" \
  -map "[v]" -c:v ffv1 "$work/mixed-cadence.mkv"
verify_bwdif_cadence mixed-cadence

# A field-order tag alone must not make genuinely progressive frames visibly
# diverge. The bounded idet pass must overrule this flag before planning, so
# the chosen output omits bwdif and remains identical to the control chain.
"$PLURX_FFMPEG" -hide_banner -loglevel error -y \
  -f lavfi -i "testsrc=size=640x360:rate=30000/1001:duration=10" \
  -vf "setfield=tff" -c:v ffv1 "$work/misflagged.mkv"
summary="$($PLURX_FFPROBE -hide_banner -v info -f lavfi \
  -i "movie=$work/misflagged.mkv:si=0,trim=duration=10,idet" \
  -show_entries frame=media_type -of compact=p=0:nk=1 2>&1 | \
  grep 'Multi frame detection' | tail -1)"
counts="$(printf '%s\n' "$summary" | sed -E \
  's/.*TFF:[[:space:]]*([0-9]+).*BFF:[[:space:]]*([0-9]+).*Progressive:[[:space:]]*([0-9]+).*Undetermined:[[:space:]]*([0-9]+).*/\1 \2 \3 \4/')"
read -r tff bff progressive undetermined <<<"$counts"
total=$((tff + bff + progressive + undetermined))
test "$total" -gt 0
test $((progressive * 100)) -gt $((total * 90))
"$PLURX_FFMPEG" -hide_banner -loglevel error -y -i "$work/misflagged.mkv" \
  -vf "scale=-2:'min(1080,ih)'" -c:v libx264 -preset ultrafast -pix_fmt yuv420p \
  -f h264 "$work/misflagged-planned.h264"
"$PLURX_FFMPEG" -hide_banner -loglevel error -y \
  -f lavfi -i "testsrc=size=640x360:rate=30000/1001:duration=10" \
  -vf "scale=-2:'min(1080,ih)'" -c:v libx264 -preset ultrafast -pix_fmt yuv420p \
  -f h264 "$work/misflagged-control.h264"
psnr="$($PLURX_FFMPEG -hide_banner -i "$work/misflagged-planned.h264" \
  -i "$work/misflagged-control.h264" -filter_complex "[0:v][1:v]psnr" \
  -an -f null - 2>&1 | grep 'average:' | tail -1 | sed -E 's/.*average:([^ ]+).*/\1/')"
awk -v value="$psnr" 'BEGIN { exit !(value == "inf" || value + 0 >= 40) }'
