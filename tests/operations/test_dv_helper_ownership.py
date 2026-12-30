"""The shipped DV helper bundle is built from the tree whose daemon expects it.

plurxd compiles the identity of tools/dv_processing into itself and disables
DV processing for a bundle built from other sources. These are static
contracts on the recipes; the image builds prove the bytes.
"""
from importlib.machinery import SourceFileLoader
import hashlib
import importlib.util
from pathlib import Path
import re
import runpy
import shutil
import subprocess
import unittest

from validation.ci_scope import scope_for_paths
from validation.release_dockerfile import _stages, render
from validation.runner import load_catalog

ROOT = Path(__file__).resolve().parents[2]
DOCKERFILE = ROOT / "Dockerfile"
MEDIA_DOCKERFILE = ROOT / "docker/Dockerfile.media-runtime"
DAEMON = ROOT / "crates/plurxd-media-core/src/dv_tools.rs"
PACKAGING = runpy.run_path(str(ROOT / "tools/dv_processing/bundle-manifest.py"))
loader = SourceFileLoader("media_runtime_for_dv_helpers", str(ROOT / "scripts/media-runtime"))
spec = importlib.util.spec_from_loader(loader.name, loader)
media_runtime = importlib.util.module_from_spec(spec)
loader.exec_module(media_runtime)


def stage(source: str, name: str) -> str:
    found = [item for item in _stages(source) if item.name == name]
    if len(found) != 1:
        raise AssertionError(f"expected exactly one {name} stage, found {len(found)}")
    return source[found[0].start:found[0].end]


def instructions(text: str) -> list[str]:
    joined = re.sub(r"\\\n", " ", text)
    return [line.strip() for line in joined.splitlines()
            if line.strip() and not line.lstrip().startswith("#")]


def daemon_identity_inputs() -> list[tuple[str, Path]]:
    source = DAEMON.read_text(encoding="utf-8")
    body = source[source.index("fn renderer_source_identity() -> String {"):]
    body = body[:body.index("hex::encode(identity.finalize())")]
    declared = re.search(r"let inputs: &\[\(&str, &\[u8\]\)\] = &\[(.*?)\];", body, re.S)
    pattern = r'\(\s*"([^"]+)",\s*include_bytes!\("([^"]+)"\),?\s*\)'
    if declared is None or re.sub(pattern, "", declared.group(1)).strip(" \t\n,"):
        raise AssertionError("renderer_source_identity no longer has the shape this contract reads")
    pairs = re.findall(pattern, declared.group(1))
    return [(name, (DAEMON.parent / path).resolve()) for name, path in pairs]


