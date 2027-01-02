#!/usr/bin/env bash
# Select the toolchain rust-toolchain.toml names and install only what is
# missing. Run from the checkout root.
#
# `rustup toolchain install` fetches the channel manifest even when nothing is
# left to install, so one dropped proxy connection could fail a job whose image
# already held the toolchain. This asks the local installation first.
set -euo pipefail

: "${GITHUB_ENV:?}" "${GITHUB_PATH:?}"
attempts=4
retry_delay="${RUST_TOOLCHAIN_RETRY_DELAY:-5}"

# The installer and checksum docker/Dockerfile.rust-gate uses.
rustup_version=1.28.2
rustup_sha256=20a06e644b0d9bd2fbdbfd52d42540bdde820ea7df86e92e533c073da0cdd43c

channel="$(sed -n 's/^channel = "\([0-9][0-9.]*\)"$/\1/p' rust-toolchain.toml)"
[[ "$channel" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || {
  echo "::error::rust-toolchain.toml names no exact Rust version" >&2
  exit 1
}
words() { tr -s '[]",' ' ' <<< "$1"; }
pinned="$(sed -n 's/^components = \(\[.*\]\)$/\1/p' rust-toolchain.toml)"
[ -n "$pinned" ] || {
  echo "::error::rust-toolchain.toml has no one-line components list" >&2
  exit 1
}
components="$(words "$pinned") $(words "${RUST_COMPONENTS:-}")"
targets="$(words "${RUST_TARGETS:-}")"

export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}"
echo "CARGO_HOME=$CARGO_HOME" >> "$GITHUB_ENV"
# Cargo defaults for CI; a job that set its own keeps it.
[ -n "${CARGO_INCREMENTAL+set}" ] || echo "CARGO_INCREMENTAL=0" >> "$GITHUB_ENV"
[ -n "${CARGO_TERM_COLOR+set}" ] || echo "CARGO_TERM_COLOR=always" >> "$GITHUB_ENV"

retry() {
  local attempt=1
  until "$@"; do
    if [ "$attempt" -ge "$attempts" ]; then
      echo "::error::$1 failed $attempts times" >&2
      return 1
    fi
    echo "$1 failed (attempt $attempt of $attempts); trying again in $((attempt * retry_delay)) s" >&2
    sleep "$((attempt * retry_delay))"
    attempt=$((attempt + 1))
  done
}

install_rustup() (
  # `until` turns errexit off in here, so each step says what its failure does.
  directory="$(mktemp -d "${TMPDIR:-/tmp}/rustup-init.XXXXXX")" || exit 1
  trap 'rm -rf "$directory"' EXIT
  curl -q --fail --silent --show-error --location --proto '=https' --proto-redir '=https' \
    --connect-timeout 20 --max-time 180 --output "$directory/rustup-init" \
    "https://static.rust-lang.org/rustup/archive/$rustup_version/x86_64-unknown-linux-gnu/rustup-init" || exit 1
  printf '%s  %s\n' "$rustup_sha256" "$directory/rustup-init" | sha256sum --check --strict || exit 1
  chmod 0755 "$directory/rustup-init" || exit 1
  "$directory/rustup-init" -y --no-modify-path --profile minimal --default-toolchain none
)

install_toolchain() {
  local flags=() name
  for name in $components; do flags+=(--component "$name"); done
  for name in $targets; do flags+=(--target "$name"); done
  # An image's own toolchain is on a lower overlay layer, where rename() fails.
  RUSTUP_PERMIT_COPY_RENAME=1 rustup toolchain install "$channel" --profile minimal --no-self-update ${flags[@]+"${flags[@]}"}
}

# Every question here is answered from disk. RUSTUP_AUTO_INSTALL=0 keeps a
# proxy from downloading the toolchain it is asked about.
installed() (
  export RUSTUP_AUTO_INSTALL=0
  toolchains="$(rustup toolchain list)" || exit 1
  grep -Eq "^${channel//./\\.}(-| |\$)" <<< "$toolchains" || exit 1
  present="$(rustup component list --installed --toolchain "$channel")" || exit 1
  for name in $components; do
    # rustup lists a renamed component without its -preview suffix.
    grep -Eq "^${name%-preview}(-preview)?(-|\$)" <<< "$present" || exit 1
  done
  for name in $targets; do
    grep -Fxq "rust-std-$name" <<< "$present" || exit 1
  done
  rustc "+$channel" --version | grep -F "rustc $channel " && cargo "+$channel" --version
)

if ! command -v rustup > /dev/null; then
  export PATH="$CARGO_HOME/bin:$PATH"
  echo "$CARGO_HOME/bin" >> "$GITHUB_PATH"
fi
if ! command -v rustup > /dev/null; then
  [ "$(uname -s)-$(uname -m)" = Linux-x86_64 ] || {
    echo "::error::no rustup here, and the pinned installer is for x86-64 Linux only" >&2
    exit 1
  }
  retry install_rustup
fi

if installed; then
  echo "Rust $channel is already installed; nothing to download."
else
  retry install_toolchain
  installed || {
    echo "::error::Rust $channel is still incomplete after its installation" >&2
    exit 1
  }
fi
# For commands outside the checkout, where rust-toolchain.toml does not apply.
rustup default "$channel" || echo "::warning::could not make Rust $channel the default toolchain"
