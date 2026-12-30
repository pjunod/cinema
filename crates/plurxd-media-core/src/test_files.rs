/// Create an executable test fixture (a script standing in for FFmpeg, a
/// tool, a probe) that this process can execute at once.
///
/// Writing it here with `std::fs::write` and then executing it races every
/// other test thread: a child forked anywhere in this process while the write
/// descriptor is open inherits it, and until that child reaches `exec` (which
/// closes it, being close-on-exec) the kernel refuses to execute the file with
/// `ETXTBSY` ("Text file busy"). On a loaded runner that window is long enough
/// to hit. So this process never opens the file for writing at all: a `/bin/sh`
/// child writes it and sets its mode, and the only writable descriptor lives
/// and dies in that child's process tree before this returns.
#[cfg(all(test, unix))]
pub(crate) fn write_test_executable(
    path: impl AsRef<std::path::Path>,
    contents: impl AsRef<[u8]>,
    mode: u32,
) {
    use std::io::Write;

    let path = path.as_ref();
    let mut writer = std::process::Command::new("/bin/sh")
        .arg("-c")
        .arg("cat > \"$1\" && chmod \"$2\" \"$1\"")
        .arg("write_test_executable")
        .arg(path)
        .arg(format!("{mode:o}"))
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap_or_else(|error| panic!("spawn a writer for {}: {error}", path.display()));
    writer
        .stdin
        .take()
        .expect("writer stdin")
        .write_all(contents.as_ref())
        .unwrap_or_else(|error| panic!("write {}: {error}", path.display()));
    let output = writer
        .wait_with_output()
        .unwrap_or_else(|error| panic!("wait for the writer of {}: {error}", path.display()));
    assert!(
        output.status.success(),
        "writing {} failed: {}",
        path.display(),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[cfg(test)]
pub(crate) fn test_temp_path(name: impl AsRef<std::path::Path>) -> std::path::PathBuf {
    std::fs::canonicalize(std::env::temp_dir())
        .expect("canonical system temporary directory")
        .join(name)
}
