# syntax=docker/dockerfile:1

ARG PLURX_MEDIA_RUNTIME_REPOSITORY=ghcr.io/pjunod/cinema-media-runtime

# The compiler the daemon is built with: the pinned Debian base plus the
# toolchain rust-toolchain.toml names, and nothing of the source tree. It is a
# stage of its own so that it can be published once and pulled, instead of
# downloaded from static.rust-lang.org inside a build. `1-bookworm` floats, and
# what floats with it is this image's Debian system libraries and its own
# rustup, so the base is pinned by digest; `scripts/image-base-drift` prints
# that digest beside the current upstream one and the weekly Rust dependency
# audit runs it.
#
# Full CI's `package and smoke` does not execute this stage. It passes the
# published copy as the named build context `build-toolchain`, which BuildKit
# substitutes for the stage, so that build downloads no compiler and pulls no
# base from docker.io. A runner's BuildKit cache cannot be what keeps the
# toolchain: the arm64 packaging guest prunes its builder to a budget smaller
# than one build, and the prune evicted this layer after every job
# (docs/ci/RUST-TOOLCHAIN-IMAGE.md). A build given no such context (the
# release publisher, `make docker-up` on a node, the public mirror) runs the
# stage as written.
#
# The two lines below are the pin: the sha256 of this stage's instructions and
# rust-toolchain.toml, and the index published from them. Change either input
# and a contract fails until a pin made for the new sha256 is recorded;
# `scripts/rust-toolchain-image pin` takes that sha256 from the publish run
# and refuses any other. The image records it too, and the job compares the
# pulled image's record with this tree before it compiles.
# build-toolchain-recipe-sha256: 97d92d63413179e968a5a4c4bd4d85e3ec0753125404707454b147dd05f8f9ee
# build-toolchain-image: noirr/plurx-rust-toolchain@sha256:9a21aba629df31b047e725d034c7df5acf0b0c330f5b079d2c7fd7e1712c29ed
FROM rust:1-bookworm@sha256:93ce27a88655056a51dbdd8f5f2d7ddc071c7b0070fb288a37b5a285fc83971e AS build-toolchain
WORKDIR /src
COPY rust-toolchain.toml ./
# Keep the manager provided by the pinned image while installing the toolchain.
RUN rustup toolchain install --profile minimal --no-self-update \
    && rustc --version | grep -F "rustc $(sed -n 's/^channel = "\(.*\)"$/\1/p' rust-toolchain.toml) "

FROM build-toolchain AS build
# From here a missing toolchain or component is a build error, not a silent
# download (rustup 1.28+).
ENV RUSTUP_AUTO_INSTALL=0
# The stage above, or the published image standing in for it, must carry the
# compiler this checkout names. Checked here, offline, before any per-commit
# ARG or ENV: those carry the commit (its SHA, ref and time), and an
# instruction after a changed one misses the cache.
COPY rust-toolchain.toml ./
RUN rustc --version | grep -F "rustc $(sed -n 's/^channel = "\(.*\)"$/\1/p' rust-toolchain.toml) " \
    || { echo 'FATAL: the build-toolchain stage does not carry the compiler rust-toolchain.toml names.' >&2; \
         echo 'Publish and pin a new toolchain image: docs/ci/RUST-TOOLCHAIN-IMAGE.md.' >&2; exit 1; }
