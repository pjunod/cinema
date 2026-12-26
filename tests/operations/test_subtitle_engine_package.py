"""Pinned recognizer identity, model metadata and fail-closed packaging."""
import copy
import hashlib
import importlib.machinery
import importlib.util
import json
import os
import re
from pathlib import Path
import shutil
import shlex
import struct
import subprocess
import sys
import tempfile
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[2]


def load(name, filename):
    loader = importlib.machinery.SourceFileLoader(name, str(ROOT / filename))
    spec = importlib.util.spec_from_loader(loader.name, loader)
    module = importlib.util.module_from_spec(spec)
    loader.exec_module(module)
    return module


TOOL = load("subtitle_engine_package_test", "scripts/build-subtitle-engine")
SMOKE = load("subtitle_engine_smoke_test", "scripts/subtitle-engine-self-test")
MEDIA_RUNTIME = load("subtitle_engine_media_runtime", "scripts/media-runtime")


def capture(name):
    """Stderr of a `small` run on 2026-12-22. `metal-*` ran on an M5 Max at
    ae1cfab1e0; the others on an i7-8850H with Intel UHD 630 and a GTX 1050 Ti
    (no driver in the image), repository image built from 76dcf85ae4.
    """
    return (ROOT / "tests/fixtures/subtitle-engine" / f"{name}.stderr").read_bytes()


def fixture_bundle(directory):
    directory.mkdir()
    (directory / "whisper-cli").write_bytes(b"qualified executable fixture")
    (directory / "whisper-cli").chmod(0o755)
    for source, name in [("licenses/whisper.cpp.LICENSE.txt", "whisper.cpp.LICENSE.txt"),
                         ("licenses/whisper-models.LICENSE.txt", "whisper-models.LICENSE.txt"),
                         ("crates/plurxd-media-core/src/subtitle_models/self-test.wav", "self-test.wav")]:
        shutil.copyfile(ROOT / source, directory / name)
    facts = {key: TOOL.PIN[key] for key in ["version", "adapter_contract", "source_commit", "source_archive_sha256", "build_options"]}
    facts.update(platform="macos-arm64", binary_sha256=TOOL.digest(directory / "whisper-cli"),
                 binary_bytes=(directory / "whisper-cli").stat().st_size,
                 companions={name: {"sha256": TOOL.digest(directory / name), "bytes": (directory / name).stat().st_size}
                             for name in ["self-test.wav", "whisper.cpp.LICENSE.txt", "whisper-models.LICENSE.txt"]})
    (directory / "subtitle-engine.json").write_text(json.dumps(facts))
    return facts


def linux_facts(facts, platform):
    """The same portable package as a Linux build, without the macOS variant."""
    facts = dict(facts, platform=platform)
    facts.pop("gpu_variants", None)
    return facts


def fixture_gpu_variant(directory, baseline, name):
    facts = copy.deepcopy(baseline)
    pin = copy.deepcopy(TOOL.PIN["gpu_variants"][name])
    binary = directory / pin["filename"]
    binary.write_bytes(b"qualified static GPU executable fixture")
    binary.chmod(0o755)
    facts = linux_facts(facts, pin["platform"])
    dependencies = (["/System/Library/Frameworks/Metal.framework/Versions/A/Metal"] if pin["platform"].startswith("macos-")
                    else ["libvulkan.so.1 => /lib/x86_64-linux-gnu/libvulkan.so.1", "/lib64/ld-linux-x86-64.so.2"])
    facts["gpu_variants"] = {name: dict(pin, binary_sha256=TOOL.digest(binary), binary_bytes=binary.stat().st_size,
                                        runtime_dependencies=dependencies)}
    (directory / "subtitle-engine.json").write_text(json.dumps(facts))
    return facts


def fixture_variant(directory, baseline):
    facts = copy.deepcopy(baseline)
    pin = copy.deepcopy(TOOL.PIN["cpu_variants"]["x86_64-avx2"])
    binary = directory / pin["filename"]
    binary.write_bytes(b"qualified static AVX2 executable fixture")
    binary.chmod(0o755)
    # The x86_64 AVX2 variant exists only for x86_64 Linux: macOS is arm64 only.
    facts = linux_facts(facts, "linux-x86_64")
    facts["cpu_variants"] = {"x86_64-avx2": dict(pin,
        binary_sha256=TOOL.digest(binary), binary_bytes=binary.stat().st_size,
        runtime_dependencies=["libstdc++.so.6 => /lib/libstdc++.so.6", "/lib64/ld-linux-x86-64.so.2"])}
    (directory / "subtitle-engine.json").write_text(json.dumps(facts))
    return facts


