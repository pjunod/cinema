use super::*;

async fn native_root() -> (tempfile::TempDir, crate::storage::NativeStoreHandle) {
    let root = tempfile::tempdir().expect("native storage fixture");
    let key = root.path().join(CREDENTIAL_KEY_FILENAME);
    let handle = crate::storage::open_native_store_at(root.path(), &key)
        .await
        .expect("native storage fixture");
    (root, handle)
}

fn backup_of(
    root: &Path,
    destination: &Path,
    handle: &crate::storage::NativeStoreHandle,
) -> (PathBuf, NativeBackupManifest) {
    build_native_backup_artifact(
        &root.join(DATABASE_FILENAME),
        destination,
        &handle.identity,
        &root.join(CREDENTIAL_KEY_FILENAME),
        handle.credential_key.id(),
        "fixture",
    )
    .expect("native backup fixture")
}

async fn archive_fixture() -> (tempfile::TempDir, tempfile::TempDir, PathBuf, LocalIdentity) {
    let (root, handle) = native_root().await;
    let destination = tempfile::tempdir().expect("native storage fixture");
    let (archive, _) = backup_of(root.path(), destination.path(), &handle);
    let identity = handle.identity.clone();
    drop(handle);
    (root, destination, archive, identity)
}

fn scalar<T: rusqlite::types::FromSql>(connection: &Connection, sql: &str) -> T {
    connection
        .query_row(sql, [], |row| row.get(0))
        .expect("restored image read")
}

#[tokio::test]
async fn native_restore_fences_sharing_credentials_a_backup_predates_revoking() {
    let (source, handle) = native_root().await;
    let backups = tempfile::tempdir().expect("native storage fixture");
    // A second writer on the live WAL database, as the daemon's own would be.
    let live = Connection::open(source.path().join(DATABASE_FILENAME)).expect("live writer");
    live.busy_timeout(Duration::from_secs(5))
        .expect("live writer");
    live.execute_batch(
        "INSERT INTO settings(key,value,updated_at) VALUES('sharing_enabled','true',1);
         INSERT INTO sharing_invitations(id,token_hash,library_ids_json,created_at_ms,expires_at_ms,state) VALUES('restore-invitation','invitation-hash','[]',1,9223372036854775807,'open');
         INSERT INTO sharing_exports VALUES('restore-grant','restore-invitation','recipient','Recipient','old-credential-hash',1,1,1,1,'active',2,1,1);",
    )
    .expect("live sharing state");
    let custody = "{\"version\":1,\"sealed\":false,\"slots\":[],\"highwater\":[]}";
    let incarnation = uuid::Uuid::new_v4().to_string();
    live.execute(
        "INSERT INTO sharing_ingress_custody VALUES('source',?1,?2,?3,1)",
        rusqlite::params![incarnation, "a".repeat(64), custody],
    )
    .expect("live ingress custody");
    let (archive, _) = backup_of(source.path(), backups.path(), &handle);
    // Revoked after the backup: the restored image cannot know that, so the
    // restore must retire every old sharing credential itself.
    live.execute(
        "UPDATE sharing_exports SET state='revoked' WHERE id='restore-grant'",
        [],
    )
    .expect("later revocation");
    let backup_boot = handle.source_authority.boot_id().to_string();
    drop(live);
    drop(handle);
    let restored_root = tempfile::tempdir().expect("native storage fixture");
    restore_native_backup_artifact(&archive, restored_root.path(), None)
        .await
        .expect("native restore");
    let restored =
        Connection::open(restored_root.path().join(DATABASE_FILENAME)).expect("restored image");
    assert_eq!(
        scalar::<String>(
            &restored,
            "SELECT value FROM settings WHERE key='sharing_enabled'"
        ),
        "false"
    );
    assert_eq!(
        scalar::<String>(
            &restored,
            "SELECT state FROM sharing_exports WHERE id='restore-grant'"
        ),
        "revoked"
    );
    assert_eq!(
        scalar::<String>(
            &restored,
            "SELECT state FROM sharing_invitations WHERE id='restore-invitation'"
        ),
        "cancelled"
    );
    assert_eq!(
        scalar::<i64>(&restored, "SELECT count(*) FROM sharing_identity"),
        0
    );
    assert_eq!(
        restored
            .query_row(
                "SELECT custody_json FROM sharing_ingress_custody WHERE incarnation_id=?1",
                [incarnation],
                |row| row.get::<_, String>(0)
            )
            .expect("retained custody"),
        custody,
        "restore cannot fabricate closure or discard accepted-driver custody"
    );
    assert_eq!(
        scalar::<i64>(
            &restored,
            "SELECT count(*) FROM sharing_purpose_census_intents"
        ),
        0,
        "native restore retains an empty shared census table"
    );
    assert_eq!(
        scalar::<String>(
            &restored,
            "SELECT state FROM sharing_purpose_key_installation"
        ),
        "restore_pending"
    );
    assert_eq!(
        scalar::<String>(
            &restored,
            "SELECT boot_id FROM sharing_source_local_authority"
        ),
        backup_boot
    );
    assert_eq!(
        scalar::<i64>(
            &restored,
            "SELECT count(*) FROM sharing_source_local_authority a JOIN storage_identity s ON a.generation=s.generation"
        ),
        0,
        "the restored storage generation fences the copied boot before native open"
    );
    drop(restored);
    let reopened = crate::storage::open_native_store_at(
        restored_root.path(),
        &restored_root.path().join(CREDENTIAL_KEY_FILENAME),
    )
    .await
    .expect("boot with renewed Source authority");
    assert_ne!(reopened.source_authority.boot_id().to_string(), backup_boot);
    let restored =
        Connection::open(restored_root.path().join(DATABASE_FILENAME)).expect("reopened image");
    assert_eq!(
        scalar::<String>(
            &restored,
            "SELECT state FROM sharing_purpose_key_installation"
        ),
        "ready"
    );
    assert_eq!(
        scalar::<String>(
            &restored,
            "SELECT value FROM settings WHERE key='sharing_enabled'"
        ),
        "false"
    );
}

