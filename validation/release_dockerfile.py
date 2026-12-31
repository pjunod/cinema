"""Replace a tagged Dockerfile's Rust build stage with verified binaries."""

from __future__ import annotations

import argparse
import re
from dataclasses import dataclass
from pathlib import Path


RUNTIME_STAGE = "FROM debian:bookworm-slim"
RUNTIME_ASSETS = "runtime-assets"
RUNTIME_FINAL_STAGE = "FROM runtime-assets AS runtime"
BUILD_STAGE = "build"
_FROM = re.compile(
    r"(?im)^[ \t]*FROM[ \t]+(?:--platform=\S+[ \t]+)?(\S+)(?:[ \t]+AS[ \t]+(\S+))?[ \t]*$"
)
_COPY_FROM = re.compile(r"--from=([^\s,]+)")
_MOUNT = re.compile(r"--mount=(\S+)")
_LEAD = re.compile(r"(?:^[ \t]*(?:#[^\n]*)?\n)*\Z", re.M)
_SOURCE_COPY = re.compile(r"(?im)^[ \t]*(?:COPY|ADD)[ \t]+(.+)$")
# The daemon's own sources. A retained runtime-asset stage that can see them
# could compile the daemon, which packaging must take only as verified binaries.
_DAEMON_SOURCES = ("Cargo.toml", "Cargo.lock", "crates")
IMMUTABLE_IMAGE = re.compile(
    r"^[a-zA-Z0-9][a-zA-Z0-9._:/-]*@sha256:[0-9a-f]{64}$"
)
MEDIA_REPOSITORY_ARG = "PLURX_MEDIA_RUNTIME_REPOSITORY"
MEDIA_REPOSITORY_DEFAULT = "ghcr.io/pjunod/cinema-media-runtime"
MEDIA_REPOSITORY_DECLARATION = f"ARG {MEDIA_REPOSITORY_ARG}={MEDIA_REPOSITORY_DEFAULT}\n"
MEDIA_REGISTRY_ARG = "PLURX_MEDIA_REGISTRY"
MEDIA_REGISTRY_DEFAULT = "forge.lan:3000"
MEDIA_REGISTRY_DECLARATION = f"ARG {MEDIA_REGISTRY_ARG}={MEDIA_REGISTRY_DEFAULT}\n"


def pinned_runtime_image(source: str, registry: str | None = None, *, repository: str | None = None) -> str | None:
    """Resolve committed media bytes; an explicit mirror may change the repository."""
    stages = [stage for stage in _stages(source) if stage.name == RUNTIME_ASSETS]
    if len(stages) != 1:
        return None
    base = stages[0].base
    repository_variable = "${" + MEDIA_REPOSITORY_ARG + "}"
    if repository_variable in base:
        preamble = source[:_stages(source)[0].start]
        if preamble.count(MEDIA_REPOSITORY_DECLARATION) != 1:
            raise ValueError("media repository requires its explicit global default")
        address = repository if repository is not None else (
            registry + "/noirr/plurx-media-runtime" if registry is not None else MEDIA_REPOSITORY_DEFAULT
        )
        if not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9.:-]*/[a-z0-9][a-z0-9._/-]*", address):
            raise ValueError("media repository must be REGISTRY/REPOSITORY without a tag or digest")
        base = base.replace(repository_variable, address)
    variable = "${" + MEDIA_REGISTRY_ARG + "}"
    if variable in base:
        preamble = source[:_stages(source)[0].start]
        if preamble.count(MEDIA_REGISTRY_DECLARATION) != 1:
            raise ValueError("media registry requires its explicit global default")
        address = registry if registry is not None else MEDIA_REGISTRY_DEFAULT
        if not re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9.-]*(?::[0-9]+)?", address):
            raise ValueError("media registry must be a hostname with optional port")
        base = base.replace(variable, address)
    if base.startswith(RUNTIME_STAGE[len("FROM "):]):
        return None  # Historical inline Bookworm runtime, also digest-pinned.
    if IMMUTABLE_IMAGE.fullmatch(base):
        instructions = [line.strip() for line in source[stages[0].start:stages[0].end].splitlines()
                        if line.strip() and not line.lstrip().startswith("#")]
        if len(instructions) != 1:
            raise ValueError("pinned runtime-assets must consume the published image without modifying it")
        return base
    raise ValueError("runtime-assets must use an immutable media image or historical Bookworm base")


