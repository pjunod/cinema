"""Select the expensive CI jobs justified by a pull-request diff."""

from __future__ import annotations

import argparse
import functools
import os
from pathlib import Path
import subprocess
import sys
import tempfile

from validation.runner import (
    Catalog,
    CatalogError,
    REPO_ROOT,
    changed_paths,
    load_catalog,
    matches,
    select_points,
    selected_checks,
)


SCOPE_KEYS = (
    "rust",
    "apple",
    "desktop_macos",
    "android_jvm",
    "android_device",
    "web_layout",
    "release_build",
    "container",
    "mobile_version",
    "hiqlite_spike",
    "cluster_auth",
    "docs_only",
)

# Selector and aggregate-workflow edits can suppress evidence, so exercise the
# four Rust lanes that pin routing and cluster behavior. Static preflight pins
# the workflow structure itself; unrelated clients, containers, and cross
# builds still receive their full proof on merge_group and nightly runs.
#
# One of these entries is judged by content instead of by name. When
# `validation/points.toml` is the only routing path a diff touches, the
# replicated Store lane is forced only when the catalog edit could actually
# hide it: the `paths` or `checks` list of a cluster point, the presence or
# absence of one of those points, or any field of the `cluster-auth` or
# `hiqlite-vendor-clippy` checks.
# A `contract` prose edit, or an edit to an unrelated point, can suppress
# nothing, and that lane costs 26-29 minutes of queue and runtime. Every other
# routing path — the Makefile that defines the vendored lane, the two CI
# workflows, the lint workflow, this selector, and the runner — still forces
# the lane unconditionally, because a change to the job graph or to selection
# itself is not reducible to a catalog comparison.
# The narrowing applies to `cluster_auth` alone: `rust` stays forced for every
# routing path, `points.toml` included. See
# `catalog_edit_forces_cluster_lanes`, where every uncertainty resolves to
# forcing the lane.
CI_ROUTING_PATHS = (
    "Makefile",
    ".forgejo/workflows/ci.yml",
    ".forgejo/workflows/effort-ci.yml",
    ".forgejo/workflows/main-fast-lane.yml",
    ".forgejo/workflows/lint.yml",
    "validation/ci_scope.py",
    "validation/points.toml",
    "validation/runner.py",
)

# The routing entry whose edits are judged by content, and the catalog
# selectors a catalog edit could use to hide the replicated Store lane: the
# three points `scope_for_paths` reads for `cluster_auth`, and the checks they
# name as that lane's evidence.
CATALOG_ROUTING_PATH = "validation/points.toml"
CLUSTER_LANE_POINTS = ("cluster.auth", "cluster.membership", "cluster.page-reads")
CLUSTER_LANE_CHECKS = ("cluster-auth", "hiqlite-vendor-clippy")

FFMPEG_ACTION_PATHS = (".github/actions/ffmpeg/**",)
PLAYWRIGHT_ACTION_PATHS = (".github/actions/playwright/**",)

# Documentation can still be executable evidence: validation unit tests pin
# inventories and links between docs and source anchors. The regression map is
# also allowed because it is consumed only by the history audit that remains in
# preflight; unlike the catalog and selector code, it cannot select or suppress
# a runtime suite. Keep the required workflow alive for these PRs, but route
# them through fast contracts rather than compilers and environment suites.
DOCS_ONLY_PATHS = (
    "**/*.md",
    ".github/**/*.md",
    "docs/**",
    "LICENSE",
    "LICENSE.*",
    "NOTICE",
    "NOTICE.*",
    "validation/regressions.d/**",
)

# Markdown under a shipped source tree is still a release-path change. Client
# build counters and crate packaging rules own those trees independently of a
# file's extension, so the documentation lane must never hide them. The brand
# tokens and exported icons live under docs/ but are build inputs too: the
# tray app copies the icons.
SHIPPED_SOURCE_PATHS = (
    "clients/**",
    "crates/**",
    "docs/brand/export/**",
    "docs/brand/tokens.css",
)