# `.git` is not in the build context (see .dockerignore), so the build script
# can't derive the commit itself — CI passes it in, e.g.
#   docker build --build-arg PLURX_BUILD_REF="$(git describe --tags --always --dirty)"
# Left empty, the binary reports its version with build "unknown", which is
# honest about a context that genuinely has no commit in it.
ARG PLURX_BUILD_REF=""
ENV PLURX_BUILD_REF=${PLURX_BUILD_REF}
ARG PLURX_BUILD_SHA=""
ENV PLURX_BUILD_SHA=${PLURX_BUILD_SHA}
# The commit's committer time, so two builds of one commit stamp the same
# `built_at` into plurxd (crates/plurxd-version/build_support/source_date.rs) and
# BuildKit writes the same image timestamps. Every caller derives it:
#   docker build --build-arg SOURCE_DATE_EPOCH="$(git log -1 --format=%ct)"
# Left unset, build.rs falls back to the compile clock, because this context
# has no `.git` to read the commit time from.
ARG SOURCE_DATE_EPOCH
ARG TARGETARCH
# Compile parallelism. Unset, cargo uses every CPU the build can see, which is
# what `make docker-up` on a node wants. A host that has to bound the compile
# passes `--build-arg CARGO_BUILD_JOBS=N` (ARG values reach RUN as environment).
# CI does not build this stage; its compiles are bounded in the workflows.
ARG CARGO_BUILD_JOBS
# Which daemon this image carries. `standalone` is SQLite-only: no Hiqlite,
# Hiqlite-WAL or OpenRaft, and no plurx-cluster-check. `cluster` compiles in
# cluster support and the stopped-node tooling, for an installation that is
# configured for a cluster. `make docker-up` asks scripts/plurxd-variant;
# release, CI and fleet images pass `cluster` explicitly
# (docs/cluster/STANDALONE-SQLITE-PORT.md §3). An empty value means
# standalone: deploy/docker-compose.yml passes the argument through empty when
# .env does not set it, so scripts/plurxd-variant can tell "unset" from a choice.
ARG PLURXD_VARIANT=standalone
COPY . .
# The target dirs below are cache mounts that outlive any one checkout, and
# cargo decides a path crate is fresh from file mtimes, not contents. A node
# that builds several commits can therefore end up linking plurxd against a
# stale workspace-crate rlib (2026-09-28: `normalize_sup_cancellable_into`
# "not found" in a tree that defines it). Touching every workspace and vendored
# file first (sources and the web assets build.rs watches) makes the mounts
# cache registry dependencies only.
RUN --mount=type=cache,id=plurx-cargo-registry,sharing=locked,target=/usr/local/cargo/registry \
    --mount=type=cache,id=plurx-target-plurxd-${TARGETARCH},sharing=locked,target=/src/target-plurxd \
    --mount=type=cache,id=plurx-target-cluster-check-${TARGETARCH},sharing=locked,target=/src/target-cluster-check \
    find crates vendor -type f -exec touch {} + \
    && ! cargo tree --locked -p plurxd -e features --features cluster \
        | grep -q 'cluster-read-cost-validation' \
    && case "${PLURXD_VARIANT:-standalone}" in \
         standalone) set -- ;; \
         cluster) set -- --features cluster ;; \
         *) echo "FATAL: PLURXD_VARIANT must be standalone or cluster, not '$PLURXD_VARIANT'." >&2; exit 1 ;; \
       esac \
    && CARGO_TARGET_DIR=/src/target-plurxd cargo build --locked --release -p plurxd "$@" \
    && cp target-plurxd/release/plurxd /plurxd \
    && cp target-plurxd/release/plurxd.dwp /plurxd.dwp \
    && mkdir /cluster-tools \
    && if [ "$PLURXD_VARIANT" = cluster ]; then \
         CARGO_TARGET_DIR=/src/target-cluster-check cargo build --locked --release -p plurx-cluster-check \
         && cp target-cluster-check/release/plurx-cluster-check /cluster-tools/plurx-cluster-check \
         && cp target-cluster-check/release/plurx-cluster-check.dwp /cluster-tools/plurx-cluster-check.dwp; \
       fi

# The DV helper bundle is application source: plurxd compiles the identity of
# tools/dv_processing into itself and refuses a bundle built from any other
# sources, so the bundle is compiled here, from this build context, and never
# taken from a published image. Only its expensive dependencies are published:
# FFmpeg, libplacebo and libdovi built from pinned sources, with the compiler
# and headers the helpers need. `scripts/media-runtime pin-dv-dependencies`
# writes this digest and the dependency input identity below together.
# The line below identifies the dependency stage of docker/Dockerfile.media-runtime
# (its base, Debian snapshot and package list included) that this image was
# published from. A contract fails when that recipe changes without a pin.
# dv-dependency-recipe-sha256: 9872101c8f80468c5e841938d57c8b4582ac8d0c4369aa8130f03ff2f420d280
FROM ${PLURX_MEDIA_RUNTIME_REPOSITORY}@sha256:b272a13b6e345c496cf9b3943eefdb11bf5cab99c6fc99bcc99d1508c1a3263e AS dv-processing-dependencies

# These stages sit before runtime-assets so release packaging keeps them
# (validation/release_dockerfile.py); they see no daemon source.
FROM dv-processing-dependencies AS dv-processing-helpers
ARG PLURX_DV_DEPENDENCY_INPUTS="sha256:dcade695d329d79557ee5af0ef3cb8d11bcf4f55fd6aff9e06bae8e656ae05d3"
COPY vendor/dolby_vision /build-inputs/vendor/dolby_vision/
COPY vendor/bitvec_helpers /build-inputs/vendor/bitvec_helpers/
COPY tools/dv_processing /build-inputs/dv_processing
COPY LICENSE NOTICE /build-inputs/project-notices/
ENV PLURX_DV_PROJECT_NOTICES=/build-inputs/project-notices PLURX_DV_VENDOR=/build-inputs/vendor
# The published prefix records the files it was built from. Refuse it when
# this tree's decoder patches, source pins or dependency recipe differ: the
# answer is a new dependency publication, never a bundle that claims sources
# its libraries were not built from.
RUN sh /build-inputs/dv_processing/dependency-inputs.sh > /build-inputs/application-inputs.sha256 \
    && { cmp /build-inputs/application-inputs.sha256 /opt/dv-dependencies/build-inputs.sha256 \
      && test "sha256:$(sha256sum < /opt/dv-dependencies/build-inputs.sha256 | cut -d' ' -f1)" = "$PLURX_DV_DEPENDENCY_INPUTS" \
      || { echo 'FATAL: the pinned DV build dependencies were built from other inputs than this tree.' >&2; \
           diff /opt/dv-dependencies/build-inputs.sha256 /build-inputs/application-inputs.sha256 >&2; \
           echo 'Publish new dependencies and pin them: docs/ci/MEDIA-RUNTIME.md.' >&2; exit 1; }; } \
    && sh /build-inputs/dv_processing/build-bundle.sh /opt/dv-dependencies /opt/dv-bundle \
    && python3 /opt/dv-bundle/sources/bundle-manifest.py /opt/dv-bundle/sources /opt/dv-bundle --verify