SUPPORTED_BINARY_COPIES = (
    (
        "plurxd",
        "COPY --from=build /plurxd /usr/local/bin/plurxd",
        "COPY --chmod=0755 release-bin/plurxd /usr/local/bin/plurxd",
    ),
    (
        "plurx-cluster-check",
        "COPY --from=build /plurx-cluster-check "
        "/usr/local/bin/plurx-cluster-check",
        "COPY --chmod=0755 release-bin/plurx-cluster-check "
        "/usr/local/bin/plurx-cluster-check",
    ),
)
# The runtime copies the cluster tools as a directory the build stage fills
# only for a cluster build. A release is compiled once per version and serves
# every installation, cluster members and in-app updates included, so release
# and CI artifacts are one full cluster-capable build; it opens native SQLite
# wherever no cluster is configured (E-1E278B9432). `--variant standalone`
# renders the SQLite-only set.
CLUSTER_TOOLS_COPY = "COPY --from=build /cluster-tools/ /usr/local/bin/"
CLUSTER_TOOLS = ("plurx-cluster-check",)
VARIANT_ARG = "ARG PLURXD_VARIANT=standalone"
VARIANTS = ("standalone", "cluster")
RELEASE_VARIANT = "cluster"
SUPPORTED_DEBUG_COPIES = tuple(
    (name, f"COPY --from=build /{name}.dwp /usr/local/bin/{name}.dwp",
     f"COPY --chmod=0644 release-bin/{name}.dwp /usr/local/bin/{name}.dwp")
    for name, _, _ in SUPPORTED_BINARY_COPIES
)


@dataclass(frozen=True)
class _Stage:
    lead: int  # Start of the comment block written above the FROM line.
    start: int  # The FROM line itself.
    end: int  # Where the next stage's comment block begins.
    base: str
    name: str | None


def _stages(source: str) -> tuple[_Stage, ...]:
    """Every FROM stage with its source span, in Dockerfile order.

    A stage's comments sit above its FROM line, so each span starts at that
    comment block and ends where the next stage's block begins.
    """

    matches = list(_FROM.finditer(source))
    leads = []
    for index, match in enumerate(matches):
        floor = matches[index - 1].end() if index else 0
        block = _LEAD.search(source, floor, match.start())
        leads.append(block.start() if block is not None and index else match.start())
    return tuple(
        _Stage(
            leads[index],
            match.start(),
            leads[index + 1] if index + 1 < len(matches) else len(source),
            match.group(1),
            match.group(2),
        )
        for index, match in enumerate(matches)
    )


def _copy_sources(text: str) -> list[str]:
    """Stage or image names that `text` copies or mounts from."""

    names = _COPY_FROM.findall(text)
    for mount in _MOUNT.findall(text):
        names += [
            field[len("from="):] for field in mount.split(",") if field.startswith("from=")
        ]
    return names


def _sees_daemon_sources(text: str) -> bool:
    for line in _SOURCE_COPY.findall(text):
        arguments = [part for part in line.split() if not part.startswith("--")]
        if "--from=" in line or len(arguments) < 2:
            continue
        for argument in arguments[:-1]:
            path = argument.removeprefix("./").rstrip("/")
            # A retained recognizer build consumes this rights-cleared audio
            # fixture only. No Rust source or broad crates/ directory passes.
            if path == "crates/plurxd-media-core/src/subtitle_models/self-test.wav":
                continue
            # The DV helper controls read the SYNTHETIC CM4+ vectors: invented
            # RPU payloads and their manifests, data only.
            if path == "crates/plurx-core/tests/fixtures/dv-synthetic":
                continue
            # The helper RPU padding control rewrites this one test clip.
            if path == "crates/plurxd/fixtures/linux-dolby/p5_4k24_fresh.mp4":
                continue
            if path in ("", ".") or path.split("/")[0] in _DAEMON_SOURCES:
                return True
    return False


