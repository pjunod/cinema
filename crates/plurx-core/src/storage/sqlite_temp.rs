//! Where SQLite puts its temporary files.
//!
//! SQLite spills statement journals, sorts and table rebuilds to files in the
//! first writable directory of `SQLITE_TMPDIR`, `TMPDIR`, `/var/tmp`,
//! `/usr/tmp`, `/tmp` and the working directory. Under the shipped systemd unit
//! (`ProtectSystem=strict`) none of them is writable, and the statement fails
//! with a bare "disk I/O error". Where one is writable it can still be a small
//! memory-backed mount that a large database's migration fills. The data
//! directory is the one place the daemon always owns, on the database's disk.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// Direct this process's SQLite temporary files to `data_dir`, for every
/// connection of both storage backends. Call it before opening a store.
///
/// A usable `SQLITE_TMPDIR` still wins. A directory SQLite refuses is logged
/// and passed over, never fatal: the store may not need a temporary file.
pub fn use_data_dir_for_sqlite_temp(data_dir: &Path) {
    configure(data_dir, std::env::var_os("SQLITE_TMPDIR"));
}

fn configure(data_dir: &Path, operator: Option<OsString>) {
    let operator = operator
        .filter(|directory| !directory.is_empty())
        .map(PathBuf::from);
    for directory in operator.as_deref().into_iter().chain([data_dir]) {
        match name_directory(directory) {
            Ok(()) => return,
            Err(error) => tracing::warn!(
                directory = %directory.display(),
                %error,
                "SQLite cannot keep temporary files in this directory"
            ),
        }
    }
}

fn name_directory(directory: &Path) -> rusqlite::Result<()> {
    let path = directory
        .to_str()
        .ok_or_else(|| rusqlite::Error::InvalidPath(directory.to_owned()))?;
    // The setting is process-wide in SQLite; the connection only carries it.
    rusqlite::Connection::open_in_memory()?.pragma_update(None, "temp_store_directory", path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn configured() -> Option<String> {
        rusqlite::Connection::open_in_memory()
            .expect("probe connection")
            .query_row("PRAGMA temp_store_directory", [], |row| row.get(0))
            .ok()
    }

    // One test, because the setting belongs to the whole process.
    #[test]
    fn temporary_files_open_in_the_data_directory_unless_the_operator_chose() {
        let root = tempfile::tempdir().expect("data directory");
        let data_dir = root.path().join("operator's data");
        std::fs::create_dir(&data_dir).expect("quoted data directory");
        let chosen = root.path().join("chosen");
        std::fs::create_dir(&chosen).expect("operator directory");
        configure(&data_dir, Some(chosen.clone().into()));
        assert_eq!(configured().as_deref(), chosen.to_str());

        configure(&data_dir, Some(root.path().join("missing").into()));
        assert_eq!(configured().as_deref(), data_dir.to_str());

        configure(&chosen, None);
        configure(&data_dir, Some(OsString::new()));
        assert_eq!(configured().as_deref(), data_dir.to_str());

        // SQLite unlinks the file as it opens it, so look for the descriptor.
        #[cfg(target_os = "linux")]
        {
            let connection = rusqlite::Connection::open_in_memory().expect("connection");
            connection
                .execute_batch(
                    "PRAGMA temp_store = FILE;
                     PRAGMA temp.cache_size = 1;
                     CREATE TEMP TABLE spill (value BLOB);
                     WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < 500)
                     INSERT INTO spill SELECT randomblob(4000) FROM n;",
                )
                .expect("spill to a file");
            let canonical = data_dir.canonicalize().expect("canonical directory");
            assert!(std::fs::read_dir("/proc/self/fd")
                .expect("descriptors")
                .filter_map(|entry| std::fs::read_link(entry.ok()?.path()).ok())
                .any(|target| target.starts_with(&canonical)));
        }

        configure(&data_dir.join("missing"), None);
        assert_eq!(configured().as_deref(), data_dir.to_str());
    }
}
