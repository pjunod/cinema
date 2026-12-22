use std::path::PathBuf;

#[path = "../plurxd/build_support/m7_source.rs"]
mod m7_source;

fn main() {
    println!("cargo:rustc-check-cfg=cfg(plurx_dv_segment_probe)");
    println!("cargo:rerun-if-changed=../plurxd/build_support/m7_source.rs");
    let crate_dir = PathBuf::from(
        std::env::var_os("CARGO_MANIFEST_DIR").expect("Cargo always sets CARGO_MANIFEST_DIR"),
    );
    let lines = m7_source::cargo_directives(&crate_dir)
        .unwrap_or_else(|err| panic!("hashing the M7 sources: {err}"));
    for line in lines {
        println!("{line}");
    }
}