def _runtime_start(source: str) -> int:
    """Locate the shipped runtime by its stage name, not by its base image.

    Stages that build or check private runtime assets may share the Bookworm
    base, so a count of Bookworm bases cannot identify the runtime. Tags that
    predate the `runtime-assets` name had exactly one Bookworm stage, and that
    stage is still how they are recognized.
    """

    stages = _stages(source)
    named = [stage for stage in stages if stage.name == RUNTIME_ASSETS]
    if len(named) > 1:
        raise ValueError("tagged Dockerfile must contain one runtime-assets stage")
    if named:
        pinned_runtime_image(source)  # Validate external digest or historical base.
        return named[0].start
    bookworm = [
        stage for stage in stages
        if source[stage.start:].startswith(RUNTIME_STAGE)
    ]
    if len(bookworm) != 1:
        raise ValueError("tagged Dockerfile must contain one Bookworm runtime stage")
    return bookworm[0].start


def _references(text: str) -> list[str]:
    """Stage or image names that `text` copies from or builds upon."""

    return _copy_sources(text) + [stage.base for stage in _stages(text)]


# The audited amd64 Dolby package enters the installer stage as a named
# BuildKit context (`--build-context linux-dolby-package=...`), produced by the
# `linux-dolby-package-export` target in a separate, audited build.
LINUX_DOLBY_PACKAGE_CONTEXT = "linux-dolby-package"


def _stage_closure(
    source: str,
    kept: str,
    roots: list[str],
    *,
    include_build: bool,
    external_contexts: tuple[str, ...] = (),
) -> str:
    """Return the pre-runtime stages reachable from `roots`, in source order.

    Packaging keeps a stage only when retained text names it. Verified binaries
    replace the Rust `build` stage, so rendering may never reach it, and a
    retained stage may not see the daemon's sources; the binary export starts
    from `build` instead. A name that is neither a stage written into the
    output nor a pinned image is an unbuildable copy, and is refused rather
    than written into the output.
    """

    runtime_start = _runtime_start(source)
    stages = _stages(source)
    before = {
        stage.name: stage
        for stage in stages
        if stage.name is not None and stage.start < runtime_start
    }
    emitted = {stage.name for stage in _stages(kept) if stage.name is not None}
    selected: set[str] = set()
    pending = list(roots)
    while pending:
        name = pending.pop()
        if name in selected or name in emitted or name == "scratch":
            continue
        if name in external_contexts and name not in before:
            continue  # Supplied by the caller as a named build context.
        if name not in before and any(mark in name for mark in ":@"):
            continue  # A pinned image, not a stage of this Dockerfile.
        if name not in before:
            raise ValueError(
                f"tagged Dockerfile copies from {name}, which is neither a stage "
                "the packaging output keeps nor a pinned image"
            )
        if name == BUILD_STAGE and not include_build:
            raise ValueError("runtime assets must not depend on the Rust build stage")
        stage = before[name]
        body = source[stage.start:stage.end]
        if not include_build and _sees_daemon_sources(body):
            raise ValueError(f"runtime asset stage {name} copies the daemon's sources")
        selected.add(name)
        pending.append(stage.base)
        pending.extend(_copy_sources(body))
    return "".join(
        source[stage.lead:stage.end]
        for stage in stages
        if stage.name in selected and stage.start < runtime_start
    )


def _split_final_runtime(text: str) -> tuple[str, str] | None:
    """Split `text` at the shipped `FROM runtime-assets AS runtime` stage.

    The declaration is matched as a whole FROM line. A later stage such as
    `FROM runtime-assets AS runtime-assets-dolby-amd64` begins with the same
    characters, and a substring match counted it as a second shipped runtime.
    """

    finals = [
        match
        for match in _FROM.finditer(text)
        if match.group(1).lower() == RUNTIME_ASSETS
        and (match.group(2) or "").lower() == "runtime"
    ]
    if not finals:
        return None
    if len(finals) != 1:
        raise ValueError("tagged Dockerfile must contain one final runtime stage")
    return text[: finals[0].start()], text[finals[0].end() :]