# The pull-request lane is the iteration loop, so client suites run only when
# a diff can reach their compiled sources; the impact graph's server→client
# fan-out still runs where it belongs — on every merge_group and push event,
# which resolve through all_scope() before a commit can land on main. The one
# cross-surface file that compiles into BOTH native clients is the shared wire
# fixture: editing it re-runs both client suites on the PR itself.
# The server menu-bar app has its own Swift package and no mobile release counter.
# Shared controller changes can alter its protocol even when its Swift is unchanged.
DESKTOP_MACOS_PATHS = (
    "scripts/build-macos-source-runtime",
    "clients/server-tray/macos/**",
    "crates/plurx-desktop-control/**",
    "Makefile",
    "validation/ci_scope.py",
    "validation/points.toml",
    ".forgejo/workflows/effort-ci.yml",
    ".forgejo/workflows/main-fast-lane.yml",
    ".forgejo/workflows/ci.yml",
)

APPLE_PATHS = (
    "clients/apple/**",
    # The iOS target bundles these files even though the server also serves them.
    "crates/plurxd/src/web/reader.js",
    "crates/plurxd/src/web/offline-reader.js",
    "crates/plurxd/src/web/offline-reader.html",
    # The required TV navigation gate's own inputs.
    "scripts/apple-tv-navigation-test",
    "validation/apple_simulator_runtime.py",
    "validation/native_tv_transcript.py",
    "tests/operations/test_apple_tv_navigation_runner.py",
    "tests/contracts/native-api.json",
    "tests/playback/player-input-contract.json",
    "tests/playback/playback-info-fields.json",
)

ANDROID_JVM_PATHS = (
    "clients/android/**",
    # The app packages these for Settings → Help → Setup check.
    "clients/linux-player/plurx_player/checks/**",
    # `make android` runs it on the APK the fast Android compile builds.
    "scripts/android-tv-feature-gate",
    "tests/contracts/native-api.json",
    "tests/playback/player-input-contract.json",
    "tests/playback/playback-info-fields.json",
)

# The layout golden is exercised by booting the real server, so its inputs are
# the embedded web sources and the tooling that drives or grades the sweep —
# the `web.experience` point's compiled surface, minus prose.
WEB_LAYOUT_PATHS = (
    "docs/brand/tokens.css",
    "crates/plurxd-http/src/http/web.rs",
    "crates/plurxd/src/web/**",
    "scripts/contrast-*",
    "scripts/control-reporter-browser-check",
    "scripts/js-check",
    # `vod_web` runs on this same selection. The lab is its check, and loads
    # the frame clock on every start.
    "scripts/playback-frame-clock.js",
    "scripts/playback-lab",
    "scripts/playwright-node",
    "scripts/themes-proposed.json",
    "scripts/web-jsconfig",
    "scripts/web-types",
    "scripts/ui-baseline",
    "tests/playback/player-input-contract.json",
    "tests/playback/playback-info-fields.json",
    "tests/ui-structure.golden",
    # The fast lane's web job runs `make web-unit-check`, so the tests it runs
    # and the fixtures they read select it: every file under tests/playback
    # (the JSON/TOML case tables are inputs, not just the *.test.js files),
    # tests/web, and the two non-web files tests/web/hls-seek.test.js holds to
    # the vendored hls.js version. (A diff of THIRD-PARTY-NOTICES.md alone is
    # still docs-only and runs no surface; the entry selects this job whenever
    # the notices change beside anything that is not documentation, such as
    # the vendored hls.min.js itself.) Native-client and server sources a few of
    # those tests also read deliberately do not: an Android or Rust edit would
    # otherwise run this job and the merge-queue layout sweep on every change,
    # and each of those surfaces has its own lane.
    "tests/playback/**",
    "tests/web/**",
    "THIRD-PARTY-NOTICES.md",
    "scripts/subtitle-readiness-browser-check",
    "tools/web-types/**",
)

# The cargo gate cannot be affected by native-client sources: a Kotlin or
# Swift diff compiles nothing under crates/. Validation and vendor keep the
# Rust lane, because they feed build or selection behavior the workspace suite
# pins. Helper scripts, deploy files and their Python operations tests do not
# (HELPER_TREES below), except the few the cargo jobs read or run.
#
# Agent tooling is the other exemption: these files are read by people and
# agents, or by the paperwork job, and nothing under crates/, vendor/ or the
# cargo workspace reads them. A diff confined to them (plus docs) has nothing
# for the cargo gate to compile. The
# Makefile and the CI workflows stay routing paths above and still force it,
# and the Python suites stay out: some of them guard cargo lanes themselves.
RUST_EXEMPT_PATHS = (
    "clients/**",
    ".ignore",
    "AGENTS.md",
    "scripts/paperwork",
    "scripts/pre-push",
    "scripts/outline",
    "scripts/quiet",
    "scripts/ci-failures",
    "scripts/ci-failures.fleet.example.json",
    # Lowering a doc's size ceiling is a docs change; it must not cost a cargo run.
    "tests/operations/doc-size-allowlist.txt",
)