class DvHelperOwnershipTests(unittest.TestCase):
    def test_application_build_compiles_the_bundle_from_its_own_context(self):
        source = DOCKERFILE.read_text(encoding="utf-8")
        helpers = instructions(stage(source, "dv-processing-helpers"))
        self.assertEqual(helpers[0], "FROM dv-processing-dependencies AS dv-processing-helpers")
        # A context copy: no --from, so the helper sources are this checkout's.
        self.assertIn("COPY tools/dv_processing /build-inputs/dv_processing", helpers)
        build = [line for line in helpers if line.startswith("RUN ")]
        # The bundle build, then the active-area, closed-form golden,
        # libdovi unknown-level, RPU padding, scanner segment-endpoint, refit
        # pairing-exit and base-renderer controls.
        self.assertEqual(len(build), 8)
        pairing = next(line for line in build if "test_refit_pairing_exit.py" in line)
        self.assertIn("LD_LIBRARY_PATH=/opt/dv-bundle/lib", pairing)
        self.assertIn("--helper /opt/dv-bundle/bin/segment_decode_render", pairing)
        self.assertIn("COPY vendor/dolby_vision /build-inputs/vendor/dolby_vision/", helpers)
        libdovi = next(line for line in build if "test_libdovi_unknown_levels" in line)
        self.assertIn("/opt/dv-dependencies/lib/libdovi.a", libdovi)
        self.assertIn("for name in p81 p7-fel; do", libdovi)
        self.assertIn("SYNTHETIC-cm4plus-$name.hevc", libdovi)
        self.assertIn("check_unknown_levels.py", libdovi)
        self.assertIn("sh /build-inputs/dv_processing/build-bundle.sh /opt/dv-dependencies /opt/dv-bundle", build[0])
        self.assertIn("bundle-manifest.py /opt/dv-bundle/sources /opt/dv-bundle --verify", build[0])
        runtime = instructions(stage(source, "runtime"))
        install = "COPY --from=dv-processing-helpers /opt/dv-bundle /usr/lib/plurx/dv-processing"
        self.assertEqual(runtime.count(install), 1)
        # The runtime owns the directory: nothing a media base left there survives.
        self.assertEqual(runtime[runtime.index(install) - 1], "RUN rm -rf /usr/lib/plurx/dv-processing")
        check = runtime[runtime.index(install) + 1]
        for helper in ("segment_decode_render", "mux_rgb", "author_p81", "scan_title"):
            self.assertIn(helper, check)
        self.assertIn("grep -q 'usage:'", check)
        # The daemon itself must accept the installed bundle, as the service account.
        verdict = 'RUN ["plurxd", "dv-helper-identity"]'
        self.assertEqual(runtime.count(verdict), 1)
        self.assertEqual(runtime[runtime.index(verdict) - 1], "USER plurx")
        self.assertLess(runtime.index("COPY --from=build /plurxd /usr/local/bin/plurxd"), runtime.index(verdict))
        self.assertNotIn("dv-helper-source-sha256", source)
        main = (ROOT / "crates/plurxd/src/lib.rs").read_text(encoding="utf-8")
        self.assertIn("crate::dv_tools::installed_helper_identity().await", main)
        capture = DAEMON.read_text(encoding="utf-8")
        capture = capture[capture.index("pub async fn installed_helper_identity()"):]
        self.assertIn("ToolSet::capture()", capture[:capture.index("\n}\n")])
        # The bundle is installed nowhere else, and the pinned bases stay untouched.
        self.assertEqual(source.count("/usr/lib/plurx/dv-processing\n"), 2)
        # The CI image inherits the same base and installs no bundle: it must
        # not keep the base's, which matches no checkout it will test.
        ci = instructions(stage(source, "ci"))
        self.assertRegex(next(line for line in ci if line.startswith("RUN ")),
                         r"^RUN rm -rf /usr/lib/plurx/dv-processing\s+&& ")
        self.assertFalse(any("dv-processing-helpers" in line for line in ci))
        for name in ("runtime-assets", "dv-processing-dependencies"):
            self.assertEqual(len(instructions(stage(source, name))), 1, name)

    def test_application_build_runs_the_base_master_black_control(self):
        """Compiled where the headers are, run where a Vulkan device is: the
        image cannot build with a base renderer that remaps the master."""
        source = DOCKERFILE.read_text(encoding="utf-8")
        helpers = instructions(stage(source, "dv-processing-helpers"))
        compile_ = [line for line in helpers if "test_base_master_black" in line]
        self.assertEqual(len(compile_), 1)
        self.assertTrue(compile_[0].startswith("RUN "))
        self.assertIn("-Wall -Wextra -Werror", compile_[0])
        self.assertIn("-frounding-math -ffp-contract=off", compile_[0])
        self.assertIn("/build-inputs/dv_processing/controls/test_base_master_black.c", compile_[0])
        self.assertIn("-o /opt/dv-controls/test_base_master_black", compile_[0])
        self.assertNotIn("||", compile_[0])
        self.assertNotIn(";", compile_[0])
        runtime = instructions(stage(source, "runtime"))
        run = [line for line in runtime if "test_base_master_black" in line]
        self.assertEqual(len(run), 1)
        run = run[0]
        # Mounted, not copied: the control adds no bytes to the image.
        self.assertTrue(run.startswith(
            "RUN --mount=type=bind,from=dv-processing-helpers,source=/opt/dv-controls,target=/opt/dv-controls "))
        self.assertFalse(any(line.startswith("COPY") and "dv-controls" in line for line in runtime))
        # After the bundle it exercises is installed, on the software device,
        # and the last command of its instruction: its status is the step's.
        self.assertGreater(runtime.index(run), runtime.index(
            "COPY --from=dv-processing-helpers /opt/dv-bundle /usr/lib/plurx/dv-processing"))
        self.assertIn("-name 'lvp_icd.*.json'", run)
        self.assertIn('test -n "$icd"', run)
        self.assertIn('VK_ICD_FILENAMES="$icd" LD_LIBRARY_PATH=/usr/lib/plurx/dv-processing/lib', run)
        self.assertTrue(run.rstrip().endswith("/opt/dv-controls/test_base_master_black"))
        self.assertNotIn("||", run)
        self.assertNotIn(";", run)
        # The control covers every family the base renderer serves.
        control = (ROOT / "tools/dv_processing/controls/test_base_master_black.c").read_text(encoding="utf-8")
        for family in ('{"p8", 8,', '{"p7_base_only", 7,', '{"p5", 5,'):
            self.assertIn(family, control)
        self.assertIn("passed = reconstructs(&families[i], (int)i) && passed;", control)
        self.assertIn("if (!passed)\n    return 1;", control)

    def test_application_build_runs_the_active_area_c_controls(self):
        helpers = instructions(stage(DOCKERFILE.read_text(encoding="utf-8"), "dv-processing-helpers"))
        control = [line for line in helpers if "test_dm_active_area" in line]
        self.assertEqual(len(control), 1)
        run = control[0]
        self.assertTrue(run.startswith("RUN "))
        self.assertGreater(helpers.index(run), helpers.index(
            next(line for line in helpers if "build-bundle.sh /opt/dv-dependencies" in line)))
        # Compiled from this context with warnings fatal, then executed: every
        # step is joined by &&, so a failing case fails the stage.
        self.assertIn("-Wall -Wextra -Werror", run)
        self.assertIn("/build-inputs/dv_processing/controls/test_dm_active_area.c", run)
        self.assertIn("-o /build-inputs/test_dm_active_area", run)
        self.assertTrue(run.rstrip().endswith("/build-inputs/test_dm_active_area"))
        self.assertNotIn("||", run)
        self.assertNotIn(";", run)
        source = (ROOT / "tools/dv_processing/controls/test_dm_active_area.c").read_text(encoding="utf-8")
        wrapper = (ROOT / "tools/dv_processing/controls/test_dm_active_area.py").read_text(encoding="utf-8")
        cases = re.findall(r"(?m)^static void (test_l5_\w+)\(void\)", source)
        self.assertGreaterEqual(len(cases), 6)
        for case in cases:
            # Defined, called from main, and named by the Regression-Test wrapper.
            self.assertIn(f"  RUN({case});", source)
            self.assertIn(case, wrapper)
        self.assertIn("test_l5_cm29_crop_domain_excludes_adversarial_bars", cases)

    def test_application_build_runs_the_dv_dm_golden_control(self):
        """test_dv_dm pins the closed-form model's outputs. Outside the image
        build nothing ran it, so two model changes (3185bac989, db36550fe3)
        moved its goldens unseen; the image build now fails instead."""
        helpers = instructions(stage(DOCKERFILE.read_text(encoding="utf-8"), "dv-processing-helpers"))
        control = [line for line in helpers if "test_dv_dm" in line]
        self.assertEqual(len(control), 1)
        run = control[0]
        self.assertTrue(run.startswith("RUN "))
        self.assertGreater(helpers.index(run), helpers.index(
            next(line for line in helpers if "build-bundle.sh /opt/dv-dependencies" in line)))
        self.assertIn("-Wall -Wextra -Werror", run)
        self.assertIn("/build-inputs/dv_processing/controls/test_dv_dm.c /opt/dv-dependencies/lib/libdovi.a", run)
        self.assertIn("-o /build-inputs/test_dv_dm", run)
        # Executed last, on the committed tags: its status is the step's.
        self.assertTrue(run.rstrip().endswith(
            "/build-inputs/test_dv_dm /build-inputs/dv_processing/controls/tags"))
        self.assertNotIn("NDEBUG", run)
        self.assertNotIn("||", run)
        self.assertNotIn(";", run)
        # The goldens fail the control at the tolerance they were pinned with.
        source = (ROOT / "tools/dv_processing/controls/test_dv_dm.c").read_text(encoding="utf-8")
        self.assertIn("if (fabs(got[c] - golden[k].g[c]) > 2e-6) bad = 1;", source)
        self.assertIn('if (bad) { fprintf(stderr, "golden values moved\\n"); return 1; }', source)

    def test_application_build_runs_the_rpu_padding_control(self):
        """The helpers' FFmpeg takes one whole zero alignment byte, as the
        managed FFmpeg does, and still refuses malformed RPUs."""
        tools = ROOT / "tools/dv_processing"
        self.assertEqual((tools / "dovi-full-alignment-byte.patch").read_bytes(),
                         (ROOT / "scripts/linux-video-ffmpeg-patches/"
                          "0009-skip-full-dovi-alignment-byte.patch").read_bytes())
        recipe = (tools / "build-dependencies.sh").read_text(encoding="utf-8")
        for name in ("dovi-full-alignment-byte.patch", "dovi-strip-zero-padding.patch"):
            self.assertIn(f'-p1 < "$source_dir/{name}"\n', recipe)
        helpers = instructions(stage(DOCKERFILE.read_text(encoding="utf-8"), "dv-processing-helpers"))
        control = [line for line in helpers if "test_rpu_padding" in line]
        self.assertEqual(len(control), 1)
        run = control[0]
        self.assertTrue(run.startswith("RUN "))
        self.assertIn("-Wall -Wextra -Werror", run)
        # The published static decoder, never the image's FFmpeg.
        self.assertIn("PKG_CONFIG_PATH=/opt/dv-dependencies/ffmpeg/lib/pkgconfig", run)
        self.assertTrue(run.rstrip().endswith("--decoder /build-inputs/test_rpu_padding"))
        self.assertNotIn("||", run)
        self.assertNotIn(";", run)
        # The control decodes as the renderer does.
        strict = "err_recognition = AV_EF_CAREFUL | AV_EF_EXPLODE"
        for name in ("segment_decode_render.c", "controls/test_rpu_padding.c"):
            self.assertIn(strict, (tools / name).read_text(encoding="utf-8"), name)

    def test_application_build_runs_the_scanner_segment_endpoint_controls(self):
        helpers = instructions(stage(DOCKERFILE.read_text(encoding="utf-8"), "dv-processing-helpers"))
        control = [line for line in helpers if "test_scan_segment_endpoint" in line]
        self.assertEqual(len(control), 1)
        run = control[0]
        self.assertTrue(run.startswith("RUN "))
        self.assertGreater(helpers.index(run), helpers.index(
            next(line for line in helpers if "build-bundle.sh /opt/dv-dependencies" in line)))
        # The scanner this stage just built, with no baseline, and nothing that
        # could let a failing case through.
        self.assertIn("/build-inputs/dv_processing/controls/test_scan_segment_endpoint.py", run)
        self.assertTrue(run.rstrip().endswith("--scanner /opt/dv-bundle/bin/scan_title"))
        self.assertNotIn("||", run)
        self.assertNotIn(";", run)
        self.assertTrue((ROOT / "tools/dv_processing/controls/segment-av.mkv").is_file())
        source = (ROOT / "tools/dv_processing/controls/test_scan_segment_endpoint.py").read_text(encoding="utf-8")
        self.assertIn("def test_untagged_matroska_segment_endpoint(", source)
        scanner = (ROOT / "tools/dv_processing/scan_title.c").read_text(encoding="utf-8")
        for reason in ("complete declared Matroska segment", "declared Matroska segment duration",
                       "Matroska segment tail reached"):
            # Every refusal the control expects is one the scanner can print.
            self.assertIn(f'"{reason}"', scanner)
            self.assertIn(f'"{reason}"', source)

    def test_active_area_receipt_rejects_changed_measured_tables(self):
        import json
        import tempfile
        from unittest.mock import patch

        path = ROOT / "tools/dv_processing/controls/test_dm_active_area.py"
        spec = importlib.util.spec_from_file_location("active_area_receipt_boundary", path)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        target = ROOT / "target"
        target.mkdir(exist_ok=True)
        with tempfile.TemporaryDirectory(dir=target, prefix="dm-receipt-") as directory:
            fixture = Path(directory).resolve()
            sources = (*module.SOURCES, "tools/dv_processing/dm_cm29_gamut_tables.h")
            for name in sources:
                source = fixture / name
                source.parent.mkdir(parents=True, exist_ok=True)
                source.write_bytes(name.encode())
            binary = fixture / "control"
            binary.write_bytes(b"receipt-boundary fixture; never executed")
            receipt = fixture / "receipt.json"
            receipt.write_text(json.dumps({
                "schema": "plurx.dm-active-area-cpu-build.v1",
                "source_sha256": {name: module.sha(fixture / name) for name in module.SOURCES},
                "binary": {"path": str(binary), "sha256": module.sha(binary)},
            }))
            with patch.object(module, "ROOT", fixture), patch.dict(
                "os.environ", {"PLURX_DM_ACTIVE_AREA_BUILD": str(receipt)}
            ):
                module.ActiveAreaCControl.setUpClass()
                (fixture / "tools/dv_processing/dm_cm29_gamut_tables.h").write_bytes(b"changed table")
                with self.assertRaisesRegex(RuntimeError, "compiled from different source"):
                    module.ActiveAreaCControl.setUpClass()

    def test_published_media_images_never_carry_a_helper_bundle(self):
        media = MEDIA_DOCKERFILE.read_text(encoding="utf-8")
        for owner_only in ("build-bundle.sh", "bundle-manifest.py", "/usr/lib/plurx/dv-processing",
                           "/opt/dv-bundle", "AS dv-processing-helpers", "COPY tools/dv_processing "):
            self.assertNotIn(owner_only, media)
        dependencies = stage(media, "dv-processing-dependencies")
        self.assertIn("sh /build-inputs/dependency-inputs.sh > /opt/dv-dependencies/build-inputs.sha256",
                      dependencies)

    def test_release_packaging_keeps_the_application_helper_build(self):
        source = DOCKERFILE.read_text(encoding="utf-8")
        for generated in (render(source), render(source, "registry.example/media@sha256:" + "a" * 64)):
            self.assertIn("COPY tools/dv_processing /build-inputs/dv_processing", generated)
            self.assertIn("COPY --from=dv-processing-helpers /opt/dv-bundle /usr/lib/plurx/dv-processing", generated)
            self.assertEqual(generated.count("ARG PLURX_MEDIA_RUNTIME_REPOSITORY=ghcr.io/pjunod/cinema-media-runtime\n"), 1)
            self.assertLess(generated.index("AS dv-processing-helpers"), generated.index("AS runtime-assets"))
            self.assertNotIn("apt-get", generated)
            self.assertNotIn("cargo build", generated)

    def test_bundle_identity_covers_exactly_the_sources_the_daemon_compiled_in(self):
        daemon = daemon_identity_inputs()
        names = [name for name, _ in daemon]
        # The daemon hashes in array order and the bundle in sorted order.
        self.assertEqual(names, sorted(PACKAGING["INPUTS"]))
        self.assertEqual(len(set(names)), len(names))
        for name, path in daemon:
            self.assertEqual(path, ROOT / "tools/dv_processing" / name)
        # Names only. That the two hashes agree is the daemon's to say: its
        # bundle-capture unit test runs this installer through capture_at, and
        # every image build runs `plurxd dv-helper-identity` on the real bundle.
        capture = DAEMON.read_text(encoding="utf-8")
        self.assertIn('include_str!("../../../tools/dv_processing/bundle-manifest.py")', capture)
        self.assertIn("async fn revised_bundle_capture_accepts_current_sources_and_rejects_stale_or_incomplete_identity(", capture)

    def test_every_source_compiled_into_the_bundle_is_in_its_identity(self):
        source = ROOT / "tools/dv_processing"
        recipe = (source / "build.sh").read_text(encoding="utf-8")
        pending = re.findall(r'"\$source_dir/([A-Za-z0-9_]+\.c)"', recipe)
        # One compile and one existence test name author_p81.c; the rest once.
        self.assertEqual(sorted(set(pending)),
                         ["author_p81.c", "mux_rgb.c", "scan_title.c", "segment_decode_render.c"])
        self.assertEqual(recipe.count('-o "$output_dir/'), 4)
        compiled = set()
        while pending:
            name = pending.pop()
            if name in compiled:
                continue
            compiled.add(name)
            for include in re.findall(r'(?m)^[ \t]*#[ \t]*include[ \t]+"([^"]+)"',
                                      (source / name).read_text(encoding="utf-8")):
                self.assertTrue((source / include).is_file(), f"{name} includes {include}")
                pending.append(include)
        # The decoder patches are compiled into the published FFmpeg, and are
        # the only identity inputs that are not helper sources.
        self.assertEqual(set(PACKAGING["INPUTS"]), compiled | {
            "dovi-full-alignment-byte.patch", "dovi-strip-zero-padding.patch", "hevc-rasl-frame-thread.patch"})
        self.assertEqual({name for name, _ in daemon_identity_inputs()}, set(PACKAGING["INPUTS"]))

    def test_a_helper_only_change_selects_the_daemon_suite_and_the_image_builds(self):
        catalog = load_catalog(ROOT / "validation/points.toml")
        for path in ("tools/dv_processing/dv_dm.h", "tools/dv_processing/mux_rgb.c",
                     "tools/dv_processing/hevc-rasl-frame-thread.patch",
                     "tools/dv_processing/dovi-full-alignment-byte.patch",
                     "tools/dv_processing/dovi-strip-zero-padding.patch",
                     "tools/dv_processing/dovi_tool.Cargo.lock",
                     "vendor/dolby_vision/src/rpu/extension_metadata/mod.rs"):
            scope = scope_for_paths(catalog, (path,))
            for lane in ("rust", "release_build", "container"):
                self.assertTrue(scope[lane], f"{path} must select {lane}")
            self.assertFalse(scope["docs_only"], path)

    def test_the_padding_controls_inputs_select_the_image_builds(self):
        catalog = load_catalog(ROOT / "validation/points.toml")
        for path in ("tests/operations/dovi_rpu_samples.py",
                     "crates/plurxd/fixtures/linux-dolby/p5_4k24_fresh.mp4"):
            self.assertIn(path, DOCKERFILE.read_text(encoding="utf-8"))
            scope = scope_for_paths(catalog, (path,))
            for lane in ("release_build", "container"):
                self.assertTrue(scope[lane], f"{path} must select {lane}")

    def test_dependency_pin_records_this_trees_dependency_inputs(self):
        source = DOCKERFILE.read_text(encoding="utf-8")
        recorded = media_runtime.DV_INPUTS_ARG.findall(source)
        self.assertEqual(len(recorded), 1)
        self.assertEqual(
            recorded[0], media_runtime.dv_dependency_inputs(),
            "a DV dependency input changed: publish new dependencies and run "
            "scripts/media-runtime pin-dv-dependencies (docs/ci/MEDIA-RUNTIME.md)")
        helpers = stage(source, "dv-processing-helpers")
        self.assertIn("cmp /build-inputs/application-inputs.sha256 /opt/dv-dependencies/build-inputs.sha256", helpers)
        self.assertIn('= "$PLURX_DV_DEPENDENCY_INPUTS"', helpers)
        # Every input the dependency recipe copies is in the recorded identity.
        dependencies = stage(MEDIA_DOCKERFILE.read_text(encoding="utf-8"), "dv-processing-dependencies")
        copied = set()
        for line in instructions(dependencies):
            if line.startswith("COPY ") and "--from=" not in line:
                copied.update(part for part in line.split()[1:-1] if part.startswith("tools/"))
                # A vendored crate is copied whole: every file of it is an input.
                copied.update(part.rstrip("/") + "/**" for part in line.split()[1:-1]
                              if part.startswith("vendor/"))
        listed = {f"{directory}/{pattern}" for directory, patterns in media_runtime.DV_DEPENDENCY_INPUTS
                  for pattern in patterns}
        self.assertEqual(copied - {"tools/dv_processing/dependency-inputs.sh"}, listed)
        if shutil.which("sha256sum"):
            printed = subprocess.run(["sh", str(ROOT / "tools/dv_processing/dependency-inputs.sh")],
                                     check=True, capture_output=True).stdout
            self.assertEqual("sha256:" + hashlib.sha256(printed).hexdigest(), recorded[0])

    def test_runtime_dovi_tool_must_be_built_from_this_trees_parser(self):
        # The media runtime records the parser sources its dovi_tool was built
        # from; the application image prints the same list from its own tree
        # and refuses a runtime whose dovi_tool came from another parser.
        media = MEDIA_DOCKERFILE.read_text(encoding="utf-8")
        dovi = stage(media, "dovi-tool-build")
        self.assertIn("tools/dv_processing/dovi-tool-inputs.sh ./", dovi)
        self.assertIn("sh dovi-tool-inputs.sh /build-inputs /build-inputs/vendor "
                      "> /opt/dovi-tool/doc/build-inputs.sha256", dovi)
        self.assertIn("COPY --from=dovi-tool-build /opt/dovi-tool/doc/ /usr/share/doc/dovi_tool/",
                      stage(media, "runtime-assets"))
        source = DOCKERFILE.read_text(encoding="utf-8")
        self.assertIn("sh /build-inputs/dv_processing/dovi-tool-inputs.sh /build-inputs/dv_processing "
                      "/build-inputs/vendor", stage(source, "dv-processing-helpers"))
        self.assertIn("cmp /opt/dv-controls/dovi-tool-inputs.sha256 "
                      "/usr/share/doc/dovi_tool/build-inputs.sha256", stage(source, "runtime"))
        if shutil.which("sha256sum"):
            tools = ROOT / "tools/dv_processing"
            printed = subprocess.run(["sh", str(tools / "dovi-tool-inputs.sh"), str(tools), str(ROOT / "vendor")],
                                     check=True, capture_output=True, text=True).stdout.splitlines()
            # A subset of the dependency inputs, so publishing new dependencies
            # for a parser change is also the signal to publish a new runtime.
            dependencies = subprocess.run(["sh", str(tools / "dependency-inputs.sh")],
                                          check=True, capture_output=True, text=True).stdout.splitlines()
            self.assertTrue(printed)
            self.assertLessEqual(set(printed), set(dependencies))
            self.assertTrue(any(line.endswith("  dolby_vision/src/rpu/extension_metadata/mod.rs")
                                for line in printed))

    def test_dependency_recipe_has_not_changed_since_the_pinned_publication(self):
        source = DOCKERFILE.read_text(encoding="utf-8")
        recorded = re.findall(r"(?m)^# dv-dependency-recipe-sha256: ([0-9a-f]{64})$", source)
        self.assertEqual(len(recorded), 1)
        # Directly above the pin it describes.
        self.assertRegex(source, r"(?m)^# dv-dependency-recipe-sha256: [0-9a-f]{64}\n"
                                 r"FROM \S+ AS dv-processing-dependencies$")
        self.assertEqual(
            recorded[0], media_runtime.dv_dependency_recipe(),
            "the dependency stage of docker/Dockerfile.media-runtime, rust-toolchain.toml or "
            "scripts/configure-debian-snapshot changed: publish new DV build dependencies and run "
            "scripts/media-runtime pin-dv-dependencies (docs/ci/MEDIA-RUNTIME.md)")
        # The identity moves with each part of the recipe and with nothing else.
        import tempfile
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for name in ("docker/Dockerfile.media-runtime", *media_runtime.DV_DEPENDENCY_RECIPE_FILES):
                (root / name).parent.mkdir(parents=True, exist_ok=True)
                (root / name).write_bytes((ROOT / name).read_bytes())
            self.assertEqual(media_runtime.dv_dependency_recipe(root), recorded[0])
            media = (root / "docker/Dockerfile.media-runtime").read_text(encoding="utf-8")
            for old, new in (("ARG DEBIAN_SNAPSHOT=20260928T000000Z\nARG TARGETARCH\nARG PLURX_DV_BUILD_JOBS",
                              "ARG DEBIAN_SNAPSHOT=20261001T000000Z\nARG TARGETARCH\nARG PLURX_DV_BUILD_JOBS"),
                             ("cmake libvulkan-dev", "cmake libvulkan-dev libfoo-dev"),
                             ("AS dv-processing-dependencies\n", "AS dv-processing-dependencies\nARG EXTRA=1\n")):
                self.assertEqual(media.count(old), 1, old)
                (root / "docker/Dockerfile.media-runtime").write_text(media.replace(old, new), encoding="utf-8")
                self.assertNotEqual(media_runtime.dv_dependency_recipe(root), recorded[0], old)
            # A later stage, or the comment introducing it, is not this recipe.
            (root / "docker/Dockerfile.media-runtime").write_text(
                media.replace("# Source-built portable recognizer.", "# Source-built recognizer, reworded."),
                encoding="utf-8")
            self.assertEqual(media_runtime.dv_dependency_recipe(root), recorded[0])
            (root / "docker/Dockerfile.media-runtime").write_text(media, encoding="utf-8")
            for name in media_runtime.DV_DEPENDENCY_RECIPE_FILES:
                original = (root / name).read_bytes()
                (root / name).write_bytes(original + b"\n")
                self.assertNotEqual(media_runtime.dv_dependency_recipe(root), recorded[0], name)
                (root / name).write_bytes(original)

    def test_dependency_pin_names_a_published_image(self):
        pins = media_runtime.DV_PIN.findall(DOCKERFILE.read_text(encoding="utf-8"))
        self.assertEqual(len(pins), 1)
        self.assertNotEqual(
            pins[0][1], media_runtime.UNPUBLISHED,
            "the DV build dependencies are not published yet: run the publish media runtime workflow, "
            "copy the DV-Build-Dependencies index public and run scripts/media-runtime pin-dv-dependencies")

    def test_libplacebo_links_the_pinned_shader_compiler(self):
        # glslang older than 15.1 maps a Vulkan 1.4 target to SPIR-V 1.0 rules,
        # so its optimizer rejects every shader and libplacebo silently ships
        # unoptimized SPIR-V. The compiler is built from pinned sources only.
        dependencies = instructions(stage(MEDIA_DOCKERFILE.read_text(encoding="utf-8"),
                                          "dv-processing-dependencies"))
        self.assertFalse([line for line in dependencies if re.search(r"\bglslang", line)],
                         "the dependency stage must not install a distribution glslang")
        fetcher = runpy.run_path(str(ROOT / "tools/dv_processing/fetch_renderer_sources.py"))
        sources = {source["component"]: source for source in fetcher["SOURCES"]}
        self.assertEqual(sources["glslang"]["revision"], "16.6.0")
        for name in ("glslang", "SPIRV-Tools", "SPIRV-Headers"):
            self.assertRegex(sources[name]["sha256"], r"^[0-9a-f]{64}$", name)
        build = (ROOT / "tools/dv_processing/build-dependencies.sh").read_text(encoding="utf-8")
        self.assertIn("-DENABLE_OPT=ON", build)
        self.assertIn("-Dglslang=enabled", build)
        self.assertIn("-Dprefer_static=true", build)
        guard = 'grep -q "$root/glslang/lib/libSPIRV-Tools-opt.a" "$root/placebo-build/build.ninja"'
        self.assertIn(guard, build)
        self.assertLess(build.index("meson install -C \"$root/placebo-build\""), build.index(guard))


if __name__ == "__main__":
    unittest.main()