def _runtime(source: str) -> str:
    runtime = source[_runtime_start(source):]
    final_stage = RUNTIME_FINAL_STAGE
    split = _split_final_runtime(runtime)
    if split is None:
        return runtime  # Historical one-stage release Dockerfiles.
    assets, final = split
    # Later build/export/installer stages are independent targets, never the
    # default release runtime. Select them explicitly only for audited amd64.
    following = _FROM.search(final)
    if following is not None:
        final = final[: following.start()]
    # CI-only stages may sit between runtime-assets and the shipped runtime.
    # The release packager needs the assets and final stage, never their
    # toolchains; the default Dockerfile still ends in the shipped runtime.
    declarations = list(_FROM.finditer(assets))
    if len(declarations) > 1:
        assets = assets[: declarations[1].start()]
    return assets + final_stage + final


def _variant(variant: str) -> str:
    if variant not in VARIANTS:
        raise ValueError(f"plurxd variant must be one of {', '.join(VARIANTS)}")
    return variant


def _cluster_tools(runtime: str, variant: str) -> tuple[str, ...]:
    count = runtime.count(CLUSTER_TOOLS_COPY)
    if count > 1:
        raise ValueError("tagged runtime copies the cluster tools more than once")
    return CLUSTER_TOOLS if count and _variant(variant) == "cluster" else ()


def required_binaries(source: str, variant: str = RELEASE_VARIANT) -> tuple[str, ...]:
    """Return the exact supported binary set copied by the tagged runtime."""

    runtime = _runtime(source)
    tools = _cluster_tools(runtime, variant)
    unrecognized = runtime.replace(CLUSTER_TOOLS_COPY, "")
    binaries: list[str] = []
    for name, source_copy, _artifact_copy in SUPPORTED_BINARY_COPIES:
        count = runtime.count(source_copy)
        if name == "plurxd" and count != 1:
            raise ValueError("tagged runtime must copy one /plurxd build artifact")
        if count > 1:
            raise ValueError(f"tagged runtime copies /{name} more than once")
        if count == 1 or name in tools:
            if count == 1 and name in tools:
                raise ValueError(f"tagged runtime copies /{name} twice")
            binaries.append(name)
        unrecognized = unrecognized.replace(source_copy, "")
    for _name, source_copy, _artifact_copy in SUPPORTED_DEBUG_COPIES:
        unrecognized = unrecognized.replace(source_copy, "")
    if "COPY --from=build" in unrecognized:
        raise ValueError("tagged runtime copies an unsupported build artifact")
    return tuple(binaries)


def required_debug_binaries(source: str, variant: str = RELEASE_VARIANT) -> tuple[str, ...]:
    """Historical tags have no DWP; profile C must retain the whole binary set."""
    runtime = _runtime(source)
    binaries = required_binaries(source, variant)
    tools = _cluster_tools(runtime, variant)
    debug = []
    for name, source_copy, _ in SUPPORTED_DEBUG_COPIES:
        count = runtime.count(source_copy)
        if count > 1:
            raise ValueError("tagged runtime copies packed debug more than once")
        # The cluster tools directory carries each tool's packed debug beside it.
        if count or name in tools:
            debug.append(name)
    if debug and tuple(debug) != binaries:
        raise ValueError("tagged runtime must retain packed debug for every binary")
    return tuple(debug)


