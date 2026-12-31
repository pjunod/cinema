from __future__ import annotations

import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

from validation.release_artifact import BINARIES, create, verify
from validation.release_aliases import alias_action
from tests.operations.test_release_debug import packed_pair
from validation.release_dockerfile import (
    render,
    pinned_runtime_image,
    render_binary_export,
    required_binaries,
)


ROOT = Path(__file__).resolve().parents[2]
WORKFLOW = ROOT / ".forgejo/workflows/publish-release.yml"
ELF_MACHINES = {
    "x86_64-unknown-linux-gnu": 62,
    "aarch64-unknown-linux-gnu": 183,
}


def historical_media_source() -> str:
    """A pre-base-image recipe, retained to exercise old tagged releases."""
    return """FROM rust:1-bookworm AS build
WORKDIR /src
RUN cargo build --release
FROM debian:bookworm-slim AS runtime-assets
RUN apt-get update
FROM runtime-assets AS runtime
COPY --from=build /plurxd /usr/local/bin/plurxd
USER plurx
FROM runtime-assets AS linux-dolby-install
RUN --mount=from=linux-dolby-package,target=/package echo install
FROM runtime-assets AS runtime-assets-dolby-amd64
COPY --from=linux-dolby-install /usr/lib/media /usr/lib/media
FROM runtime AS runtime-dolby-amd64
"""


# Git exports its repository-local variables to hooks, and during a commit
# GIT_INDEX_FILE names the index being committed. This suite runs from the
# pre-commit hook, and the fixture below builds a repository of its own — an
# inherited path answers for the wrong tree, and the packaging script's own git
# calls inherit it too. The same eight names are scrubbed for the same reason in
# `validation/ci_scope.py` and `validation/apple_build.py`.
GIT_ENVIRONMENT_LEAKS = (
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_COMMON_DIR",
    "GIT_DIR",
    "GIT_INDEX_FILE",
    "GIT_OBJECT_DIRECTORY",
    "GIT_PREFIX",
    "GIT_SHALLOW_FILE",
    "GIT_WORK_TREE",
)


def own_repository_environment() -> dict[str, str]:
    """The caller's environment with every inherited git repository removed."""

    environment = os.environ.copy()
    for name in GIT_ENVIRONMENT_LEAKS:
        environment.pop(name, None)
    return environment


def write_elf(path: Path, target: str, payload: bytes = b"fixture") -> None:
    header = bytearray(64)
    header[:4] = b"\x7fELF"
    header[4] = 2
    header[5] = 1
    header[6] = 1
    header[16:18] = (3).to_bytes(2, byteorder="little")
    header[18:20] = ELF_MACHINES[target].to_bytes(2, byteorder="little")
    path.write_bytes(header + payload)
    path.chmod(0o755)


class ReleaseTagValidationCase(unittest.TestCase):
    """Run the publisher's own tag-validation step against a real tagged repo."""

    @staticmethod
    def validation_script() -> str:
        """The `run: |` block of the step whose id is `release`, dedented."""

        lines = WORKFLOW.read_text(encoding="utf-8").splitlines()
        (start,) = [n for n, line in enumerate(lines) if line.strip() == "id: release"]
        run = next(n for n in range(start, len(lines)) if lines[n].strip() == "run: |")
        indent = len(lines[run]) - len(lines[run].lstrip())
        body = []
        for line in lines[run + 1 :]:
            if line.strip() and len(line) - len(line.lstrip()) <= indent:
                break
            body.append(line)
        width = min(len(line) - len(line.lstrip()) for line in body if line.strip())
        script = "\n".join(line[width:] for line in body) + "\n"
        assert script.startswith("set -euo pipefail\n"), script[:80]
        return script

    def run_validation(self, changelog: str) -> tuple[subprocess.CompletedProcess, str]:
        # No user or system config: a signing or hooks setting must not decide
        # whether the fixture commits.
        environment = {
            **own_repository_environment(),
            "GIT_CONFIG_GLOBAL": os.devnull,
            "GIT_CONFIG_NOSYSTEM": "1",
        }
        with tempfile.TemporaryDirectory() as raw_directory:
            repository = Path(raw_directory) / "repo"
            repository.mkdir()

            def git(*arguments: str) -> None:
                subprocess.run(
                    ["git", *arguments],
                    cwd=repository,
                    env=environment,
                    check=True,
                    capture_output=True,
                )

            git("init", "-q")
            git("config", "user.name", "fixture")
            git("config", "user.email", "fixture@example.invalid")
            (repository / "Cargo.toml").write_text(
                '[workspace]\nmembers = []\n\n[workspace.package]\nversion = "9.9.9"\n',
                encoding="utf-8",
            )
            (repository / "CHANGELOG.md").write_text(changelog, encoding="utf-8")
            git("add", "-A")
            git("commit", "-q", "-m", "release: v9.9.9")
            git("tag", "-a", "v9.9.9", "-m", "v9.9.9")
            outputs = Path(raw_directory) / "outputs"
            outputs.touch()
            result = subprocess.run(
                ["bash", "-c", self.validation_script()],
                cwd=repository,
                env={
                    **environment,
                    "RELEASE_TAG": "v9.9.9",
                    "EVENT_NAME": "push",
                    "EVENT_REF": "refs/tags/v9.9.9",
                    "GITHUB_OUTPUT": str(outputs),
                },
                capture_output=True,
                text=True,
            )
            return result, outputs.read_text(encoding="utf-8")

    def test_a_changelog_larger_than_the_pipe_buffer_still_validates(self):
        # The heading sits near the top, as release-cut puts it; the filler
        # stands for every earlier release. v0.7.0's real changelog was 222 KB.
        filler = "".join(f"- entry {n} " + "x" * 60 + "\n" for n in range(4000))
        changelog = "# Changelog\n\n## [Unreleased]\n\n## [9.9.9] — 2026-10-17\n\n" + filler
        self.assertGreater(len(changelog.encode()), 256 * 1024)

        result, outputs = self.run_validation(changelog)

        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
        self.assertIn("release_version=9.9.9\n", outputs)

    def test_a_changelog_without_the_release_heading_is_refused(self):
        near_misses = {
            "older release only": "## [9.9.8] — 2026-10-01\n",
            "subheading": "### [9.9.9]\n",
            "mid-line mention": "See ## [9.9.9] below.\n",
            "longer version": "## [9.9.90] — 2026-10-01\n",
            "dot as wildcard": "## [9x9x9] — 2026-10-01\n",
        }
        for name, body in near_misses.items():
            with self.subTest(name):
                result, _ = self.run_validation("# Changelog\n\n" + body)

                self.assertNotEqual(result.returncode, 0)
                self.assertIn("CHANGELOG.md has no 9.9.9 release heading", result.stdout)