# The display-management active-area controls (CM v2.9 and CM v4.0 L5) are C
# against the same headers the helpers compile. Nothing else in CI has those
# headers, so they run here: a failing control fails the image. CPU only.
RUN placebo_pc=$(dirname "$(find /opt/dv-dependencies/placebo/lib -name libplacebo.pc -print)") \
    && cc -std=c11 -O2 -Wall -Wextra -Werror -I/opt/dv-dependencies/include \
        /build-inputs/dv_processing/controls/test_dm_active_area.c \
        $(PKG_CONFIG_PATH="$placebo_pc" pkg-config --cflags --libs libplacebo) -lm \
        -o /build-inputs/test_dm_active_area \
    && LD_LIBRARY_PATH=/opt/dv-bundle/lib /build-inputs/test_dm_active_area
# The closed-form display-management control: family and trim selection on the
# committed RPU tags through the patched parser, range and monotonicity at
# every bucket, and the model's pinned golden values. CPU only, the flags of
# build_target_controls.sh; a model change that moves the goldens fails here.
RUN placebo_pc=$(dirname "$(find /opt/dv-dependencies/placebo/lib -name libplacebo.pc -print)") \
    && cc -O2 -fno-math-errno -std=c11 -Wall -Wextra -Werror -I/opt/dv-dependencies/include \
        /build-inputs/dv_processing/controls/test_dv_dm.c /opt/dv-dependencies/lib/libdovi.a \
        $(PKG_CONFIG_PATH="$placebo_pc" pkg-config --cflags --libs libplacebo) -lm -lpthread -ldl \
        -o /build-inputs/test_dv_dm \
    && LD_LIBRARY_PATH=/opt/dv-bundle/lib /build-inputs/test_dv_dm /build-inputs/dv_processing/controls/tags
# libdovi.a is built from plurx's patched parser (vendor/dolby_vision), so
# every RPU of the SYNTHETIC CM4+ vectors parses and writes back byte for
# byte, and keeps its unknown extension levels through the conversion
# author_p81 runs; check_unknown_levels.py judges the result independently.
COPY crates/plurx-core/tests/fixtures/dv-synthetic/ /build-inputs/dv-synthetic/
RUN cc -std=c11 -O2 -Wall -Wextra -Werror -I/opt/dv-dependencies/include \
        /build-inputs/dv_processing/controls/test_libdovi_unknown_levels.c /opt/dv-dependencies/lib/libdovi.a \
        -lm -lpthread -ldl -o /build-inputs/test_libdovi_unknown_levels \
    && for name in p81 p7-fel; do \
        /build-inputs/test_libdovi_unknown_levels /build-inputs/dv-synthetic/SYNTHETIC-cm4plus-$name.hevc \
            /build-inputs/libdovi-$name.hevc \
        && python3 /build-inputs/dv_processing/controls/check_unknown_levels.py \
            /build-inputs/dv-synthetic/SYNTHETIC-cm4plus-$name.manifest.json /build-inputs/libdovi-$name.hevc \
        || exit 1; \
    done \
    && rm /build-inputs/test_libdovi_unknown_levels /build-inputs/libdovi-*.hevc
# The helpers' FFmpeg must take the whole zero byte some encoders add before
# the RPU CRC, and zeros after its terminator, and keep refusing malformed
# RPUs: a refused RPU leaves the picture without the metadata the renderer
# requires. Original samples through the renderer's decoder settings, CPU only.
COPY tests/operations/dovi_rpu_samples.py /build-inputs/tests/operations/
COPY crates/plurxd/fixtures/linux-dolby/p5_4k24_fresh.mp4 /build-inputs/
RUN cc -std=c11 -O2 -Wall -Wextra -Werror /build-inputs/dv_processing/controls/test_rpu_padding.c \
        $(PKG_CONFIG_PATH=/opt/dv-dependencies/ffmpeg/lib/pkgconfig pkg-config --static --cflags --libs libavformat libavcodec libavutil) \
        -lm -lpthread -ldl -o /build-inputs/test_rpu_padding \
    && python3 -B /build-inputs/dv_processing/controls/test_rpu_padding.py \
        --samples /build-inputs/tests/operations --clip /build-inputs/p5_4k24_fresh.mp4 \
        --decoder /build-inputs/test_rpu_padding
