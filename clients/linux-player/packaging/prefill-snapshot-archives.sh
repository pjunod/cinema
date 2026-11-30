#!/usr/bin/env bash
# Fill the build or verifier cache from the ordinary Ubuntu pool when the exact
# package selected by the pinned, signed snapshot is still available there.
# Binding every download to the solver's SHA-512 preserves the snapshot.
set -euo pipefail

archives=/apt-cache/archives
[ -d "$archives" ] || exit 0
work=$(mktemp -d "$archives/.plurx-prefill.XXXXXXXX")
trap 'rm -rf -- "$work"' EXIT
if ! apt-get -o Acquire::ForceHash=SHA512 --print-uris "$@" > "$work/plan"; then
  echo "apt-snapshot: cache prefill could not resolve the install; using snapshot"
  exit 0
fi

snapshot="'https://snapshot.ubuntu.com/ubuntu/"
archive='https://archive.ubuntu.com/ubuntu/'
declare -a downloads=() packages=() hashes=()
while read -r uri name size checksum extra; do
  [[ $uri == "$snapshot"* && $uri == *"'" && -z $extra ]] || continue
  relative=${uri#"$snapshot"}
  relative=${relative%\'}
  pool=${relative#*/}
  [[ $relative =~ ^[0-9]{8}T[0-9]{6}Z/pool/[a-zA-Z0-9_./+~%-]+\.deb$ ]] || continue
  [[ $pool != *../* && $name =~ ^[a-zA-Z0-9._+~%-]+\.deb$ ]] || continue
  [[ $size =~ ^[0-9]+$ && $checksum =~ ^SHA512:[0-9a-f]{128}$ ]] || continue
  [ ! -f "$archives/$name" ] || continue
  downloads+=("$archive$pool" "$work/$name" "$checksum")
  packages+=("$name")
  hashes+=("${checksum#SHA512:}")
done < "$work/plan"

[ "${#downloads[@]}" -gt 0 ] || exit 0
# Try the public pool briefly. APT fetches any remaining files from the
# original snapshot and checks them as part of the normal installation.
timeout 150 /usr/lib/apt/apt-helper -o Acquire::Retries=0 -o Acquire::https::Timeout=15 \
  download-file "${downloads[@]}" > "$work/download.log" 2>&1 || true
available=0
for index in "${!packages[@]}"; do
  name=${packages[index]}
  [ -f "$work/$name" ] || continue
  observed=$(sha512sum "$work/$name")
  [ "${observed%% *}" = "${hashes[index]}" ] || continue
  mv -n -- "$work/$name" "$archives/$name"
  available=$((available + 1))
done
printf 'apt-snapshot: cached %s of %s requested files from the public Ubuntu pool\n' \
  "$available" "${#packages[@]}"