class ReleasePublicationContractCase(unittest.TestCase):
    def test_release_label_templates_are_valid_docker_go_templates(self):
        workflow = WORKFLOW.read_text(encoding="utf-8")

        for label in (
            "org.opencontainers.image.revision",
            "org.opencontainers.image.version",
            "org.opencontainers.image.source",
        ):
            template = (
                "docker image inspect --format "
                f"'{{{{ index .Config.Labels \"{label}\" }}}}'"
            )
            self.assertEqual(
                workflow.count(template),
                3,
                f"release workflow must inspect {label} in image, reuse, and alias paths",
            )
        self.assertNotIn(r'index .Config.Labels \"', workflow)

    def test_release_source_is_immutable_and_bookworm_compatible(self):
        workflow = WORKFLOW.read_text(encoding="utf-8")

        self.assertIn("workflow_call:", workflow)
        self.assertIn("workflow_dispatch:", workflow)
        self.assertIn('^v[0-9]+\\.[0-9]+\\.[0-9]+$', workflow)
        self.assertIn('git cat-file -t "refs/tags/$RELEASE_TAG"', workflow)
        self.assertIn('refs/tags/$RELEASE_TAG^{commit}', workflow)
        self.assertIn('EVENT_REF" != refs/heads/main', workflow)
        self.assertIn("ref: ${{ github.sha }}", workflow)
        self.assertIn("ref: ${{ needs.resolve.outputs.packaging_sha }}", workflow)
        self.assertNotIn("\n  binary:\n", workflow)
        image = workflow.split("\n  image:\n", 1)[1].split("\n  reuse:\n", 1)[0]
        self.assertIn("path: trusted-packaging", image)
        self.assertIn(
            'PYTHONPATH="$GITHUB_WORKSPACE/trusted-packaging"', image
        )
        self.assertIn("--binary-export", image)
        self.assertIn("--list-binaries", image)
        self.assertIn("target: release-binaries", image)
        self.assertIn("trusted-packaging/scripts/release-package-candidate", image)
        self.assertNotIn("actions/download-artifact", image)
        self.assertIn("PLURX_BUILD_REF=${{ needs.resolve.outputs.release_tag }}", image)
        self.assertIn("PLURX_BUILD_SHA=${{ needs.resolve.outputs.commit_sha }}", image)
        self.assertIn("plurx-cluster-check", image)
        self.assertIn("build-identity", image)
        self.assertIn("GLIBC_$max_glibc; Bookworm provides 2.36", workflow)
        # amd64 tags carrying the audited Dolby package publish the runtime
        # that installs it; every other tag publishes the plain runtime.
        self.assertIn(
            "target: ${{ steps.media-contract.outputs.dolby_required == 'true' "
            "&& 'runtime-assets-dolby-amd64' || 'runtime-assets' }}",
            image,
        )
        self.assertIn("--runtime-image \"$RUNTIME_REF\"", image)
        self.assertIn("RUNTIME_REF: ${{ steps.runtime.outputs.ref }}", image)
        self.assertIn("if: steps.media-contract.outputs.pinned_runtime == ''", image)
        self.assertIn("--runtime-image", image)
        self.assertLess(
            image.index("Select the immutable runtime without rebuilding current dependencies"),
            image.index("Build and push the untagged platform manifest"),
        )

    def test_aliases_wait_for_both_smoked_platform_digests(self):
        workflow = WORKFLOW.read_text(encoding="utf-8")
        image = workflow.split("\n  image:\n", 1)[1].split("\n  publish:\n", 1)[0]
        publish = workflow.split("\n  publish:\n", 1)[1]

        self.assertIn("push-by-digest=true", image)
        self.assertNotIn("cache-from:", image)
        self.assertNotIn("cache-to:", image)
        self.assertLess(
            image.index("Verify the pushed platform image"),
            image.index("release-image-digest-${{ matrix.arch }}"),
        )
        self.assertLess(
            image.index("Bind the binary set to the tagged tree and verify its ABI"),
            image.index("release-binary-receipt-${{ matrix.arch }}"),
        )
        self.assertLess(
            image.index("release-binary-receipt-${{ matrix.arch }}"),
            image.index("Verify the pushed platform image"),
        )
        binary_receipt = image.split(
            "- name: Retain the exact tagged binary receipt for one day", 1
        )[1].split("\n      - name:", 1)[0]
        self.assertIn("continue-on-error: true", binary_receipt)
        self.assertIn("needs: [resolve, image, reuse]", publish)
        self.assertIn("Reconfirm the remote tag has not moved", publish)
        self.assertIn("appeared after source resolution", publish)
        self.assertIn("registry state is indeterminate", publish)
        self.assertIn('grep -Fq "$ref" "$err"', workflow)
        self.assertNotIn("manifest unknown|name unknown|not found", workflow)
        self.assertIn("group: publish-release-aliases", publish)
        self.assertIn("python3 -m validation.release_aliases", publish)
        self.assertIn("verified-release-index-*", publish)
        self.assertIn('test "$candidate_digest" = "$verified_amd64"', publish)
        self.assertIn('test "$published_amd64" = "$(cat digests/amd64)"', publish)
        self.assertIn('test "$published_arm64" = "$(cat digests/arm64)"', publish)
        self.assertIn('source_ref="$REGISTRY_IMAGE@$candidate_digest"', publish)
        self.assertIn("for arch in amd64 arm64", publish)
        self.assertIn("{{.Os}}/{{.Architecture}}", publish)
        self.assertIn("org.opencontainers.image.source", publish)
        self.assertIn('scripts/container-smoke "$image_ref" >&2', publish)
        self.assertIn('test "$alias_digest" = "$immutable_digest"', publish)
        self.assertIn('remote_commit=$(printf', publish)
        self.assertIn('test "$remote_commit" = "$revision"', publish)
        self.assertNotIn("=$(alias_version", publish)
        self.assertIn(
            'alias_version "$minor_ref" minor.json minor_existing minor_before',
            publish,
        )
        self.assertIn("timeout-minutes: 30", publish)
        self.assertNotIn(
            '.manifests[].platform | select(.os == "linux")',
            workflow,
        )
        self.assertIn("if [ \"$minor_action\" = keep ]", publish)
        self.assertIn("if [ \"$latest_action\" = keep ]", publish)
        reuse = workflow.split("\n  reuse:\n", 1)[1].split("\n  publish:\n", 1)[0]
        self.assertIn("version_exists == 'true'", reuse)
        self.assertIn("platform.architecture == $arch", reuse)
        self.assertIn("verified-release-index-${{ matrix.arch }}", reuse)
        self.assertIn("{{.Os}}/{{.Architecture}}", reuse)
        self.assertIn('verified_ref="$REGISTRY_IMAGE@$index_digest"', reuse)
        self.assertIn('test "$current_digest" = "$index_digest"', reuse)
        self.assertIn("scripts/container-smoke", reuse)

    def test_release_artifacts_outlive_the_slower_platform_build(self):
        # Forgejo expires an artifact one day before the days it was asked
        # for, so `retention-days: 1` is swept while the slower platform still
        # builds, and the alias job then finds no digest for the faster one.
        workflow = WORKFLOW.read_text(encoding="utf-8")
        retained = {}
        for step in workflow.split("/upload-artifact@")[1:]:
            step = re.split(r"\n(?:      - |  \S)", step, maxsplit=1)[0]
            name = re.search(r"(?m)^          name: (\S.*)$", step).group(1)
            days = re.search(r"(?m)^          retention-days: (\d+)$", step)
            if days is None:
                self.assertNotIn("retention-days:", step, name)
            retained[name] = int(days.group(1)) if days else None
        self.assertIn("release-image-digest-${{ matrix.arch }}", retained)
        self.assertIn("verified-release-index-${{ matrix.arch }}", retained)
        for name, days in retained.items():
            with self.subTest(artifact=name):
                # No value means the forge's default (90 days unless set).
                self.assertTrue(days is None or days >= 2, days)

    def test_alias_job_never_starts_an_emulated_image(self):
        # plurxd cannot start under QEMU, so an existing alias whose arm64
        # image was started on the X64 alias runner could never be advanced.
        publish = WORKFLOW.read_text(encoding="utf-8").split("\n  publish:\n", 1)[1]
        self.assertIn("runs-on: [self-hosted, Linux, X64, ", publish)
        self.assertEqual(publish.count("scripts/container-smoke"), 1)
        self.assertRegex(
            publish,
            r'if \[ "\$arch" = amd64 \]; then\n'
            r' +scripts/container-smoke "\$image_ref" >&2\n +fi\n',
        )

    def test_release_aliases_advance_monotonically(self):
        self.assertEqual(alias_action("minor", "0.2.7", None), "advance")
        self.assertEqual(alias_action("minor", "0.2.7", "0.2.7"), "advance")
        self.assertEqual(alias_action("minor", "0.2.7", "0.2.8"), "keep")
        self.assertEqual(alias_action("latest", "0.2.7", "0.3.0"), "keep")
        self.assertEqual(alias_action("latest", "0.3.0", "0.2.9"), "advance")
        with self.assertRaisesRegex(ValueError, "unrelated version"):
            alias_action("minor", "0.2.7", "0.3.0")
        with self.assertRaisesRegex(ValueError, "invalid release version"):
            alias_action("latest", "0.2.7", "main")

    def test_generated_dockerfile_keeps_only_the_tagged_runtime(self):
        source = (ROOT / "Dockerfile").read_text(encoding="utf-8")
        generated = render(source)
        self.assertRegex(generated, r"(?m)^FROM \S+@sha256:[0-9a-f]{64} AS runtime-assets$")
        for name in ("plurxd", "plurx-cluster-check"):
            self.assertIn(
                f"COPY --chmod=0755 release-bin/{name} /usr/local/bin/{name}",
                generated,
            )
        for forbidden in ("apt-get", "AS subtitle-engine-build", "FROM node:", "FROM runtime-assets AS ci",
                          "cargo build", "COPY --from=build", "repo.jellyfin.org"):
            self.assertNotIn(forbidden, generated)
        # The helper bundle is application source, so packaging keeps the two
        # stages that compile it against the published dependency image.
        self.assertRegex(generated, r"(?m)^FROM \S+@sha256:[0-9a-f]{64} AS dv-processing-dependencies$")
        self.assertIn("FROM dv-processing-dependencies AS dv-processing-helpers", generated)

    def test_normal_build_has_no_media_acquisition_or_compilation(self):
        source = (ROOT / "Dockerfile").read_text()
        assets = source.split(" AS runtime-assets\n", 1)[1].split("\nFROM ", 1)[0]
        self.assertNotIn("RUN ", assets)
        self.assertNotIn("COPY ", assets)
        self.assertNotIn("ARG DEBIAN_SNAPSHOT", source)
        self.assertNotIn("apt-get", source.split(" AS runtime-assets\n", 1)[0].split(" AS dv-processing-dependencies\n", 1)[1])
        self.assertNotIn("build-dependencies.sh ", source)
        for stage in ("subtitle-engine-build", "linux-dolby-package-build", "linux-dolby-install"):
            self.assertNotIn(f"AS {stage}", source)
        exported = render_binary_export(source)
        self.assertNotIn("runtime-assets", exported)
        self.assertNotIn("apt-get", exported)
        self.assertIn("cargo build", exported)


    def test_external_media_pin_preserves_registry_declaration_when_rendered(self):
        declaration = "ARG PLURX_MEDIA_REGISTRY=forge.lan:3000\n"
        image = "${PLURX_MEDIA_REGISTRY}/noirr/plurx-media-runtime@sha256:" + "d" * 64
        source = declaration + "FROM rust:1-bookworm AS build\nWORKDIR /src\nRUN cargo build\n"
        source += f"FROM {image} AS runtime-assets\nFROM runtime-assets AS runtime\n"
        source += "COPY --from=build /plurxd /usr/local/bin/plurxd\n"
        generated = render(source)
        self.assertEqual(generated.count(declaration), 1)
        self.assertLess(generated.index(declaration), generated.index("FROM "))
        self.assertIn(f"FROM {image} AS runtime-assets", generated)
        self.assertNotIn("cargo build", generated)
        self.assertEqual(pinned_runtime_image(source, "mirror.example:5000"),
                         image.replace("${PLURX_MEDIA_REGISTRY}", "mirror.example:5000"))
        with self.assertRaisesRegex(ValueError, "explicit global default"):
            render(source.replace(declaration, ""))

    def test_public_media_repository_preserves_digest_with_explicit_mirror(self):
        source = (ROOT / "Dockerfile").read_text()
        default = pinned_runtime_image(source)
        self.assertTrue(default.startswith("ghcr.io/pjunod/cinema-media-runtime@sha256:"))
        mirror = pinned_runtime_image(source, repository="mirror.example:5000/custom/media-runtime")
        self.assertEqual(mirror.rsplit("@", 1)[1], default.rsplit("@", 1)[1])
        self.assertTrue(mirror.startswith("mirror.example:5000/custom/media-runtime@"))
        declaration = "ARG PLURX_MEDIA_RUNTIME_REPOSITORY=ghcr.io/pjunod/cinema-media-runtime\n"
        generated = render(source)
        self.assertEqual(generated.count(declaration), 1)
        self.assertLess(generated.index(declaration), generated.index("FROM "))
        with self.assertRaisesRegex(ValueError, "explicit global default"):
            render(source.replace(declaration, ""))
        for invalid in ("https://mirror.example/runtime", "mirror.example/runtime:latest",
                        "mirror.example/runtime@sha256:" + "a" * 64):
            with self.subTest(repository=invalid), self.assertRaises(ValueError):
                pinned_runtime_image(source, repository=invalid)

    def test_external_media_pin_rejects_unpublished_runtime_modifications(self):
        image = "registry.example/noirr/plurx-media-runtime@sha256:" + "d" * 64
        source = f"FROM {image} AS runtime-assets\nRUN apt-get update\n"
        source += "FROM runtime-assets AS runtime\nCOPY --from=build /plurxd /usr/local/bin/plurxd\n"
        with self.assertRaisesRegex(ValueError, "without modifying"):
            pinned_runtime_image(source)
        with self.assertRaisesRegex(ValueError, "without modifying"):
            render(source)

    def test_historical_pinned_bookworm_is_not_a_complete_media_base(self):
        source = historical_media_source().replace(
            "FROM debian:bookworm-slim AS runtime-assets",
            "FROM debian:bookworm-slim@sha256:" + "c" * 64 + " AS runtime-assets",
        )
        self.assertIsNone(pinned_runtime_image(source))
        self.assertIn("RUN apt-get update", render(source))

    def test_registry_override_keeps_committed_runtime_digest(self):
        source = ROOT / "Dockerfile"
        declaration = next(line for line in source.read_text().splitlines()
                           if line.startswith("FROM ") and line.endswith(" AS runtime-assets"))
        digest = declaration.split("@sha256:", 1)[1].split()[0]
        command = [sys.executable, "-m", "validation.release_dockerfile",
                   "--print-runtime-image", "--media-registry", "mirror.example:5000", str(source)]
        selected = subprocess.check_output(command, cwd=ROOT, text=True).strip()
        self.assertEqual(selected, f"mirror.example:5000/noirr/plurx-media-runtime@sha256:{digest}")
        rejected = subprocess.run(command[:-2] + ["https://mirror.example", str(source)],
                                  cwd=ROOT, capture_output=True, text=True)
        self.assertNotEqual(rejected.returncode, 0)

    def test_digest_bound_release_omits_mutable_runtime_install(self):
        source = (ROOT / "Dockerfile").read_text(encoding="utf-8")
        runtime = "forge.lan:3000/noirr/plurx-media-runtime@sha256:" + "a" * 64
        generated = render(source, runtime)

        self.assertIn(f"FROM {runtime} AS runtime-assets", generated)
        self.assertIn("ENV PLURX_MEDIA_RUNTIME_DIGEST=${PLURX_MEDIA_RUNTIME_DIGEST}", generated)
        self.assertNotIn("apt-get update", generated)
        self.assertNotIn("repo.jellyfin.org", generated)
        self.assertIn(
            "COPY --chmod=0755 release-bin/plurxd /usr/local/bin/plurxd",
            generated,
        )
        with self.assertRaisesRegex(ValueError, "immutable sha256 digest"):
            render(source, "forge.lan:3000/noirr/plurx-media-runtime:latest")

    def test_release_binds_daemon_identity_to_published_runtime(self):
        workflow = WORKFLOW.read_text(encoding="utf-8")
        self.assertIn("PLURX_MEDIA_RUNTIME_DIGEST=${{ steps.runtime.outputs.digest }}", workflow)
        self.assertIn(".runtime_image_digest == $runtime_digest", workflow)

    def test_generator_refuses_an_unrecognized_runtime_contract(self):
        with self.assertRaisesRegex(ValueError, "one Bookworm runtime stage"):
            render("FROM alpine:3.22\n")

    def test_generator_supports_historical_one_binary_runtime(self):
        source = """FROM rust:1-bookworm AS build
FROM debian:bookworm-slim
COPY --from=build /plurxd /usr/local/bin/plurxd
"""

        self.assertEqual(required_binaries(source), ("plurxd",))
        generated = render(source)
        self.assertIn(
            "COPY --chmod=0755 release-bin/plurxd /usr/local/bin/plurxd",
            generated,
        )
        self.assertNotIn("plurx-cluster-check", generated)

    def test_runtime_is_found_by_name_beside_other_bookworm_stages(self):
        # The DV processing bundle added a Bookworm check stage and helper
        # stages the runtime copies from. Counting Bookworm bases then found
        # two runtimes and refused every packaging step, and a renderer that
        # dropped the helper stages would emit a COPY --from naming nothing.
        source = """# syntax=docker/dockerfile:1
FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
RUN cargo build --release
# Helper toolchain.
FROM rust:1-bookworm AS helper-dependencies
RUN make dependencies
FROM helper-dependencies AS helpers
COPY tools/helpers /inputs
RUN make bundle
# Loader check, never shipped.
FROM debian:bookworm-slim AS helper-check
COPY --from=helpers /opt/bundle /opt/bundle
FROM debian:bookworm-slim AS runtime-assets
COPY --from=helpers /opt/bundle /usr/lib/bundle
FROM node:22-bookworm-slim AS ci-node
FROM runtime-assets AS ci
COPY --from=ci-node /usr/local/bin/node /usr/local/bin/node
FROM runtime-assets AS runtime
COPY --from=build /plurxd /usr/local/bin/plurxd
"""

        self.assertEqual(required_binaries(source), ("plurxd",))
        generated = render(source)
        self.assertIn("# Helper toolchain.\nFROM rust:1-bookworm AS helper-dependencies", generated)
        self.assertIn("FROM helper-dependencies AS helpers", generated)
        self.assertIn("COPY --from=helpers /opt/bundle /usr/lib/bundle", generated)
        self.assertIn("COPY --chmod=0755 release-bin/plurxd /usr/local/bin/plurxd", generated)
        for dropped in ("AS helper-check", "Loader check", "AS ci", "cargo build", "COPY . ."):
            self.assertNotIn(dropped, generated)
        self.assertNotRegex(generated, r"(?m)^FROM \\S+ AS build$")

        exporter = render_binary_export(source)
        self.assertTrue(exporter.startswith("# syntax=docker/dockerfile:1\nFROM rust:1-bookworm AS build"))
        self.assertNotIn("helper", exporter.lower())
        self.assertNotIn("bookworm-slim", exporter)

        subtitle_fixture = source.replace(
            "COPY tools/helpers /inputs",
            "COPY crates/plurxd-media-core/src/subtitle_models/self-test.wav /inputs",
        )
        render(subtitle_fixture)
        with self.assertRaisesRegex(ValueError, "daemon's sources"):
            render(subtitle_fixture.replace("subtitle_models/self-test.wav", "subtitle_transcription.rs"))

        dv_vectors = source.replace(
            "COPY tools/helpers /inputs",
            "COPY crates/plurx-core/tests/fixtures/dv-synthetic/ /inputs",
        )
        render(dv_vectors)
        for wider in ("crates/plurx-core/tests/fixtures/", "crates/plurx-core/tests/fixtures/dv-synthetic/../../src/"):
            with self.subTest(wider=wider), self.assertRaisesRegex(ValueError, "daemon's sources"):
                render(dv_vectors.replace("crates/plurx-core/tests/fixtures/dv-synthetic/", wider))

        padding_clip = source.replace(
            "COPY tools/helpers /inputs",
            "COPY crates/plurxd/fixtures/linux-dolby/p5_4k24_fresh.mp4 /inputs",
        )
        render(padding_clip)
        with self.assertRaisesRegex(ValueError, "daemon's sources"):
            render(padding_clip.replace("linux-dolby/p5_4k24_fresh.mp4", "linux-dolby"))

        published = render(source, "forge.lan:3000/noirr/plurx-media-runtime@sha256:" + "b" * 64)
        self.assertNotIn("helper", published.lower())

        refusals = {
            "neither a stage the packaging output keeps": source.replace(
                "COPY --from=helpers /opt/bundle /usr/lib", "COPY --from=missing /opt/bundle /usr/lib"),
            "neither a stage the packaging output keeps nor": source.replace(
                "COPY --from=build /plurxd", "COPY --from=ci-node /usr/local/bin/node /opt/node\nCOPY --from=build /plurxd"),
            "must not depend on the Rust build stage": source.replace(
                "RUN make bundle", "COPY --from=build /plurxd /opt/bundle"),
            "must not depend on the Rust build stage ": source.replace(
                "COPY --from=helpers /opt/bundle /usr/lib/bundle",
                "RUN --mount=type=bind,from=build,source=/plurxd,target=/x true"),
            "helpers copies the daemon's sources": source.replace(
                "COPY tools/helpers /inputs", "COPY ./crates /inputs"),
            "one runtime-assets stage": source.replace("AS helper-check", "AS runtime-assets"),
        }
        for message, refused in refusals.items():
            with self.subTest(message=message), self.assertRaisesRegex(ValueError, message.strip()):
                render(refused)

    def test_runtime_named_with_the_final_stage_prefix_is_not_a_second_runtime(self):
        source = (
            "FROM rust:1-bookworm AS build\n"
            "RUN cargo build --release\n\n"
            "FROM debian:bookworm-slim AS runtime-assets\n"
            "RUN true\n\n"
            "FROM runtime-assets AS runtime\n"
            "COPY --from=build /plurxd /usr/local/bin/plurxd\n\n"
            "FROM runtime-assets AS runtime-assets-dolby-amd64\n"
            "RUN true\n"
        )
        from validation.release_dockerfile import _runtime, _split_final_runtime

        assets, final = _split_final_runtime(source)
        self.assertTrue(final.startswith("\nCOPY --from=build /plurxd"))
        self.assertNotIn("runtime-assets-dolby-amd64", _runtime(source))
        with self.assertRaises(ValueError):
            _split_final_runtime(source + "\nFROM runtime-assets AS runtime\n")

    def test_stage_boundaries_are_whole_from_declarations_in_any_case(self):
        from validation.release_dockerfile import _runtime

        source = (
            "FROM debian:bookworm-slim AS runtime-assets\n"
            "RUN true\n\n"
            "from runtime-assets as Runtime\n"
            "COPY --from=build /plurxd /usr/local/bin/plurxd\n\n"
            "  from runtime-assets AS runtime-assets-dolby-amd64-extra\n"
            "RUN echo later\n"
        )
        runtime = _runtime(source)
        self.assertIn("COPY --from=build /plurxd", runtime)
        self.assertNotIn("echo later", runtime)
        self.assertNotIn("dolby-amd64-extra", runtime)

    def test_named_dolby_package_context_is_accepted_only_in_its_render_mode(self):
        from validation.release_dockerfile import render

        source = historical_media_source()
        rendered = render(source, linux_dolby_package=True)
        self.assertIn("--mount=from=linux-dolby-package,", rendered)
        self.assertIn("FROM runtime-assets-dolby-amd64 AS runtime", rendered)
        self.assertNotIn("cargo build", rendered)
        plain = render(source)
        self.assertNotIn("linux-dolby-package", plain)

    def test_generator_derives_current_two_binary_runtime(self):
        source = (ROOT / "Dockerfile").read_text(encoding="utf-8")

        self.assertEqual(required_binaries(source), BINARIES)
        exporter = render_binary_export(source)
        self.assertIn("FROM scratch AS release-binaries", exporter)
        self.assertIn("RUN rustc -Vv > /rustc-version", exporter)
        self.assertEqual(exporter.count("ARG PLURX_BUILD_SHA"), 1)
        self.assertIn("COPY --from=build /plurxd /plurxd", exporter)
        self.assertIn("COPY --from=build /cluster-tools/plurx-cluster-check /plurx-cluster-check", exporter)
        # Release artifacts stay cluster builds until the update manifest
        # carries the daemon variant; the exported build stage says so itself.
        self.assertIn("ARG PLURXD_VARIANT=cluster", exporter)
        self.assertNotIn("ARG PLURXD_VARIANT=standalone", exporter)
        self.assertNotIn("FROM debian:bookworm-slim", exporter)
        self.assertNotIn("dv-processing", exporter)

    def test_generator_renders_the_sqlite_only_variant_without_cluster_tools(self):
        source = (ROOT / "Dockerfile").read_text(encoding="utf-8")
        self.assertEqual(required_binaries(source, "standalone"), ("plurxd",))
        exporter = render_binary_export(source, "standalone")
        self.assertIn("ARG PLURXD_VARIANT=standalone", exporter)
        self.assertNotIn("cluster-check", exporter.split("AS release-binaries", 1)[1])
        packaging = render(source, variant="standalone")
        self.assertNotIn("plurx-cluster-check", packaging.split("FROM runtime-assets AS runtime", 1)[1])
        # An empty build argument (Compose's unset default) labels standalone.
        self.assertIn('LABEL tv.plurx.plurxd-variant="${PLURXD_VARIANT:-standalone}"', packaging)
        self.assertIn("ARG PLURXD_VARIANT=standalone", packaging)
        cluster = render(source)
        self.assertIn("ARG PLURXD_VARIANT=cluster", cluster)
        self.assertIn("COPY --chmod=0755 release-bin/plurx-cluster-check /usr/local/bin/plurx-cluster-check", cluster)
        with self.assertRaisesRegex(ValueError, "variant"):
            required_binaries(source, "raft")

    def test_trusted_helper_can_inspect_real_isolated_tag_checkouts(self):
        tagged_contracts = {
            "v0.2.7": ("plurxd",),
            "v0.3.0": BINARIES,
        }
        with tempfile.TemporaryDirectory() as raw_directory:
            tagged_checkout = Path(raw_directory)
            for tag, expected in tagged_contracts.items():
                with self.subTest(tag=tag):
                    source = subprocess.run(
                        ["git", "show", f"{tag}:Dockerfile"],
                        cwd=ROOT,
                        check=True,
                        capture_output=True,
                        text=True,
                    ).stdout
                    dockerfile = tagged_checkout / "Dockerfile"
                    dockerfile.write_text(source, encoding="utf-8")
                    result = subprocess.run(
                        [
                            sys.executable,
                            "-m",
                            "validation.release_dockerfile",
                            "--list-binaries",
                            str(dockerfile),
                        ],
                        cwd=ROOT,
                        check=True,
                        capture_output=True,
                        text=True,
                    )

                    self.assertEqual(result.stdout.splitlines(), list(expected))
                    exporter = render_binary_export(source)
                    self.assertEqual(
                        exporter.count("COPY --from=build /plurxd /plurxd"), 1
                    )
                    self.assertEqual(
                        "plurx-cluster-check" in exporter,
                        "plurx-cluster-check" in expected,
                    )
                    self.assertEqual(exporter.count("ARG PLURX_BUILD_SHA"), 1)

    def test_release_artifact_binds_both_binaries_to_the_candidate(self):
        with tempfile.TemporaryDirectory() as raw_directory:
            directory = Path(raw_directory)
            for name in BINARIES:
                write_elf(directory / name, "x86_64-unknown-linux-gnu", name.encode())
            manifest = create(
                directory,
                git_tree="1" * 40,
                git_commit="2" * 40,
                build_ref="v0.3.0",
                rustc="rustc 1.97.1 (fixture)",
                target="x86_64-unknown-linux-gnu",
                binary_names=BINARIES,
            )

            verified = verify(
                directory,
                git_tree="1" * 40,
                git_commit="2" * 40,
                build_ref="v0.3.0",
                target="x86_64-unknown-linux-gnu",
                binary_names=BINARIES,
            )

            self.assertEqual(verified, manifest)
            self.assertEqual(set(verified["binaries"]), set(BINARIES))

            (directory / "unexpected-binary").write_bytes(b"extra")
            with self.assertRaisesRegex(ValueError, "entry set mismatch"):
                verify(
                    directory,
                    git_tree="1" * 40,
                    git_commit="2" * 40,
                    build_ref="v0.3.0",
                    target="x86_64-unknown-linux-gnu",
                    binary_names=BINARIES,
                )

            (directory / "unexpected-binary").unlink()
            (directory / "unexpected-directory").mkdir()
            with self.assertRaisesRegex(ValueError, "entry set mismatch"):
                verify(
                    directory,
                    git_tree="1" * 40,
                    git_commit="2" * 40,
                    build_ref="v0.3.0",
                    target="x86_64-unknown-linux-gnu",
                    binary_names=BINARIES,
                )

    def test_release_artifact_rejects_tampering_and_wrong_tree(self):
        with tempfile.TemporaryDirectory() as raw_directory:
            directory = Path(raw_directory)
            for name in BINARIES:
                write_elf(directory / name, "x86_64-unknown-linux-gnu", name.encode())
            create(
                directory,
                git_tree="1" * 40,
                git_commit="2" * 40,
                build_ref="v0.3.0",
                rustc="rustc 1.97.1 (fixture)",
                target="x86_64-unknown-linux-gnu",
                binary_names=BINARIES,
            )

            with self.assertRaisesRegex(ValueError, "git_tree mismatch"):
                verify(
                    directory,
                    git_tree="3" * 40,
                    git_commit="2" * 40,
                    build_ref="v0.3.0",
                    target="x86_64-unknown-linux-gnu",
                    binary_names=BINARIES,
                )

            (directory / "plurx-cluster-check").write_bytes(b"tampered")
            with self.assertRaisesRegex(ValueError, "digest mismatch"):
                verify(
                    directory,
                    git_tree="1" * 40,
                    git_commit="2" * 40,
                    build_ref="v0.3.0",
                    target="x86_64-unknown-linux-gnu",
                    binary_names=BINARIES,
                )

    def test_release_artifact_supports_historical_one_binary_set(self):
        with tempfile.TemporaryDirectory() as raw_directory:
            directory = Path(raw_directory)
            write_elf(
                directory / "plurxd",
                "x86_64-unknown-linux-gnu",
                b"historical daemon",
            )
            manifest = create(
                directory,
                git_tree="1" * 40,
                git_commit="2" * 40,
                build_ref="v0.2.7",
                rustc="rustc 1.97.1 (fixture)",
                target="x86_64-unknown-linux-gnu",
                binary_names=("plurxd",),
            )

            verified = verify(
                directory,
                git_tree="1" * 40,
                git_commit="2" * 40,
                build_ref="v0.2.7",
                target="x86_64-unknown-linux-gnu",
                binary_names=("plurxd",),
            )

            self.assertEqual(verified, manifest)
            self.assertEqual(tuple(verified["binaries"]), ("plurxd",))

    def test_release_artifact_verifier_rejects_wrong_binary_machine(self):
        with tempfile.TemporaryDirectory() as raw_directory:
            directory = Path(raw_directory)
            for name in BINARIES:
                write_elf(directory / name, "x86_64-unknown-linux-gnu", name.encode())
            manifest = create(
                directory,
                git_tree="1" * 40,
                git_commit="2" * 40,
                build_ref="v0.3.0",
                rustc="rustc 1.97.1 (fixture)",
                target="x86_64-unknown-linux-gnu",
                binary_names=BINARIES,
            )

            binary = directory / "plurx-cluster-check"
            write_elf(binary, "aarch64-unknown-linux-gnu", b"wrong machine")
            digest = hashlib.sha256(binary.read_bytes()).hexdigest()
            manifest["binaries"]["plurx-cluster-check"]["sha256"] = digest
            (directory / "build-manifest.json").write_text(
                json.dumps(manifest, indent=2, sort_keys=True) + "\n",
                encoding="utf-8",
            )
            (directory / "plurx-cluster-check.sha256").write_text(
                f"{digest}  plurx-cluster-check\n", encoding="utf-8"
            )

            with self.assertRaisesRegex(ValueError, "machine mismatch"):
                verify(
                    directory,
                    git_tree="1" * 40,
                    git_commit="2" * 40,
                    build_ref="v0.3.0",
                    target="x86_64-unknown-linux-gnu",
                    binary_names=BINARIES,
                )

    def package_a_candidate(self, fixture: Path) -> tuple[Path, Path, Path, str]:
        """Build a source repository and package one candidate out of it."""

        source = fixture / "source"
        export = fixture / "export"
        artifact = fixture / "artifact"
        source.mkdir()
        export.mkdir()
        environment = own_repository_environment()
        shutil.copy2(ROOT / "Dockerfile", source / "Dockerfile")
        shutil.copy2(ROOT / "Cargo.toml", source / "Cargo.toml")
        shutil.copy2(ROOT / "rust-toolchain.toml", source / "rust-toolchain.toml")
        subprocess.run(
            ["git", "init", "-q"], cwd=source, check=True, env=environment
        )
        subprocess.run(
            ["git", "-c", "user.name=CI", "-c", "user.email=ci@example.test", "add", "Dockerfile", "Cargo.toml", "rust-toolchain.toml"],
            cwd=source,
            check=True,
            env=environment,
        )
        subprocess.run(
            [
                "git",
                "-c",
                "user.name=CI",
                "-c",
                "user.email=ci@example.test",
                "commit",
                "-qm",
                "fixture",
            ],
            cwd=source,
            check=True,
            env=environment,
        )
        commit = subprocess.run(
            ["git", "rev-parse", "HEAD"],
            cwd=source,
            check=True,
            capture_output=True,
            text=True,
            env=environment,
        ).stdout.strip()
        for name in BINARIES:
            packed_pair(export, name)
        (export / "rustc-version").write_text(
            "rustc 1.97.1 (fixture)\nbinary: rustc\n", encoding="utf-8"
        )

        subprocess.run(
            [
                str(ROOT / "scripts/release-package-candidate"),
                str(source),
                str(ROOT),
                str(export),
                str(artifact),
                "x86_64-unknown-linux-gnu",
                commit,
                commit,
            ],
            check=True,
            env=environment,
        )
        return source, export, artifact, commit

    def test_an_outer_hook_index_cannot_leak_into_the_packaging_fixture(self):
        """The suite runs from a hook, which exports the index being committed."""

        with tempfile.TemporaryDirectory() as raw_directory:
            fixture = Path(raw_directory)
            foreign = fixture / "foreign-index"
            with mock.patch.dict(
                "os.environ",
                {"GIT_INDEX_FILE": str(foreign), "GIT_DIR": str(ROOT / ".git")},
            ):
                _, _, artifact, _ = self.package_a_candidate(fixture)

            self.assertIn("build-manifest.json", {p.name for p in artifact.iterdir()})
            self.assertFalse(foreign.exists())

    def test_candidate_packager_binds_export_to_exact_source_tree(self):
        with tempfile.TemporaryDirectory() as raw_directory:
            fixture = Path(raw_directory)
            source, export, artifact, commit = self.package_a_candidate(fixture)

            self.assertEqual(
                {path.name for path in artifact.iterdir()},
                {
                    "build-manifest.json",
                    "plurxd",
                    "plurxd.sha256",
                    "plurxd.dwp",
                    "plurxd.dwp.sha256",
                    "plurx-cluster-check",
                    "plurx-cluster-check.sha256",
                    "plurx-cluster-check.dwp",
                    "plurx-cluster-check.dwp.sha256",
                },
            )
            self.assertIn(
                "COPY --chmod=0755 release-bin/plurxd",
                (source / "Dockerfile.release").read_text(encoding="utf-8"),
            )
            wrong_tree = subprocess.run(
                [
                    str(ROOT / "scripts/release-package-candidate"),
                    str(source),
                    str(ROOT),
                    str(export),
                    str(fixture / "wrong"),
                    "x86_64-unknown-linux-gnu",
                    commit,
                    "f" * 40,
                ],
                capture_output=True,
                text=True,
                env=own_repository_environment(),
            )
            self.assertNotEqual(wrong_tree.returncode, 0)
            self.assertIn("does not match", wrong_tree.stderr)
            (source / "Cargo.toml").write_text("# tracked source changed\n", encoding="utf-8")
            dirty_tree = subprocess.run(
                [str(ROOT / "scripts/release-package-candidate"), str(source),
                 str(ROOT), str(export), str(fixture / "dirty"),
                 "x86_64-unknown-linux-gnu", commit, commit],
                capture_output=True, text=True, env=own_repository_environment(),
            )
            self.assertNotEqual(dirty_tree.returncode, 0)
            self.assertIn("tracked changes", dirty_tree.stderr)




    def test_candidate_packager_links_correct_modes_and_copies_wrong_modes(self):
        with tempfile.TemporaryDirectory() as raw_directory:
            fixture = Path(raw_directory)
            source, export, _, commit = self.package_a_candidate(fixture)
            for name in BINARIES:
                (export / name).chmod(0o755)
                (export / f"{name}.dwp").chmod(0o644)
            artifact = fixture / "linked"
            subprocess.run(
                [str(ROOT / "scripts/release-package-candidate"), str(source),
                 str(ROOT), str(export), str(artifact), "x86_64-unknown-linux-gnu",
                 commit, commit],
                check=True,
                env=own_repository_environment(),
            )
            for name in BINARIES:
                self.assertTrue(os.path.samefile(export / name, artifact / name))
                self.assertTrue(
                    os.path.samefile(export / f"{name}.dwp", artifact / f"{name}.dwp")
                )

            binary = export / "plurxd"
            original = binary.read_bytes()
            binary.unlink()
            binary.write_bytes(original)
            binary.chmod(0o600)
            output = fixture / "normalized"
            subprocess.run(
                [str(ROOT / "scripts/release-package-candidate"), str(source),
                 str(ROOT), str(export), str(output), "x86_64-unknown-linux-gnu",
                 commit, commit],
                check=True,
                env=own_repository_environment(),
            )
            self.assertFalse(os.path.samefile(binary, output / binary.name))
            self.assertEqual(binary.stat().st_mode & 0o777, 0o600)
            self.assertEqual((output / binary.name).stat().st_mode & 0o777, 0o755)
            self.assertEqual((output / binary.name).read_bytes(), original)

    def test_candidate_packager_rejects_unverified_export_before_publishing(self):
        with tempfile.TemporaryDirectory() as raw_directory:
            fixture = Path(raw_directory)
            source, export, artifact, commit = self.package_a_candidate(fixture)
            sidecar = export / "plurxd.dwp"
            original = sidecar.read_bytes()
            sidecar.unlink()
            destination = fixture / "rejected"
            argv = [str(ROOT / "scripts/release-package-candidate"), str(source),
                    str(ROOT), str(export), str(destination), "x86_64-unknown-linux-gnu",
                    commit, commit]

            sidecar.symlink_to(artifact / sidecar.name)
            result = subprocess.run(
                argv, capture_output=True, text=True, env=own_repository_environment()
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("missing regular plurxd.dwp", result.stderr)
            self.assertFalse(destination.exists())
            self.assertEqual(list(fixture.glob(".release-bin.*")), [])

            sidecar.unlink()
            sidecar.write_bytes(b"invalid packed debug")
            result = subprocess.run(
                argv, capture_output=True, text=True, env=own_repository_environment()
            )
            self.assertNotEqual(result.returncode, 0)
            self.assertFalse(destination.exists())
            self.assertEqual(list(fixture.glob(".release-bin.*")), [])
            self.assertEqual((artifact / sidecar.name).read_bytes(), original)

    def test_audited_amd64_release_render_excludes_export_tools_and_keeps_arm_incumbent(self):
        source = historical_media_source()
        arm = render(source)
        assert "FROM runtime-assets AS runtime" in arm
        assert "linux-dolby-package-export" not in arm
        assert "linux-dolby-install" not in arm
        amd64 = render(source, linux_dolby_package=True)
        assert "FROM runtime-assets-dolby-amd64 AS runtime" in amd64
        assert "--mount=from=linux-dolby-package" in amd64
        assert "linux-dolby-package-build" not in amd64
        assert "linux-dolby-package-export" not in amd64
        assert "cargo build" not in amd64
        assert "USER plurx" in amd64
        published = render(source, runtime_image="example.invalid/media@sha256:" + "a" * 64)
        assert "linux-dolby-install" not in published
        assert "FROM example.invalid/media@sha256:" in published
        with unittest.TestCase().assertRaises(ValueError):
            render(source, runtime_image="example.invalid/media@sha256:" + "a" * 64, linux_dolby_package=True)


    def test_pinned_amd64_release_requires_audited_runtime_before_binary_packaging(self):
        publication = WORKFLOW.read_text()
        marker = "      - name: Require audited amd64 provenance for the pinned release runtime\n"
        guard = publication.split(marker, 1)[1].split("      - name:", 1)[0]
        self.assertIn("if: matrix.arch == 'amd64' && steps.media-contract.outputs.pinned_runtime != ''", guard)
        self.assertIn("sha256sum -c", guard)
        self.assertIn("shipping-system-elf-sha256.txt", guard)
        self.assertIn("system-elf-sha256.txt", guard)
        self.assertIn("linux-dolby-package.json", guard)
        self.assertIn("libmfx1", guard)
        self.assertIn("--step verify-shipping", guard)
        self.assertIn('--shipping-version "$JELLYFIN_VERSION"', guard)
        self.assertIn('ffmpeg-planning-elf.json', guard)
        self.assertIn('grep -Fxq "jellyfin-ffmpeg8=$JELLYFIN_VERSION"', publication)
        self.assertIn('trusted-packaging/scripts/build-linux-dolby-ffmpeg', guard)
        extract = guard.split('if python3 -c', 1)[1].split('--step verify-shipping', 1)[0]
        self.assertIn('sys.argv[1] not in json.load(sys.stdin)["source"]', extract)
        self.assertIn('mat_eof_patch_sha256 0002-preserve-pending-truehd-mat.patch', extract)
        self.assertIn('hls_seek_patch_sha256 0003-anchor-hls-seeks-to-first-output-packet.patch', extract)
        self.assertIn('dovi_feature_flags_patch_sha256 0007-preserve-dovi-feature-flags.patch', extract)
        self.assertIn('dovi_alignment_patch_sha256 0009-skip-full-dovi-alignment-byte.patch', extract)
        self.assertIn('"ffmpeg_planning_elf_sha256" not in json.load(sys.stdin)', extract)
        self.assertIn('docker cp "$audit_container:/usr/lib/jellyfin-ffmpeg/provenance/ffmpeg-planning-elf.json"', extract)
        self.assertIn('docker cp "$audit_container:/usr/lib/jellyfin-ffmpeg/provenance/$name"', extract)
        self.assertLess(publication.index(marker), publication.index("      - name: Compile and export the exact tagged binaries"))
        # Run the actual container preflight body against an ordinary runtime
        # with no audit capsule: release must stop with an actionable error.
        preflight = guard.split("--entrypoint sh \"$RUNTIME_REF\" -eu -c '\n", 1)[1].split("\n          '\n", 1)[0]
        with tempfile.TemporaryDirectory() as directory:
            preflight = preflight.replace("provenance=/usr/lib/jellyfin-ffmpeg/provenance", "provenance=" + directory)
            result = subprocess.run(["sh", "-eu", "-c", preflight], capture_output=True, text=True)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Publish and promote an audited media base before releasing", result.stderr)

    @unittest.skipUnless(shutil.which("sha256sum"), "release preflight requires sha256sum")
    def test_pinned_runtime_preflight_refuses_changed_providers_and_competing_media_sdk(self):
        publication = WORKFLOW.read_text()
        guard = publication.split("      - name: Require audited amd64 provenance for the pinned release runtime\n", 1)[1].split("      - name:", 1)[0]
        preflight = guard.split("--entrypoint sh \"$RUNTIME_REF\" -eu -c '\n", 1)[1].split("\n          '\n", 1)[0]
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            (root / "linux-dolby-package.json").write_text("{}")
            provider = root / "libprovider.so"
            provider.write_bytes(b"reviewed provider bytes")
            (root / "shipping-system-elf-sha256.txt").write_text(
                hashlib.sha256(provider.read_bytes()).hexdigest() + "  " + str(provider) + "\n")
            fake = root / "bin"
            fake.mkdir()
            dpkg = fake / "dpkg-query"
            dpkg.write_text("#!/bin/sh\nexit 1\n")
            dpkg.chmod(0o755)
            environment = dict(os.environ, PATH=str(fake) + os.pathsep + os.environ.get("PATH", ""))
            preflight = preflight.replace("provenance=/usr/lib/jellyfin-ffmpeg/provenance", "provenance=" + directory)
            def check():
                return subprocess.run(["sh", "-eu", "-c", preflight], env=environment, capture_output=True, text=True)
            self.assertEqual(check().returncode, 0)
            provider.write_bytes(b"changed provider bytes")
            self.assertNotEqual(check().returncode, 0)
            provider.write_bytes(b"reviewed provider bytes")
            dpkg.write_text("#!/bin/sh\nprintf installed\n")
            result = check()
            self.assertNotEqual(result.returncode, 0)
            self.assertIn("competing Debian Media SDK", result.stderr)

    def test_normal_package_ci_reuses_media_base_and_legacy_publication_remains_supported(self):
        publication = WORKFLOW.read_text()
        ci = (ROOT / ".forgejo/workflows/ci.yml").read_text()
        # The source recipe no longer contains these targets, so ordinary CI
        # must not try to export and reinstall an SDK before packaging it.
        self.assertNotIn("target: linux-dolby-package-export", ci)
        self.assertNotIn("linux-dolby-package=./linux-dolby-export/package", ci)
        self.assertIn("outputs: type=local,dest=binary-export", ci)
        self.assertIn("file: Dockerfile.release", ci)
        # Release publication can still rebuild old tagged recipes, while
        # current tags resolve their committed immutable runtime directly.
        self.assertIn("--print-runtime-image", publication)
        self.assertIn("id: legacy-runtime", publication)
        self.assertIn("target: linux-dolby-package-export", publication)
        self.assertIn("linux-dolby-package=./linux-dolby-export/package", publication)
        self.assertIn("id: runtime", publication)



if __name__ == "__main__":
    unittest.main()
