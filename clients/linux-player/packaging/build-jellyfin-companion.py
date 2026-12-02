#!/usr/bin/env python3
"""Build the amd64 Cinema companion from an audited Jellyfin package export."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
import tempfile


HERE = Path(__file__).resolve().parent
NAME = "plurx-cinema-jellyfin-runtime"
VERSION = "8.1.3-1+plurx4"
TESTED_MPV_VERSION = "0.42.0-0ubuntu0+rogdv5.10+apt1"
SOURCE_SHA256 = "87bedcefc860cd234cdeddbebdcd3ce45aeedc81d0fbb258ed839ff778be3140"
MAT_SHA256 = "03c80a25bd4fe2a1b32f6fe35c0b0e73323a03e305286cfa9d64aa3e516754a4"
HLS_SEEK_SHA256 = "1620cd241f08212e78d819aa42ae992b72ac9668d58d5fc7c944459e15a708c4"
TOOLS = {"ffmpeg": "ffmpeg_sha256", "ffprobe": "ffprobe_sha256"}
MEDIA = (
    "libSvtAv1Enc.so.4", "libavcodec.so.62", "libavdevice.so.62", "libavfilter.so.11",
    "libavformat.so.62", "libavutil.so.60", "libchromaprint.so.1", "libdav1d.so.7",
    "libfdk-aac.so.2", "libfftw3f.so.3", "libiconv.so.2", "libogg.so.0",
    "libplacebo.so.360", "libshaderc_shared.so.1", "libswresample.so.6", "libswscale.so.9",
    "libtheoradec.so.2", "libtheoraenc.so.2", "libvpl.so.2", "libxml2.so.16",
)
ABI_LEAVES = (
    "libbluray.so.2", "libicudata.so.72", "libicuuc.so.72", "libudfread.so.0",
    "libvpx.so.7", "libx264.so.164", "libx265.so.199", "libxml2.so.2",
)
UBUNTU_DEPENDS = (
    "libass9", "libbz2-1.0", "libc6", "libdrm2", "libfontconfig1", "libfreetype6",
    "libfribidi0", "libgcc-s1", "libgmp10", "libgnutls30t64", "libharfbuzz0b", "liblzma5",
    "libmp3lame0", "libnuma1", "libopenmpt0t64", "libopus0", "libstdc++6", "libva-drm2",
    "libva2", "libvorbis0a", "libvorbisenc2", "libvulkan1", "libwebp7", "libwebpmux3",
    "libzimg2", "libzvbi0t64", "ocl-icd-libopencl1", "zlib1g",
)


def sha(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def build(package, leaves, source_offer, source_archive, output, epoch):
    if output.exists() or not output.is_absolute():
        raise ValueError("the output must be a fresh absolute directory")
    provenance = package / "provenance"
    lock_path = HERE / "jellyfin-companion-lock.json"
    lock = json.loads(lock_path.read_text())
    if epoch != lock["source_date_epoch"]:
        raise ValueError("the build epoch differs from the reviewed companion lock")
    audit_path = provenance / "linux-dolby-package.json"
    if sha(audit_path) != lock["audit_sha256"]:
        raise ValueError("the Jellyfin audit differs from the reviewed package export")
    audit = json.loads(audit_path.read_text())
    source = audit["source"]
    if (source["archive_sha256"] != SOURCE_SHA256 or source["mat_eof_patch_sha256"] != MAT_SHA256
            or source["hls_seek_patch_sha256"] != HLS_SEEK_SHA256):
        raise ValueError("the package must use the pinned Jellyfin MAT and HLS seek source")
    producer_patches = HERE.parents[2] / "scripts/linux-video-ffmpeg-patches"
    split_patches = {
        name: sha(producer_patches / name)
        for name in (
            "0004-backport-dovi-split-bitstream-filter.patch",
            "0005-check-length-of-split-NAL-units.patch",
            "0006-use-upstream-HEVC-configuration-packet-side-data.patch",
        )
    }
    if source.get("dovi_split_patch_sha256") != split_patches or lock.get("dovi_split_patch_sha256") != split_patches:
        raise ValueError("the package must use the reviewed Dolby Vision Profile 7 splitter source")
    if "CONFIG_DOVI_SPLIT_BSF=yes" not in (provenance / "config.mak").read_text().splitlines():
        raise ValueError("the audited Jellyfin build did not enable the Dolby Vision splitter")
    if set(lock["elf_sha256"]) != set(MEDIA + ABI_LEAVES):
        raise ValueError("the reviewed companion lock has the wrong library inventory")
    parser_manifest = provenance / "sealed-parser/manifest.json"
    parser_build = json.loads(parser_manifest.read_bytes())
    parser_digest = audit["executables"]["sealed_parser_sha256"]
    if parser_build["executable_sha256"] != parser_digest or parser_build["source"] != source:
        raise ValueError("the standalone FFprobe does not match the audited Cinema build")
    upstream_sources = json.loads(source_offer.read_text())
    notices = source_offer.with_name("copyright")
    if (upstream_sources != lock["source_offer"]
            or source_archive.name != upstream_sources["source_archive"]
            or sha(source_archive) != upstream_sources["source_archive_sha256"]
            or sha(notices) != upstream_sources["license_notices_sha256"]):
        raise ValueError("the corresponding source and licence archive must be bound by digest")

    recipe = {name: sha(HERE / name) for name in
              (Path(__file__).name, "jellyfin-cinema", "jellyfin-mpv", "jellyfin-tool")}
    recipe["sealed-parser/manifest.json"] = sha(parser_manifest)
    prepared = json.loads((parser_manifest.parent / "prepared-source.json").read_bytes())
    recipe["sealed-parser/prepare-linux-dolby-ffmpeg"] = prepared["preparer_sha256"]
    patches = parser_manifest.parent / "source-offer"
    for name in ("0001-require-current-dolby-state.patch", "0002-preserve-pending-truehd-mat.patch",
                 "0003-anchor-hls-seeks-to-first-output-packet.patch", *split_patches):
        recipe[f"sealed-parser/linux-video-ffmpeg-patches/{name}"] = sha(patches / name)
    for name, digest in split_patches.items():
        recipe[f"source-offer/{name}"] = digest
        if recipe[f"sealed-parser/linux-video-ffmpeg-patches/{name}"] != digest:
            raise ValueError(f"the sealed parser patch differs from the reviewed producer: {name}")
    with tarfile.open(source_archive, "r|gz") as bundle:
        for member in bundle:
            if member.name in recipe:
                expected = recipe.pop(member.name)
                if (not member.isfile()
                        or hashlib.file_digest(bundle.extractfile(member), "sha256").hexdigest() != expected):
                    raise ValueError(f"{member.name} does not match the reviewed corresponding source")
    if recipe:
        raise ValueError("the corresponding source is missing companion packaging files")

    output.mkdir()
    with tempfile.TemporaryDirectory(prefix="companion-", dir=output) as work:
        root = Path(work)
        runtime = root / "usr/lib/plurx/cinema-jellyfin"
        library = runtime / "lib"
        library.mkdir(parents=True)
        files = {}
        for name in MEDIA + ABI_LEAVES:
            path = (package / "lib" if name in MEDIA else leaves) / name
            staged = library / name
            shutil.copyfile(path, staged)
            digest = sha(staged)
            if digest != lock["elf_sha256"][name]:
                raise ValueError(f"{name} differs from the reviewed companion lock")
            if name in MEDIA:
                if digest != audit["distributed_objects"][f"lib/{name}"]["sha256"]:
                    raise ValueError(f"{name} differs from the audited Jellyfin library")
            elif not any(
                not row["distributed"] and digest == row["sha256"]
                and (Path(provider).name == name or Path(provider).name.startswith(name + "."))
                for provider, row in audit["elf_closure"].items()
            ):
                raise ValueError(f"{name} differs from the audited Debian library")
            files[name] = digest

        launcher = root / "usr/bin/plurx-cinema-jellyfin"
        launcher.parent.mkdir(parents=True)
        for script, target in (("jellyfin-cinema", launcher), ("jellyfin-mpv", runtime / "mpv")):
            shutil.copyfile(HERE / script, target)

        (runtime / "bin").mkdir()
        executables = {launcher, runtime / "mpv"}
        tools = {}
        for name, audit_key in TOOLS.items():
            binary = runtime / "bin" / name
            shutil.copyfile(package / name, binary)
            digest = sha(binary)
            if digest != audit["executables"][audit_key]:
                raise ValueError(f"{name} differs from the audited Jellyfin executable")
            wrapper = runtime / name
            shutil.copyfile(HERE / "jellyfin-tool", wrapper)
            executables.update((binary, wrapper))
            tools[str(binary.relative_to(root))] = digest
            tools[str(wrapper.relative_to(root))] = sha(wrapper)
        parser = runtime / "sealed-ffprobe"
        shutil.copyfile(package / "sealed-ffprobe", parser)
        tools[str(parser.relative_to(root))] = sha(parser)
        if tools[str(parser.relative_to(root))] != parser_digest:
            raise ValueError("standalone FFprobe differs from the audited executable")
        executables.add(parser)
        if tools != lock["tools_sha256"]:
            raise ValueError("the tools differ from the reviewed companion lock")

        doc = root / "usr/share/doc" / NAME
        doc.mkdir(parents=True)
        for name in ("COPYING.GPLv2", "COPYING.GPLv3", "COPYING.LGPLv2.1", "COPYING.LGPLv3", "LICENSE.md"):
            shutil.copyfile(provenance / name, doc / name)
        shutil.copyfile(notices, doc / "copyright")
        if sha(doc / "copyright") != upstream_sources["license_notices_sha256"]:
            raise ValueError("the staged licence notices differ from the reviewed notices")
        shutil.copyfile(lock_path, doc / lock_path.name)
        parser_doc = doc / "sealed-parser"
        parser_doc.mkdir()
        for notice in sorted(parser_manifest.parent.glob("*.copyright")):
            shutil.copyfile(notice, parser_doc / notice.name)
        shutil.copyfile(parser_manifest, parser_doc / parser_manifest.name)
        receipt = {
            "schema": 1, "package": NAME, "version": VERSION, "architecture": "amd64", "tested_mpv_version": TESTED_MPV_VERSION,
            "source": source, "source_offer": upstream_sources, "elf_sha256": files,
            "launcher_sha256": {str(target.relative_to(root)): sha(target) for target in (launcher, runtime / "mpv")},
            "tools_sha256": tools,
        }
        (doc / "runtime-provenance.json").write_text(json.dumps(receipt, indent=2, sort_keys=True) + "\n")

        control = root / "DEBIAN"
        control.mkdir()
        dependencies = ",\n ".join(UBUNTU_DEPENDS)
        (control / "control").write_text(f"""Package: {NAME}
