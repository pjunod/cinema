//! Plex progress beats on an actual three-voter cluster: `save_plex_progress`
//! under a real `plex_source_v1` member witness (playback §6 "T4a").
use super::*;
use plurx_core::{
    plex_source::{plex_import_credential, NewPlexImport, PlexImportOutcome, PlexOwnerKind},
    secrets::{CredentialKey, PlexSecret, SharingSecretPurpose},
    sharing::{Assignment, SharingIdentity, SourceId},
    sharing_catalogue::SharedReference,
    sharing_catalogue_details::FileRevision,
    sharing_plex_sessions::{
        PlexDelivery, PlexProducerKind, PlexProgress, PlexSessionIntent, PlexSessionOwner,
        PlexSessionRow, PlexSessionWrite, PlexSourceRecipe,
    },
    sharing_receiver_progress::ReceiverProgressOutcome as O,
    store::sharing_catalogue::ReceiverCatalogueScope,
    store::{PlexAccountStore, PlexSessionStore, SharingCatalogueStore, SharingStore},
};
use uuid::Uuid;

fn now() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_millis(),
    )
    .expect("millis")
}

#[test]
fn sharing_plex_progress_three_voters_writes_only_under_the_member_witness() {
    startup_observer::run_full_hiqlite_fixture(
        "sharing_plex_progress_three_voters_writes_only_under_the_member_witness",
        || async {
            let _case = HIQLITE_CASE.lock().await;
            source_contract::with_cluster(|cluster| Box::pin(scenario(cluster))).await;
        },
    );
}

