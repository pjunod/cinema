//! The macOS source-parser compile must stay inside its cold-compile budget in
//! development builds too.
//!
//! FFprobe identity discovery compiles the packaged parser with Cranelift
//! under `COLD_PARSER_COMPILE_DEADLINE`. Unoptimized, that compile took 43-49 s
//! against a 30 s budget, so every development and QA plurxd ran without a
//! bound FFprobe identity and refused candidate-bound encodes with
//! `candidate_geometry_unavailable: no bound FFprobe identity`. The workspace
//! therefore optimizes every crate that runs inside `Module::new` in the dev
//! profile. A wasmtime upgrade that adds or renames such a crate must extend
//! that list; this test fails until it does.

use std::collections::BTreeSet;
use std::path::PathBuf;

/// Lockfile packages that never run inside the parser compile: code
/// generators and macros that run at build time, the interpreter and the
/// text-format tooling.
const NOT_IN_COMPILE_PATH: &[&str] = &[
    "cranelift-assembler-x64-meta",
    "cranelift-codegen-meta",
    "cranelift-codegen-shared",
    "cranelift-isle",
    "cranelift-srcgen",
    "pulley-interpreter",
    "pulley-macros",
    "wasmtime-internal-component-util",
    "wasmtime-internal-core",
    "wasmtime-internal-fiber",
    "wasmtime-internal-jit-debug",
    "wasmtime-internal-jit-icache-coherence",
    "wasmtime-internal-unwinder",
    "wasmtime-internal-versioned-export-macros",
];

/// Non-prefixed crates the compile spends its time in.
const EXTRA_COMPILE_PATH: &[&str] = &["gimli", "regalloc2", "wasmparser"];

fn workspace_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("workspace root")
}

fn read_toml(name: &str) -> toml::Table {
    let path = workspace_root().join(name);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|error| panic!("read {}: {error}", path.display()))
        .parse()
        .unwrap_or_else(|error| panic!("parse {}: {error}", path.display()))
}

fn parser_compile_crates() -> BTreeSet<String> {
    let lock = read_toml("Cargo.lock");
    let packages = lock
        .get("package")
        .and_then(toml::Value::as_array)
        .expect("Cargo.lock packages");
    let crates: BTreeSet<String> = packages
        .iter()
        .filter_map(|package| package.get("name").and_then(toml::Value::as_str))
        .filter(|name| {
            name.starts_with("cranelift-")
                || *name == "wasmtime"
                || name.starts_with("wasmtime-")
                || EXTRA_COMPILE_PATH.contains(name)
        })
        .filter(|name| !NOT_IN_COMPILE_PATH.contains(name))
        .map(str::to_owned)
        .collect();
    assert!(
        crates.contains("cranelift-codegen") && crates.contains("wasmtime"),
        "the parser compiler is no longer in Cargo.lock; revisit this test: {crates:?}"
    );
    crates
}

#[test]
fn every_parser_compile_crate_is_optimized_in_the_dev_profile() {
    let manifest = read_toml("Cargo.toml");
    let overrides = manifest
        .get("profile")
        .and_then(|profile| profile.get("dev"))
        .and_then(|dev| dev.get("package"))
        .and_then(toml::Value::as_table)
        .expect("[profile.dev.package] overrides");
    let unoptimized: Vec<String> = parser_compile_crates()
        .into_iter()
        .filter(|name| {
            overrides
                .get(name)
                .and_then(|package| package.get("opt-level"))
                .and_then(toml::Value::as_integer)
                != Some(3)
        })
        .collect();
    assert!(
        unoptimized.is_empty(),
        "add `[profile.dev.package.<name>] opt-level = 3` to the workspace Cargo.toml \
         for {unoptimized:?}, or list a crate in NOT_IN_COMPILE_PATH if it never runs \
         inside the macOS parser compile"
    );
}