# The title scanner's untagged-Matroska completeness controls run the scanner
# just built over byte-edited copies of a committed fixture. Demux only, so
# CPU only: a failing case fails the image.
RUN LD_LIBRARY_PATH=/opt/dv-bundle/lib python3 \
        /build-inputs/dv_processing/controls/test_scan_segment_endpoint.py \
        --scanner /opt/dv-bundle/bin/scan_title
# The F+ statistics pass classes an access unit without its enhancement-layer
# picture as a pairing refusal (exit 4), not a generic decode failure. Its
# --refit-stats mode decodes in software, so CPU only. A served window whose
# enhancement layer does not restart with its base layer gets the same status
# before anything is decoded.
RUN LD_LIBRARY_PATH=/opt/dv-bundle/lib python3 \
        /build-inputs/dv_processing/controls/test_refit_pairing_exit.py \
        --helper /opt/dv-bundle/bin/segment_decode_render
# The base reconstruction control drives the production base renderer, which
# needs a Vulkan device. This stage has the compiler and headers but no
# Vulkan driver, so it only compiles the control, with the helper's own
# flags; the runtime stage below runs it on that image's software device.
RUN placebo_pc=$(dirname "$(find /opt/dv-dependencies/placebo/lib -name libplacebo.pc -print)") \
    && mkdir /opt/dv-controls \
    && sh /build-inputs/dv_processing/dovi-tool-inputs.sh /build-inputs/dv_processing /build-inputs/vendor \
        > /opt/dv-controls/dovi-tool-inputs.sha256 \
    && cc -O2 -fno-math-errno -frounding-math -ffp-contract=off -std=c11 -Wall -Wextra -Werror -Wno-unused-function \
        -I/opt/dv-dependencies/include \
        /build-inputs/dv_processing/controls/test_base_master_black.c /opt/dv-dependencies/lib/libdovi.a \
        $(PKG_CONFIG_PATH=/opt/dv-dependencies/ffmpeg/lib/pkgconfig pkg-config --static --cflags --libs libavformat libavcodec libavutil) \
        $(PKG_CONFIG_PATH="$placebo_pc" pkg-config --cflags --libs libplacebo) -lm -lpthread -ldl \
        -o /opt/dv-controls/test_base_master_black

# Published media dependencies are independent of application source, but
# for one thing: dovi_tool is built from the parser sources
# (tools/dv_processing/dovi-tool-inputs.sh), and the runtime stage refuses a
# pin whose dovi_tool came from others. A base published before 2026-11-12
# still carries a DV helper bundle of its own. The runtime stage below
# discards it and installs the one built from this context.
# The speech engines are the other exception. The line below identifies their
# stage of docker/Dockerfile.media-runtime and the files it builds from, as
# `scripts/media-runtime pin` recorded them. A contract fails when they change
# without a pin, and the runtime stage compares the image's own record.
# subtitle-engine-recipe-sha256: 1c754809aa585bf01ced7aaaf6b30f7b8913672baf521f75c116e8ab6a5ae955
FROM ${PLURX_MEDIA_RUNTIME_REPOSITORY}@sha256:73282be7da2c2f45c4001b04c87ba9ca17bac2f8622d1092e560fb9221f25f56 AS runtime-assets

# M5's CI image uses the shipped runtime's media assets, not a second ffmpeg
# install on a persistent runner. These two tool images are pinned by index
# digest just like the release bases; neither builds the release binaries.
FROM rust:1-bookworm@sha256:93ce27a88655056a51dbdd8f5f2d7ddc071c7b0070fb288a37b5a285fc83971e AS ci-rust-toolchain
FROM node:22.23.4-bookworm-slim@sha256:de170b39439eb0e5a3444ad7d60b015614a381e10fecae2e30ec9e735122f38d AS ci-node-toolchain
# The Docker client and compose plugin only: the contract tests that resolve a
# compose file or inspect through a socket need the CLI, never a daemon.
FROM docker:27.5.1-cli@sha256:851f91d241214e7c6db86513b270d58776379aacc5eb9c4a87e5b47115e3065c AS ci-docker-cli

FROM runtime-assets AS ci
ARG PLURX_CI_SOURCE_SHA=""
ARG TARGETARCH
LABEL org.opencontainers.image.revision="${PLURX_CI_SOURCE_SHA}"
ENV CARGO_HOME=/usr/local/cargo \
    RUSTUP_HOME=/usr/local/rustup \
    PLAYWRIGHT_BROWSERS_PATH=/opt/playwright-browsers \
    PATH=/usr/local/cargo/bin:/opt/playwright-venv/bin:${PATH} \
    PLURX_FFMPEG=/usr/lib/jellyfin-ffmpeg/ffmpeg \
    PLURX_FFPROBE=/usr/lib/jellyfin-ffmpeg/ffprobe \
    PLURX_BOUND_FFPROBE=/usr/local/lib/plurx/ffprobe \
    PLURX_TEST_MANAGED_FFMPEG=/usr/lib/jellyfin-ffmpeg/ffmpeg