def portable_installer_verifier(directory):
    """Exercise shell validation portably, never simulate native qualification.

    The production installer keeps its absolute macOS system tools. This test
    copy adapts only their file/JSON/hash formats; codesign explicitly refuses.
    Native macOS assertions also run the original unmodified verifier.
    """
    adapter = directory / "system-tool-fixture.py"
    adapter.write_text(r'''import hashlib
import json
from pathlib import Path
import plistlib
import re
import sys

mode, *args = sys.argv[1:]
if mode == "plutil":
    assert args[0] == "-extract" and args[3:5] == ["-o", "-"]
    value = json.loads(Path(args[5]).read_text())
    for part in re.split(r"(?<!\\)\.", args[1]):
        key = part.replace(r"\.", ".")
        value = value[int(key)] if isinstance(value, list) else value[key]
    if args[2] == "xml1":
        sys.stdout.buffer.write(plistlib.dumps(value, fmt=plistlib.FMT_XML, sort_keys=True))
    elif args[2] == "json":
        print(json.dumps(value))
    else:
        assert args[2] == "raw"
        print(value)
elif mode == "stat":
    assert args[:2] == ["-f", "%z"]
    print(Path(args[2]).stat().st_size)
elif mode == "shasum":
    assert args[:2] == ["-a", "256"]
    data = Path(args[2]).read_bytes() if len(args) == 3 else sys.stdin.buffer.read()
    print(hashlib.sha256(data).hexdigest())
elif mode == "codesign":
    print("native signature qualification deliberately unavailable in portable fixture", file=sys.stderr)
    sys.exit(99)
else:
    raise AssertionError(mode)
''')
    source = (ROOT / "deploy/verify-subtitle-engine").read_text()
    for tool in ["plutil", "stat", "shasum", "codesign"]:
        source = source.replace("/usr/bin/" + tool,
            " ".join(shlex.quote(part) for part in [sys.executable, str(adapter), tool]))
    verifier = directory / "portable-verifier"
    verifier.write_text(source)
    return verifier