async fn scenario(cluster: &source_contract::SourceContractCluster) {
    let store = cluster.open_store().await;
    cluster.install_source().await;
    store
        .put_setting("plex_source_enabled", "true")
        .await
        .expect("Plex switch");
    // Every voter publishes `plex_source_v1` in its heartbeat; the witness
    // is observed through the selected member's own manager, freshly before
    // each write (it is only good for a few seconds).
    let witness = || async {
        let manager = cluster.membership_manager(0).await;
        for _ in 0..50 {
            for index in 0..3 {
                cluster
                    .membership_manager(index)
                    .await
                    .heartbeat()
                    .await
                    .expect("heartbeat");
            }
            if let Some(members) = manager
                .observe_plex_source_members()
                .await
                .expect("Plex member observation")
            {
                return members;
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        panic!("every voter publishes plex_source_v1");
    };

    let user = store
        .create_user("plex-progress-contract", "hash", false)
        .await
        .expect("user");
    let hash = "f".repeat(64);
    store
        .create_token(&hash, user.id, None)
        .await
        .expect("login");
    let key = CredentialKey::generate();
    let id = Uuid::new_v4();
    let source = SharingIdentity {
        server_id: Uuid::new_v4(),
        catalogue_epoch: Uuid::new_v4(),
        created_at_ms: 0,
    };
    let claim_id = Uuid::new_v4();
    let members = witness().await;
    let remote_grant_id = Uuid::new_v4();
    assert_eq!(
        store
            .create_plex_import(
                NewPlexImport {
                    id,
                    source: source.clone(),
                    source_name: "Plex Movies".into(),
                    claim_id,
                    remote_grant_id,
                    credential: key
                        .seal_sharing(
                            SharingSecretPurpose::Credential,
                            Uuid::new_v4(),
                            id,
                            plex_import_credential().expose(),
                        )
                        .expect("seal credential"),
                    client_identifier: "progress-server".into(),
                    library_identity: "1".into(),
                    owner_kind: PlexOwnerKind::Owned,
                    connections_json: "[]".into(),
                    token: key
                        .seal_plex(
                            PlexSecret::ServerToken {
                                import: id,
                                client_identifier: "progress-server",
                            },
                            "server-token",
                        )
                        .expect("seal token"),
                    linked_user_id: user.id,
                    now_ms: now(),
                },
                Some(&members),
            )
            .await
            .expect("create"),
        PlexImportOutcome::Created
    );
    let library = SourceId::parse("1").expect("library");
    let summary = store
        .sharing_import(id)
        .await
        .expect("import")
        .expect("present")
        .summary;
    store
        .assign_share_viewers(
            id,
            summary.assignment_generation,
            vec![Assignment {
                library_id: library.clone(),
                user_id: user.id,
            }],
            now(),
        )
        .await
        .expect("assign");
    let summary = store
        .sharing_import(id)
        .await
        .expect("import")
        .expect("present")
        .summary;
    let scope = ReceiverCatalogueScope {
        import_id: id,
        source_server_id: source.server_id,
        catalogue_epoch: source.catalogue_epoch,
        lifecycle_generation: summary.lifecycle_generation,
        assignment_generation: summary.assignment_generation,
        endpoint_generation: summary.endpoint_generation,
        claim_id,
        remote_grant_id,
        libraries: vec![library.clone()],
    };
    let plex_session = Uuid::new_v4();
    let intent = PlexSessionIntent {
        scope,
        user_id: user.id,
        login_hash: hash.clone(),
        recipe: PlexSourceRecipe {
            kind: PlexProducerKind::PlexSource,
            version: 1,
            reference: SharedReference {
                import_id: id,
                server_id: source.server_id,
                catalogue_epoch: source.catalogue_epoch,
                library_id: library.clone(),
                item_id: SourceId::parse("42").expect("item"),
            },
            lifecycle_generation: summary.lifecycle_generation,
            file_id: SourceId::parse("7").expect("file"),
            file_revision: FileRevision::parse(&"b".repeat(64)).expect("revision"),
            plex_session,
            parent_login_hash: hash.clone(),
            request_json: "{\"caps_v2\":{}}".into(),
        },
    };
    let authority = || async {
        store
            .prepare_plex_session_authority(intent.clone())
            .await
            .expect("prepare")
            .expect("authorized")
    };
    let first = authority().await;
    let recipe = &first.intent().recipe;
    let members = witness().await;
    let started = now();
    let activation = MediaSessionActivation {
        incarnation_id: plex_session.to_string(),
        session_id: Uuid::new_v4().to_string(),
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
            user_id: user.id,
        },
        playback_id: "plex-progress-playback".into(),
        recovery_epoch: Uuid::new_v4().to_string(),
        expected_predecessor_incarnation_id: None,
        fence_predecessor: true,
        request_id: Some("plex-progress-request".into()),
        request_fingerprint: recipe.request_fingerprint().expect("fingerprint"),
        owner_node_id: "node-a".into(),
        recipe_json: serde_json::to_string(recipe).expect("recipe"),
        response_json: "{}".into(),
        publication_ready_at_ms: MEDIA_SESSION_PUBLICATION_BLOCKED,
        media_origin_ms: 0,
        now_ms: started,
        lease_expires_at_ms: started + 30_000,
        expected_desired_revision: None,
    };
    assert!(matches!(
        store
            .claim_media_session_request(
                &activation.principal,
                "plex-progress-request",
                &activation.request_fingerprint,
                &activation.playback_id,
                &activation.incarnation_id,
                started,
                started + 30_000
            )
            .await
            .expect("claim"),
        MediaSessionRequestClaim::Acquired { .. }
    ));
    assert!(store
        .assign_media_session_request_owner(
            &activation.principal,
            "plex-progress-request",
            &activation.incarnation_id,
            "node-a",
            started
        )
        .await
        .expect("owner"));
    // The row plays under the user's own link (T4b): activation and
    // renewal require that link to still be the account it names.
    store
        .put_plex_account(&plurx_core::domain::PlexAccountLink {
            user_id: user.id,
            account_uuid: "acct".into(),
            username: "plex-contract".into(),
            token: key
                .seal_plex(
                    PlexSecret::Account {
                        user_id: user.id,
                        account_uuid: "acct",
                    },
                    "account-token",
                )
                .expect("seal account"),
            linked_at_ms: 1,
            last_checked_at_ms: 1,
            last_error: None,
        })
        .await
        .expect("link");
    let row = PlexSessionRow {
        playing_account: format!("user:{}", user.id),
        playing_user_id: Some(user.id),
        playing_account_uuid: Some("acct".into()),
        connection: "https://10-0-0-2.example.plex.direct:32400".into(),
        rating_key: "42".into(),
        part_key: "/library/parts/7/1/file.mkv".into(),
        proposal: PlexDelivery::Transcode,
        viewer_address: None,
        player_key: "f".repeat(64),
        predecessor: None,
    };
    assert!(store
        .activate_plex_media_session(&first, &activation, &row, Some(&members))
        .await
        .expect("activate")
        .is_some());
    let owner = || PlexSessionOwner {
        incarnation_id: plex_session,
        owner_node_id: "node-a".into(),
        owner_epoch: 1,
        now_ms: now(),
    };
    let answer = r#"{"session":"progress"}"#;
    let members = witness().await;
    assert_eq!(
        store
            .activate_plex_session(
                &authority().await,
                &owner(),
                PlexDelivery::Transcode,
                answer,
                Some(&members)
            )
            .await
            .expect("publish"),
        PlexSessionWrite::Written
    );
    let session = Uuid::parse_str(&activation.session_id).expect("session");
    let beat = |sequence: i64, position_ms: i64| PlexProgress {
        owner: owner(),
        session_id: session,
        delivery: PlexDelivery::Transcode,
        response_json: answer.into(),
        rating_key: "42".into(),
        sequence,
        position_ms,
        duration_ms: Some(60_000),
        watched: false,
    };
    let save = |mut progress: PlexProgress, witnessed: bool| {
        let (store, authority, witness) = (&store, &authority, &witness);
        async move {
            let members = match witnessed {
                true => Some(witness().await),
                false => None,
            };
            // Stamped after the observation, as the owner does.
            progress.owner.now_ms = now();
            store
                .save_plex_progress(&authority().await, &progress, members.as_ref())
                .await
                .expect("save")
        }
    };
    let watch = || async {
        store
            .remote_watch(
                id,
                library.clone(),
                SourceId::parse("42").expect("item"),
                user.id,
            )
            .await
            .expect("history")
            .map(|w| (w.sequence, w.position_ms))
    };
    // A cluster write needs the witness: without it nothing is written.
    assert_eq!(save(beat(1, 1_000), false).await, O::Refused);
    assert_eq!(watch().await, None);
    // Under the real witness: Cinema's ordering.
    assert_eq!(save(beat(1, 1_000), true).await, O::Applied);
    assert_eq!(watch().await, Some((1, 1_000)));
    assert_eq!(save(beat(1, 1_000), true).await, O::Replay);
    assert_eq!(save(beat(0, 500), true).await, O::Stale);
    assert_eq!(save(beat(1, 2_000), true).await, O::Conflict);
    assert_eq!(save(beat(2, 2_000), true).await, O::Applied);
    assert_eq!(watch().await, Some((2, 2_000)));
    // Another epoch is not the owner.
    let mut moved = beat(3, 3_000);
    moved.owner.owner_epoch = 2;
    assert_eq!(save(moved, true).await, O::Refused);
    // Once the route is retired nothing more is written.
    let members = witness().await;
    assert_eq!(
        store
            .retire_plex_session(&owner(), "deleted", Some(&members))
            .await
            .expect("retire"),
        PlexSessionWrite::Written
    );
    assert_eq!(save(beat(3, 3_000), true).await, O::Refused);
    assert_eq!(watch().await, Some((2, 2_000)));
}
