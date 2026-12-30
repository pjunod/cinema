//! Whoever accepts an invitation can watch the share: once it is active, that
//! administrator becomes a viewer of every library in it.
//!
//! The Source's libraries are known only after it approves the pairing, on
//! whichever node next refreshes the import, so the choice waits in the store
//! until then. It is bound to the import's assignment generation: any viewer
//! change made meanwhile, and the assignment itself, retires it.
use crate::{
    sharing_client::{PeerConnection, PeerError},
    state::{clock_ms, AppState},
};
use plurx_core::{
    domain::User,
    error::StoreError,
    secrets::Secret,
    sharing::{Assignment, ImportSummary, MutationOutcome, SourceId},
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
struct FirstViewer {
    user_id: i64,
    /// Older builds could give a deleted account's ID to a new one; this tells
    /// them apart.
    username: String,
    created_at: i64,
}
/// One entry per generation, so a pass that read an older import can never
/// touch the choice made for a newer one.
fn key(import: Uuid, assignment_generation: i64) -> String {
    format!("sharing.import.first_viewer.{import}.{assignment_generation}")
}
/// Remember who accepted `import`, unless viewers are already chosen for it.
/// The import itself stands either way, so a failure is only logged.
pub(crate) async fn remember(state: &AppState, import: Uuid, user: &User) {
    if let Err(error) = store(state, import, user, None).await {
        failed(import, &error);
    }
}
/// Pairing again moves a choice still waiting at generation `before`; with
/// none waiting, the viewers were settled earlier, nobody included.
pub(crate) async fn renew(state: &AppState, import: Uuid, before: i64, user: &User) {
    let renewed: Result<(), StoreError> = async {
        let old = key(import, before);
        if state.store.get_setting(&old).await?.is_some() {
            store(state, import, user, Some(before + 1)).await?;
            state.store.delete_settings(&[&old]).await?;
        }
        Ok(())
    }
    .await;
    if let Err(error) = renewed {
        failed(import, &error);
    }
}
fn failed(import: Uuid, error: &StoreError) {
    tracing::warn!(import_id = %import, %error, "the administrator who accepted this share could not be made its first viewer; choose viewers in Settings → Sharing");
}
async fn store(
    state: &AppState,
    import: Uuid,
    user: &User,
    expected: Option<i64>,
) -> Result<(), StoreError> {
    let Some(current) = state.store.sharing_import_assignments(import).await? else {
        return Ok(());
    };
    let generation = current.expected_assignment_generation;
    let mut groups = current.assignments.iter();
    if expected.is_some_and(|expected| expected != generation)
        || groups.any(|group| !group.user_ids.is_empty())
    {
        return Ok(());
    }
    let first = serde_json::json!(FirstViewer {
        user_id: user.id,
        username: user.username.clone(),
        created_at: user.created_at,
    });
    let first = first.to_string();
    state
        .store
        .put_setting(&key(import, generation), &first)
        .await
}
/// A deleted share has nobody waiting for it.
pub(crate) async fn forget(state: &AppState, import: &ImportSummary) {
    // Left behind it is inert: its generation never comes back.
    let key = key(import.id, import.assignment_generation);
    crate::store_result::observe(
        crate::store_result::Operation::ForgetShareFirstViewer,
        crate::store_result::Discard::BestEffort,
        state.store.delete_settings(&[&key]).await,
    );
}
/// Assign the remembered viewer to every library of an active import.
pub(crate) async fn assign(
    state: &AppState,
    import: &ImportSummary,
    peer: &mut PeerConnection,
    credential: &Secret,
) -> Result<(), PeerError> {
    let store = |_| PeerError::Unavailable;
    let Some(user_id) = waiting(state, import).await.map_err(store)? else {
        return Ok(());
    };
    let libraries = peer.catalogue_libraries(credential).await?.libraries;
    let libraries = libraries.into_iter().map(|library| library.library_id);
    settle(state, import, user_id, libraries.collect())
        .await
        .map_err(store)
}
/// Who waits for `import` at its generation, while that account exists.
async fn waiting(state: &AppState, import: &ImportSummary) -> Result<Option<i64>, StoreError> {
    let key = key(import.id, import.assignment_generation);
    let Some(first) = state.store.get_setting(&key).await? else {
        return Ok(None);
    };
    if let Ok(first) = serde_json::from_str::<FirstViewer>(&first) {
        let user = state.store.get_user(first.user_id).await?;
        if user.is_some_and(|user| {
            user.username == first.username && user.created_at == first.created_at
        }) {
            return Ok(Some(first.user_id));
        }
    }
    state.store.delete_settings(&[&key]).await?;
    Ok(None)
}
async fn settle(
    state: &AppState,
    import: &ImportSummary,
    user_id: i64,
    libraries: Vec<SourceId>,
) -> Result<(), StoreError> {
    if libraries.is_empty() {
        return Ok(());
    }
    let assignments = libraries
        .into_iter()
        .map(|library_id| Assignment {
            library_id,
            user_id,
        })
        .collect();
    let outcome = state
        .store
        .assign_share_viewers(
            import.id,
            import.assignment_generation,
            assignments,
            clock_ms(),
        )
        .await?;
    if outcome == MutationOutcome::Applied {
        tracing::info!(import_id = %import.id, user_id, "the administrator who accepted this share is now its first viewer");
    }
    // A conflict is a newer choice of viewers, or an account that is gone.
    state
        .store
        .delete_settings(&[&key(import.id, import.assignment_generation)])
        .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sharing_network::record_tests::Cluster;
    use plurx_core::{
        secrets::SharingSecretPurpose,
        sharing::{Endpoint, NewImport, SharingIdentity},
    };

    async fn active(state: &AppState) -> Uuid {
        let id = Uuid::new_v4();
        let local = state.store.sharing_identity(1).await.expect("identity");
        let sealed = |purpose| {
            let key = &state.sharing.key;
            key.seal_sharing(purpose, local.server_id, id, "fixture")
                .expect("sealed")
        };
        state
            .store
            .create_share_import(NewImport {
                id,
                source: SharingIdentity {
                    server_id: Uuid::new_v4(),
                    catalogue_epoch: Uuid::new_v4(),
                    created_at_ms: 1,
                },
                source_name: "Source".into(),
                claim_id: Uuid::new_v4(),
                credential: sealed(SharingSecretPurpose::Credential),
                claim_secret: sealed(SharingSecretPurpose::Claim),
                endpoints: vec![Endpoint {
                    ipv4: "100.101.102.103".parse().expect("address"),
                    ipv6: None,
                    ts_fqdn: "source.fixture.ts.net".into(),
                    port: 32443,
                    spki_sha256: "a".repeat(64),
                }],
                now_ms: 1,
            })
            .await
            .expect("import");
        id
    }
    async fn approve(state: &AppState, id: Uuid) {
        state
            .store
            .settle_share_claim(id, Uuid::new_v4(), true, 2)
            .await
            .expect("approved");
    }
    async fn summary(state: &AppState, id: Uuid) -> ImportSummary {
        let import = state.store.sharing_import(id).await.expect("read");
        import.expect("import").summary
    }
    fn libraries() -> Vec<SourceId> {
        ["7", "9"].map(|id| SourceId::parse(id).expect("id")).into()
    }
    async fn viewers(state: &AppState, id: Uuid) -> Vec<(String, Vec<i64>)> {
        let current = state.store.sharing_import_assignments(id).await;
        let groups = current.expect("read").expect("import").assignments;
        groups
            .into_iter()
            .map(|group| (group.library_id.as_str().to_owned(), group.user_ids))
            .collect()
    }
    async fn user(state: &AppState, name: &str) -> User {
        let user = state.store.create_user(name, "hash", true).await;
        user.expect("user")
    }

    #[tokio::test]
    async fn whoever_accepts_watches_every_library_and_a_later_removal_is_kept() {
        let cluster = Cluster::new().await;
        let state = cluster.node("node-a", false);
        let admin = user(&state, "admin").await;
        let id = active(&state).await;
        remember(&state, id, &admin).await;
        approve(&state, id).await;
        let import = summary(&state, id).await;
        let first = waiting(&state, &import).await.expect("read");
        assert_eq!(first, Some(admin.id));
        // Nothing shared yet: the choice waits.
        settle(&state, &import, admin.id, vec![])
            .await
            .expect("empty");
        let first = waiting(&state, &import).await.expect("read");
        assert_eq!(first, Some(admin.id));
        settle(&state, &import, admin.id, libraries())
            .await
            .expect("assigned");
        let all = [("7".into(), vec![admin.id]), ("9".into(), vec![admin.id])];
        assert_eq!(viewers(&state, id).await, all);

        let now = summary(&state, id).await.assignment_generation;
        let removed = state.store.assign_share_viewers(id, now, vec![], 3).await;
        assert_eq!(removed.expect("removed"), MutationOutcome::Applied);
        // Pairing again with nobody chosen keeps it that way.
        renew(&state, id, now, &admin).await;
        renew(&state, id, now + 1, &admin).await;
        let import = summary(&state, id).await;
        assert_eq!(waiting(&state, &import).await.expect("read"), None);
        assert!(viewers(&state, id).await.is_empty());
    }

    #[tokio::test]
    async fn viewers_chosen_meanwhile_are_never_replaced() {
        let cluster = Cluster::new().await;
        let state = cluster.node("node-a", false);
        let (admin, other) = (user(&state, "admin").await, user(&state, "other").await);
        let id = active(&state).await;
        remember(&state, id, &admin).await;
        approve(&state, id).await;
        let before = summary(&state, id).await;
        let chosen = vec![Assignment {
            library_id: libraries().remove(0),
            user_id: other.id,
        }];
        let store = &state.store;
        let applied = store.assign_share_viewers(id, before.assignment_generation, chosen, 3);
        assert_eq!(applied.await.expect("chosen"), MutationOutcome::Applied);
        // A pass that read the import before the choice loses to it.
        settle(&state, &before, admin.id, libraries())
            .await
            .expect("lost");
        assert_eq!(viewers(&state, id).await, [("7".into(), vec![other.id])]);
        remember(&state, id, &admin).await;
        let now = summary(&state, id).await;
        assert_eq!(waiting(&state, &now).await.expect("read"), None);
    }

    #[tokio::test]
    async fn a_pass_with_an_older_import_leaves_a_newer_choice_waiting() {
        let cluster = Cluster::new().await;
        let state = cluster.node("node-a", false);
        let admin = user(&state, "admin").await;
        let id = active(&state).await;
        remember(&state, id, &admin).await;
        approve(&state, id).await;
        let old = summary(&state, id).await;
        let generation = old.assignment_generation;
        let moved = state.store.assign_share_viewers(id, generation, vec![], 3);
        assert_eq!(moved.await.expect("moved"), MutationOutcome::Applied);
        renew(&state, id, generation, &admin).await;
        assert_eq!(waiting(&state, &old).await.expect("read"), None);
        settle(&state, &old, admin.id, libraries())
            .await
            .expect("lost");
        forget(&state, &old).await;
        let now = summary(&state, id).await;
        let first = waiting(&state, &now).await.expect("read");
        assert_eq!(first, Some(admin.id));
    }

    #[tokio::test]
    async fn a_new_account_with_a_deleted_ones_id_gets_nothing() {
        let cluster = Cluster::new().await;
        let state = cluster.node("node-a", false);
        user(&state, "owner").await;
        let gone = user(&state, "gone").await;
        let id = active(&state).await;
        remember(&state, id, &gone).await;
        approve(&state, id).await;
        assert!(state.store.delete_user(gone.id).await.expect("deleted"));
        let new = user(&state, "new").await;
        assert_ne!(new.id, gone.id, "the store never reuses the ID");
        let import = summary(&state, id).await;
        assert_eq!(waiting(&state, &import).await.expect("read"), None);

        // An older build could still have handed the ID on: the choice then
        // names the new account's ID beside the deleted account's identity.
        let key = key(import.id, import.assignment_generation);
        let first = serde_json::json!(FirstViewer {
            user_id: new.id,
            username: gone.username,
            created_at: gone.created_at,
        });
        let stored = state.store.put_setting(&key, &first.to_string()).await;
        stored.expect("stored");
        assert_eq!(waiting(&state, &import).await.expect("read"), None);
    }
}