# Helper trees: operator and CI scripts, deploy files and the Python operations
# tests that pin them. Cargo compiles none of them; the Rust unit selector
# already treats them as exempt (validation/rust-unit-inputs.toml). Three kinds
# of file inside them still reach the Rust jobs and keep the lane, all taken
# from the unit selector so the two cannot drift:
#
# * files Rust code reads: validation.rust_units.literal_references, which
#   resolves `include_str!`, `concat!(env!("CARGO_MANIFEST_DIR"), ..)` and
#   run-time joins, plus the declared `dynamic` reads;
# * the unit selector's `harness`: the cargo cache action's scripts and the
#   rest of what builds and runs the tests;
# * RUST_GATE_ONLY_TOOLING below: scripts only the Clippy gate runs.
#   tests/validation/test_runner.py walks the rust-gated jobs and fails when
#   they name a helper file none of these cover.
#
# A helper path that no longer exists at HEAD (deleted, or the old side of a
# rename) is never exempt: Rust may still name it. Any doubt fails open.
HELPER_TREES = (
    "scripts/**",
    "deploy/**",
    "tests/operations/**",
)

RUST_GATE_ONLY_TOOLING = (
    # The gate's macOS type-check, and what runs it beside the standalone Clippy.
    "scripts/check-macos-cross",
    "scripts/run-together",
    # `make standalone-graph-check`, a prerequisite of fast-rust-gate.
    "scripts/check-standalone-graph",
    # Wraps cargo in unit-core and cluster-wal-check (`override CARGO := ...`).
    "scripts/require-test-count",
    # The gate refuses an image this script says was built from another recipe.
    "scripts/rust-gate-image",
)

# Device tests prove Android UI, focus, and packaging behavior. Server-only
# changes can select the Android consumer through the impact graph, but they do
# not change those on-device contracts and therefore do not justify an emulator.
ANDROID_DEVICE_PATHS = (
    "clients/android/Dockerfile",
    "clients/android/app/build.gradle.kts",
    "clients/android/app/src/main/**",
    "clients/android/app/src/androidTest/**",
    "clients/android/build.gradle.kts",
    "clients/android/gradle.properties",
    "clients/android/gradle/**",
    "clients/android/gradlew",
    "clients/android/settings.gradle.kts",
)

# The package-smoke job compiles in the Dockerfile's Bookworm stage and then
# packages those exact exported binaries. Its selector is deliberately broader
# than ordinary Rust source: any input that can change the builder, binary
# contract, artifact identity, runtime image, or smoke lifecycle selects it.
RELEASE_BUILD_PATHS = (
    ".dockerignore",
    ".github/actions/buildx-cache/**",
    ".forgejo/workflows/ci.yml",
    ".forgejo/workflows/publish-release.yml",
    "Cargo.lock",
    "Cargo.toml",
    "**/Cargo.toml",
    "**/build.rs",
    # build.rs includes these with #[path]; `**/build.rs` alone misses them.
    "crates/plurxd/build_support/**",
    "crates/plurxd-version/build_support/**",
    "Dockerfile",
    "docker/Dockerfile.media-runtime",
    "scripts/media-runtime",
    ".forgejo/workflows/media-runtime.yml",
    # The image compiles the DV helper bundle from these application sources
    # against the pinned dependency image, whose inputs include the vendored
    # parser crates that libdovi and dovi_tool are built from. Both are
    # checked against the synthetic CM4+ vectors before they ship.
    "tools/dv_processing/**",
    "vendor/dolby_vision/**",
    "vendor/bitvec_helpers/**",
    "crates/plurx-core/tests/fixtures/dv-synthetic/**",
    # The helper stage decodes these RPU samples in this clip.
    "tests/operations/dovi_rpu_samples.py",
    "crates/plurxd/fixtures/linux-dolby/p5_4k24_fresh.mp4",
    "rust-toolchain.toml",
    # package-smoke resolves its toolchain build context with this script
    # and refuses an image the script says was built from another recipe.
    "scripts/rust-toolchain-image",
    ".forgejo/workflows/rust-toolchain-image.yml",
    # Copied into the runtime-assets stage that package-smoke builds.
    "scripts/build-static-ffprobe",
    # The image compares its runtime's speech engines with these inputs.
    "scripts/build-subtitle-engine",
    "scripts/subtitle-engine-inputs.sh",
    "scripts/subtitle-engine-manifest.json",
    "crates/plurxd-media-core/src/subtitle_models/self-test.wav",
    "licenses/whisper.cpp.LICENSE.txt",
    "licenses/whisper-models.LICENSE.txt",
    "scripts/ci-buildkit-prune",
    "scripts/release-package-candidate",
    "tests/operations/test_release_publication.py",
    "validation/release_artifact.py",
    "validation/release_dockerfile.py",
    "validation/ci_scope.py",
    "vendor/**",
)

