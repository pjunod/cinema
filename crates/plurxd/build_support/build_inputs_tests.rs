//! M7 identity and Cargo watches across crate moves. Workspace source
//! scans run in tests/validation/test_m7_build_inputs.py.

use super::*;

/// The logical homes of the M7 inputs (`plurx-m7-source-v1`). Changing one
/// changes every settled title's identity, so these never follow a move.
const V1_PREFIXED: &[(&str, &str)] = &[
    ("crates/plurxd/src/source_probe", "m7_"),
    ("crates/plurx-core/src/transcode", "dv_m7_"),
    ("crates/plurx-core/src/store", "dv_m7_"),
];
const V1_FILES: &[&str] = &["crates/plurx-core/src/transcode/dv_processing/source_mastering.rs"];

const fn stays(path: &'static str) -> Home {
    Home {
        logical: path,
        physical: path,
    }
}

const CORE_PREFIXED: [(Home, &str); 2] = [
    (stays("crates/plurx-core/src/transcode"), "dv_m7_"),
    (stays("crates/plurx-core/src/store"), "dv_m7_"),
];
const CORE_FILES: &[Home] = &[stays(
    "crates/plurx-core/src/transcode/dv_processing/source_mastering.rs",
)];

const DAEMON_PROBE: &str = "crates/plurxd/src/source_probe";

/// `source_probe` in the daemon crate.
const IN_PLURXD: Layout = Layout {
    prefixed: &[
        (stays(DAEMON_PROBE), "m7_"),
        CORE_PREFIXED[0],
        CORE_PREFIXED[1],
    ],
    files: CORE_FILES,
};

// This placement exists only in a temporary workspace. Keep the synthetic
// crate name separate from the paths the registry checks in this checkout.
const MEDIA_CORE_PROBE: &str = concat!("crates/", "plurxd-media-core/src/source_probe");

/// `source_probe` in plurxd-media-core, under its unchanged logical key.
const IN_MEDIA_CORE: Layout = Layout {
    prefixed: &[
        (
            Home {
                logical: DAEMON_PROBE,
                physical: MEDIA_CORE_PROBE,
            },
            "m7_",
        ),
        CORE_PREFIXED[0],
        CORE_PREFIXED[1],
    ],
    files: CORE_FILES,
};

/// The mistake the logical keys exist to prevent: keying moved files by
/// where they are now.
const IN_MEDIA_CORE_BY_LOCATION: Layout = Layout {
    prefixed: &[
        (stays(MEDIA_CORE_PROBE), "m7_"),
        CORE_PREFIXED[0],
        CORE_PREFIXED[1],
    ],
    files: CORE_FILES,
};

fn workspace() -> PathBuf {
    workspace_root(Path::new(env!("CARGO_MANIFEST_DIR")))
}

fn write(root: &Path, rel: &str, body: &str) {
    let path = root.join(rel);
    std::fs::create_dir_all(path.parent().expect("parent")).expect("directory");
    std::fs::write(path, body).expect("write");
}

/// The same M7 tree as `tests::fixture`, `source_probe` placed under
/// `probe_dir`. Bodies name the logical path, so both placements hold
/// identical bytes.
fn fixture(probe_dir: &str) -> tempfile::TempDir {
    let root = tempfile::tempdir().expect("temporary workspace");
    for (dir, rel) in [
        ("probe", "m7_title.rs"),
        ("probe", "m7_title/recovery.rs"),
        ("probe", "title_work.rs"),
        ("probe", "m7_title_tests.rs"),
        ("probe", "m7_title/tests/case.rs"),
        ("core", "transcode/dv_processing/source_mastering.rs"),
        ("core", "transcode/dv_m7_scoring.rs"),
        ("core", "transcode/dv_m7_scoring/capture.rs"),
        ("core", "transcode/dv_m7_scoring/tests.rs"),
        ("core", "store/dv_m7_outcomes.rs"),
        ("core", "store/dv_title_jobs.rs"),
    ] {
        let (logical, physical) = match dir {
            "probe" => (
                format!("{DAEMON_PROBE}/{rel}"),
                format!("{probe_dir}/{rel}"),
            ),
            _ => {
                let path = format!("crates/plurx-core/src/{rel}");
                (path.clone(), path)
            }
        };
        write(root.path(), &physical, &logical);
    }
    root
}

#[test]
fn the_live_layout_keys_the_v1_logical_paths() {
    let prefixed = LAYOUT
        .prefixed
        .iter()
        .map(|(home, prefix)| (home.logical, *prefix))
        .collect::<Vec<_>>();
    assert_eq!(prefixed, V1_PREFIXED, "logical M7 directories");
    let files = LAYOUT
        .files
        .iter()
        .map(|home| home.logical)
        .collect::<Vec<_>>();
    assert_eq!(files, V1_FILES, "logical M7 files");
    assert!(
        LAYOUT == IN_PLURXD || LAYOUT == IN_MEDIA_CORE,
        "LAYOUT is a known placement of the M7 inputs: {LAYOUT:?}"
    );
}