def render(source: str, runtime_image: str | None = None, linux_dolby_package: bool = False,
           variant: str = RELEASE_VARIANT) -> str:
    runtime = _runtime(source)
    binaries = required_binaries(source, variant)
    debug = required_debug_binaries(source, variant)
    tools = _cluster_tools(runtime, variant)
    if runtime_image is not None:
        if not IMMUTABLE_IMAGE.fullmatch(runtime_image):
            raise ValueError("media runtime image must have an immutable sha256 digest")
        split = _split_final_runtime(runtime)
        if split is None:
            raise ValueError("tagged Dockerfile must contain one final runtime stage")
        runtime = (
            f"FROM {runtime_image} AS runtime-assets\n\n"
            + RUNTIME_FINAL_STAGE
            + split[1]
        )
    if linux_dolby_package:
        if runtime_image is not None:
            raise ValueError("audited package context and immutable runtime image are separate modes")
        def declaration(base: str, name: str) -> re.Match[str]:
            found = [
                match
                for match in _FROM.finditer(source)
                if match.group(1).lower() == base and (match.group(2) or "").lower() == name
            ]
            if len(found) != 1:
                raise ValueError("tagged source lacks the audited amd64 package installer")
            return found[0]

        start = declaration(RUNTIME_ASSETS, "linux-dolby-install")
        end = declaration("runtime", "runtime-dolby-amd64")
        if end.start() <= start.start():
            raise ValueError("tagged source lacks the audited amd64 package installer")
        installer = source[start.start() : end.start()]
        split = _split_final_runtime(runtime)
        if split is None:
            raise ValueError("tagged Dockerfile must contain one final runtime stage")
        assets, final = split
        runtime = assets + installer + "FROM runtime-assets-dolby-amd64 AS runtime" + final
    for name, source_copy, artifact_copy in SUPPORTED_BINARY_COPIES:
        if name in binaries:
            runtime = runtime.replace(source_copy, artifact_copy)
    for name, source_copy, artifact_copy in SUPPORTED_DEBUG_COPIES:
        if name in debug:
            runtime = runtime.replace(source_copy, artifact_copy)
    if CLUSTER_TOOLS_COPY in runtime:
        artifacts = [copy for name, _, copy in SUPPORTED_BINARY_COPIES if name in tools]
        artifacts += [copy for name, _, copy in SUPPORTED_DEBUG_COPIES if name in tools and name in debug]
        runtime = runtime.replace(CLUSTER_TOOLS_COPY, "\n".join(artifacts))
        runtime = runtime.replace(VARIANT_ARG, f"ARG PLURXD_VARIANT={variant}")
    # A runtime that copies prebuilt private assets keeps the stages producing
    # them; the published runtime image of a digest-bound release already
    # contains them, so that form keeps none.
    dependencies = _stage_closure(
        source,
        runtime,
        _references(runtime),
        include_build=False,
        external_contexts=(LINUX_DOLBY_PACKAGE_CONTEXT,) if linux_dolby_package else (),
    )
    generated = (
        "# syntax=docker/dockerfile:1\n\n"
        # A kept asset stage may start from the published repository even when
        # the runtime itself was bound to an explicit image digest.
        + (MEDIA_REPOSITORY_DECLARATION + "\n" if "${PLURX_MEDIA_RUNTIME_REPOSITORY}" in dependencies + runtime else "")
        + (MEDIA_REGISTRY_DECLARATION + "\n" if "${PLURX_MEDIA_REGISTRY}" in dependencies + runtime else "")
        + "# Generated from the tagged runtime stage by "
        "validation.release_dockerfile.\n"
        + dependencies
        + runtime
    )
    forbidden = ("cargo build", "COPY --from=build")
    found = [token for token in forbidden if token in generated]
    if any(stage.name == BUILD_STAGE for stage in _stages(generated)):
        found.append(f"AS {BUILD_STAGE}")
    if found:
        raise ValueError(f"generated packaging Dockerfile retained build tokens: {found}")
    return generated


