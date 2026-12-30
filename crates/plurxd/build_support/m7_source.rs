//! The M7 source identity: SHA-256 over the source files whose code decides
//! what an M7 evaluation of a title concludes.
//!
//! A settled title's M7 outcome is recorded under the identity that produced
//! it, and the idle reopen sweep re-evaluates an `unsupported` title when the
//! identity changes, so a fix to M7 reaches the titles an older M7 refused
//! without anyone bumping a version by hand. Hashing source is conservative
//! by design: a comment edit also changes it, and costs one re-evaluation of
//! the refused titles. What it misses (a behaviour change outside these files)
//! is what the administrator's "Re-evaluate M7" action is for.
//!
//! The file set, relative to the workspace root (test files excluded: names
//! ending `_tests.rs`, `tests.rs`, and anything under a `tests/` directory):
//!
//! - `crates/plurxd/src/source_probe/m7_*.rs` and every `m7_*/` subdirectory
//! - `crates/plurx-core/src/transcode/dv_processing/source_mastering.rs`
//! - `crates/plurx-core/src/transcode/dv_m7_*.rs` and every `dv_m7_*/`
//!   subdirectory (including `dv_m7_scoring/`)
//! - `crates/plurx-core/src/store/dv_m7_*.rs`
//!
//! The digest is SHA-256 over the domain `plurx-m7-source-v1`, then each file
//! in byte order of its relative path as (path, contents), every part
//! prefixed with its length as a big-endian u64.
//!
//! The paths above are *logical* keys, not locations: they are part of every
//! settled title's identity, so moving a module to another crate must not
//! change them. [`LAYOUT`] says where each one is on disk; a move changes only
//! its `physical` side. Every crate whose code reads `PLURX_M7_SOURCE_SHA256`
//! stamps it from its own build script with [`cargo_directives`].
//! `build_inputs_tests.rs` holds the move invariants.

use sha2::{Digest, Sha256};
use std::{
    io,
    path::{Path, PathBuf},
};

pub const DOMAIN: &[u8] = b"plurx-m7-source-v1";

/// The compile-time variable the M7 source digest is stamped into.
pub const ENV: &str = "PLURX_M7_SOURCE_SHA256";

/// One M7 input: the workspace-relative path the digest keys it under, and
/// the workspace-relative path it is read from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Home {
    pub logical: &'static str,
    pub physical: &'static str,
}

/// Where the M7 inputs are.
#[derive(Debug, PartialEq, Eq)]
pub struct Layout {
    /// Directories whose `prefix*` entries (files `prefix*.rs`, and
    /// directories `prefix*`, walked whole) belong to M7.
    pub prefixed: &'static [(Home, &'static str)],
    /// Single files that belong to M7.
    pub files: &'static [Home],
}

/// The M7 inputs of this checkout.
pub const LAYOUT: Layout = Layout {
    prefixed: &[
        (
            Home {
                logical: "crates/plurxd/src/source_probe",
                physical: "crates/plurxd-media-core/src/source_probe",
            },
            "m7_",
        ),
        (
            Home {
                logical: "crates/plurx-core/src/transcode",
                physical: "crates/plurx-core/src/transcode",
            },
            "dv_m7_",
        ),
        (
            Home {
                logical: "crates/plurx-core/src/store",
                physical: "crates/plurx-core/src/store",
            },
            "dv_m7_",
        ),
    ],
    files: &[Home {
        logical: "crates/plurx-core/src/transcode/dv_processing/source_mastering.rs",
        physical: "crates/plurx-core/src/transcode/dv_processing/source_mastering.rs",
    }],
};

/// What [`m7_source_digest`] read: the digest, and every file and directory
/// it walked, for `cargo:rerun-if-changed`.
pub struct M7Source {
    pub sha256: String,
    pub watched: Vec<PathBuf>,
}

fn is_test_file(name: &str) -> bool {
    name == "tests.rs" || name.ends_with("_tests.rs")
}

