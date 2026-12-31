"""Write and verify the installed helper identity; no GPU or encoder invocation."""
import argparse
import hashlib
import json
from pathlib import Path

INPUTS = (
    'author_p81.c',
    'base_dv_renderer.h',
    'coded_au.h',
    'display_target.h',
    'dm_closed_form.h',
    'dm_cm29_gamut_tables.h',
    'dm_pq_tables.h',
    'dovi-full-alignment-byte.patch',
    'dovi-strip-zero-padding.patch',
    'dv_dm.h',
    'dv_metadata.h',
    'dv_trace.h',
    'fel_compose.h',
    'fel_renderer.h',
    'hevc-rasl-frame-thread.patch',
    'layer_join.h',
    'm7_limits.h',
    'm7_np1_encode.h',
    'm7_sample_v1.h',
    'm7_title_census.h',
    'movie_source_io.h',
    'mux_rgb.c',
    'nlq_clipping.h',
    'nut_timing.h',
    'refit_compose.h',
    'refit_exact.h',
    'refit_mode.h',
    'refit_picture.h',
    'refit_sparse.h',
    'refit_topleft.h',
    'rgb48.h',
    'scan_title.c',
    'segment_decode_render.c',
    'source_reader.h',
    'title_constants.h',
    'yuv420p10.h',
)
GRAPH = "dv-native-master-or-closed-form-dm-v1"


def sha(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def source_identity(source):
    """The renderer-source identity plurxd compiles in and requires of a bundle."""
    digest = hashlib.sha256()
    for name in sorted(INPUTS):
        digest.update(name.encode() + b"\0" + bytes.fromhex(sha(source / name)))
    return digest.hexdigest()


def encoder_artifacts(root):
    root = root.resolve(strict=True)
    entry = root / "encoder/ffmpeg"
    libraries = sorted((root / "encoder/lib").glob("*.dylib"))
    if not 1 <= len(libraries) <= 32 or not entry.is_file():
        raise ValueError("M7 encoder must contain its CLI and between 1 and 32 dylibs")
    files = [entry, *libraries]
    if any(path.resolve(strict=True) != root / path.relative_to(root)
           or not path.is_file() for path in files):
        raise ValueError("M7 encoder artifacts must be regular owned files")
    return {
        "cli": {"path": "encoder/ffmpeg", "sha256": sha(entry)},
        "libraries": [{"path": path.relative_to(root).as_posix(), "sha256": sha(path)}
                      for path in libraries],
    }


def build(source, root, darwin=False, m7_encoder=False):
    libraries = (sorted((root / "lib").glob("*.dylib")) if darwin
                 else [root / "lib/libplacebo.so.387"])
    if darwin and not 1 <= len(libraries) <= 32:
        raise ValueError("Darwin bundle must contain between 1 and 32 dylibs")
    abi = json.loads((root / "sources/abi.json").read_text())
    if abi.get("libplacebo") != 387 or any(abi.get(name, 0) <= 0 for name in ("avcodec", "avformat", "avutil")):
        raise ValueError("unsupported installed helper ABI")
    manifest = {"schema": 1, "graph": GRAPH, "abi": abi,
        "tools": {name: {"path": "bin/" + filename, "sha256": sha(root / "bin" / filename)}
                  for name, filename in (("renderer", "segment_decode_render"), ("muxer", "mux_rgb"), ("author", "author_p81"), ("scanner", "scan_title"))},
        "libraries": [{"path": path.relative_to(root).as_posix(), "sha256": sha(path)}
                      for path in libraries],
        "parser_sha256": sha(root / "sources/libdovi.a"),
        "source_sha256": source_identity(source),
        "environment": {} if darwin else {"LD_LIBRARY_PATH": "lib"}}
    if m7_encoder:
        if not darwin:
            raise ValueError("M7 encoder relocation is currently supported on macOS")
        manifest["m7_encoder"] = encoder_artifacts(root)
    (root / "build-identity.json").write_text(json.dumps(manifest, indent=2) + "\n")
    verify(source, root, darwin)


def verify(source, root, darwin=False):
    manifest = json.loads((root / "build-identity.json").read_text())
    fields = {"schema", "graph", "abi", "tools", "libraries", "parser_sha256", "source_sha256", "environment"}
    if "m7_encoder" in manifest:
        assert darwin and manifest["m7_encoder"] == encoder_artifacts(root)
        fields.add("m7_encoder")
    assert set(manifest) == fields
    assert manifest["schema"] == 1 and manifest["graph"] == GRAPH
    assert manifest["abi"] == json.loads((root / "sources/abi.json").read_text())
    assert manifest["abi"].get("libplacebo") == 387
    assert all(type(manifest["abi"].get(name)) is int and manifest["abi"][name] > 0
               for name in ("avcodec", "avformat", "avutil"))
    if darwin:
        assert manifest["environment"] == {}, "Darwin loads its signed bundle-relative dylibs"
        libraries = [artifact["path"] for artifact in manifest["libraries"]]
        assert 1 <= len(libraries) <= 32
        assert libraries == sorted(path.relative_to(root).as_posix()
                                   for path in (root / "lib").glob("*.dylib"))
    else:
        assert manifest["environment"] == {"LD_LIBRARY_PATH": "lib"}, "leave Vulkan device discovery untouched"
    assert source_identity(source) == manifest["source_sha256"]
    assert sha(root / "sources/libdovi.a") == manifest["parser_sha256"]
    for artifact in [*manifest["tools"].values(), *manifest["libraries"]]:
        target = (root / artifact["path"]).resolve()
        assert target.is_relative_to(root.resolve()) and sha(target) == artifact["sha256"]
    print(json.dumps({"schema": manifest["schema"], "abi": manifest["abi"],
                      "manifest_sha256": sha(root / "build-identity.json"), "source_sha256": manifest["source_sha256"]}))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("root", type=Path, nargs="?")
    parser.add_argument("--darwin", action="store_true", help="write or verify a Darwin manifest")
    parser.add_argument("--verify", action="store_true")
    parser.add_argument("--m7-encoder", action="store_true",
                        help="record the relocated independent CLI and shared macOS encoder closure")
    parser.add_argument("--identity", action="store_true", help="print the source identity of SOURCE and exit")
    args = parser.parse_args()
    if args.identity:
        print(source_identity(args.source))
    elif args.root is None:
        parser.error("ROOT is required unless --identity is given")
    elif args.verify:
        verify(args.source, args.root, args.darwin)
    else:
        build(args.source, args.root, args.darwin, args.m7_encoder)