# The container smoke test additionally owns image, Compose, runtime-config,
# and lifecycle behavior.
CONTAINER_PATHS = (
    ".dockerignore",
    "Cargo.lock",
    "Cargo.toml",
    "Dockerfile",
    "docker/Dockerfile.media-runtime",
    "scripts/media-runtime",
    ".forgejo/workflows/media-runtime.yml",
    # The image compiles the DV helper bundle from these application sources
    # against the pinned dependency image, whose inputs include the vendored
    # parser crates that libdovi and dovi_tool are built from. Both are
    # checked against the synthetic CM4+ vectors before they ship.
    "tools/dv_processing/**",
    "vendor/dolby_vision/**",
    "vendor/bitvec_helpers/**",
    "crates/plurx-core/tests/fixtures/dv-synthetic/**",
    # The helper stage decodes these RPU samples in this clip.
    "tests/operations/dovi_rpu_samples.py",
    "crates/plurxd/fixtures/linux-dolby/p5_4k24_fresh.mp4",
    "deploy/**",
    "rust-toolchain.toml",
    "scripts/container-smoke",
    "scripts/container-restore-smoke",
)


def all_scope() -> dict[str, bool]:
    """Fail open when a diff cannot be trusted or the event is not a PR."""

    scope = {key: True for key in SCOPE_KEYS}
    scope["docs_only"] = False
    return scope


def is_docs_only(paths: tuple[str, ...]) -> bool:
    """Return true only when a non-empty diff cannot change shipped code."""

    return bool(paths) and all(
        matches(path, DOCS_ONLY_PATHS)
        and not matches(path, SHIPPED_SOURCE_PATHS)
        for path in paths
    )


@functools.cache
def rust_inputs(repo_root: Path = REPO_ROOT) -> tuple[frozenset[str], tuple[str, ...]] | None:
    """(files Rust reads, cargo tooling globs) at HEAD, or None when unsure."""

    try:
        from validation import rust_units

        tree = rust_units.Tree("HEAD", repo_root)
        config = rust_units.Config.load(tree.text(str(rust_units.CONFIG)))
        read: set[str] = set()
        for crate in rust_units.workspace(tree).values():
            read |= rust_units.literal_references(tree, crate)
        for site in config.dynamic:
            read.update(site["reads"])
        return frozenset(read), tuple(config.harness) + RUST_GATE_ONLY_TOOLING
    except Exception as error:  # noqa: BLE001 - any doubt keeps the lane
        print(
            f"ci_scope: cannot read the Rust inputs ({error}); helper-tree paths keep the Rust lane",
            file=sys.stderr,
        )
        return None


def _helper_path_skips_rust(path: str, repo_root: Path = REPO_ROOT) -> bool:
    if not matches(path, HELPER_TREES) or not (repo_root / path).is_file():
        return False
    inputs = rust_inputs(repo_root)
    if inputs is None:
        return False
    read, tooling = inputs
    if matches(path, tooling) or matches(path, tuple(read)):
        return False
    return not any(path.startswith(item.rstrip("/") + "/") for item in read)


def needs_rust_gate(paths: tuple[str, ...]) -> bool:
    """Fail open unless every changed path provably skips the cargo suite."""

    if not paths:
        return True
    return not all(
        matches(path, RUST_EXEMPT_PATHS)
        or _helper_path_skips_rust(path)
        or (
            matches(path, DOCS_ONLY_PATHS)
            and not matches(path, SHIPPED_SOURCE_PATHS)
        )
        for path in paths
    )


