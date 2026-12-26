//! A deleted account's ID is never given to another account, on both backends.
use super::for_each_backend;

#[tokio::test]
async fn a_deleted_accounts_id_is_never_reused_on_every_backend() {
    for_each_backend(|store, backend| async move {
        let create = |name: String| {
            let store = store.clone();
            async move { store.create_user(&name, "hash", false).await }
        };
        let first = create("first".into()).await.expect("first");
        let second = create("second".into()).await.expect("second");
        assert_eq!(second.id, first.id + 1, "{backend}");

        // Creations that race each other and the deletion of the newest account.
        let racing =
            futures_util::future::join_all((0..8).map(|index| create(format!("racing-{index}"))));
        let (deleted, created) = tokio::join!(store.delete_user(second.id), racing);
        assert!(deleted.expect("delete"), "{backend}");
        let mut ids = created
            .into_iter()
            .map(|user| user.expect("concurrent creation").id)
            .collect::<Vec<_>>();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 8, "{backend}: {ids:?}");
        assert!(ids[0] > second.id, "{backend}: {ids:?}");

        // Delete them all, newest first, down to an empty table.
        let newest = ids[7];
        for id in ids.into_iter().rev().chain([first.id]) {
            assert!(store.delete_user(id).await.expect("delete"), "{backend}");
        }
        assert_eq!(store.count_users().await.expect("count"), 0, "{backend}");
        let after = create("after".into()).await.expect("after");
        assert_eq!(after.id, newest + 1, "{backend}");
    })
    .await;
}

/// The mark survives the move from one server to a cluster.
#[cfg(feature = "hiqlite-contract-tests")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_import_keeps_deleted_account_ids_retired() {
    use plurx_core::store::{SqliteStore, UserStore as _};

    let _case = super::HIQLITE_CASE.lock().await;
    let cluster = super::ContractCluster::start().await;
    let store = super::open_contract_hiqlite_store(&cluster).await;
    store
        .validation_reset_contract_state()
        .await
        .expect("reset replicated import target");
    let source = tempfile::tempdir().expect("SQLite import fixture directory");
    let standalone = SqliteStore::open(&source.path().join("plurx.db")).expect("standalone source");
    let kept = standalone
        .create_user("kept", "hash", true)
        .await
        .expect("kept");
    let deleted = standalone
        .create_user("deleted", "hash", false)
        .await
        .expect("deleted");
    assert!(standalone.delete_user(deleted.id).await.expect("delete"));
    drop(standalone);
    rusqlite::Connection::open(source.path().join("plurx.db"))
        .expect("source database")
        .execute(
            "UPDATE settings SET value=?1 WHERE key='instance.id'",
            [super::CONTRACT_INSTANCE_ID],
        )
        .expect("align source identity");
    let prepared = super::prepare_sqlite_import(source.path()).expect("prepare import");
    store
        .import_sqlite_backup(
            &prepared.backup_path,
            &prepared.backup_sha256,
            prepared.schema_version,
        )
        .await
        .expect("import");
    assert!(store.user_exists(kept.id).await.expect("kept account"));
    let next = store
        .create_user("next", "hash", false)
        .await
        .expect("next account");
    assert_eq!(next.id, deleted.id + 1);
}