#[tokio::test]
async fn native_restore_resumes_after_database_copy_without_replacing_data() {
    let (_source, _backups, archive, identity) = archive_fixture().await;
    let root = tempfile::tempdir().expect("native storage fixture");
    RESTORE_CRASH.with(|point| point.set(Some(RestorePhase::DatabaseCopied)));
    assert!(restore_native_backup_artifact(&archive, root.path(), None)
        .await
        .is_err());
    let journal: RestoreJournal = mode::read_record(&root.path().join(mode::TRANSITION_FILENAME))
        .expect("native storage fixture")
        .expect("native storage fixture");
    let generation = journal.generation.expect("native storage fixture");
    // Native startup refuses an unfinished transition instead of bypassing it.
    assert!(crate::storage::open_native_store_at(
        root.path(),
        &root.path().join(CREDENTIAL_KEY_FILENAME)
    )
    .await
    .is_err());
    let restored = restore_native_backup_artifact(&archive, root.path(), None)
        .await
        .expect("native storage fixture");
    assert_eq!(restored.instance_id, identity.instance_id);
    assert_eq!(restored.storage_generation, generation);
    assert!(!root.path().join(mode::TRANSITION_FILENAME).exists());
}

/// Once the database is copied, startup validation may write to it (a schema
/// migration of an older image, for example). A resumed restore keeps those
/// writes instead of refusing forever on a stale content fingerprint.
#[tokio::test]
async fn native_restore_resumes_after_startup_validation_wrote_the_copied_database() {
    let (_source, _backups, archive, _identity) = archive_fixture().await;
    let root = tempfile::tempdir().expect("native storage fixture");
    RESTORE_CRASH.with(|point| point.set(Some(RestorePhase::DatabaseCopied)));
    assert!(restore_native_backup_artifact(&archive, root.path(), None)
        .await
        .is_err());
    let connection =
        Connection::open(root.path().join(DATABASE_FILENAME)).expect("native storage fixture");
    connection
        .execute(
            "INSERT INTO settings(key,value,updated_at) VALUES('restore.accepted','preserve',0)",
            [],
        )
        .expect("native storage fixture");
    drop(connection);
    restore_native_backup_artifact(&archive, root.path(), None)
        .await
        .expect("resumed restore keeps the restore's own database");
    let connection =
        Connection::open(root.path().join(DATABASE_FILENAME)).expect("native storage fixture");
    assert_eq!(
        scalar::<String>(
            &connection,
            "SELECT value FROM settings WHERE key='restore.accepted'"
        ),
        "preserve"
    );
}

