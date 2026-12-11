//! plurxd's build script: the M7 source identity and the Windows manifest.
//!
//! The version stamp (`PLURX_BUILD`, `PLURX_SOURCE_COMMIT`, `PLURX_BUILT_AT`)
//! is made by the plurxd-version crate's build script; see its header.

// A build script, never a daemon child: the launcher rule in clippy.toml is for
// production code.
#![allow(clippy::disallowed_methods)]

use std::path::PathBuf;

#[path = "build_support/m7_source.rs"]
mod m7_source;

fn main() {
    println!("cargo:rustc-check-cfg=cfg(plurx_dv_segment_probe)");
    // lib.rs reads `option_env!("PLURX_BUILD_SHA")` for the application
    // identity it reports.
    println!("cargo:rerun-if-env-changed=PLURX_BUILD_SHA");
    println!("cargo:rerun-if-changed=build_support/m7_source.rs");
    stamp_m7_source();
    embed_windows_manifest();
}

/// `PLURX_M7_SOURCE_SHA256`, the M7 half of a settled title's M7 identity;
/// see `build_support/m7_source.rs` for the file set. The sources are this
/// workspace's own, so a missing one is a broken checkout and fails the build.
fn stamp_m7_source() {
    let crate_dir = PathBuf::from(
        std::env::var("CARGO_MANIFEST_DIR").expect("Cargo always sets CARGO_MANIFEST_DIR"),
    );
    let workspace = crate_dir.join("../..");
    let source = m7_source::m7_source_digest(&workspace)
        .unwrap_or_else(|err| panic!("hashing the M7 sources: {err}"));
    for path in &source.watched {
        println!("cargo:rerun-if-changed={}", path.display());
    }
    println!("cargo:rustc-env=PLURX_M7_SOURCE_SHA256={}", source.sha256);
}

fn embed_windows_manifest() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let manifest = PathBuf::from(
        std::env::var("CARGO_MANIFEST_DIR").expect("Cargo always sets CARGO_MANIFEST_DIR"),
    )
    .join("plurxd.manifest");
    println!("cargo:rerun-if-changed={}", manifest.display());
    println!("cargo:rustc-link-arg-bin=plurxd=/MANIFEST:EMBED");
    // plurxd.manifest carries its own requestedExecutionLevel. Left to its
    // default, the linker generates a UAC block too and merges the two; lld-link
    // rewrote the result into namespace-prefixed trustInfo that Windows' loader
    // rejects, so plurxd.exe could not start. The source file is the whole
    // manifest; validation/release_manifest.py holds packaging to that.
    println!("cargo:rustc-link-arg-bin=plurxd=/MANIFESTUAC:NO");
    println!(
        "cargo:rustc-link-arg-bin=plurxd=/MANIFESTINPUT:{}",
        manifest.display()
    );
}
