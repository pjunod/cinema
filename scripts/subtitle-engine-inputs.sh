#!/bin/sh
# Print the identity of every file the media runtime's speech engines are
# built from: the builder, its manifest of pinned sources and variants, and
# the companions packaged beside the executables.
#
#   subtitle-engine-inputs.sh REPOSITORY_ROOT
#
# The media runtime records this at publication
# (docker/Dockerfile.media-runtime, subtitle-engine-build). The application
# image prints it again from its own tree and refuses a runtime whose engines
# were built from other inputs: the answer is a new runtime publication.
# scripts/media-runtime reads the same list.
set -eu
cd "${1:?usage: subtitle-engine-inputs.sh REPOSITORY_ROOT}"
sha256sum \
    scripts/build-subtitle-engine \
    scripts/subtitle-engine-manifest.json \
    crates/plurxd-media-core/src/subtitle_models/self-test.wav \
    licenses/whisper.cpp.LICENSE.txt \
    licenses/whisper-models.LICENSE.txt