#[tokio::test]
async fn native_restore_refetches_a_staged_image_whose_fence_was_interrupted() {
    let (_source, _backups, archive, _identity) = archive_fixture().await;
    let root = tempfile::tempdir().expect("native storage fixture");
    RESTORE_CRASH.with(|point| point.set(Some(RestorePhase::Staging)));
    assert!(restore_native_backup_artifact(&archive, root.path(), None)
        .await
        .is_err());
    let journal: RestoreJournal = mode::read_record(&root.path().join(mode::TRANSITION_FILENAME))
        .expect("native storage fixture")
        .expect("native storage fixture");
    assert_eq!(journal.phase, RestorePhase::Staging);
    // A torn fence leaves SQLite's rollback journal beside the staged image.
    std::fs::write(
        root.path()
            .join(&journal.staging)
            .join(STAGED_JOURNAL_FILENAME),
        b"interrupted",
    )
    .expect("native storage fixture");
    let restored = restore_native_backup_artifact(&archive, root.path(), None)
        .await
        .expect("resumed restore");
    assert!(!root.path().join(&journal.staging).exists());
    assert!(uuid::Uuid::parse_str(&restored.storage_generation).is_ok());
}

#[tokio::test]
async fn native_restore_finishes_a_published_manifest_without_reimporting() {
    let (_source, _backups, archive, _identity) = archive_fixture().await;
    let root = tempfile::tempdir().expect("native storage fixture");
    RESTORE_CRASH.with(|point| point.set(Some(RestorePhase::ManifestPublished)));
    assert!(restore_native_backup_artifact(&archive, root.path(), None)
        .await
        .is_err());
    let journal: RestoreJournal = mode::read_record(&root.path().join(mode::TRANSITION_FILENAME))
        .expect("native storage fixture")
        .expect("native storage fixture");
    // Once the manifest is accepted, a staging image is not authority.
    // Removing it proves resumption validates the accepted native database.
    std::fs::remove_file(root.path().join(&journal.staging).join(DATABASE_FILENAME))
        .expect("native storage fixture");
    let restored = restore_native_backup_artifact(&archive, root.path(), None)
        .await
        .expect("native storage fixture");
    assert_eq!(Some(restored.storage_generation), journal.generation);
    assert!(!root.path().join(mode::TRANSITION_FILENAME).exists());
}

#[tokio::test]
async fn native_restore_refuses_unknown_files_and_a_different_archive() {
    let (_source, _backups, archive, _identity) = archive_fixture().await;
    let (_other_source, _other_backups, other, _) = archive_fixture().await;
    let root = tempfile::tempdir().expect("native storage fixture");
    RESTORE_CRASH.with(|point| point.set(Some(RestorePhase::DatabaseCopied)));
    assert!(restore_native_backup_artifact(&archive, root.path(), None)
        .await
        .is_err());
    assert!(
        restore_native_backup_artifact(&other, root.path(), None)
            .await
            .is_err(),
        "a pending restore belongs to its own archive"
    );
    std::fs::write(root.path().join("operator-notes.txt"), "preserve too")
        .expect("native storage fixture");
    assert!(restore_native_backup_artifact(&archive, root.path(), None)
        .await
        .is_err());
    assert_eq!(
        std::fs::read_to_string(root.path().join("operator-notes.txt"))
            .expect("native storage fixture"),
        "preserve too"
    );
}

#[tokio::test]
async fn native_restore_preserves_current_data_and_refuses_an_existing_database() {
    let (_source, _backups, archive, identity) = archive_fixture().await;
    let restored = tempfile::tempdir().expect("restore root");
    let report = restore_native_backup_artifact(&archive, restored.path(), None)
        .await
        .expect("native restore");
    assert_eq!(report.instance_id, identity.instance_id);
    assert_eq!(report.node_id, identity.node_id);
    assert!(mode::StorageManifest::read(restored.path())
        .expect("native manifest")
        .is_some());
    assert!(
        restore_native_backup_artifact(&archive, restored.path(), None)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn native_backup_captures_committed_wal_rows_and_rejects_tampering() {
    let (root, handle) = native_root().await;
    let destination = tempfile::tempdir().expect("backup destination");
    let live = Connection::open(root.path().join(DATABASE_FILENAME)).expect("live writer");
    live.busy_timeout(Duration::from_secs(5))
        .expect("live writer");
    live.execute(
        "INSERT INTO settings(key,value,updated_at) VALUES('backup.fixture','kept',0)",
        [],
    )
    .expect("WAL write");
    let (archive, manifest) = backup_of(root.path(), destination.path(), &handle);
    assert_eq!(
        verify_native_backup_artifact(&archive).expect("verify"),
        manifest
    );
    let snapshot = Connection::open(archive.join(DATABASE_FILENAME)).expect("snapshot");
    assert_eq!(
        scalar::<String>(
            &snapshot,
            "SELECT value FROM settings WHERE key='backup.fixture'"
        ),
        "kept"
    );
    drop(snapshot);
    std::fs::write(archive.join(NODE_ID_FILENAME), "wrong\n").expect("tamper");
    assert!(verify_native_backup_artifact(&archive).is_err());
}
