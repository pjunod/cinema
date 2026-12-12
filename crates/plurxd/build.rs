//! plurxd's build script: the Windows manifest.
//!
//! The version stamp (`PLURX_BUILD`, `PLURX_SOURCE_COMMIT`, `PLURX_BUILT_AT`)
//! is made by the plurxd-version crate's build script; see its header.

// A build script, never a daemon child: the launcher rule in clippy.toml is for
// production code.
#![allow(clippy::disallowed_methods)]

use std::path::PathBuf;

fn main() {
    println!("cargo:rustc-check-cfg=cfg(plurx_dv_segment_probe)");
    // lib.rs reads `option_env!("PLURX_BUILD_SHA")` for the application
    // identity it reports.
    println!("cargo:rerun-if-env-changed=PLURX_BUILD_SHA");
    embed_windows_manifest();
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