Version: {VERSION}
Architecture: amd64
Section: video
Priority: optional
Maintainer: plurx maintainers <noreply@plurx.invalid>
Depends: {dependencies}
Suggests: plurx-player (>= 0.5.8-1)
Description: Audited Jellyfin FFmpeg runtime for Cinema on Linux
 Supplies private FFmpeg and FFprobe tools for the Cinema server and
 shared libraries for Cinema playback with a compatible system mpv.
""")
        with (control / "md5sums").open("w") as sums:
            for path in sorted((root / "usr").rglob("*")):
                if path.is_file():
                    with path.open("rb") as stream:
                        digest = hashlib.file_digest(stream, lambda: hashlib.md5(usedforsecurity=False))
                    sums.write(f"{digest.hexdigest()}  {path.relative_to(root)}\n")
        root.chmod(0o755)
        for path in root.rglob("*"):
            path.chmod(0o755 if path.is_dir() or path in executables else 0o644)
        archive = output / f"{NAME}_{VERSION}_amd64.deb"
        subprocess.run(["dpkg-deb", "--root-owner-group", "--build", str(root), str(archive)],
                       env={**os.environ, "SOURCE_DATE_EPOCH": str(epoch)}, check=True)
    receipt["deb_sha256"] = sha(archive)
    (output / "build-receipt.json").write_text(json.dumps(receipt, indent=2, sort_keys=True) + "\n")
    return archive


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("package", "leaves", "source-offer", "source-archive", "output"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    parser.add_argument("--epoch", type=int, required=True)
    args = parser.parse_args()
    print(build(args.package, args.leaves, args.source_offer, args.source_archive, args.output, args.epoch))