def render_binary_export(source: str, variant: str = RELEASE_VARIANT) -> str:
    """Keep the tagged build stage and export only its runtime binaries."""

    binaries = required_binaries(source, variant)
    debug = required_debug_binaries(source, variant)
    tools = _cluster_tools(_runtime(source), variant)
    runtime_start = _runtime_start(source)
    stages = _stages(source)
    if not any(stage.name == BUILD_STAGE and stage.start < runtime_start for stage in stages):
        raise ValueError("tagged Dockerfile must name its Rust stage build")
    # The export compiles the daemon binaries and nothing else: the stage
    # named build and whatever it derives from, never the runtime's assets.
    preamble = source[:stages[0].lead]
    build_stage = (
        preamble + _stage_closure(source, "", [BUILD_STAGE], include_build=True)
    ).rstrip()
    if "ARG PLURX_BUILD_SHA" not in build_stage:
        marker = "WORKDIR /src\n"
        if build_stage.count(marker) != 1:
            raise ValueError("tagged Dockerfile must contain one /src build workdir")
        build_stage = build_stage.replace(
            marker,
            'ARG PLURX_BUILD_SHA=""\n'
            "ENV PLURX_BUILD_SHA=${PLURX_BUILD_SHA}\n"
            + marker,
        )
    # The build stage builds what its variant argument names; export it as
    # the default so the exported binaries match the set copied below.
    if VARIANT_ARG in build_stage:
        build_stage = build_stage.replace(VARIANT_ARG, f"ARG PLURXD_VARIANT={variant}")
    def built(name: str) -> str:
        return f"/cluster-tools/{name}" if name in tools else f"/{name}"
    copies = "\n".join(
        f"COPY --from=build {built(name)} /{name}" for name in binaries
    )
    copies += "".join(f"\nCOPY --from=build {built(name)}.dwp /{name}.dwp" for name in debug)
    return (
        build_stage
        + "\nRUN rustc -Vv > /rustc-version\n\n"
        + "FROM scratch AS release-binaries\n"
        + copies
        + "\nCOPY --from=build /rustc-version /rustc-version\n"
    )


def main() -> int:
    parser = argparse.ArgumentParser()
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--list-binaries", action="store_true")
    mode.add_argument("--list-debug-binaries", action="store_true")
    mode.add_argument("--binary-export", action="store_true")
    mode.add_argument("--print-runtime-image", action="store_true")
    parser.add_argument("--media-registry", help="legacy registry-only mirror override")
    parser.add_argument("--media-repository", help="explicit full mirror repository")
    parser.add_argument("--runtime-image")
    parser.add_argument("--linux-dolby-package", action="store_true")
    parser.add_argument("--variant", choices=VARIANTS, default=RELEASE_VARIANT,
                        help="plurxd build the artifacts carry (default: %(default)s)")
    parser.add_argument("source", type=Path)
    parser.add_argument("output", type=Path, nargs="?")
    args = parser.parse_args()
    source = args.source.read_text(encoding="utf-8")
    if args.print_runtime_image:
        if args.output or args.runtime_image or args.linux_dolby_package:
            parser.error("--print-runtime-image only accepts the source and registry")
        if args.media_registry and args.media_repository:
            parser.error("choose --media-repository or the legacy --media-registry override")
        print(pinned_runtime_image(source, args.media_registry, repository=args.media_repository) or "")
        return 0
    if args.media_registry or args.media_repository:
        parser.error("media mirror overrides require --print-runtime-image")
    if args.linux_dolby_package and (args.binary_export or args.list_binaries or args.list_debug_binaries):
        parser.error("--linux-dolby-package is only valid when rendering packaging")
    if args.runtime_image and (args.binary_export or args.list_binaries or args.list_debug_binaries):
        parser.error("--runtime-image is only valid when rendering packaging")
    if args.list_binaries or args.list_debug_binaries:
        if args.output is not None:
            parser.error("--list-binaries does not accept an output path")
        for name in (required_debug_binaries(source, args.variant) if args.list_debug_binaries
                     else required_binaries(source, args.variant)):
            print(name)
        return 0
    if args.output is None:
        parser.error("output is required unless --list-binaries is used")
    generated = (
        render_binary_export(source, args.variant)
        if args.binary_export
        else render(source, args.runtime_image, args.linux_dolby_package, args.variant)
    )
    args.output.write_text(generated, encoding="utf-8")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
