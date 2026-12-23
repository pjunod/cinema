//! Persisted restart, complete pagination and special-ingress parity fixtures.
use super::*;

async fn assert_reopened(store: &dyn Store, claim: &AttemptClaim, before: RequestStatus) {
    assert_eq!(
        store
            .adaptive_request_status(&claim.binding.key, &claim.binding.principal)
            .await
            .expect("new authority reader"),
        Some(before)
    );
    assert!(matches!(
        store
            .claim_adaptive_attempt(claim)
            .await
            .expect("same op after reconnect"),
        AttemptMutation::Replay(_)
    ));
    assert!(
        matches!(store.claim_media_session_request(&claim.binding.principal,&claim.binding.key.request_id,&claim.binding.request_fingerprint,&claim.binding.playback_id,&Uuid::new_v4().to_string(),30_000,40_000).await.expect("expired duplicate remains in flight"),MediaSessionRequestClaim::InFlight{incarnation_id,..} if incarnation_id==claim.binding.key.request_incarnation_id.to_string())
    );
    let mut changed = claim.clone();
    changed.context.operation_id = Uuid::new_v4();
    changed.binding.original_deadline_ms = 40_000;
    assert_eq!(
        store
            .claim_adaptive_attempt(&changed)
            .await
            .expect("cannot restart deadline"),
        AttemptMutation::Refused(AttemptRefusal::Conflict)
    );
}

#[tokio::test]
async fn sqlite_store_reopen_retains_attempt_worker_and_original_deadline() {
    let directory = tempfile::tempdir().expect("task-owned TMPDIR fixture");
    let path = directory.path().join("adaptive-restart.db");
    let store = SqliteStore::open(&path).expect("file backend");
    let fixture = AttemptFixture::new(&store).await;
    let before = applied(
        store
            .claim_adaptive_attempt(&fixture.claim)
            .await
            .expect("real commit"),
    );
    drop(store);
    let reopened = SqliteStore::open(&path).expect("reopen persisted source");
    assert_reopened(&reopened, &fixture.claim, before).await;
}

#[cfg(feature = "hiqlite-contract-tests")]
#[tokio::test]
async fn replicated_store_reconnect_retains_attempt_worker_and_original_deadline() {
    with_adaptive_cluster(|cluster| {
        Box::pin(async move {
            let store = cluster.open_store().await;
            let fixture = AttemptFixture::new(&store).await;
            let before = applied(
                store
                    .claim_adaptive_attempt(&fixture.claim)
                    .await
                    .expect("real replicated commit"),
            );
            drop(store);
            // Reconnect through production's maintenance connector to this exact
            // retained activated voter, creating a new remote Client and adapter.
            let mut config = Config::default();
            config.storage.data_dir = cluster._root.path().join("node-1");
            let reopened = connect_activated_store(&config)
                .await
                .expect("new authority client to the same retained three voters");
            assert_reopened(reopened.as_ref(), &fixture.claim, before).await;
        })
    })
    .await;
}

#[tokio::test]
async fn unclosed_inventory_keyset_pages_never_hide_expired_or_losing_debt() {
    for_each_adaptive_backend(|store, _| async move {
        let worker = Uuid::new_v4().to_string();
        let mut expected = Vec::new();
        for _ in 0..3 {
            let mut fixture = AttemptFixture::new(store.as_ref()).await;
            fixture.claim.key.worker_node_id = worker.clone();
            expected.push(fixture.claim.key.attempt_id);
            applied(
                store
                    .claim_adaptive_attempt(&fixture.claim)
                    .await
                    .expect("separate request"),
            );
        }
        expected.sort();
        let mut after = None;
        let mut found = Vec::new();
        loop {
            let page = store
                .unclosed_adaptive_attempts(&AttemptInventoryQuery {
                    worker_node_id: worker.clone(),
                    after_attempt_id: after,
                    limit: 1,
                })
                .await
                .expect("complete page");
            found.extend(
                page.entries
                    .iter()
                    .map(|entry| entry.attempt.key.attempt_id),
            );
            after = page.next_cursor;
            if after.is_none() {
                break;
            }
        }
        assert_eq!(found, expected);
    })
    .await;
}

#[tokio::test]
async fn channel_recipe_adoption_uses_frozen_original_root_binding() {
    for_each_adaptive_backend(|store, _| async move {
        let fixture = AttemptFixture::new(store.as_ref()).await;
        let recipe = "{\"library_channel\":{\"fixture\":true}}";
        let adoption = ready_adoption_recipe(store.as_ref(), &fixture, recipe).await;
        assert!(
            store.adopt_adaptive_winner(&adoption).await.is_err(),
            "an unrecorded selected channel recipe is not authority"
        );
        assert!(store
            .record_library_channel_session_recipe(
                &fixture.claim.binding.principal,
                &fixture.claim.binding.key.request_id,
                &fixture.claim.binding.key.request_incarnation_id.to_string(),
                recipe,
                10_003
            )
            .await
            .expect("record against ORIGINAL root"));
        assert!(matches!(
            store
                .adopt_adaptive_winner(&adoption)
                .await
                .expect("frozen recipe adoption"),
            AttemptAdoption::Applied(_)
        ));
    })
    .await;
}

/// A channel start binds its purpose before placement and its sealed recipe
/// before activation; the second write replaces the first, and only the
/// recipe bound last is authority.
#[tokio::test]
async fn a_rebound_channel_recipe_replaces_the_pre_seal_one() {
    for_each_adaptive_backend(|store, _| async move {
        let fixture = AttemptFixture::new(store.as_ref()).await;
        let sealed = "{\"library_channel\":{\"fixture\":true},\"sealed\":true}";
        let adoption = ready_adoption_recipe(store.as_ref(), &fixture, sealed).await;
        let record = |recipe: &'static str, now_ms| {
            let store = store.clone();
            let binding = fixture.claim.binding.clone();
            async move {
                store
                    .record_library_channel_session_recipe(
                        &binding.principal,
                        &binding.key.request_id,
                        &binding.key.request_incarnation_id.to_string(),
                        recipe,
                        now_ms,
                    )
                    .await
                    .expect("record the channel recipe")
            }
        };
        assert!(record("{\"library_channel\":{\"fixture\":true}}", 10_003).await);
        assert!(
            store.adopt_adaptive_winner(&adoption).await.is_err(),
            "the pre-seal recipe is not authority for the sealed session"
        );
        assert!(
            record(sealed, 10_004).await,
            "the same attempt rebinds its sealed recipe"
        );
        assert!(matches!(
            store
                .adopt_adaptive_winner(&adoption)
                .await
                .expect("sealed recipe adoption"),
            AttemptAdoption::Applied(_)
        ));
    })
    .await;
}

#[tokio::test]
async fn unsupported_sharing_principal_never_coerces_into_local_adaptive_authority() {
    for_each_adaptive_backend(|store, _| async move {
        let fixture = AttemptFixture::new(store.as_ref()).await;
        let mut shared = fixture.claim.clone();
        shared.binding.principal = plurx_core::playback_principal::PlaybackPrincipal::sharing(
            Uuid::new_v4(),
            &"f".repeat(64),
        )
        .expect("typed sharing principal");
        assert_eq!(
            store
                .claim_adaptive_attempt(&shared)
                .await
                .expect("explicit refusal"),
            AttemptMutation::Refused(AttemptRefusal::UnsupportedPrincipal)
        );
        assert!(store
            .adaptive_request_status(&fixture.claim.binding.key, &fixture.claim.binding.principal)
            .await
            .expect("local root unaffected")
            .is_none());
    })
    .await;
}
