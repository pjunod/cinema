//! Native online backups share the running Store's operation ownership.
use super::*;

impl SqliteStore {
    /// Capture this Store's database while retaining its real lifetime guard.
    /// The separate SQLite online-backup reader is drained by `close`, even
    /// after cancellation of the async backup waiter. A closed Store cannot
    /// reopen its old database path through the backup provider.
    pub async fn build_native_backup(
        &self,
        destination: PathBuf,
        identity: crate::storage::LocalIdentity,
        credential_key_path: PathBuf,
        credential_key_id: String,
        binary_version: String,
    ) -> Result<(PathBuf, crate::storage::backup::NativeBackupManifest), StoreError> {
        let source = self.path.as_deref().cloned().ok_or_else(|| {
            StoreError::Task("native backup requires a file-backed SQLite Store".into())
        })?;
        let operation = self.lifecycle.admit()?;
        let owner = Arc::clone(&self.conn);
        tokio::task::spawn_blocking(move || {
            let _owner = owner;
            let _operation = operation;
            crate::storage::backup::build_native_backup_artifact(
                &source,
                &destination,
                &identity,
                &credential_key_path,
                &credential_key_id,
                &binary_version,
            )
        })
        .await
        .map_err(|error| StoreError::Task(format!("joining native backup owner: {error}")))?
    }
}

#[cfg(test)]
mod tests {
    use crate::secrets::CREDENTIAL_KEY_FILENAME;

    #[tokio::test]
    async fn native_backup_from_the_running_store_verifies_and_refuses_after_close() {
        let root = tempfile::tempdir().expect("native root");
        let destination = tempfile::tempdir().expect("backup destination");
        let key = root.path().join(CREDENTIAL_KEY_FILENAME);
        let handle = crate::storage::open_native_store_at(root.path(), &key)
            .await
            .expect("native boot");
        let (archive, manifest) = handle
            .sqlite
            .build_native_backup(
                destination.path().to_path_buf(),
                handle.identity.clone(),
                key.clone(),
                handle.credential_key.id().to_owned(),
                "fixture".into(),
            )
            .await
            .expect("online backup");
        assert_eq!(
            crate::storage::backup::verify_native_backup_artifact(&archive).expect("verify"),
            manifest
        );
        assert!(handle
            .sqlite
            .build_native_backup(
                root.path().join("missing-destination"),
                handle.identity.clone(),
                key.clone(),
                handle.credential_key.id().to_owned(),
                "fixture".into(),
            )
            .await
            .is_err());
        handle.sqlite.close().await.expect("close");
        assert!(handle
            .sqlite
            .build_native_backup(
                destination.path().to_path_buf(),
                handle.identity.clone(),
                key,
                handle.credential_key.id().to_owned(),
                "fixture".into(),
            )
            .await
            .is_err());
    }
}