def _git(repo_root: Path, *arguments: str) -> bytes:
    """Read from Git without inheriting an outer repository's environment.

    Git exports repository-local variables such as GIT_INDEX_FILE to hooks, and
    this helper runs against whatever repository `repo_root` names — the tests
    build their own. An inherited path would silently answer for the wrong tree.
    """

    environment = os.environ.copy()
    for name in (
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_COMMON_DIR",
        "GIT_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_PREFIX",
        "GIT_SHALLOW_FILE",
        "GIT_WORK_TREE",
    ):
        environment.pop(name, None)
    result = subprocess.run(
        ["git", *arguments],
        cwd=repo_root,
        check=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        env=environment,
    )
    return result.stdout


def _catalog_at_revision(repo_root: Path, revision: str) -> Catalog:
    """Parse `points.toml` as of `revision` with the catalog's own parser.

    `load_catalog` reads a path rather than a buffer, so the blob is staged in
    a temporary file. Reusing the parser is the point: the base side then has
    to satisfy exactly the same contract as the working tree, and any TOML or
    shape error it does not satisfy surfaces as `CatalogError`.
    """

    blob = _git(repo_root, "show", f"{revision}:{CATALOG_ROUTING_PATH}")
    with tempfile.TemporaryDirectory() as directory:
        staged = Path(directory) / "points.toml"
        staged.write_bytes(blob)
        return load_catalog(staged)


def _cluster_lane_selectors(catalog: Catalog) -> tuple[object, object]:
    """Reduce a catalog to everything a diff could use to hide the Store lane.

    The points map deliberately carries `paths` and `checks` only. A point's
    `contract` is prose that documents the lane rather than selecting it, and a
    point that disappears drops out of the mapping, so both the content and the
    presence of the three cluster points are compared. Both checks are compared
    as whole records because every field on either — command, profiles,
    platforms, requires, timeout — can decide whether that evidence runs.
    """

    points = {
        point.id: (point.paths, point.checks)
        for point in catalog.points
        if point.id in CLUSTER_LANE_POINTS
    }
    check_map = catalog.check_map
    return (
        tuple(sorted(points.items())),
        tuple(
            (check_id, check_map.get(check_id))
            for check_id in CLUSTER_LANE_CHECKS
        ),
    )


def catalog_edit_forces_cluster_lanes(
    catalog: Catalog, base: str, *, repo_root: Path = REPO_ROOT
) -> bool:
    """Decide a catalog-only routing edit by what it changed, not by its name.

    Answers the one question `scope_for_paths` cannot ask from paths alone:
    between `base` and the working tree, did this `points.toml` edit touch a
    selector that could suppress the replicated Store lane? `catalog` is the
    working-tree catalog the caller is already scoping with.

    Every uncertainty answers yes. An unreadable base blob, a base that will
    not parse, an unexpected shape, a missing merge base, any exception at all:
    the lane runs. A narrowing that failed closed would silently drop cluster
    evidence, which is far worse than a wasted half hour, so no exception is
    allowed to become a `False` here.
    """

    try:
        # `changed_paths` diffs `base...HEAD`, so the comparison baseline is
        # the merge base, not the tip of a base branch that has moved on.
        merge_base = _git(repo_root, "merge-base", base, "HEAD").decode().strip()
        if not merge_base:
            raise CatalogError(f"no merge base with {base}")
        base_catalog = _catalog_at_revision(repo_root, merge_base)
        return _cluster_lane_selectors(base_catalog) != _cluster_lane_selectors(catalog)
    except Exception as exc:  # noqa: BLE001 - any failure must keep the lane
        print(
            f"ci-scope: cannot compare {CATALOG_ROUTING_PATH} against {base} "
            f"({exc}); enabling the replicated Store lane",
            file=sys.stderr,
        )
        return True


def catalog_is_the_only_routing_edit(paths: tuple[str, ...]) -> bool:
    """Report whether `points.toml` is the sole routing path a diff touches."""

    return {
        path for path in paths if matches(path, CI_ROUTING_PATHS)
    } == {CATALOG_ROUTING_PATH}


