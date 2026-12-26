//! Not part of `test_files.rs`: other crates compile that file by path and
//! would have this helper unused.

/// Run one test of this binary again, alone, in a process that has no usable
/// system temporary directory: the shipped `deploy/plurxd.service` makes `/tmp`
/// read-only. `TMPDIR` names a directory that does not exist rather than an
/// unwritable one, because a runner's root ignores directory modes.
///
/// Returns the scratch directory when called in that process, and `None` in
/// the original one after the isolated run passed.
pub(crate) fn without_system_temp(test: &str) -> Option<std::path::PathBuf> {
    const ROOT: &str = "PLURX_TEST_WITHOUT_SYSTEM_TEMP";
    if let Some(root) = std::env::var_os(ROOT) {
        assert!(
            tempfile::tempdir().is_err(),
            "the isolated run must not have a system temporary directory"
        );
        return Some(root.into());
    }
    let root = crate::test_tempdir().expect("isolated test root");
    let child = std::process::Command::new(std::env::current_exe().expect("test executable"))
        .args(["--exact", test, "--nocapture"])
        .env(ROOT, root.path())
        .env("TMPDIR", root.path().join("no-system-temp"))
        .output()
        .expect("isolated test run");
    let stdout = String::from_utf8_lossy(&child.stdout);
    assert!(
        child.status.success() && stdout.contains("1 passed"),
        "{stdout}\n{}",
        String::from_utf8_lossy(&child.stderr)
    );
    None
}