/// The logical key of `path`, found under the physical directory `base`
/// whose logical path is `logical`.
fn key(logical: &str, base: &Path, path: &Path) -> io::Result<String> {
    let rel = path
        .strip_prefix(base)
        .map_err(|_| io::Error::other("M7 source outside its home"))?;
    let mut key = logical.to_owned();
    for part in rel.components() {
        let part = part
            .as_os_str()
            .to_str()
            .ok_or_else(|| io::Error::other("M7 source path is not UTF-8"))?;
        key.push('/');
        key.push_str(part);
    }
    Ok(key)
}

fn walk(
    home: (&str, &Path),
    dir: &Path,
    files: &mut Vec<(String, PathBuf)>,
    watched: &mut Vec<PathBuf>,
) -> io::Result<()> {
    watched.push(dir.to_path_buf());
    let mut entries = std::fs::read_dir(dir)?.collect::<io::Result<Vec<_>>>()?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let path = entry.path();
        let name = entry.file_name();
        let name = name
            .to_str()
            .ok_or_else(|| io::Error::other("M7 source name is not UTF-8"))?;
        if entry.file_type()?.is_dir() {
            if name != "tests" {
                walk(home, &path, files, watched)?;
            }
        } else if name.ends_with(".rs") && !is_test_file(name) {
            files.push((key(home.0, home.1, &path)?, path));
        }
    }
    Ok(())
}

/// The M7 source digest of the workspace at `root`.
pub fn m7_source_digest(root: &Path) -> io::Result<M7Source> {
    m7_source_digest_in(root, &LAYOUT)
}

/// The M7 source digest of the workspace at `root`, its inputs placed as
/// `layout` says.
pub fn m7_source_digest_in(root: &Path, layout: &Layout) -> io::Result<M7Source> {
    let mut files = Vec::new();
    let mut watched = Vec::new();
    for (home, prefix) in layout.prefixed {
        let dir = root.join(home.physical);
        watched.push(dir.clone());
        let mut entries = std::fs::read_dir(&dir)?.collect::<io::Result<Vec<_>>>()?;
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let path = entry.path();
            let name = entry.file_name();
            let Some(name) = name.to_str().filter(|name| name.starts_with(prefix)) else {
                continue;
            };
            if entry.file_type()?.is_dir() {
                walk((home.logical, &dir), &path, &mut files, &mut watched)?;
            } else if name.ends_with(".rs") && !is_test_file(name) {
                files.push((key(home.logical, &dir, &path)?, path));
            }
        }
    }
    for file in layout.files {
        files.push((file.logical.to_owned(), root.join(file.physical)));
    }
    files.sort_by(|left, right| left.0.cmp(&right.0));
    files.dedup_by(|left, right| left.0 == right.0);
    if files.is_empty() {
        return Err(io::Error::other("no M7 sources found"));
    }
    let mut hash = Sha256::new();
    let mut part = |bytes: &[u8]| {
        hash.update((bytes.len() as u64).to_be_bytes());
        hash.update(bytes);
    };
    part(DOMAIN);
    for (rel, path) in &files {
        part(rel.as_bytes());
        part(&std::fs::read(path)?);
        watched.push(path.clone());
    }
    Ok(M7Source {
        sha256: hex(&hash.finalize()),
        watched,
    })
}

/// Keep Cargo's watch paths relative to the member, including both parent
/// components, so they retain the same spelling across the split.
fn workspace_root(crate_dir: &Path) -> PathBuf {
    crate_dir.join("..").join("..")
}