def scope_for_paths(
    catalog: Catalog,
    paths: tuple[str, ...],
    *,
    catalog_edit_hides_cluster_lanes: bool = True,
) -> dict[str, bool]:
    """Map changed paths to independently runnable CI surfaces.

    `catalog_edit_hides_cluster_lanes` carries the one fact a path list cannot:
    whether a `points.toml`-only routing edit changed a cluster selector. It
    defaults to the conservative answer, so a caller that knows nothing about
    the base revision — every existing caller — still forces the lane.
    """

    if is_docs_only(paths):
        return {key: key == "docs_only" for key in SCOPE_KEYS}
    selection = select_points(catalog, paths)
    check_ids = {
        check.id for check in selected_checks(catalog, selection, profile="ci")
    }
    point_ids = set(selection.point_ids)
    # Documentation needs no point: a docs-only diff already skips every lane
    # above, so a doc riding along with a tooling change must not turn into an
    # "unknown path" that forces the release build.
    unknown_paths = tuple(
        path
        for path in paths
        if not any(matches(path, point.paths) for point in catalog.points)
        and not (
            matches(path, DOCS_ONLY_PATHS) and not matches(path, SHIPPED_SOURCE_PATHS)
        )
    )
    scope = {
        "rust": needs_rust_gate(paths),
        "apple": any(matches(path, APPLE_PATHS) for path in paths),
        "desktop_macos": any(matches(path, DESKTOP_MACOS_PATHS) for path in paths),
        "android_jvm": any(matches(path, ANDROID_JVM_PATHS) for path in paths),
        "android_device": any(matches(path, ANDROID_DEVICE_PATHS) for path in paths),
        "web_layout": any(matches(path, WEB_LAYOUT_PATHS) for path in paths),
        "release_build": bool(unknown_paths)
        or any(matches(path, RELEASE_BUILD_PATHS) for path in paths),
        "container": any(matches(path, CONTAINER_PATHS) for path in paths),
        "mobile_version": "mobile-version" in check_ids,
        "hiqlite_spike": "core.media" in point_ids,
        # `cluster.membership` belongs here even though its own behavior is
        # unit-testable: the replicated Store, topology and daemon contracts
        # are the only place a membership change is exercised against real
        # voters, and `points.toml` already declares `cluster-auth` as its
        # evidence. Without this, a change to the request-admission fence
        # merges on the fast Rust gate alone while its regression record
        # claims three-voter coverage that never ran.
        "cluster_auth": bool(
            {"cluster.auth", "cluster.membership", "cluster.page-reads"} & point_ids
        ),
        "docs_only": False,
    }
    if any(matches(path, CI_ROUTING_PATHS) for path in paths):
        scope["rust"] = True
        # A catalog-only routing edit is the one case decided by content: it
        # forces the replicated Store lane only when it could hide it. Any
        # other routing path, alone or alongside the catalog, still forces it.
        if catalog_edit_hides_cluster_lanes or not catalog_is_the_only_routing_edit(
            paths
        ):
            scope["cluster_auth"] = True
    if any(matches(path, FFMPEG_ACTION_PATHS) for path in paths):
        scope["rust"] = True
        scope["cluster_auth"] = True
        scope["web_layout"] = True
    if any(matches(path, PLAYWRIGHT_ACTION_PATHS) for path in paths):
        scope["rust"] = True
        scope["web_layout"] = True
    return scope


def resolve_scope(event: str, base: str | None) -> dict[str, bool]:
    """Scope ordinary PRs; run everything for qualification and release events.

    `effort_qualification`, merge-group, push, and tag events all have non-PR
    names and fail open into `all_scope()`. A final effort-to-main candidate
    therefore proves every platform even while task PRs use effort-ci.yml's
    compile-only lane.
    """

    if event != "pull_request":
        return all_scope()
    if not base:
        print("ci-scope: no pull-request base; enabling every job", file=sys.stderr)
        return all_scope()

    try:
        paths = changed_paths(REPO_ROOT, "changed-from", base)
    except CatalogError as exc:
        print(f"ci-scope: cannot resolve diff ({exc}); enabling every job", file=sys.stderr)
        return all_scope()

    catalog = load_catalog()
    hides_cluster_lanes = True
    if catalog_is_the_only_routing_edit(paths):
        hides_cluster_lanes = catalog_edit_forces_cluster_lanes(
            catalog, base, repo_root=REPO_ROOT
        )
    return scope_for_paths(
        catalog,
        paths,
        catalog_edit_hides_cluster_lanes=hides_cluster_lanes,
    )


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(
        prog="python3 -m validation.ci_scope",
        description="Emit GitHub Actions booleans for impact-selected CI jobs.",
    )
    parser.add_argument("--event", required=True)
    parser.add_argument("--base")
    args = parser.parse_args(argv)

    for key, enabled in resolve_scope(args.event, args.base).items():
        print(f"{key}={'true' if enabled else 'false'}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