# Copy the pinned rustup launcher, not the source image's default compiler;
# only the repository-pinned 1.97.1 toolchain belongs in this CI layer.
COPY --from=ci-rust-toolchain /usr/local/cargo/bin /usr/local/cargo/bin
COPY --from=ci-node-toolchain /usr/local/bin/node /usr/local/bin/node
# npm with the same Node: scripts/web-types installs its locked TypeScript.
COPY --from=ci-node-toolchain /usr/local/lib/node_modules/npm /usr/local/lib/node_modules/npm
COPY --from=ci-docker-cli /usr/local/bin/docker /usr/local/bin/docker
COPY --from=ci-docker-cli /usr/local/libexec/docker/cli-plugins/docker-compose /usr/local/libexec/docker/cli-plugins/docker-compose
COPY LICENSE NOTICE THIRD-PARTY-NOTICES.md /usr/share/doc/plurx/
COPY licenses/ /usr/share/doc/plurx/licenses/
# Keep both the daemon's explicit path and shell-invoked fixture generation on
# jellyfin-ffmpeg 8. Debian bookworm's /usr/bin/ffmpeg remains the release
# fallback, but must never answer an M5 CI job's bare `ffmpeg` invocation.
# A media base published before 2026-11-12 carries a DV helper bundle from
# other sources than any checkout this image will test. Nothing here builds
# one, so the stale directory goes: an absent bundle is ordinary, a refused
# one is not.
RUN rm -rf /usr/lib/plurx/dv-processing \
    && ln -s /usr/lib/jellyfin-ffmpeg/ffmpeg /usr/local/bin/ffmpeg \
    && ln -s /usr/lib/jellyfin-ffmpeg/ffprobe /usr/local/bin/ffprobe \
    # bookworm's curl is 7.88; the lanes' bounded downloads need 8.4
    # (--max-filesize on unknown-length bodies). Only curl and libcurl4 come
    # from bookworm-backports, from a fixed snapshot so the build reproduces,
    # at exactly the versions below; the pin keeps every other package on
    # bookworm. Same snapshot as docker/Dockerfile.pi.
    && printf 'deb [check-valid-until=no] http://snapshot.debian.org/archive/debian/20260928T000000Z bookworm-backports main\n' \
         > /etc/apt/sources.list.d/plurx-ci-backports.list \
    && printf 'Package: *\nPin: release n=bookworm-backports\nPin-Priority: 1\n\nPackage: curl libcurl4\nPin: version 8.14.1-2+deb13u2~bpo13+1\nPin-Priority: 900\n' \
         > /etc/apt/preferences.d/plurx-ci-curl \
    && apt-get -o Acquire::Retries=3 update \
    && DEBIAN_FRONTEND=noninteractive apt-get -o Acquire::Retries=3 install -y --no-install-recommends \
        autoconf automake build-essential clang cmake dbus-daemon git jq libssl-dev lld llvm \
        make nasm ninja-build openssl libgtk-4-dev libdbus-1-dev pkg-config procps python3 \
        libdrm-dev libva-dev xauth xvfb \
        curl=8.14.1-2+deb13u2~bpo13+1 libcurl4=8.14.1-2+deb13u2~bpo13+1 \
    && rm /etc/apt/sources.list.d/plurx-ci-backports.list \
    && curl -q --version | sed -n 1p | grep -E '^curl 8\.([4-9]|[1-9][0-9])\.' \
    && ln -s ../lib/node_modules/npm/bin/npm-cli.js /usr/local/bin/npm \
    && ln -s ../lib/node_modules/npm/bin/npx-cli.js /usr/local/bin/npx \
    # One interpreter for every job in the image: the CPython the main fast
    # lane used to download per job, checksummed, with the Playwright venv
    # built from it so `python3` is this 3.12 wherever it is called.
    && case "$TARGETARCH" in \
         amd64) python_arch=x86_64; python_sha=731af898886c5f821890dc901eca3c651cca8e51fa7308c159d12a1194aeac91 ;; \
         arm64) python_arch=aarch64; python_sha=6541297dd1798dec8b98c3ad7492808a5b9d1c126801ceb2011e7754cd20d1ce ;; \
         *) echo "the ci image has no pinned Python for TARGETARCH=$TARGETARCH" >&2; exit 1 ;; \
       esac \
    && curl -q --fail --location --proto '=https' --proto-redir '=https' --retry 3 \
         --connect-timeout 20 --max-time 180 --output /tmp/python.tgz \
         "https://github.com/astral-sh/python-build-standalone/releases/download/20261003/cpython-3.12.15%2B20261003-${python_arch}-unknown-linux-gnu-install_only_stripped.tar.gz" \
    && printf '%s  %s\n' "$python_sha" /tmp/python.tgz | sha256sum --check --strict \
    && mkdir -p /opt/python \
    && tar -xzf /tmp/python.tgz -C /opt/python --strip-components=1 --no-same-owner \
    && rm /tmp/python.tgz \
    && /opt/python/bin/python3 -m venv /opt/playwright-venv \
    && /opt/playwright-venv/bin/pip install --no-cache-dir 'playwright==1.62.0' \
    && /opt/playwright-venv/bin/python3 -m playwright install --with-deps chromium \
    # Debian's python3 (3.11) stays installed for the packages that depend on
    # it, but nothing in this image may reach it: scripts that name
    # /usr/bin/python3 (uninstall-sharing-host, prepare-linux-dolby-sdk's meson
    # launcher, evaluation_isolation) and any job with a reset PATH get 3.12.
    # After the last apt step so no package install puts 3.11 back.
    && ln -sf /opt/python/bin/python3 /usr/bin/python3 \
    && /usr/bin/python3 --version | grep -Fx 'Python 3.12.15' \
    && rustup toolchain install 1.97.1 --profile minimal \
        --component rustfmt --component clippy --component llvm-tools-preview \
    && rustc +1.97.1 --version | grep -F 'rustc 1.97.1' \
    && node --version | grep -Fx 'v22.23.4' \
    && python3 -c 'import sys, tomllib, playwright; assert sys.version_info[:3] == (3, 12, 15), sys.version' \
    && npm --version \
    && docker --version | grep -F 'Docker version 27.5.1' \
    && docker compose version \
    && autoconf --version | sed -n '1p' && aclocal --version | sed -n '1p' \
    && command -v dbus-run-session pgrep openssl xvfb-run xauth \
    && pkg-config --exists openssl 'gtk4 >= 4.0' dbus-1 \
    && ffmpeg -version | grep -E '^ffmpeg version n?8' \
    && apt-get clean \
    && rm -rf /var/lib/apt/lists/*
# FFmpeg 9 development files, for the tests that compile a C diagnostic against
# libavcodec: Debian 12 has FFmpeg 5.1. They are the DV helpers' own published
# static build. Its private libraries join `Libs`, so a plain `pkg-config --libs`
# links, and /usr/local/lib/pkgconfig is on pkg-config's default path.
COPY --from=dv-processing-dependencies /opt/dv-dependencies/ffmpeg /opt/dv-dependencies/ffmpeg
RUN mkdir -p /usr/local/lib/pkgconfig \
    && for library in libavutil libavcodec libavformat; do \
         sed -E '/^Libs:/{h;d};/^Libs.private:/{s/^Libs.private://;H;x;s/\n/ /}' \
           "/opt/dv-dependencies/ffmpeg/lib/pkgconfig/$library.pc" > "/usr/local/lib/pkgconfig/$library.pc" \
         && grep -q '^Libs: -L' "/usr/local/lib/pkgconfig/$library.pc" || exit 1; \
       done \
    && pkg-config --atleast-version=63 libavformat \
    && printf '#include <libavformat/avformat.h>\nint main(void) { return !avformat_version(); }\n' > /tmp/probe.c \
    && cc /tmp/probe.c $(pkg-config --cflags --libs libavformat libavcodec libavutil) -o /tmp/probe \
    && /tmp/probe && rm /tmp/probe /tmp/probe.c
# Downloads two jobs would otherwise make: a Firecracker guest's egress proxy
# refuses registry.npmjs.org and files.pythonhosted.org.
# - The npm cache holds what tools/web-types/package-lock.json locks, so the
#   `npm ci` in scripts/web-types checks the lock's integrity without a fetch.
# - The NumPy wheel is a file, not an install: NumPy stays unimportable here,
#   and validation/selected_python_dependencies.py, which owns this pin,
#   verifies and stages it for its one case. The wheel is x86_64 only.
ENV npm_config_cache=/opt/plurx-ci/npm-cache \
    npm_config_prefer_offline=true \
    npm_config_update_notifier=false
COPY tools/web-types/package.json tools/web-types/package-lock.json /opt/plurx-ci/web-types/
RUN npm ci --prefix /opt/plurx-ci/web-types --no-audit --no-fund \
    && npm ci --offline --prefix /opt/plurx-ci/web-types --no-audit --no-fund \
    && rm -rf /opt/plurx-ci/web-types \
    && if [ "$TARGETARCH" = amd64 ]; then \
         mkdir -p /opt/plurx-ci/wheels \
         && curl -q --fail --location --proto '=https' --proto-redir '=https' --retry 3 \
              --connect-timeout 20 --max-time 180 \
              --output /opt/plurx-ci/wheels/numpy-2.2.6-cp312-cp312-manylinux_2_17_x86_64.manylinux2014_x86_64.whl \
              "https://files.pythonhosted.org/packages/8c/3d/1e1db36cfd41f895d266b103df00ca5b3cbe965184df824dec5c08c6b803/numpy-2.2.6-cp312-cp312-manylinux_2_17_x86_64.manylinux2014_x86_64.whl" \
         && printf '%s  %s\n' fd83c01228a688733f1ded5201c678f0c53ecc1006ffbc404db9f7a899ac6249 \
              /opt/plurx-ci/wheels/numpy-2.2.6-cp312-cp312-manylinux_2_17_x86_64.manylinux2014_x86_64.whl \
              | sha256sum --check --strict; \
       fi

# Keep the expensive, architecture-specific runtime asset assertions available
# as their own CI target. The native release-build matrix already proves both
# Rust binaries for arm64; rebuilding the entire Rust graph under QEMU made a
# cold qualification exceed the Docker job's one-hour bound before these
# runtime assertions could report a result.
FROM runtime-assets AS runtime
ARG PLURX_BUILD_SHA=""
ARG PLURX_MEDIA_RUNTIME_DIGEST="sha256:73282be7da2c2f45c4001b04c87ba9ca17bac2f8622d1092e560fb9221f25f56"
ENV PLURX_MEDIA_RUNTIME_DIGEST=${PLURX_MEDIA_RUNTIME_DIGEST}
# The fleet rollout inspects this label on the pulled image ID before it trusts
# checkout-owned deployment policy. Redeclare the build arg in this final stage:
# Docker build args are stage-scoped, and a label inherited only by the build
# stage would leave the shipped runtime unverifiable.
LABEL org.opencontainers.image.revision="${PLURX_BUILD_SHA}"
# Which daemon is inside; scripts/shared-image and the fleet rollout match it.
ARG PLURXD_VARIANT=standalone
LABEL tv.plurx.plurxd-variant="${PLURXD_VARIANT:-standalone}"
# This plurxd answers `cluster admit-replacement`; scripts/replace-server asks
# a running container only when its image says so.
LABEL tv.plurx.replacement-admission="1"
# Apache-2.0 sec. 4(a)/4(d) and the OFL both condition redistribution on the
# license text and notices travelling with the work. The web UI is compiled
# into the binary, fonts and all, so an image carrying only /plurxd
# distributes those components with no notices attached.
#
# These copy from the BUILD CONTEXT rather than from the build stage, and
# that is load bearing: validation/release_dockerfile.py rewrites the runtime
# stage for release and rejects any build-stage copy it does not recognise as
# a known binary artifact -- it matches on the literal token, so even naming
# that form in a comment here fails the rewrite. A context copy passes
# through untouched, and the release build's context (release-source) is a
# full repo checkout, so these paths resolve there too.
# tests/operations/test_release_publication.py holds both halves of that.
COPY LICENSE NOTICE THIRD-PARTY-NOTICES.md /usr/share/doc/plurx/
COPY licenses/ /usr/share/doc/plurx/licenses/
COPY --from=build /plurxd /usr/local/bin/plurxd
COPY --from=build /plurxd.dwp /usr/local/bin/plurxd.dwp
# Stopped-node recovery and cluster validation tooling, in cluster images
# only (empty for standalone). The WAL inspector is read-only, refuses a live
# lock, and lets an operator diagnose the same image that produced the
# on-disk state without installing Rust on the host.
COPY --from=build /cluster-tools/ /usr/local/bin/
# Cinema's own Tailscale node for sharing from a container
# (docs/features/SHARING-OWN-NODE.md): only the static tailscale and tailscaled
# binaries from Tailscale's pinned multi-arch image. plurxd runs tailscaled
# only while sharing is on, as this container's user, in userspace networking
# mode: no host component and no added capability.
COPY --from=tailscale/tailscale:v1.104.7@sha256:72c1e19e0aedca96b8533bbb0b4368564410ff20b17e53b804eb6c1f04a31be4 /usr/local/bin/tailscale /usr/local/bin/tailscaled /usr/local/bin/
# The DV helper bundle built above from this context's tools/dv_processing.
# This stage owns the directory outright: a media base that still carries a
# bundle of its own contributes no file to it. Each helper must then load
# against this image's own libraries and report its usage; that check writes
# nothing, so it adds no bytes to the image.
RUN rm -rf /usr/lib/plurx/dv-processing
COPY --from=dv-processing-helpers /opt/dv-bundle /usr/lib/plurx/dv-processing
RUN test -n "$(find /usr/share/vulkan/icd.d -name '*.json' -print -quit)" \
    && for helper in segment_decode_render mux_rgb author_p81 scan_title; do \
      status=0; message=$(LD_LIBRARY_PATH=/usr/lib/plurx/dv-processing/lib \
        /usr/lib/plurx/dv-processing/bin/$helper 2>&1 >/dev/null) || status=$?; \
      { test "$status" -eq 1 && printf '%s\n' "$message" | grep -q 'usage:'; } \
        || { echo "FATAL: DV helper $helper does not load in this runtime: $message" >&2; exit 1; }; \
    done
# The installed renderer must reconstruct the composed master, true black
# included, for Profile 5, Profile 8 and base-only Profile 7
# (controls/test_base_master_black.c). The control is mounted from the helper
# stage, never copied, and runs on lavapipe: a failing case fails the image.
RUN --mount=type=bind,from=dv-processing-helpers,source=/opt/dv-controls,target=/opt/dv-controls \
    icd=$(find /usr/share/vulkan/icd.d -name 'lvp_icd.*.json' -print -quit) \
    && test -n "$icd" \
    && VK_ICD_FILENAMES="$icd" LD_LIBRARY_PATH=/usr/lib/plurx/dv-processing/lib \
        /opt/dv-controls/test_base_master_black

# The runtime's dovi_tool must have been built from this tree's parser
# (tools/dv_processing/dovi-tool-inputs.sh): a stale runtime pin would ship a
# parser that drops unknown extension levels under the same version string.
RUN --mount=type=bind,from=dv-processing-helpers,source=/opt/dv-controls,target=/opt/dv-controls \
    cmp /opt/dv-controls/dovi-tool-inputs.sha256 /usr/share/doc/dovi_tool/build-inputs.sha256 \
    || { echo 'FATAL: the pinned media runtime built dovi_tool from another parser than this tree.' >&2; \
         diff /usr/share/doc/dovi_tool/build-inputs.sha256 /opt/dv-controls/dovi-tool-inputs.sha256 >&2; \
         echo 'Publish a new media runtime and pin it: docs/ci/MEDIA-RUNTIME.md.' >&2; exit 1; }

# The runtime's speech engines must have been built from this tree's recipe
# (scripts/subtitle-engine-inputs.sh): a stale runtime pin would ship without
# an engine the daemon looks for, and every node would report it missing.
RUN --mount=type=bind,source=scripts/subtitle-engine-inputs.sh,target=/engine-inputs/scripts/subtitle-engine-inputs.sh \
    --mount=type=bind,source=scripts/build-subtitle-engine,target=/engine-inputs/scripts/build-subtitle-engine \
    --mount=type=bind,source=scripts/subtitle-engine-manifest.json,target=/engine-inputs/scripts/subtitle-engine-manifest.json \
    --mount=type=bind,source=licenses/whisper.cpp.LICENSE.txt,target=/engine-inputs/licenses/whisper.cpp.LICENSE.txt \
    --mount=type=bind,source=licenses/whisper-models.LICENSE.txt,target=/engine-inputs/licenses/whisper-models.LICENSE.txt \
    --mount=type=bind,source=crates/plurxd-media-core/src/subtitle_models/self-test.wav,target=/engine-inputs/crates/plurxd-media-core/src/subtitle_models/self-test.wav \
    sh /engine-inputs/scripts/subtitle-engine-inputs.sh /engine-inputs > /tmp/subtitle-engine-inputs.sha256 \
    && { cmp /tmp/subtitle-engine-inputs.sha256 /usr/share/doc/subtitle-engine/build-inputs.sha256 \
      || { echo 'FATAL: the pinned media runtime built its speech engines from other inputs than this tree.' >&2; \
           diff /usr/share/doc/subtitle-engine/build-inputs.sha256 /tmp/subtitle-engine-inputs.sha256 >&2; \
           echo 'Publish a new media runtime and pin it: docs/ci/MEDIA-RUNTIME.md.' >&2; exit 1; }; } \
    && rm /tmp/subtitle-engine-inputs.sha256

# NVIDIA Container Toolkit must also mount the video encode/decode libraries.
# This default covers direct Docker users; GPU device access is still runtime
# configuration, supplied automatically by make docker-up on local Linux.
# Default to jellyfin-ffmpeg (recent GPUs need its driver stack); override
# either var to point elsewhere. It's a superset of system ffmpeg, so this is
# safe on hardware that the distro build would also handle.
ENV PLURX_BIND=0.0.0.0:32400 \
    PLURX_DATA_DIR=/var/lib/plurx \
    PLURX_FFMPEG=/usr/lib/jellyfin-ffmpeg/ffmpeg \
    PLURX_FFPROBE=/usr/lib/jellyfin-ffmpeg/ffprobe \
    PLURX_BOUND_FFPROBE=/usr/local/lib/plurx/ffprobe \
    PLURX_DOVI_TOOL=/usr/local/bin/dovi_tool \
    PLURX_MKVMERGE=/usr/bin/mkvmerge \
    NVIDIA_DRIVER_CAPABILITIES=compute,video,utility,graphics

EXPOSE 32400
VOLUME ["/var/lib/plurx"]
USER plurx
# The daemon's own verdict on the bundle installed above, as the service
# account: the same capture the worker performs at startup. An image whose
# daemon would refuse its helpers fails here, on every architecture built.
RUN ["plurxd", "dv-helper-identity"]

# The default replicated startup may spend 45s reaching Hiqlite health, 45s
# awaiting admission, then a 1,200s snapshot transfer plus a 120s final install
# and 45s reaching its quorum watermark. Twenty-five minutes covers that 1,455s
# budget with margin while still exposing a broken build promptly. Compose can
# lengthen the grace when an operator lengthens either snapshot stage; a
# successful probe ends startup grace immediately and later failures use the
# normal retry cadence.
HEALTHCHECK --interval=30s --timeout=5s --start-period=25m \
    CMD ["plurxd", "healthcheck"]

ENTRYPOINT ["plurxd"]
CMD ["run"]

# Default application image.
FROM runtime AS default-runtime