/// The `cargo:` lines a build script prints to stamp [`ENV`] into the crate
/// at `crate_dir`, a workspace member two levels below the workspace root.
/// The sources are this workspace's own, so an error is a broken checkout.
pub fn cargo_directives(crate_dir: &Path) -> io::Result<Vec<String>> {
    let source = m7_source_digest(&workspace_root(crate_dir))?;
    let mut lines = source
        .watched
        .iter()
        .map(|path| format!("cargo:rerun-if-changed={}", path.display()))
        .collect::<Vec<_>>();
    lines.push(format!("cargo:rustc-env={ENV}={}", source.sha256));
    Ok(lines)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
#[path = "build_inputs_tests.rs"]
mod build_inputs_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// Where [`LAYOUT`] keeps the input logically at `rel`.
    fn place(rel: &str) -> String {
        let homes = LAYOUT.prefixed.iter().map(|(home, _)| home);
        for home in homes.chain(LAYOUT.files) {
            if let Some(rest) = rel.strip_prefix(home.logical) {
                return format!("{}{rest}", home.physical);
            }
        }
        rel.to_owned()
    }

    fn write(root: &Path, rel: &str, body: &str) {
        let path = root.join(place(rel));
        std::fs::create_dir_all(path.parent().expect("parent")).expect("directory");
        std::fs::write(path, body).expect("write");
    }

    fn fixture() -> tempfile::TempDir {
        let root = tempfile::tempdir().expect("temporary workspace");
        for rel in [
            "crates/plurxd/src/source_probe/m7_title.rs",
            "crates/plurxd/src/source_probe/m7_title/recovery.rs",
            "crates/plurxd/src/source_probe/title_work.rs",
            "crates/plurx-core/src/transcode/dv_processing/source_mastering.rs",
            "crates/plurx-core/src/transcode/dv_m7_scoring.rs",
            "crates/plurx-core/src/transcode/dv_m7_scoring/capture.rs",
            "crates/plurx-core/src/store/dv_m7_outcomes.rs",
            "crates/plurx-core/src/store/dv_title_jobs.rs",
            // Tests never move the identity.
            "crates/plurxd/src/source_probe/m7_title_tests.rs",
            "crates/plurx-core/src/transcode/dv_m7_scoring/tests.rs",
            "crates/plurx-core/src/transcode/dv_m7_scoring/tests/case.rs",
        ] {
            write(root.path(), rel, rel);
        }
        root
    }

    #[test]
    fn the_m7_source_digest_moves_with_exactly_its_listed_files() {
        let root = fixture();
        let base = m7_source_digest(root.path()).expect("digest");
        assert_eq!(base.sha256.len(), 64);
        assert!(base.sha256.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(
            m7_source_digest(root.path()).expect("again").sha256,
            base.sha256,
            "deterministic"
        );
        assert!(base.watched.contains(
            &root
                .path()
                .join(place("crates/plurxd/src/source_probe/m7_title"))
        ));
        for (rel, moves) in [
            ("crates/plurxd/src/source_probe/m7_title.rs", true),
            ("crates/plurxd/src/source_probe/m7_title/recovery.rs", true),
            (
                "crates/plurx-core/src/transcode/dv_processing/source_mastering.rs",
                true,
            ),
            (
                "crates/plurx-core/src/transcode/dv_m7_scoring/capture.rs",
                true,
            ),
            ("crates/plurx-core/src/store/dv_m7_outcomes.rs", true),
            ("crates/plurxd/src/source_probe/title_work.rs", false),
            ("crates/plurx-core/src/store/dv_title_jobs.rs", false),
            ("crates/plurxd/src/source_probe/m7_title_tests.rs", false),
            (
                "crates/plurx-core/src/transcode/dv_m7_scoring/tests.rs",
                false,
            ),
            (
                "crates/plurx-core/src/transcode/dv_m7_scoring/tests/case.rs",
                false,
            ),
        ] {
            let root = fixture();
            write(root.path(), rel, "changed");
            let changed = m7_source_digest(root.path()).expect("digest").sha256;
            assert_eq!(changed != base.sha256, moves, "{rel}");
        }
        // A new M7 file moves it too.
        let root = fixture();
        write(
            root.path(),
            "crates/plurxd/src/source_probe/m7_new.rs",
            "new",
        );
        assert_ne!(
            m7_source_digest(root.path()).expect("digest").sha256,
            base.sha256
        );
    }
}