class SubtitleEnginePackageCase(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.package = self.root / "engine"
        self.facts = fixture_bundle(self.package)

    @property
    def portable_verifier(self):
        verifier = self.root / "portable-verifier"
        return verifier if verifier.exists() else portable_installer_verifier(self.root)

    def installer_verifiers(self):
        yield self.portable_verifier
        if sys.platform == "darwin":
            yield ROOT / "deploy/verify-subtitle-engine"

    def test_engine_identity_rejects_changed_binary_source_options_and_companions(self):
        self.assertEqual(TOOL.verify(self.package), self.facts)
        binary = self.package / "whisper-cli"
        binary.write_bytes(binary.read_bytes() + b"modified")
        with self.assertRaisesRegex(ValueError, "digest/length"):
            TOOL.verify(self.package)
        binary.write_bytes(b"qualified executable fixture")
        for field, bad in [("adapter_contract", "other"), ("source_commit", "other"), ("build_options", {})]:
            changed = dict(self.facts, **{field: bad})
            (self.package / "subtitle-engine.json").write_text(json.dumps(changed))
            with self.assertRaisesRegex(ValueError, "unqualified"):
                TOOL.verify(self.package)
        (self.package / "subtitle-engine.json").write_text(json.dumps(self.facts))
        (self.package / "self-test.wav").write_bytes(b"changed")
        with self.assertRaisesRegex(ValueError, "companion"):
            TOOL.verify(self.package)

    def test_engine_identity_refuses_symlinks_and_missing_notices(self):
        binary = self.package / "whisper-cli"
        binary.rename(self.root / "external")
        binary.symlink_to(self.root / "external")
        with self.assertRaisesRegex(ValueError, "regular|missing"):
            TOOL.verify(self.package)
        binary.unlink()
        (self.root / "external").rename(binary)
        (self.package / "whisper-models.LICENSE.txt").unlink()
        with self.assertRaisesRegex(ValueError, "missing"):
            TOOL.verify(self.package)

    def test_optional_cpu_variant_preserves_baseline_and_pins_full_static_options(self):
        self.assertNotIn("cpu_variants", self.facts)
        self.assertEqual(TOOL.verify(self.package), self.facts)
        facts = fixture_variant(self.package, self.facts)
        self.assertEqual(TOOL.verify(self.package), facts)
        variant = facts["cpu_variants"]["x86_64-avx2"]
        self.assertEqual(variant["filename"], "whisper-cli-avx2")
        self.assertEqual(variant["required_features"], ["sse4.2", "avx", "avx2", "f16c", "fma", "bmi2"])
        portable = TOOL.PIN["build_options"]
        self.assertEqual(set(variant["build_options"]), set(portable))
        changed = {key for key, value in variant["build_options"].items() if value != portable[key]}
        self.assertEqual(changed, {"GGML_SSE42", "GGML_AVX", "GGML_AVX2", "GGML_F16C", "GGML_FMA", "GGML_BMI2"})
        self.assertTrue(all(variant["build_options"][key] == "ON" for key in changed))
        self.assertEqual(variant["build_options"]["BUILD_SHARED_LIBS"], "OFF")
        self.assertEqual(variant["build_options"]["GGML_BACKEND_DL"], "OFF")
        self.assertEqual(facts["build_options"], portable)

    def test_macos_package_carries_the_exact_metal_variant_beside_the_cpu_engine(self):
        pin = TOOL.PIN["gpu_variants"]["arm64-metal"]
        self.assertNotIn("platform_variants", TOOL.PIN)
        self.assertEqual((pin["platform"], pin["gpu_backend"], pin["system_libraries"]), ("macos-arm64", "metal", []))
        self.assertEqual(dict(TOOL.PIN["build_options"], GGML_METAL="ON", GGML_METAL_EMBED_LIBRARY="ON"),
                         pin["build_options"])
        facts = fixture_gpu_variant(self.package, self.facts, "arm64-metal")
        self.assertEqual(TOOL.verify(self.package), facts)
        for verifier in self.installer_verifiers():
            result = subprocess.run(["/bin/bash", str(verifier), str(self.package)], capture_output=True, text=True)
            if verifier.name == "portable-verifier":
                self.assertEqual(result.returncode, 99, result.stderr)
        changes = [
            ("options", lambda fact: fact["build_options"].update(UNKNOWN="ON")),
            ("backend", lambda fact: fact.update(gpu_backend="vulkan")),
            ("filename", lambda fact: fact.update(filename="whisper-cli")),
            ("library", lambda fact: fact.update(runtime_dependencies=["/private/libworker.dylib"])),
            ("bytes", lambda fact: fact.update(binary_sha256="0" * 64)),
        ]
        for label, change in changes:
            with self.subTest(label=label):
                changed = copy.deepcopy(facts)
                change(changed["gpu_variants"]["arm64-metal"])
                (self.package / "subtitle-engine.json").write_text(json.dumps(changed))
                with self.assertRaisesRegex(ValueError, "GPU variant|runtime|digest"):
                    TOOL.verify(self.package)
                for verifier in self.installer_verifiers():
                    result = subprocess.run(["/bin/bash", str(verifier), str(self.package)], capture_output=True, text=True)
                    self.assertNotIn(result.returncode, [0, 99], result.stderr)
        for label, changed in [("on Linux", dict(facts, platform="linux-arm64")),
                               ("primary claims a backend", dict(self.facts, gpu_backend="metal"))]:
            with self.subTest(label=label):
                (self.package / "subtitle-engine.json").write_text(json.dumps(changed))
                with self.assertRaisesRegex(ValueError, "GPU variant|gpu_backend"):
                    TOOL.verify(self.package)

    def test_recognizer_flags_and_backend_proof_follow_the_declared_backend(self):
        self.assertEqual(TOOL.recognizer_flags(self.facts), ["--no-gpu"])
        metal = TOOL.PIN["gpu_variants"]["arm64-metal"]
        self.assertEqual(TOOL.recognizer_flags(metal), [])
        TOOL.check_backend(self.facts, b"")
        # Byte-exact stderr of `small` runs on an M5 Max, 2026-12-22, head
        # ae1cfab1e0. With VAD, its CPU-only context reports no GPU after the
        # recognizer's line.
        for name in ["metal-m5max", "metal-m5max-vad"]:
            TOOL.check_backend(metal, capture(name))
        # The no-device run is real (its local paths shortened); the rest are not.
        for log in [b"", capture("metal-no-device"),
                    b"whisper_backend_init_gpu: using BLAS backend\n",
                    b"whisper_backend_init_gpu: using MTL0 backend\n"
                    b"whisper_backend_init_gpu: failed to initialize MTL0 backend\n"]:
            with self.subTest(log=log), self.assertRaisesRegex(ValueError, "metal backend"):
                TOOL.check_backend(metal, log)

    def test_linux_x86_vulkan_variant_adds_only_the_loader_and_needs_a_hardware_proof(self):
        pin = TOOL.PIN["gpu_variants"]["x86_64-vulkan"]
        self.assertEqual((pin["platform"], pin["gpu_backend"], pin["system_libraries"]),
                         ("linux-x86_64", "vulkan", ["libvulkan.so.1"]))
        # Its CPU side is the AVX2 engine's, so it needs the same processor.
        avx2 = TOOL.PIN["cpu_variants"]["x86_64-avx2"]
        self.assertEqual(dict(avx2["build_options"], GGML_VULKAN="ON"), pin["build_options"])
        self.assertEqual(avx2["required_features"], pin["required_features"])
        facts = fixture_gpu_variant(self.package, self.facts, "x86_64-vulkan")
        self.assertEqual(TOOL.verify(self.package), facts)
        for platform in ["linux-arm64", "macos-arm64"]:
            (self.package / "subtitle-engine.json").write_text(json.dumps(dict(facts, platform=platform)))
            with self.assertRaisesRegex(ValueError, "GPU variant"):
                TOOL.verify(self.package)
        leaked = dict(facts, runtime_dependencies=["libvulkan.so.1 => /lib/libvulkan.so.1"])
        (self.package / "subtitle-engine.json").write_text(json.dumps(leaked))
        with self.assertRaisesRegex(ValueError, "unqualified system runtime"):
            TOOL.verify(self.package)
        self.assertEqual(TOOL.recognizer_flags(pin), ["--device", "0"])
        for name in ["vulkan-uhd630", "vulkan-uhd630-warm-30s"]:
            TOOL.check_backend(pin, capture(name))
        for name in ["vulkan-no-device", "vulkan-no-render-group", "vulkan-lavapipe-only",
                     "vulkan-lavapipe-forced", "vulkan-nvidia-node", "vulkan-file-limit-window",
                     "vulkan-file-limit-whole-file", "cpu-avx2"]:
            with self.subTest(capture=name), self.assertRaisesRegex(ValueError, "vulkan backend"):
                TOOL.check_backend(pin, capture(name))

    def test_packaging_self_test_contains_the_recognizer_as_the_daemon_does(self):
        cache = self.root / "cache"
        base = self.root.resolve() / "caption"
        # Stands in for whisper-cli: reports how it was contained.
        engine = ('for last do :; done\n'
                  'report="$(ulimit -f) $(ulimit -c) $(pwd -P) $last"\n'
                  'env >&2\n'
                  'if [ "$last" = - ]; then printf %s "$report"; else printf %s "$report" > "$last.vtt"; fi\n')
        argv = ["/bin/sh", "-c", engine, "engine"]
        captions, _, environment = SMOKE.run_recognizer(argv, self.facts, base, cache)
        blocks, _, _, last = captions.decode().split()
        # A shell counts file size in blocks of 512 or 1024 bytes.
        self.assertIn(int(blocks), [SMOKE.CAPTION_BYTES // 512, SMOKE.CAPTION_BYTES // 1024])
        self.assertEqual((last, environment), (str(base), {"LC_ALL": "C"}))
        pin = TOOL.PIN["gpu_variants"]["x86_64-vulkan"]
        captions, diagnostics, environment = SMOKE.run_recognizer(argv, pin, base, cache)
        limit, core, directory, last = captions.decode().split()
        self.assertEqual((limit, core, directory, last), ("unlimited", "0", SMOKE.GPU_CHILD_DIRECTORY, "-"))
        self.assertEqual(environment["XDG_CACHE_HOME"], str(cache))
        self.assertEqual(environment["HOME"], str(cache))
        self.assertIn(f"XDG_CACHE_HOME={cache}".encode(), diagnostics)
        self.assertNotIn(b"MESA_SHADER_CACHE_DISABLE", diagnostics)

    def test_linux_dependencies_resolve_only_inside_the_system_library_directories(self):
        def check(dependency):
            TOOL.validate_runtime_dependencies([dependency], "Linux", ["libvulkan.so.1"])
        for dependency in ["linux-vdso.so.1", "libc.so.6 => /lib/x86_64-linux-gnu/libc.so.6",
                           "libvulkan.so.1 => /usr/lib64/libvulkan.so.1", "/lib64/ld-linux-x86-64.so.2"]:
            check(dependency)
        for dependency in ["libc.so.6", "libc.so.6 => /opt/other/libc.so.6",
                           "libvulkan.so.1 => /usr/local/lib/libvulkan.so.1",
                           "libvulkan.so.1 => /usr/lib/../../home/x/libvulkan.so.1"]:
            with self.subTest(dependency=dependency), self.assertRaisesRegex(ValueError, "unqualified system runtime"):
                check(dependency)

    def test_engine_with_its_own_library_search_path_is_refused(self):
        def elf(tag):
            data = bytearray(152)
            data[:6] = b"\x7fELF\x02\x01"
            struct.pack_into("<Q", data, 32, 64)
            struct.pack_into("<HH", data, 54, 56, 1)
            struct.pack_into("<I", data, 64, 2)
            struct.pack_into("<Q", data, 72, 120)
            struct.pack_into("<Q", data, 96, 32)
            struct.pack_into("<Q", data, 120, tag)
            return bytes(data)
        # A CPU package keeps verifying as it did before the GPU rules.
        cpu = self.package / "whisper-cli"
        cpu.write_bytes(elf(15))
        self.facts = dict(self.facts, binary_sha256=TOOL.digest(cpu), binary_bytes=152,
                          runtime_dependencies=["libc.so.6"], platform="linux-x86_64")
        (self.package / "subtitle-engine.json").write_text(json.dumps(self.facts))
        TOOL.verify(self.package)
        facts = fixture_gpu_variant(self.package, self.facts, "x86_64-vulkan")
        binary = self.package / "whisper-cli-vulkan"
        for tag, message in [(1, None), (15, "search path"), (29, "search path")]:
            binary.write_bytes(elf(tag))
            facts["gpu_variants"]["x86_64-vulkan"].update(binary_sha256=TOOL.digest(binary), binary_bytes=152)
            (self.package / "subtitle-engine.json").write_text(json.dumps(facts))
            with self.subTest(tag=tag):
                if message is None:
                    TOOL.verify(self.package)
                else:
                    with self.assertRaisesRegex(ValueError, message):
                        TOOL.verify(self.package)

    def test_image_build_fetches_the_vulkan_headers_from_an_immutable_commit(self):
        source = (ROOT / "docker/Dockerfile.media-runtime").read_text()
        stage = source.split("AS subtitle-engine-build", 1)[1].split("\nFROM ", 1)[0]
        self.assertRegex(stage, r"ARG VULKAN_HEADERS_COMMIT=[0-9a-f]{40}\n")
        self.assertIn('rev-parse HEAD)" = "$VULKAN_HEADERS_COMMIT"', stage)
        self.assertNotIn("refs/tags", stage)

    def test_pinned_runtime_was_published_from_this_engine_recipe(self):
        """A changed engine reaches a node only through a new runtime image."""
        source = (ROOT / "Dockerfile").read_text()
        recorded = re.findall(r"(?m)^# subtitle-engine-recipe-sha256: ([0-9a-f]{64})\n"
                              r"FROM \S+ AS runtime-assets$", source)
        self.assertEqual(len(recorded), 1)
        self.assertEqual(
            recorded[0], MEDIA_RUNTIME.subtitle_engine_recipe(),
            "the subtitle-engine-build stage of docker/Dockerfile.media-runtime or a file it builds from "
            "changed: publish a new media runtime and run scripts/media-runtime pin (docs/ci/MEDIA-RUNTIME.md)")

    def test_engine_recipe_identity_moves_with_every_input(self):
        names = ("docker/Dockerfile.media-runtime", *MEDIA_RUNTIME.SUBTITLE_ENGINE_RECIPE_FILES)
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory)
            for name in names:
                (root / name).parent.mkdir(parents=True, exist_ok=True)
                (root / name).write_bytes((ROOT / name).read_bytes())
            current = MEDIA_RUNTIME.subtitle_engine_recipe(root)
            self.assertEqual(current, MEDIA_RUNTIME.subtitle_engine_recipe())
            for name in names[1:]:
                original = (root / name).read_bytes()
                (root / name).write_bytes(original + b"\n")
                self.assertNotEqual(MEDIA_RUNTIME.subtitle_engine_recipe(root), current, name)
                (root / name).write_bytes(original)
            media = root / names[0]
            text = media.read_text()
            media.write_text(text.replace("libvulkan-dev glslc spirv-headers", "libvulkan-dev glslc"))
            self.assertNotEqual(MEDIA_RUNTIME.subtitle_engine_recipe(root), current)
            # Another stage is not this recipe.
            media.write_text(text.replace("AS dovi-tool-build\n", "AS dovi-tool-build\nARG EXTRA=1\n"))
            self.assertNotEqual(media.read_text(), text)
            self.assertEqual(MEDIA_RUNTIME.subtitle_engine_recipe(root), current)

    def test_images_record_and_compare_the_engine_inputs(self):
        printed = subprocess.run(["sh", str(ROOT / "scripts/subtitle-engine-inputs.sh"), str(ROOT)],
                                 check=True, capture_output=True, text=True).stdout.splitlines()
        self.assertEqual(printed, [f"{TOOL.digest(ROOT / name)}  {name}"
                                   for name in MEDIA_RUNTIME.SUBTITLE_ENGINE_INPUTS])
        media = (ROOT / "docker/Dockerfile.media-runtime").read_text()
        stage = media.split("AS subtitle-engine-build", 1)[1].split("\nFROM ", 1)[0]
        # Every tree file the stage copies is in the identity.
        copied = [name for line in re.findall(r"(?m)^COPY (.+)$", stage) for name in line.split()[:-1]]
        self.assertEqual(set(copied), set(MEDIA_RUNTIME.SUBTITLE_ENGINE_RECIPE_FILES) - {"scripts/configure-debian-snapshot"})
        record = "/usr/share/doc/subtitle-engine/build-inputs.sha256"
        self.assertIn("subtitle-engine-inputs.sh /src > /opt/subtitle-engine-inputs.sha256", stage)
        self.assertIn(f"COPY --from=subtitle-engine-build /opt/subtitle-engine-inputs.sha256 {record}\n", media)
        runtime = (ROOT / "Dockerfile").read_text().split("\nFROM runtime-assets AS runtime\n", 1)[1].split("\nFROM ", 1)[0]
        check = next(line for line in re.sub(r"\\\n", " ", runtime).splitlines()
                     if line.startswith("RUN ") and "subtitle-engine-inputs.sh" in line)
        for name in MEDIA_RUNTIME.SUBTITLE_ENGINE_INPUTS:
            self.assertIn(f"source={name},target=/engine-inputs/{name} ", check)
        # A mismatch ends the build: the only alternative to cmp exits 1.
        self.assertIn(f"cmp /tmp/subtitle-engine-inputs.sha256 {record} ", check)
        self.assertEqual(check.count("||"), 1)
        self.assertRegex(check, r"\|\| \{ [^}]*exit 1; \}; \}\s+&& rm /tmp/subtitle-engine-inputs\.sha256$")

    def test_cpu_variant_metadata_rejects_unknown_features_options_fields_and_architecture(self):
        baseline = fixture_variant(self.package, self.facts)
        cases = [
            ("features", lambda fact: fact["cpu_variants"]["x86_64-avx2"]["required_features"].pop()),
            ("options", lambda fact: fact["cpu_variants"]["x86_64-avx2"]["build_options"].update(GGML_NATIVE="ON")),
            ("extra options", lambda fact: fact["cpu_variants"]["x86_64-avx2"]["build_options"].update(UNKNOWN="ON")),
            ("filename", lambda fact: fact["cpu_variants"]["x86_64-avx2"].update(filename="../external")),
            ("extra field", lambda fact: fact["cpu_variants"]["x86_64-avx2"].update(unknown=True)),
            ("ARM target", lambda fact: fact.update(platform="linux-arm64")),
            ("unknown variant", lambda fact: fact["cpu_variants"].update(other={})),
            ("null variants", lambda fact: fact.update(cpu_variants=None)),
        ]
        for label, change in cases:
            with self.subTest(label=label):
                facts = copy.deepcopy(baseline)
                change(facts)
                (self.package / "subtitle-engine.json").write_text(json.dumps(facts))
                with self.assertRaisesRegex(ValueError, "CPU variant"):
                    TOOL.verify(self.package)

    def test_cpu_variant_member_identity_refuses_changed_missing_undescribed_and_symlinked_bytes(self):
        facts = fixture_variant(self.package, self.facts)
        binary = self.package / "whisper-cli-avx2"
        original = binary.read_bytes()
        binary.write_bytes(original + b"modified")
        with self.assertRaisesRegex(ValueError, "digest/length"):
            TOOL.verify(self.package)
        binary.write_bytes(original)
        binary.rename(self.root / "external-variant")
        binary.symlink_to(self.root / "external-variant")
        with self.assertRaisesRegex(ValueError, "regular"):
            TOOL.verify(self.package)
        binary.unlink()
        with self.assertRaisesRegex(ValueError, "missing"):
            TOOL.verify(self.package)
        (self.root / "external-variant").rename(binary)
        facts.pop("cpu_variants")
        (self.package / "subtitle-engine.json").write_text(json.dumps(facts))
        with self.assertRaisesRegex(ValueError, "unexpected"):
            TOOL.verify(self.package)

    def test_cpu_variant_dependency_observations_refuse_private_and_dynamic_engine_libraries(self):
        baseline = fixture_variant(self.package, self.facts)
        for dependencies in [None, [], ["/opt/private/libworker.dylib"], ["@rpath/libggml.dylib"],
                             ["/usr/lib/libgomp.dylib"], ["/usr/lib/libSystem.B.dylib\n/private/other"], ["/usr/lib/libSystem.B.dylib"] * 17]:
            with self.subTest(dependencies=dependencies):
                facts = copy.deepcopy(baseline)
                facts["cpu_variants"]["x86_64-avx2"]["runtime_dependencies"] = dependencies
                (self.package / "subtitle-engine.json").write_text(json.dumps(facts))
                with self.assertRaisesRegex(ValueError, "runtime|dependency"):
                    TOOL.verify(self.package)
        baseline["cpu_variants"]["x86_64-avx2"]["runtime_dependencies"] = ["libstdc++.so.6 => /lib/libstdc++.so.6", "/lib64/ld-linux-x86-64.so.2"]
        (self.package / "subtitle-engine.json").write_text(json.dumps(baseline))
        self.assertEqual(TOOL.verify(self.package), baseline)

    def test_native_verifiers_reject_variant_metadata_or_bytes_before_signature_or_execution(self):
        baseline = fixture_variant(self.package, self.facts)
        mutations = [
            lambda facts: facts["cpu_variants"]["x86_64-avx2"].update(binary_sha256="0" * 64),
            lambda facts: facts["cpu_variants"]["x86_64-avx2"]["required_features"].pop(),
            lambda facts: facts["cpu_variants"]["x86_64-avx2"]["build_options"].update(GGML_NATIVE="ON"),
            lambda facts: facts["cpu_variants"]["x86_64-avx2"].update(unknown=True),
            lambda facts: facts["cpu_variants"]["x86_64-avx2"].update(runtime_dependencies=["/private/libworker.dylib"]),
            lambda facts: facts.update(cpu_variants=None),
        ]
        for mutation in mutations:
            facts = copy.deepcopy(baseline)
            mutation(facts)
            (self.package / "subtitle-engine.json").write_text(json.dumps(facts))
            for verifier in self.installer_verifiers():
                with self.subTest(verifier=verifier.name, facts=facts):
                    result = subprocess.run(["/bin/bash", str(verifier), str(self.package)], capture_output=True, text=True)
                    self.assertNotIn(result.returncode, [0, 99], result.stderr)
                    self.assertNotIn("native signature qualification deliberately unavailable", result.stderr)

    def test_portable_verifier_accepts_the_arm64_package_without_faking_native_signature(self):
        result = subprocess.run(["/bin/bash", str(self.portable_verifier), str(self.package)], capture_output=True, text=True)
        self.assertEqual(result.returncode, 99, result.stderr)
        self.assertIn("native signature qualification deliberately unavailable", result.stderr)

    def test_macos_installer_verifiers_refuse_intel_universal_and_cpu_variant_packages(self):
        cases = [("Intel", dict(self.facts, platform="macos-x86_64"), "not macOS arm64"),
                 ("universal", dict(self.facts, platform="macos-universal"), "not macOS arm64"),
                 ("arm64 with a CPU variant",
                  dict(self.facts, cpu_variants=fixture_variant(self.package, self.facts)["cpu_variants"]),
                  "CPU variant requires x86_64")]
        for label, facts, message in cases:
            (self.package / "subtitle-engine.json").write_text(json.dumps(facts))
            for verifier in self.installer_verifiers():
                with self.subTest(label=label, verifier=verifier.name):
                    result = subprocess.run(["/bin/bash", str(verifier), str(self.package)], capture_output=True, text=True)
                    self.assertNotIn(result.returncode, [0, 99], result.stderr)
                    self.assertIn(message, result.stderr)

    def test_macos_packages_are_arm64_only(self):
        for platform in ["macos-x86_64", "macos-universal"]:
            with self.subTest(platform=platform):
                (self.package / "subtitle-engine.json").write_text(json.dumps(dict(self.facts, platform=platform)))
                with self.assertRaisesRegex(ValueError, "unqualified subtitle engine platform"):
                    TOOL.verify(self.package)
        with mock.patch.object(TOOL.platform, "system", return_value="Darwin"):
            with self.assertRaisesRegex(ValueError, "Apple Silicon"):
                TOOL.build(self.root / "intel-output", architecture="x86_64")
        self.assertFalse((self.root / "intel-output").exists())
        self.assertFalse(hasattr(TOOL, "combine"))

    def test_builder_emits_pinned_static_variant_only_for_x86_without_executing_it(self):
        dependencies = ["libstdc++.so.6 => /lib/libstdc++.so.6", "/lib64/ld-linux-x86-64.so.2"]
        for machine in ["x86_64", "aarch64"]:
            built = []
            commands = []
            def compile_executable(source, build_root, binary, options, target, system, jobs, environment):
                built.append((source, build_root, binary.name, copy.deepcopy(options), target, environment))
                binary.write_bytes(("static fixture " + binary.name).encode())
                binary.chmod(0o755)
                return "pinned-compiler-fixture"
            def observe(argv, **kwargs):
                commands.append(argv)
                version = "whisper.cpp version: 1.9.2" if Path(argv[0]).name == "whisper-cli" else "compiler or CMake fixture"
                return subprocess.CompletedProcess(argv, 0, stdout=version + "\n")
            output = self.root / ("built-" + machine)
            with mock.patch.object(TOOL.platform, "system", return_value="Linux"), mock.patch.object(TOOL.platform, "machine", return_value=machine), mock.patch.object(TOOL, "unpack", return_value=self.root / "verified-source"), mock.patch.object(TOOL, "build_executable", side_effect=compile_executable), mock.patch.object(TOOL, "loader_dependencies", return_value=dependencies), mock.patch.object(TOOL, "run", side_effect=observe):
                facts = TOOL.build(output, archive=self.root / "pinned-source.tar.gz")
            expected = len(TOOL.variant_pins("cpu_variants", "linux-" + machine)) + len(TOOL.variant_pins("gpu_variants", "linux-" + machine))
            self.assertEqual(len(built), 1 + expected)
            self.assertEqual(built[0][3], TOOL.PIN["build_options"])
            self.assertNotIn("gpu_backend", facts)
            self.assertEqual(built[0][0], self.root / "verified-source")
            if machine == "x86_64":
                self.assertEqual(built[1][0], built[0][0])
                self.assertNotEqual(built[1][1], built[0][1])
                self.assertEqual(built[1][3], TOOL.PIN["cpu_variants"]["x86_64-avx2"]["build_options"])
                self.assertIn("x86_64-avx2", facts["cpu_variants"])
            else:
                self.assertNotIn("cpu_variants", facts)
            self.assertFalse(any(Path(command[0]).name == "whisper-cli-avx2" for command in commands))
            self.assertEqual(TOOL.verify(output), facts)

    def test_builder_emits_the_cpu_engine_and_the_metal_variant_on_macos(self):
        built = []
        def compile_executable(source, build_root, binary, options, target, system, jobs, environment):
            built.append((binary.name, copy.deepcopy(options)))
            binary.write_bytes(b"static Metal fixture")
            binary.chmod(0o755)
            return "pinned-compiler-fixture"
        def observe(argv, **kwargs):
            version = "whisper.cpp version: 1.9.2" if Path(argv[0]).name == "whisper-cli" else "compiler or CMake fixture"
            return subprocess.CompletedProcess(argv, 0, stdout=version + "\n")
        output = self.root / "built-macos"
        with mock.patch.object(TOOL.platform, "system", return_value="Darwin"), mock.patch.object(TOOL, "unpack", return_value=self.root / "verified-source"), mock.patch.object(TOOL, "build_executable", side_effect=compile_executable), mock.patch.object(TOOL, "loader_dependencies", return_value=["/System/Library/Frameworks/Metal.framework/Versions/A/Metal"]), mock.patch.object(TOOL, "run", side_effect=observe):
            facts = TOOL.build(output, archive=self.root / "pinned-source.tar.gz", architecture="arm64")
        self.assertEqual(built, [("whisper-cli", TOOL.PIN["build_options"]),
                                 ("whisper-cli-metal", TOOL.PIN["gpu_variants"]["arm64-metal"]["build_options"])])
        self.assertNotIn("gpu_backend", facts)
        self.assertEqual(facts["gpu_variants"]["arm64-metal"]["filename"], "whisper-cli-metal")
        self.assertNotIn("cpu_variants", facts)
        self.assertEqual(TOOL.verify(output), facts)

    def test_source_archive_is_verified_before_extraction(self):
        archive = self.root / "source.tar.gz"
        archive.write_bytes(b"not the source archive")
        with self.assertRaisesRegex(ValueError, "source archive digest/length"):
            TOOL.unpack(archive, self.root)
        self.assertEqual(sorted(item.name for item in self.root.iterdir()), ["engine", "source.tar.gz"])

    def test_linux_architecture_cannot_be_mislabeled_without_cross_compilation(self):
        with mock.patch.object(TOOL.platform, "system", return_value="Linux"), mock.patch.object(TOOL.platform, "machine", return_value="aarch64"):
            with self.assertRaisesRegex(ValueError, "native build host"):
                TOOL.build(self.root / "output", architecture="x86_64")
        self.assertFalse((self.root / "output").exists())

    def test_catalog_pins_immutable_models_and_explicit_supported_languages(self):
        catalog = json.loads((ROOT / "crates/plurxd-media-core/src/subtitle_models/catalog.json").read_text())
        self.assertEqual(catalog["adapter_contract"], TOOL.PIN["adapter_contract"])
        expected = {"base.en": (147964211, "a03779c86df3323075f5e796cb2ce5029f00ec8869eee3fdfb897afe36c6d002"),
                    "base": (147951465, "60ed5bc3dd14eea856493d334349b405782ddcaf0028d4b5df4088345fba2efe"),
                    "tiny.en": (77704715, "921e4cf8686fdd993dcd081a5da5b6c365bfde1162e72b08d75ac75289920b1f")}
        expected["small"] = (487601967, "1be3a9b2063867b937e64e2ec7483364a79917e157fa98c5d94b5c1fffea987b")
        expected["large-v3-q5_0"] = (1081140203, "d75795ecff3f83b5faa89d1900604ad8c780abd5739fae406de19f23ecd98ad1")
        self.assertEqual({item["id"] for item in catalog["models"]}, set(expected))
        for item in catalog["models"]:
            self.assertEqual((item["download_bytes"], item["sha256"]), expected[item["id"]])
            self.assertEqual(item["license"], "MIT")
            self.assertIn("/resolve/5359861c739e955e79d9a303bcbc70fb988958b1/", item["url"])
            # Small keeps its published language list and verification identity.
            language_count = {"base": 99, "small": 99, "large-v3-q5_0": 100}.get(item["id"], 1)
            self.assertEqual(len(item["languages"]), language_count)
            self.assertEqual("yue" in item["languages"], item["id"] == "large-v3-q5_0")
            self.assertEqual(len(set(item["languages"])), len(item["languages"]))
            self.assertNotIn("*", item["languages"])

    def test_speech_fixture_requires_recognizable_words_and_valid_timing(self):
        provenance = json.loads((ROOT / "crates/plurxd-http/src/subtitle_models/self-test.provenance.json").read_text())
        self.assertEqual(TOOL.digest(self.package / "self-test.wav"), provenance["sha256"])
        self.assertEqual(SMOKE.check_output("WEBVTT\n\n00:00:00.000 --> 00:00:10.000\nAsk what you can do for your country.\n"), 1)
        for text in ["", "WEBVTT\n", "WEBVTT\n\n00:00:00.000 --> 00:00:10.000\nSilence.\n",
                     "WEBVTT\n\n00:00:10.000 --> 00:00:01.000\nAsk your country about you.\n"]:
            with self.assertRaises(ValueError):
                SMOKE.check_output(text)

    def test_macos_installer_real_verifier_rejects_changed_binary_before_execution(self):
        (self.package / "whisper-cli").write_bytes(b"changed executable")
        for verifier in self.installer_verifiers():
            with self.subTest(verifier=verifier.name):
                result = subprocess.run(["/bin/bash", str(verifier), str(self.package)], capture_output=True, text=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("executable length mismatch", result.stderr)

    def test_macos_installer_rejects_unqualified_and_extra_build_options(self):
        for options in [dict(self.facts["build_options"], GGML_NATIVE="ON"), dict(self.facts["build_options"], UNKNOWN="ON")]:
            facts = dict(self.facts, build_options=options)
            (self.package / "subtitle-engine.json").write_text(json.dumps(facts))
            for verifier in self.installer_verifiers():
                with self.subTest(verifier=verifier.name, options=options):
                    result = subprocess.run(["/bin/bash", str(verifier), str(self.package)], capture_output=True, text=True)
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn("unqualified build options", result.stderr)

    def test_portable_verifier_reaches_but_never_fakes_native_signature_qualification(self):
        result = subprocess.run(["/bin/bash", str(self.portable_verifier), str(self.package)], capture_output=True, text=True)
        self.assertEqual(result.returncode, 99, result.stderr)
        self.assertIn("native signature qualification deliberately unavailable", result.stderr)


if __name__ == "__main__":
    unittest.main()
