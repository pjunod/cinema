//! Fixtures shared by the Plex source tests.

use std::sync::Arc;

use plurx_core::sharing::SharingIdentity;
use plurx_core::sharing_file_locators::FileLocatorKey;

use crate::state::AppState;

/// A receiver over a file-backed store whose file locator key is installed,
/// as coordinated activation would install it (it signs Plex art and
/// shared file locators).
pub(crate) struct Receiver {
    pub(crate) state: AppState,
    pub(crate) local: SharingIdentity,
    directory: tempfile::TempDir,
}

impl Receiver {
    /// The store's database, for a test that must age a row.
    pub(crate) fn path(&self) -> std::path::PathBuf {
        self.directory.path().join("receiver.sqlite")
    }

    pub(crate) async fn locator_key(&self) -> FileLocatorKey {
        let envelope = self
            .state
            .store
            .receiver_file_locator_key(self.local.server_id, self.local.catalogue_epoch)
            .await
            .expect("key read")
            .expect("installed");
        FileLocatorKey::open(&self.state.sharing.key, &self.local, &envelope).expect("key")
    }
}

pub(crate) async fn receiver() -> Receiver {
    let directory = tempfile::tempdir().expect("fixture directory");
    let path = directory.path().join("receiver.sqlite");
    let store: Arc<dyn plurx_core::store::Store> =
        Arc::new(plurx_core::store::SqliteStore::open(&path).expect("store"));
    let mut state = crate::http::test_app_state();
    state.store = store.clone();
    state.catalogue = plurx_core::store::CatalogueReader::authority(store);
    let local = state.store.sharing_identity(1000).await.expect("identity");
    let envelope = FileLocatorKey::generate_sealed(&state.sharing.key, &local).expect("key");
    let writer = rusqlite::Connection::open(&path).expect("writer");
    writer
        .execute_batch(plurx_core::store::sharing_file_locators::CANDIDATE_FILE_LOCATOR_KEY_SCHEMA)
        .expect("key schema");
    writer
        .execute(
            "INSERT INTO sharing_file_locator_keys VALUES(1,?1,?2,?3)",
            rusqlite::params![
                local.server_id.to_string(),
                local.catalogue_epoch.to_string(),
                envelope.as_stored()
            ],
        )
        .expect("install key");
    Receiver {
        state,
        local,
        directory,
    }
}