#[test]
fn moving_source_probe_keeps_the_m7_digest() {
    let before = fixture(DAEMON_PROBE);
    let after = fixture(MEDIA_CORE_PROBE);
    let base = m7_source_digest_in(before.path(), &IN_PLURXD).expect("before");
    let moved = m7_source_digest_in(after.path(), &IN_MEDIA_CORE).expect("after");
    assert_eq!(moved.sha256, base.sha256, "the move keeps the identity");
    assert_ne!(
        m7_source_digest_in(after.path(), &IN_MEDIA_CORE_BY_LOCATION)
            .expect("by location")
            .sha256,
        base.sha256,
        "keying by location would reopen every settled title"
    );
    // The moved home is what cargo watches, including the directory a new
    // `m7_*` file would appear in.
    let probe = after.path().join(MEDIA_CORE_PROBE);
    assert!(moved.watched.contains(&probe));
    assert!(moved.watched.contains(&probe.join("m7_title")));
    assert!(moved.watched.contains(&probe.join("m7_title.rs")));
    assert!(!moved
        .watched
        .iter()
        .any(|path| path.starts_with(after.path().join("crates/plurxd/src"))));
    // In its new home the file set is still exactly the listed one.
    for (rel, moves) in [
        ("m7_title.rs", true),
        ("m7_title/recovery.rs", true),
        ("m7_new.rs", true),
        ("title_work.rs", false),
        ("m7_title_tests.rs", false),
        ("m7_title/tests/case.rs", false),
    ] {
        let root = fixture(MEDIA_CORE_PROBE);
        write(root.path(), &format!("{MEDIA_CORE_PROBE}/{rel}"), "changed");
        let changed = m7_source_digest_in(root.path(), &IN_MEDIA_CORE)
            .expect("digest")
            .sha256;
        assert_eq!(changed != base.sha256, moves, "{rel}");
    }
}

fn copy_tree(from: &Path, to: &Path) {
    if from.is_dir() {
        std::fs::create_dir_all(to).expect("directory");
        for entry in std::fs::read_dir(from).expect("read directory") {
            let entry = entry.expect("entry");
            copy_tree(&entry.path(), &to.join(entry.file_name()));
        }
    } else {
        std::fs::create_dir_all(to.parent().expect("parent")).expect("directory");
        std::fs::copy(from, to).expect("copy");
    }
}

/// Copies this checkout's M7 inputs (test files included) from `from`'s
/// placement into `to`'s.
fn replace(root: &Path, from: &Layout, to: &Layout, into: &Path) {
    for ((source, prefix), (target, _)) in from.prefixed.iter().zip(to.prefixed) {
        for entry in std::fs::read_dir(root.join(source.physical)).expect("M7 home") {
            let entry = entry.expect("entry");
            let name = entry.file_name();
            if name.to_str().is_some_and(|name| name.starts_with(prefix)) {
                copy_tree(&entry.path(), &into.join(target.physical).join(&name));
            }
        }
    }
    for (source, target) in from.files.iter().zip(to.files) {
        copy_tree(&root.join(source.physical), &into.join(target.physical));
    }
}

#[test]
fn this_checkouts_m7_digest_survives_the_media_core_move() {
    let root = workspace();
    let live = m7_source_digest(&root).expect("this checkout's M7 digest");
    let other = if LAYOUT == IN_PLURXD {
        &IN_MEDIA_CORE
    } else {
        &IN_PLURXD
    };
    let copy = tempfile::tempdir().expect("temporary workspace");
    replace(&root, &LAYOUT, other, copy.path());
    assert_eq!(
        m7_source_digest_in(copy.path(), other)
            .expect("moved copy")
            .sha256,
        live.sha256,
        "the same M7 sources in the other crate give the same identity"
    );
    // The stamp this crate was built with, when it is the crate that stamps.
    if let Some(stamped) = option_env!("PLURX_M7_SOURCE_SHA256") {
        assert_eq!(stamped, live.sha256, "the stamped M7 digest is this one");
    }
    let lines = cargo_directives(Path::new(env!("CARGO_MANIFEST_DIR"))).expect("directives");
    assert_eq!(
        lines.last(),
        Some(&format!("cargo:rustc-env={ENV}={}", live.sha256))
    );
    for path in &live.watched {
        assert!(
            lines.contains(&format!("cargo:rerun-if-changed={}", path.display())),
            "{} is watched",
            path.display()
        );
    }
}
