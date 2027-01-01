//! Actual three-voter B route/upstream admission; no Source worker is started.
use super::*;
use plurx_core::{
    playback_principal::PlaybackPrincipal,
    sharing::SourceId,
    sharing_catalogue::SharedReference,
    sharing_catalogue_details::FileRevision,
    sharing_receiver_sessions::{ReceiverProducerKind, ReceiverSessionIntent, RemoteSourceRecipe},
    store::{sharing_catalogue::ReceiverCatalogueScope, SharingReceiverSessionStore},
};
use sha2::Digest;
use uuid::Uuid;

/// Metadata-only empty ingress fence; this fixture starts no Source worker
/// and does not claim a physical Source End receipt.
async fn seal_metadata_receiver_ingress(store: &HiqliteAuthStore, incarnation: &str) {
    use plurx_core::store::SharingReceiverIngressStore;
    let route = store
        .media_session_route_by_incarnation(incarnation)
        .await
        .expect("current model receiver route")
        .expect("model route retained");
    assert!(store
        .receiver_ingress_snapshot(&route)
        .await
        .expect("initial model ingress custody")
        .is_none());
    let identity = plurx_core::auth::hash_token(&format!(
        "plurx.metadata-only.receiver.fence\0{incarnation}"
    ));
    let sealed = store
        .seal_receiver_ingress_route(&route, &identity)
        .await
        .expect("seal empty metadata ingress")
        .expect("sealed current route");
    assert!(sealed.state.is_sealed());
    assert!(sealed.state.settled(), "no physical ingress was registered");
    let stored = store
        .receiver_ingress_snapshot(&route)
        .await
        .expect("read sealed model ingress")
        .expect("durable sealed fence");
    assert!(stored.state.settled());
}

fn wall_clock_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_millis() as i64
}

/// Prove the login and restamp the owner for the next guarded operation, as
/// the daemon does. The Store refuses a proof or an owner observation older
/// than five seconds, and this scenario's Raft round trips add up to more than
/// that on a busy runner, so one proof cannot serve the whole scenario. Before
/// a refusal, take it ahead of the authority change: the refusal then answers
/// the change, not the proof's age.
async fn prove_owner(
    store: &HiqliteAuthStore,
    intent: &ReceiverSessionIntent,
    owner: &mut plurx_core::sharing_receiver_sessions::ReceiverSourceOwner,
) -> plurx_core::sharing_receiver_sessions::ReceiverSessionWriteAuthority {
    owner.now_ms = wall_clock_ms();
    store
        .prepare_receiver_session_authority(intent.clone())
        .await
        .expect("current owner proof")
        .expect("original login")
}

/// [`prove_owner`], then the owner's ordinary 30-second lease renewal, which
/// extends its active delivery grants to the same deadline.
async fn renew_owner(
    store: &HiqliteAuthStore,
    intent: &ReceiverSessionIntent,
    attachment: &mut plurx_core::sharing_receiver_sessions::ReceiverSourceAttachment,
) -> plurx_core::sharing_receiver_sessions::ReceiverSessionWriteAuthority {
    use plurx_core::sharing_receiver_sessions::{ReceiverSourceRenewal, ReceiverSourceWrite};
    let proof = prove_owner(store, intent, &mut attachment.owner).await;
    let lease_expires_at_ms = wall_clock_ms() + 30_000;
    assert_eq!(
        store
            .renew_receiver_source_session(
                &proof,
                &ReceiverSourceRenewal {
                    attachment: attachment.clone(),
                    lease_expires_at_ms,
                },
            )
            .await
            .expect("owner lease renewal"),
        ReceiverSourceWrite::Applied
    );
    attachment.owner.lease_expires_at_ms = lease_expires_at_ms;
    proof
}

#[test]
fn sharing_receiver_three_voters_atomic_admission_replay_scope_and_unresolved_retention() {
    startup_observer::run_full_hiqlite_fixture(
        "sharing_receiver_three_voters_atomic_admission_replay_scope_and_unresolved_retention",
        || async {
            let _case = HIQLITE_CASE.lock().await;
            source_contract::with_cluster(|cluster| Box::pin(sharing_receiver_three_voters_atomic_admission_replay_scope_and_unresolved_retention_scenario(cluster))).await;
        },
    );
}

async fn sharing_receiver_three_voters_atomic_admission_replay_scope_and_unresolved_retention_scenario(
    cluster: &source_contract::SourceContractCluster,
) {
    let store = cluster.open_store().await;
    let client = cluster.client();
    assert_eq!(
        client
            .metrics_db()
            .await
            .expect("membership")
            .membership_config
            .voter_ids()
            .count(),
        3
    );
    cluster.install_source().await;
    assert_eq!(
        store
            .get_setting("sharing_enabled")
            .await
            .expect("saved Source choice")
            .as_deref(),
        Some("true")
    );
    for refusal in ["assignment", "login", "policy", "epoch", "none"] {
        let user = store
            .create_user(&format!("B-{refusal}"), "fixture-password-hash", false)
            .await
            .expect("B user");
        let hash = format!("{:x}", sha2::Sha256::digest(refusal.as_bytes()));
        store
            .create_token(&hash, user.id, None)
            .await
            .expect("B login");
        let scope = ReceiverCatalogueScope {
            import_id: Uuid::new_v4(),
            source_server_id: Uuid::new_v4(),
            catalogue_epoch: Uuid::new_v4(),
            lifecycle_generation: 1,
            assignment_generation: 1,
            endpoint_generation: 1,
            claim_id: Uuid::new_v4(),
            remote_grant_id: Uuid::new_v4(),
            libraries: vec![SourceId::parse("0").expect("Source zero")],
        };
        client
            .execute(
                "INSERT INTO sharing_viewers VALUES($1,$2)",
                hiqlite::params!(user.id, Uuid::new_v4().to_string()),
            )
            .await
            .expect("viewer");
        client.execute("INSERT INTO sharing_imports(id,source_server_id,catalogue_epoch,source_name,claim_id,remote_grant_id,credential_envelope,endpoints_json,assignment_generation,lifecycle_generation,endpoint_generation,state,created_at_ms,updated_at_ms) VALUES($1,$2,$3,'Source',$4,$5,'fixture not opened','[]',1,1,1,'active',1000,1000)",hiqlite::params!(scope.import_id.to_string(),scope.source_server_id.to_string(),scope.catalogue_epoch.to_string(),scope.claim_id.to_string(),scope.remote_grant_id.to_string())).await.expect("import");
        client
            .execute(
                "INSERT INTO sharing_assignments VALUES($1,'0',$2,1)",
                hiqlite::params!(scope.import_id.to_string(), user.id),
            )
            .await
            .expect("assignment");
        let recipe = RemoteSourceRecipe {
            receiver_limits: None,
            kind: ReceiverProducerKind::RemoteSource,
            version: 1,
            reference: SharedReference {
                import_id: scope.import_id,
                server_id: scope.source_server_id,
                catalogue_epoch: scope.catalogue_epoch,
                library_id: scope.libraries[0].clone(),
                item_id: SourceId::parse("9223372036854775807").expect("lossless item"),
            },
            lifecycle_generation: 1,
            file_id: SourceId::parse("0").expect("Source file zero"),
            file_revision: FileRevision::parse(&"a".repeat(64)).expect("revision"),
            source_request_id: Uuid::new_v4(),
            parent_login_hash: hash.clone(),
            request_json: "{\"caps_v2\":{}}".into(),
        };
        let intent = ReceiverSessionIntent {
            scope: scope.clone(),
            user_id: user.id,
            login_hash: hash.clone(),
            recipe: recipe.clone(),
            source_position_ms: 1234,
        };
        let other_hash = format!(
            "{:x}",
            sha2::Sha256::digest(format!("other-{refusal}").as_bytes())
        );
        store
            .create_token(&other_hash, user.id, None)
            .await
            .expect("other valid login");
        let mut other = intent.clone();
        other.login_hash = other_hash;
        assert!(
            store
                .prepare_receiver_session_authority(other)
                .await
                .is_err(),
            "same user cannot adopt parent login"
        );
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_millis() as i64;
        let mut activation = MediaSessionActivation {
            incarnation_id: recipe.source_request_id.to_string(),
            session_id: Uuid::new_v4().to_string(),
            principal: PlaybackPrincipal::LocalUser { user_id: user.id },
            playback_id: "B-playback".into(),
            recovery_epoch: Uuid::new_v4().to_string(),
            expected_predecessor_incarnation_id: None,
            fence_predecessor: true,
            request_id: Some("B-request".into()),
            request_fingerprint: recipe.request_fingerprint().expect("complete fingerprint"),
            owner_node_id: "B-node".into(),
            recipe_json: serde_json::to_string(&recipe).expect("recipe"),
            response_json: "{}".into(),
            publication_ready_at_ms: MEDIA_SESSION_PUBLICATION_BLOCKED,
            media_origin_ms: 1234,
            now_ms: now,
            lease_expires_at_ms: now + 30_000,
            expected_desired_revision: None,
        };
        assert!(matches!(
            store
                .claim_media_session_request(
                    &activation.principal,
                    "B-request",
                    &activation.request_fingerprint,
                    "B-playback",
                    &activation.incarnation_id,
                    now,
                    now + 30_000
                )
                .await
                .expect("claim"),
            MediaSessionRequestClaim::Acquired { .. }
        ));
        assert!(store
            .assign_media_session_request_owner(
                &activation.principal,
                "B-request",
                &activation.incarnation_id,
                "B-node",
                now
            )
            .await
            .expect("owner"));
        assert!(store.activate_media_session(&activation).await.is_err());
        // Proved and stamped before the change below, so that a refusal answers
        // the change and not the age of either.
        activation.now_ms = wall_clock_ms();
        let authority = store
            .prepare_receiver_session_authority(intent.clone())
            .await
            .expect("proof")
            .expect("current proof");
        match refusal {
            "assignment" => {
                client
                    .execute(
                        "UPDATE sharing_assignments SET enabled=0 WHERE import_id=$1",
                        hiqlite::params!(scope.import_id.to_string()),
                    )
                    .await
                    .expect("lost assignment");
            }
            "login" => {
                client
                    .execute(
                        "DELETE FROM tokens WHERE user_id=$1",
                        hiqlite::params!(user.id),
                    )
                    .await
                    .expect("revoked login");
            }
            "policy" => {
                client
                    .execute(
                        "INSERT INTO settings(key,value,updated_at) VALUES('auth.token_idle_days','1',1000)",
                        hiqlite::params!(),
                    )
                    .await
                    .expect("changed policy");
            }
            "epoch" => {
                client
                    .execute(
                        "UPDATE sharing_imports SET catalogue_epoch=$1 WHERE id=$2",
                        hiqlite::params!(Uuid::new_v4().to_string(), scope.import_id.to_string()),
                    )
                    .await
                    .expect("changed Source identity");
            }
            _ => {}
        }
        if refusal != "none" {
            client.execute("CREATE TRIGGER receiver_ignored_old_assertion BEFORE INSERT ON sharing_relay_upstream BEGIN SELECT RAISE(IGNORE); END",hiqlite::params!()).await.expect("ignored old assertion fixture");
        }
        let outcome = store
            .activate_receiver_media_session(&authority, &activation)
            .await
            .expect("atomic B activation");
        if refusal != "none" {
            client
                .execute(
                    "DROP TRIGGER receiver_ignored_old_assertion",
                    hiqlite::params!(),
                )
                .await
                .expect("remove old assertion fixture");
        }
        assert_eq!(outcome.is_some(), refusal == "none", "{refusal}");
        if refusal == "none" {
            assert!(store
                .activate_receiver_media_session(&authority, &activation)
                .await
                .expect("exact replay")
                .is_some());
            let route = store
                .media_session_route_by_incarnation(&activation.incarnation_id)
                .await
                .expect("route")
                .expect("blocked owner");
            assert!(store
                .complete_media_session_handoff(
                    &activation.incarnation_id,
                    &activation.owner_node_id,
                    route.owner_epoch,
                    plurx_core::domain::MediaSessionProjectionCompletion::PredecessorAcknowledged,
                    now
                )
                .await
                .expect("ordinary publication refusal")
                .is_none());
            let renewal_now = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock")
                .as_millis() as i64;
            let mut renewal = plurx_core::sharing_receiver_sessions::ReceiverPendingRenewal {
                incarnation_id: activation.incarnation_id.clone(),
                owner_node_id: activation.owner_node_id.clone(),
                owner_epoch: route.owner_epoch,
                request_id: "B-request".into(),
                now_ms: renewal_now,
                lease_expires_at_ms: renewal_now + 30_000,
            };
            let fresh = store
                .prepare_receiver_session_authority(intent.clone())
                .await
                .expect("fresh proof")
                .expect("original login");
            assert!(store
                .renew_pending_receiver_session(&fresh, &renewal)
                .await
                .expect("actual replicated atomic pending renewal"));
            assert_eq!(
                store
                    .media_session_route_by_incarnation(&activation.incarnation_id)
                    .await
                    .expect("renewed route")
                    .expect("route")
                    .lease_expires_at_ms,
                renewal.lease_expires_at_ms
            );
            renewal.now_ms = wall_clock_ms();
            let fresh = store
                .prepare_receiver_session_authority(intent.clone())
                .await
                .expect("proof before the race")
                .expect("original login");
            client
                .execute(
                    "UPDATE sharing_assignments SET enabled=0 WHERE import_id=$1",
                    hiqlite::params!(scope.import_id.to_string()),
                )
                .await
                .expect("renewal race");
            let before: SchemaText = client
                .query_consistent_map(
                    "SELECT CAST(revision AS TEXT) AS value FROM job_leases WHERE resource=$1",
                    hiqlite::params!(format!("session:{}", activation.incarnation_id)),
                )
                .await
                .expect("lease before refused renewal")
                .pop()
                .expect("lease");
            client.execute("CREATE TRIGGER receiver_ignored_pending_assertion BEFORE INSERT ON sharing_relay_upstream BEGIN SELECT RAISE(IGNORE); END",hiqlite::params!()).await.expect("ignored pending assertion fixture");
            assert!(!store
                .renew_pending_receiver_session(&fresh, &renewal)
                .await
                .expect("lost assignment refuses renewal"));
            client
                .execute(
                    "DROP TRIGGER receiver_ignored_pending_assertion",
                    hiqlite::params!(),
                )
                .await
                .expect("remove pending assertion fixture");
            let after: SchemaText = client
                .query_consistent_map(
                    "SELECT CAST(revision AS TEXT) AS value FROM job_leases WHERE resource=$1",
                    hiqlite::params!(format!("session:{}", activation.incarnation_id)),
                )
                .await
                .expect("lease after refused renewal")
                .pop()
                .expect("lease");
            assert_eq!(
                before.value, after.value,
                "guard refusal rolls back all replicated writes"
            );
            client
                .execute(
                    "UPDATE sharing_assignments SET enabled=1 WHERE import_id=$1",
                    hiqlite::params!(scope.import_id.to_string()),
                )
                .await
                .expect("restore fixture");

            use plurx_core::sharing_receiver_sessions::{
                ReceiverSourceAttachment, ReceiverSourceBinding, ReceiverSourceOwner,
                ReceiverSourcePublication, ReceiverSourceRenewal, ReceiverSourceWrite,
            };
            let key = plurx_core::secrets::CredentialKey::from_bytes([41; 32]);
            let envelope = key
                .seal_sharing(
                    plurx_core::secrets::SharingSecretPurpose::Upstream,
                    Uuid::new_v4(),
                    scope.import_id,
                    "actual contract upstream capability",
                )
                .expect("sealed actor result fixture");
            let mut attachment = ReceiverSourceAttachment {
                owner: ReceiverSourceOwner {
                    incarnation_id: recipe.source_request_id,
                    session_id: Uuid::parse_str(&activation.session_id).expect("B UUID"),
                    owner_node_id: activation.owner_node_id.clone(),
                    owner_epoch: route.owner_epoch,
                    request_id: "B-request".into(),
                    lease_expires_at_ms: renewal.lease_expires_at_ms,
                    now_ms: SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .expect("clock")
                        .as_millis() as i64,
                },
                binding: ReceiverSourceBinding {
                    reference: recipe.reference.clone(),
                    file_id: recipe.file_id.clone(),
                    file_revision: recipe.file_revision.clone(),
                    source_request_id: recipe.source_request_id,
                    source_session_id: Uuid::new_v4(),
                    source_incarnation_id: Uuid::new_v4(),
                    capability_envelope: envelope,
                },
            };
            let fresh = prove_owner(&store, &intent, &mut attachment.owner).await;
            assert!(store
                .receiver_source_binding(&fresh, &attachment.owner)
                .await
                .expect("unbound reader")
                .is_none());
            let census="SELECT json_array((SELECT json_group_array(json_array(owner_node_id,owner_epoch,publication_ready_at_ms,lease_expires_at_ms,response_json,updated_at_ms)) FROM media_sessions),(SELECT json_group_array(json_array(state,claim_expires_at_ms,response_json,updated_at_ms)) FROM media_session_requests),(SELECT json_group_array(json_array(owner_node_id,fence,revision,expires_at_ms,updated_at_ms)) FROM job_leases),(SELECT json_group_array(json_array(source_session_id,source_incarnation_id,capability_envelope)) FROM sharing_relay_upstream)) AS value";
            let read = || client.query_consistent_map::<SchemaText, _>(census, hiqlite::params!());
            for (change, restore) in [
                (
                    "UPDATE sharing_assignments SET enabled=0",
                    "UPDATE sharing_assignments SET enabled=1",
                ),
                (
                    "UPDATE media_sessions SET owner_epoch=owner_epoch+1",
                    "UPDATE media_sessions SET owner_epoch=owner_epoch-1",
                ),
                (
                    "UPDATE sharing_relay_upstream SET source_incarnation_id='partial'",
                    "UPDATE sharing_relay_upstream SET source_incarnation_id=NULL",
                ),
            ] {
                let fresh = prove_owner(&store, &intent, &mut attachment.owner).await;
                client
                    .execute(change, hiqlite::params!())
                    .await
                    .expect("binding race");
                let before = read()
                    .await
                    .expect("before refusal")
                    .pop()
                    .expect("census")
                    .value;
                assert_eq!(
                    store
                        .attach_receiver_source(&fresh, &attachment)
                        .await
                        .expect("same-write refusal"),
                    ReceiverSourceWrite::Refused,
                    "{change}"
                );
                assert_eq!(
                    read()
                        .await
                        .expect("after refusal")
                        .pop()
                        .expect("census")
                        .value,
                    before
                );
                client
                    .execute(restore, hiqlite::params!())
                    .await
                    .expect("restore fixture");
            }
            let fresh = prove_owner(&store, &intent, &mut attachment.owner).await;
            client.execute("CREATE TRIGGER receiver_ignored_assertion BEFORE INSERT ON sharing_relay_upstream BEGIN SELECT RAISE(IGNORE); END",hiqlite::params!()).await.expect("actual ignored assertion fixture");
            client
                .execute(
                    "UPDATE sharing_assignments SET enabled=0",
                    hiqlite::params!(),
                )
                .await
                .expect("revoked original assignment");
            let before = read()
                .await
                .expect("before ignored assertion")
                .pop()
                .expect("row")
                .value;
            assert_eq!(
                store
                    .attach_receiver_source(&fresh, &attachment)
                    .await
                    .expect("actual pre-trigger assertion"),
                ReceiverSourceWrite::Refused
            );
            assert_eq!(
                read()
                    .await
                    .expect("refusal atomic")
                    .pop()
                    .expect("row")
                    .value,
                before
            );
            client
                .execute(
                    "DROP TRIGGER receiver_ignored_assertion",
                    hiqlite::params!(),
                )
                .await
                .expect("remove fixture trigger");
            client
                .execute(
                    "UPDATE sharing_assignments SET enabled=1",
                    hiqlite::params!(),
                )
                .await
                .expect("restore fixture");
            let fresh = prove_owner(&store, &intent, &mut attachment.owner).await;
            assert_eq!(
                store
                    .attach_receiver_source(&fresh, &attachment)
                    .await
                    .expect("actual attached commit"),
                ReceiverSourceWrite::Applied
            );
            let snapshot = store
                .receiver_source_binding(&fresh, &attachment.owner)
                .await
                .expect("actual reader")
                .expect("retained binding");
            assert_eq!(
                snapshot.binding.source_incarnation_id,
                attachment.binding.source_incarnation_id
            );
            assert_eq!(
                snapshot
                    .binding
                    .capability_envelope
                    .to_persist()
                    .expect("envelope"),
                attachment
                    .binding
                    .capability_envelope
                    .to_persist()
                    .expect("envelope")
            );
            assert!(snapshot.response_json.is_none());
            let fresh = prove_owner(&store, &intent, &mut attachment.owner).await;
            client
                .execute(
                    "UPDATE sharing_assignments SET enabled=0",
                    hiqlite::params!(),
                )
                .await
                .expect("reader scope loss");
            assert!(store
                .receiver_source_binding(&fresh, &attachment.owner)
                .await
                .expect("scope refusal")
                .is_none());
            client
                .execute(
                    "UPDATE sharing_assignments SET enabled=1",
                    hiqlite::params!(),
                )
                .await
                .expect("restore scope");
            let before = read()
                .await
                .expect("attached census")
                .pop()
                .expect("row")
                .value;
            let fresh = prove_owner(&store, &intent, &mut attachment.owner).await;
            assert_eq!(
                store
                    .attach_receiver_source(&fresh, &attachment)
                    .await
                    .expect("exact attachment replay"),
                ReceiverSourceWrite::Replay
            );
            assert_eq!(
                read()
                    .await
                    .expect("unchanged replay")
                    .pop()
                    .expect("row")
                    .value,
                before
            );
            let fresh = prove_owner(&store, &intent, &mut attachment.owner).await;
            let mut wrong = attachment.clone();
            wrong.binding.source_session_id = Uuid::new_v4();
            assert_eq!(
                store
                    .attach_receiver_source(&fresh, &wrong)
                    .await
                    .expect("no Source rebind"),
                ReceiverSourceWrite::Refused
            );
            let fresh = prove_owner(&store, &intent, &mut attachment.owner).await;
            let target = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock")
                .as_millis() as i64
                + 30_000;
            let bound_renewal = ReceiverSourceRenewal {
                attachment: attachment.clone(),
                lease_expires_at_ms: target,
            };
            assert_eq!(
                store
                    .renew_receiver_source_session(&fresh, &bound_renewal)
                    .await
                    .expect("attached blocked renewal"),
                ReceiverSourceWrite::Applied
            );
            assert_eq!(
                store
                    .renew_receiver_source_session(&fresh, &bound_renewal)
                    .await
                    .expect("renewal replay"),
                ReceiverSourceWrite::Replay
            );
            attachment.owner.lease_expires_at_ms = target;
            let fresh = prove_owner(&store, &intent, &mut attachment.owner).await;
            let mut publication=ReceiverSourcePublication {attachment:attachment.clone(),response_json:serde_json::json!({"session_id":attachment.owner.session_id.to_string(),"file_id":"0"}).to_string()};
            client
                .execute(
                    "UPDATE sharing_assignments SET enabled=0",
                    hiqlite::params!(),
                )
                .await
                .expect("publication revocation");
            let before = read()
                .await
                .expect("before publication refusal")
                .pop()
                .expect("row")
                .value;
            assert_eq!(
                store
                    .publish_receiver_source(&fresh, &publication)
                    .await
                    .expect("publication revoked"),
                ReceiverSourceWrite::Refused
            );
            assert_eq!(
                read()
                    .await
                    .expect("atomic publication refusal")
                    .pop()
                    .expect("row")
                    .value,
                before
            );
            client
                .execute(
                    "UPDATE sharing_assignments SET enabled=1",
                    hiqlite::params!(),
                )
                .await
                .expect("restore fixture");
            let fresh = prove_owner(&store, &intent, &mut publication.attachment.owner).await;
            assert_eq!(
                store
                    .publish_receiver_source(&fresh, &publication)
                    .await
                    .expect("actual publication"),
                ReceiverSourceWrite::Applied
            );
            let fresh = prove_owner(&store, &intent, &mut attachment.owner).await;
            let snapshot = store
                .receiver_source_binding(&fresh, &attachment.owner)
                .await
                .expect("published reader")
                .expect("retained publication");
            assert_eq!(
                snapshot.response_json.as_deref(),
                Some(publication.response_json.as_str())
            );
            assert!(store
                .owned_media_sessions(&attachment.owner.owner_node_id, attachment.owner.now_ms)
                .await
                .expect("Local inventory excludes B")
                .is_empty());
            let before = read()
                .await
                .expect("published census")
                .pop()
                .expect("row")
                .value;
            let fresh = prove_owner(&store, &intent, &mut publication.attachment.owner).await;
            assert_eq!(
                store
                    .publish_receiver_source(&fresh, &publication)
                    .await
                    .expect("exact publication replay"),
                ReceiverSourceWrite::Replay
            );
            assert_eq!(
                read()
                    .await
                    .expect("read-only publication replay")
                    .pop()
                    .expect("row")
                    .value,
                before
            );
            assert!(store
                .publish_media_session_activation(
                    &activation.principal,
                    "B-request",
                    &activation.incarnation_id,
                    attachment.owner.now_ms
                )
                .await
                .expect("generic publication excludes remote")
                .is_none());
            let fresh = prove_owner(&store, &intent, &mut attachment.owner).await;
            let request_before:SchemaText=client.query_consistent_map("SELECT json_array(state,response_json,claim_expires_at_ms,updated_at_ms) AS value FROM media_session_requests WHERE incarnation_id=$1",hiqlite::params!(activation.incarnation_id.clone())).await.expect("request before renewal").pop().expect("row");
            let target = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock")
                .as_millis() as i64
                + 30_000;
            let bound_renewal = ReceiverSourceRenewal {
                attachment: attachment.clone(),
                lease_expires_at_ms: target,
            };
            assert_eq!(
                store
                    .renew_receiver_source_session(&fresh, &bound_renewal)
                    .await
                    .expect("published attached renewal"),
                ReceiverSourceWrite::Applied
            );
            let request_after:SchemaText=client.query_consistent_map("SELECT json_array(state,response_json,claim_expires_at_ms,updated_at_ms) AS value FROM media_session_requests WHERE incarnation_id=$1",hiqlite::params!(activation.incarnation_id.clone())).await.expect("request after renewal").pop().expect("row");
            assert_eq!(
                request_before.value, request_after.value,
                "published request never rewritten by renewal"
            );
            use plurx_core::sharing_receiver_progress::{
                ReceiverProgress, ReceiverProgressOutcome,
            };
            use plurx_core::store::SharingReceiverProgressStore;
            attachment.owner.lease_expires_at_ms = target;
            let mut delivery =
                plurx_core::sharing_receiver_delivery::assert_receiver_delivery_contract(
                    &store,
                    &intent,
                    &mut attachment,
                )
                .await;
            let current = renew_owner(&store, &intent, &mut attachment).await;
            delivery.deadline_ms = attachment.owner.lease_expires_at_ms;
            use plurx_core::sharing_receiver_delivery::ReceiverDeliveryWrite;
            use plurx_core::store::SharingReceiverDeliveryStore;
            client.execute("CREATE TRIGGER delivery_ignore_update BEFORE UPDATE ON sharing_delivery_grants BEGIN SELECT RAISE(IGNORE); END",hiqlite::params!()).await.expect("delivery trigger fixture");
            assert_eq!(
                store
                    .revoke_receiver_delivery(&current, &attachment, &delivery.token_hash)
                    .await
                    .expect("ignored revoke refuses"),
                ReceiverDeliveryWrite::Refused
            );
            assert_eq!(
                store
                    .receiver_delivery(&current, &attachment, &delivery.token_hash)
                    .await
                    .expect("rollback keeps active"),
                Some(delivery.clone())
            );
            client
                .execute("DROP TRIGGER delivery_ignore_update", hiqlite::params!())
                .await
                .expect("delivery trigger fixture");
            let current = prove_owner(&store, &intent, &mut attachment.owner).await;
            client.execute("CREATE TRIGGER delivery_ignore_insert BEFORE INSERT ON sharing_delivery_grants BEGIN SELECT RAISE(IGNORE); END",hiqlite::params!()).await.expect("delivery trigger fixture");
            let mut denied_delivery =
                plurx_core::sharing_receiver_delivery::ReceiverDeliveryGrant {
                    token_hash: "d".repeat(64),
                    deadline_ms: delivery.deadline_ms,
                };
            assert_eq!(
                store
                    .issue_receiver_delivery(&current, &attachment, &denied_delivery)
                    .await
                    .expect("ignored insert refuses"),
                ReceiverDeliveryWrite::Refused
            );
            client
                .execute("DROP TRIGGER delivery_ignore_insert", hiqlite::params!())
                .await
                .expect("delivery trigger fixture");
            let current = prove_owner(&store, &intent, &mut attachment.owner).await;
            let mut delivery_renewal =
                plurx_core::sharing_receiver_sessions::ReceiverSourceRenewal {
                    attachment: attachment.clone(),
                    lease_expires_at_ms: std::time::SystemTime::now()
                        .duration_since(std::time::UNIX_EPOCH)
                        .expect("clock")
                        .as_millis() as i64
                        + 30000,
                };
            client.execute("CREATE TRIGGER delivery_ignore_deadline BEFORE UPDATE ON sharing_delivery_grants BEGIN SELECT RAISE(IGNORE); END",hiqlite::params!()).await.expect("renewal trigger fixture");
            assert_eq!(
                store
                    .renew_receiver_source_session(&current, &delivery_renewal)
                    .await
                    .expect("ignored deadline rolls lease back"),
                ReceiverSourceWrite::Refused
            );
            assert_eq!(
                store
                    .receiver_delivery(&current, &attachment, &delivery.token_hash)
                    .await
                    .expect("whole renewal rollback"),
                Some(delivery.clone())
            );
            client
                .execute("DROP TRIGGER delivery_ignore_deadline", hiqlite::params!())
                .await
                .expect("renewal trigger fixture");
            let current =
                prove_owner(&store, &intent, &mut delivery_renewal.attachment.owner).await;
            assert_eq!(
                store
                    .renew_receiver_source_session(&current, &delivery_renewal)
                    .await
                    .expect("owner renewal extends active verifier"),
                ReceiverSourceWrite::Applied
            );
            attachment.owner.lease_expires_at_ms = delivery_renewal.lease_expires_at_ms;
            let current = prove_owner(&store, &intent, &mut attachment.owner).await;
            delivery.deadline_ms = delivery_renewal.lease_expires_at_ms;
            assert_eq!(
                store
                    .receiver_delivery(&current, &attachment, &delivery.token_hash)
                    .await
                    .expect("extended verifier current"),
                Some(delivery.clone())
            );
            assert!(store
                .receiver_delivery(&current, &attachment, &"e".repeat(64))
                .await
                .expect("revoked verifier never resurrects")
                .is_none());
            let current =
                prove_owner(&store, &intent, &mut delivery_renewal.attachment.owner).await;
            assert_eq!(
                store
                    .renew_receiver_source_session(&current, &delivery_renewal)
                    .await
                    .expect("exact renewed verifier replay"),
                ReceiverSourceWrite::Replay
            );
            let mut progress = ReceiverProgress {
                attachment: attachment.clone(),
                sequence: 10,
                position_ms: 5000,
                duration_ms: Some(60_000),
                watched: false,
            };
            let watch_census="SELECT json_array((SELECT json_group_array(json_array(source_server_id,catalogue_epoch,remote_library_id,remote_item_id,user_id,position_ms,duration_ms,watched,sequence,updated_at_ms)) FROM sharing_watch),(SELECT count(*) FROM watch_state),(SELECT count(*) FROM watched_outbox)) AS value";
            let watch_read =
                || client.query_consistent_map::<SchemaText, _>(watch_census, hiqlite::params!());
            let current = prove_owner(&store, &intent, &mut progress.attachment.owner).await;
            client.execute("CREATE TRIGGER receiver_ignored_history BEFORE INSERT ON sharing_watch BEGIN SELECT RAISE(IGNORE); END",hiqlite::params!()).await.expect("ignored insert fixture");
            assert_eq!(
                store
                    .save_receiver_progress(&current, &progress)
                    .await
                    .expect("actual ignored insert refusal"),
                ReceiverProgressOutcome::Refused
            );
            client
                .execute("DROP TRIGGER receiver_ignored_history", hiqlite::params!())
                .await
                .expect("remove trigger");
            let current = prove_owner(&store, &intent, &mut progress.attachment.owner).await;
            client.execute("CREATE TRIGGER receiver_history_revokes_scope AFTER INSERT ON sharing_watch BEGIN UPDATE sharing_assignments SET enabled=0; END",hiqlite::params!()).await.expect("replicated within-write revocation");
            assert_eq!(
                store
                    .save_receiver_progress(&current, &progress)
                    .await
                    .expect("actual post-write authority refusal"),
                ReceiverProgressOutcome::Refused
            );
            let scope_rows:SchemaText=client.query_consistent_map("SELECT json_array(min(enabled),(SELECT count(*) FROM sharing_watch)) AS value FROM sharing_assignments",hiqlite::params!()).await.expect("actual scope/history rollback").pop().expect("row");
            assert_eq!(scope_rows.value, "[1,0]");
            client
                .execute(
                    "DROP TRIGGER receiver_history_revokes_scope",
                    hiqlite::params!(),
                )
                .await
                .expect("remove fixture");
            let current = prove_owner(&store, &intent, &mut progress.attachment.owner).await;
            assert_eq!(
                store
                    .save_receiver_progress(&current, &progress)
                    .await
                    .expect("actual ordered progress"),
                ReceiverProgressOutcome::Applied
            );
            let before = watch_read()
                .await
                .expect("history")
                .pop()
                .expect("row")
                .value;
            let current = prove_owner(&store, &intent, &mut progress.attachment.owner).await;
            assert_eq!(
                store
                    .save_receiver_progress(&current, &progress)
                    .await
                    .expect("actual duplicate"),
                ReceiverProgressOutcome::Replay
            );
            assert_eq!(
                watch_read()
                    .await
                    .expect("replay timestamp")
                    .pop()
                    .expect("row")
                    .value,
                before
            );
            progress.sequence = 9;
            let current = prove_owner(&store, &intent, &mut progress.attachment.owner).await;
            assert_eq!(
                store
                    .save_receiver_progress(&current, &progress)
                    .await
                    .expect("actual old update"),
                ReceiverProgressOutcome::Stale
            );
            progress.sequence = 10;
            progress.position_ms = 5001;
            let current = prove_owner(&store, &intent, &mut progress.attachment.owner).await;
            assert_eq!(
                store
                    .save_receiver_progress(&current, &progress)
                    .await
                    .expect("actual duplicate conflict"),
                ReceiverProgressOutcome::Conflict
            );
            assert_eq!(
                watch_read()
                    .await
                    .expect("no conflict mutation")
                    .pop()
                    .expect("row")
                    .value,
                before
            );
            progress.sequence = 11;
            let current = prove_owner(&store, &intent, &mut progress.attachment.owner).await;
            client.execute("CREATE TRIGGER receiver_ignored_history BEFORE UPDATE ON sharing_watch BEGIN SELECT RAISE(IGNORE); END",hiqlite::params!()).await.expect("ignored update fixture");
            assert_eq!(
                store
                    .save_receiver_progress(&current, &progress)
                    .await
                    .expect("actual ignored update refusal"),
                ReceiverProgressOutcome::Refused
            );
            client
                .execute("DROP TRIGGER receiver_ignored_history", hiqlite::params!())
                .await
                .expect("remove trigger");
            for (change,restore) in [
                (format!("UPDATE tokens SET token_hash='progress-revoked' WHERE token_hash='{hash}'"),format!("UPDATE tokens SET token_hash='{hash}' WHERE token_hash='progress-revoked'")),
                ("UPDATE sharing_assignments SET enabled=0".into(),"UPDATE sharing_assignments SET enabled=1".into()),
                ("UPDATE job_leases SET fence=fence+1".into(),"UPDATE job_leases SET fence=fence-1".into()),
                ("UPDATE sharing_relay_upstream SET source_incarnation_id='00000000-0000-4000-a000-000000000001'".into(),format!("UPDATE sharing_relay_upstream SET source_incarnation_id='{}'",attachment.binding.source_incarnation_id)),
                ("UPDATE media_sessions SET publication_ready_at_ms=9223372036854775807".into(),"UPDATE media_sessions SET publication_ready_at_ms=0".into()),
            ] {
                let current = renew_owner(&store, &intent, &mut attachment).await;
                denied_delivery.deadline_ms = attachment.owner.lease_expires_at_ms;
                progress.attachment = attachment.clone();
                client.execute(change,hiqlite::params!()).await.expect("current progress authority loss");
                client.execute("CREATE TRIGGER receiver_ignored_progress_assertion BEFORE INSERT ON sharing_relay_upstream BEGIN SELECT RAISE(IGNORE); END",hiqlite::params!()).await.expect("ignored assertion fixture");
                assert!(store.receiver_delivery(&current,&attachment,&delivery.token_hash).await.expect("scope reader refusal").is_none());
                    assert_eq!(store.issue_receiver_delivery(&current,&attachment,&denied_delivery).await.expect("same-write grant refusal"),ReceiverDeliveryWrite::Refused);
                    assert_eq!(store.revoke_receiver_delivery(&current,&attachment,&delivery.token_hash).await.expect("same-write revoke refusal"),ReceiverDeliveryWrite::Refused);
                    assert_eq!(store.save_receiver_progress(&current,&progress).await.expect("actual same-write refusal"),ReceiverProgressOutcome::Refused);
                assert_eq!(watch_read().await.expect("history preserved").pop().expect("row").value,before);
                client.execute("DROP TRIGGER receiver_ignored_progress_assertion",hiqlite::params!()).await.expect("remove trigger");
                client.execute(restore,hiqlite::params!()).await.expect("restore authority");
            }
            let current = prove_owner(&store, &intent, &mut progress.attachment.owner).await;
            assert_eq!(
                store
                    .save_receiver_progress(&current, &progress)
                    .await
                    .expect("actual next sequence"),
                ReceiverProgressOutcome::Applied
            );
            let history_rows:SchemaText=client.query_consistent_map("SELECT json_array(count(*),max(sequence),(SELECT count(*) FROM watch_state),(SELECT count(*) FROM watched_outbox)) AS value FROM sharing_watch",hiqlite::params!()).await.expect("B private row only").pop().expect("row");
            assert_eq!(history_rows.value, "[1,11,0,0]");
            let later = now + 7 * 24 * 60 * 60 * 1000;
            store
                .maintain_media_sessions(later)
                .await
                .expect("expiry plus retention sweep");
            assert!(store
                .media_session_route_by_incarnation(&activation.incarnation_id)
                .await
                .expect("retained unresolved route")
                .is_some());
            let claim = store
                .claim_media_session_request(
                    &activation.principal,
                    "B-request",
                    &activation.request_fingerprint,
                    "B-playback",
                    &Uuid::new_v4().to_string(),
                    later,
                    later + 30_000,
                )
                .await
                .expect("no replacement of unknown Source start");
            assert!(!matches!(claim, MediaSessionRequestClaim::Acquired { .. }));
            use plurx_core::{
                sharing_receiver_retirement::{
                    ReceiverRetirementDisposition, ReceiverRetirementOutcome,
                    ReceiverRetirementReason, ReceiverRetirementWitness,
                },
                store::SharingReceiverRetirementStore,
            };
            // Metadata-only witness fixture: no Source worker/End proof claimed.
            struct MetadataWitness {
                intent: ReceiverSessionIntent,
                attachment: ReceiverSourceAttachment,
                confirmation: String,
            }
            impl ReceiverRetirementWitness for MetadataWitness {
                fn intent(&self) -> &ReceiverSessionIntent {
                    &self.intent
                }
                fn owner(&self) -> &ReceiverSourceOwner {
                    &self.attachment.owner
                }
                fn binding(&self) -> Option<&ReceiverSourceBinding> {
                    Some(&self.attachment.binding)
                }
                fn disposition(&self) -> ReceiverRetirementDisposition {
                    ReceiverRetirementDisposition::SourceSettled
                }
                fn reason(&self) -> ReceiverRetirementReason {
                    ReceiverRetirementReason::AdminStop
                }
                fn confirmation_id(&self) -> &str {
                    &self.confirmation
                }
            }
            let retained = store
                .media_session_route_by_incarnation(&activation.incarnation_id)
                .await
                .expect("retained swept route")
                .expect("Source obligation retained");
            attachment.owner.lease_expires_at_ms = retained.lease_expires_at_ms;
            let mut witness = MetadataWitness {
                intent: intent.clone(),
                attachment: attachment.clone(),
                confirmation: "a".repeat(64),
            };
            assert_eq!(
                store
                    .retire_receiver_session(&witness)
                    .await
                    .expect("absent ingress custody stays refused"),
                ReceiverRetirementOutcome::Refused
            );
            seal_metadata_receiver_ingress(&store, &activation.incarnation_id).await;
            client.execute("UPDATE sharing_delivery_grants SET state='active' WHERE token_hash=? AND incarnation_id=?",hiqlite::params![delivery.token_hash.clone(),attachment.owner.incarnation_id]).await.expect("retained grant corruption fixture");
            client.execute("CREATE TRIGGER retirement_ignore_grant BEFORE UPDATE ON sharing_delivery_grants BEGIN SELECT RAISE(IGNORE); END",hiqlite::params!()).await.expect("ignored grant revocation");
            assert_eq!(
                store
                    .retire_receiver_session(&witness)
                    .await
                    .expect("actual ignored grant refuses"),
                ReceiverRetirementOutcome::Refused
            );
            client
                .execute("DROP TRIGGER retirement_ignore_grant", hiqlite::params!())
                .await
                .expect("restore grant writer");
            let node = witness.attachment.owner.owner_node_id.clone();
            witness.attachment.owner.owner_node_id = "foreign-retirement-owner".into();
            assert_eq!(
                store
                    .retire_receiver_session(&witness)
                    .await
                    .expect("foreign owner refuses"),
                ReceiverRetirementOutcome::Refused
            );
            witness.attachment.owner.owner_node_id = node;
            client.execute("CREATE TRIGGER retirement_ignore_delete BEFORE DELETE ON sharing_relay_upstream BEGIN SELECT RAISE(IGNORE); END",hiqlite::params!()).await.expect("ignore deletion fixture");
            let before = read().await.expect("preimage").pop().expect("row").value;
            assert_eq!(
                store
                    .retire_receiver_session(&witness)
                    .await
                    .expect("ignored delete refuses"),
                ReceiverRetirementOutcome::Refused
            );
            assert_eq!(
                read()
                    .await
                    .expect("atomic rollback")
                    .pop()
                    .expect("row")
                    .value,
                before
            );
            client
                .execute("DROP TRIGGER retirement_ignore_delete", hiqlite::params!())
                .await
                .expect("remove fixture");
            client
                .execute("DELETE FROM users WHERE id=$1", hiqlite::params!(user.id))
                .await
                .expect("real user-delete trigger");
            let deleted = store
                .media_session_route_by_incarnation(&activation.incarnation_id)
                .await
                .expect("deleted route retained")
                .expect("Source metadata retained");
            witness.attachment.owner.lease_expires_at_ms = deleted.lease_expires_at_ms;
            assert_eq!(
                store
                    .retire_receiver_session(&witness)
                    .await
                    .expect("confirmed cleanup without login"),
                ReceiverRetirementOutcome::Applied
            );
            let after = read().await.expect("receipt").pop().expect("row").value;
            assert_eq!(
                store
                    .retire_receiver_session(&witness)
                    .await
                    .expect("exact retry"),
                ReceiverRetirementOutcome::Replay
            );
            assert_eq!(
                read()
                    .await
                    .expect("readonly retry")
                    .pop()
                    .expect("row")
                    .value,
                after
            );
            witness.confirmation = "b".repeat(64);
            assert_eq!(
                store
                    .retire_receiver_session(&witness)
                    .await
                    .expect("no receipt rebind"),
                ReceiverRetirementOutcome::Refused
            );
            assert!(store
                .activate_receiver_media_session(&authority, &activation)
                .await
                .expect("missing adjunct refuses")
                .is_none());
        } else {
            assert!(store
                .media_session_route_by_incarnation(&activation.incarnation_id)
                .await
                .expect("no partial route")
                .is_none());
            let rows = client
                .query_consistent_map::<SchemaText, _>(
                    "SELECT CAST(count(*) AS TEXT) AS value FROM job_leases WHERE resource=$1",
                    hiqlite::params!(format!("session:{}", activation.incarnation_id)),
                )
                .await;
            assert!(rows.is_ok(), "lease census available");
            assert_eq!(
                rows.expect("lease census").first().expect("count").value,
                "0"
            );
        }
    }
}

/// This witness exercises metadata only; it never represents a Source producer
/// or creates the private daemon's joined no-send evidence.
struct PendingClaimMetadata {
    intent: ReceiverSessionIntent,
    owner: plurx_core::sharing_receiver_retirement::ReceiverPendingOwner,
}
impl plurx_core::sharing_receiver_retirement::ReceiverPendingRetirementWitness
    for PendingClaimMetadata
{
    fn intent(&self) -> &ReceiverSessionIntent {
        &self.intent
    }
    fn request_id(&self) -> &str {
        "pending-retirement"
    }
    fn playback_id(&self) -> &str {
        "pending-player"
    }
    fn owner(&self) -> &plurx_core::sharing_receiver_retirement::ReceiverPendingOwner {
        &self.owner
    }
    fn confirmation_id(&self) -> &str {
        "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
    }
}
#[test]
fn sharing_receiver_pending_retirement_three_voters_refuses_takeover_and_ignored_writes() {
    startup_observer::run_full_hiqlite_fixture(
        "sharing_receiver_pending_retirement_three_voters_refuses_takeover_and_ignored_writes",
        || async {
            let _case = HIQLITE_CASE.lock().await;
            source_contract::with_cluster(|cluster| Box::pin(sharing_receiver_pending_retirement_three_voters_refuses_takeover_and_ignored_writes_scenario(cluster))).await;
        },
    );
}

async fn sharing_receiver_pending_retirement_three_voters_refuses_takeover_and_ignored_writes_scenario(
    cluster: &source_contract::SourceContractCluster,
) {
    use plurx_core::{
        domain::MediaSessionRequestClaim,
        sharing_receiver_retirement::{ReceiverPendingOwner, ReceiverRetirementOutcome},
        store::SharingReceiverRetirementStore,
    };
    let store = cluster.open_store().await;
    let client = cluster.client();
    assert_eq!(
        client
            .metrics_db()
            .await
            .expect("real roster")
            .membership_config
            .voter_ids()
            .count(),
        3
    );
    cluster.install_source().await;
    for assigned in [false, true] {
        let user = store
            .create_user(&format!("pending-{assigned}"), "hash", false)
            .await
            .expect("real B user");
        let hash = if assigned { "b" } else { "c" }.repeat(64);
        store
            .create_token(&hash, user.id, None)
            .await
            .expect("actual login");
        let scope = ReceiverCatalogueScope {
            import_id: Uuid::new_v4(),
            source_server_id: Uuid::new_v4(),
            catalogue_epoch: Uuid::new_v4(),
            lifecycle_generation: 1,
            assignment_generation: 1,
            endpoint_generation: 1,
            claim_id: Uuid::new_v4(),
            remote_grant_id: Uuid::new_v4(),
            libraries: vec![SourceId::parse("0").expect("zero")],
        };
        let recipe = RemoteSourceRecipe {
            receiver_limits: None,
            kind: ReceiverProducerKind::RemoteSource,
            version: 1,
            reference: SharedReference {
                import_id: scope.import_id,
                server_id: scope.source_server_id,
                catalogue_epoch: scope.catalogue_epoch,
                library_id: scope.libraries[0].clone(),
                item_id: SourceId::parse("9223372036854775807").expect("item"),
            },
            lifecycle_generation: 1,
            file_id: SourceId::parse("0").expect("file"),
            file_revision: FileRevision::parse(&"d".repeat(64)).expect("revision"),
            source_request_id: Uuid::new_v4(),
            parent_login_hash: hash.clone(),
            request_json: "{\"start\":17}".into(),
        };
        let mut w = PendingClaimMetadata {
            intent: ReceiverSessionIntent {
                scope,
                user_id: user.id,
                login_hash: hash,
                recipe,
                source_position_ms: 0,
            },
            owner: ReceiverPendingOwner::Unassigned,
        };
        let principal = PlaybackPrincipal::LocalUser { user_id: user.id };
        let inc = w.intent.recipe.source_request_id.to_string();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_millis() as i64;
        assert!(matches!(
            store
                .claim_media_session_request(
                    &principal,
                    "pending-retirement",
                    &w.intent.recipe.request_fingerprint().expect("fp"),
                    "pending-player",
                    &inc,
                    now,
                    now + 30000
                )
                .await
                .expect("real claim"),
            MediaSessionRequestClaim::Acquired { .. }
        ));
        if assigned {
            assert!(store
                .assign_media_session_request_owner(
                    &principal,
                    "pending-retirement",
                    &inc,
                    "owned-B",
                    now
                )
                .await
                .expect("real assignment"));
            w.owner = ReceiverPendingOwner::Assigned("owned-B".into());
        }
        client.execute("CREATE TRIGGER pending_ignore_assertion BEFORE INSERT ON sharing_relay_upstream BEGIN SELECT RAISE(IGNORE); END",hiqlite::params!()).await.expect("ignored assertion cannot mask refusal");
        client.execute("UPDATE media_session_requests SET owner_node_id='foreign-B' WHERE incarnation_id=$1",hiqlite::params!(inc.clone())).await.expect("foreign takeover");
        assert_eq!(
            store
                .retire_pending_receiver_request(&w)
                .await
                .expect("foreign refuses"),
            ReceiverRetirementOutcome::Refused
        );
        client.execute("UPDATE media_session_requests SET owner_node_id=json_extract($1,'$') WHERE incarnation_id=$2",hiqlite::params!(if assigned {"\"owned-B\""}else{"null"},inc.clone())).await.expect("restore captured owner");
        client.execute("CREATE TRIGGER pending_ignore_update BEFORE UPDATE ON media_session_requests BEGIN SELECT RAISE(IGNORE); END",hiqlite::params!()).await.expect("ignored UPDATE");
        assert_eq!(
            store
                .retire_pending_receiver_request(&w)
                .await
                .expect("suppressed update refuses"),
            ReceiverRetirementOutcome::Refused
        );
        let row = client
            .query_consistent_map::<SchemaText, _>(
                "SELECT state AS value FROM media_session_requests WHERE incarnation_id=$1",
                hiqlite::params!(inc.clone()),
            )
            .await
            .expect("whole rollback");
        assert_eq!(row[0].value, "starting");
        client
            .execute("DROP TRIGGER pending_ignore_update", hiqlite::params!())
            .await
            .expect("release trigger");
        client
            .execute(
                "INSERT INTO job_leases VALUES($1,'owned-B',1,1,1,1)",
                hiqlite::params!(format!("session:{inc}")),
            )
            .await
            .expect("expired lease retained");
        assert_eq!(
            store
                .retire_pending_receiver_request(&w)
                .await
                .expect("expiry not evidence"),
            ReceiverRetirementOutcome::Refused
        );
        client
            .execute(
                "DELETE FROM job_leases WHERE resource=$1",
                hiqlite::params!(format!("session:{inc}")),
            )
            .await
            .expect("fixture release");
        assert!(store
            .delete_token(&w.intent.login_hash)
            .await
            .expect("actual logout"));
        assert_eq!(
            store
                .retire_pending_receiver_request(&w)
                .await
                .expect("joined metadata fixture after logout"),
            ReceiverRetirementOutcome::Applied
        );
        let before=client.query_consistent_map::<SchemaText,_>("SELECT json_array(state,response_json,claim_expires_at_ms,updated_at_ms) AS value FROM media_session_requests WHERE incarnation_id=$1",hiqlite::params!(inc.clone())).await.expect("terminal snapshot");
        assert_eq!(
            store
                .retire_pending_receiver_request(&w)
                .await
                .expect("exact retry"),
            ReceiverRetirementOutcome::Replay
        );
        let after=client.query_consistent_map::<SchemaText,_>("SELECT json_array(state,response_json,claim_expires_at_ms,updated_at_ms) AS value FROM media_session_requests WHERE incarnation_id=$1",hiqlite::params!(inc.clone())).await.expect("read-only");
        assert_eq!(before[0].value, after[0].value);
        client
            .execute("DROP TRIGGER pending_ignore_assertion", hiqlite::params!())
            .await
            .expect("next case");
    }
}

/// Metadata-only witness: the claim CAS stands in for the daemon's private
/// no-send evidence. It never represents a Source End receipt.
struct OrphanNeverDispatched {
    intent: ReceiverSessionIntent,
    owner: plurx_core::sharing_receiver_sessions::ReceiverSourceOwner,
}
impl plurx_core::sharing_receiver_retirement::ReceiverRetirementWitness for OrphanNeverDispatched {
    fn intent(&self) -> &ReceiverSessionIntent {
        &self.intent
    }
    fn owner(&self) -> &plurx_core::sharing_receiver_sessions::ReceiverSourceOwner {
        &self.owner
    }
    fn binding(&self) -> Option<&plurx_core::sharing_receiver_sessions::ReceiverSourceBinding> {
        None
    }
    fn disposition(
        &self,
    ) -> plurx_core::sharing_receiver_retirement::ReceiverRetirementDisposition {
        plurx_core::sharing_receiver_retirement::ReceiverRetirementDisposition::NeverDispatched
    }
    fn reason(&self) -> plurx_core::sharing_receiver_retirement::ReceiverRetirementReason {
        plurx_core::sharing_receiver_retirement::ReceiverRetirementReason::Replaced
    }
    fn confirmation_id(&self) -> &str {
        "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd"
    }
}

#[test]
fn sharing_receiver_orphan_three_voters_exclusive_claim_fence_and_confirmed_retire() {
    startup_observer::run_full_hiqlite_fixture(
        "sharing_receiver_orphan_three_voters_exclusive_claim_fence_and_confirmed_retire",
        || async {
            let _case = HIQLITE_CASE.lock().await;
            source_contract::with_cluster(|cluster| Box::pin(sharing_receiver_orphan_three_voters_exclusive_claim_fence_and_confirmed_retire_scenario(cluster))).await;
        },
    );
}

async fn sharing_receiver_orphan_three_voters_exclusive_claim_fence_and_confirmed_retire_scenario(
    cluster: &source_contract::SourceContractCluster,
) {
    use plurx_core::{
        domain::MediaSessionRequestClaim,
        sharing_receiver_retirement::{ReceiverOrphanClaimOutcome, ReceiverRetirementOutcome},
        sharing_receiver_sessions::{
            ReceiverDispatchRecord, ReceiverPendingRenewal, ReceiverSourceWrite,
        },
        store::{
            sharing_receiver_orphans::RECEIVER_ORPHAN_GRACE_MS, SharingReceiverRetirementStore,
        },
    };
    let store = cluster.open_store().await;
    let client = cluster.client();
    assert_eq!(
        client
            .metrics_db()
            .await
            .expect("membership")
            .membership_config
            .voter_ids()
            .count(),
        3
    );
    cluster.install_source().await;
    assert_eq!(
        store
            .get_setting("sharing_enabled")
            .await
            .expect("saved Source choice")
            .as_deref(),
        Some("true")
    );
    let user = store
        .create_user("B-orphan", "fixture-password-hash", false)
        .await
        .expect("B user");
    let hash = "f".repeat(64);
    store
        .create_token(&hash, user.id, None)
        .await
        .expect("B login");
    let scope = ReceiverCatalogueScope {
        import_id: Uuid::new_v4(),
        source_server_id: Uuid::new_v4(),
        catalogue_epoch: Uuid::new_v4(),
        lifecycle_generation: 1,
        assignment_generation: 1,
        endpoint_generation: 1,
        claim_id: Uuid::new_v4(),
        remote_grant_id: Uuid::new_v4(),
        libraries: vec![SourceId::parse("0").expect("Source zero")],
    };
    client
        .execute(
            "INSERT INTO sharing_viewers VALUES($1,$2)",
            hiqlite::params!(user.id, Uuid::new_v4().to_string()),
        )
        .await
        .expect("viewer");
    client.execute("INSERT INTO sharing_imports(id,source_server_id,catalogue_epoch,source_name,claim_id,remote_grant_id,credential_envelope,endpoints_json,assignment_generation,lifecycle_generation,endpoint_generation,state,created_at_ms,updated_at_ms) VALUES($1,$2,$3,'Source',$4,$5,'fixture not opened','[]',1,1,1,'active',1000,1000)",hiqlite::params!(scope.import_id.to_string(),scope.source_server_id.to_string(),scope.catalogue_epoch.to_string(),scope.claim_id.to_string(),scope.remote_grant_id.to_string())).await.expect("import");
    client
        .execute(
            "INSERT INTO sharing_assignments VALUES($1,'0',$2,1)",
            hiqlite::params!(scope.import_id.to_string(), user.id),
        )
        .await
        .expect("assignment");
    let recipe = RemoteSourceRecipe {
        receiver_limits: None,
        kind: ReceiverProducerKind::RemoteSource,
        version: 1,
        reference: SharedReference {
            import_id: scope.import_id,
            server_id: scope.source_server_id,
            catalogue_epoch: scope.catalogue_epoch,
            library_id: scope.libraries[0].clone(),
            item_id: SourceId::parse("9223372036854775807").expect("lossless item"),
        },
        lifecycle_generation: 1,
        file_id: SourceId::parse("0").expect("Source file zero"),
        file_revision: FileRevision::parse(&"a".repeat(64)).expect("revision"),
        source_request_id: Uuid::new_v4(),
        parent_login_hash: hash.clone(),
        request_json: "{\"caps_v2\":{}}".into(),
    };
    let intent = ReceiverSessionIntent {
        scope,
        user_id: user.id,
        login_hash: hash,
        recipe: recipe.clone(),
        source_position_ms: 0,
    };
    let authority = store
        .prepare_receiver_session_authority(intent.clone())
        .await
        .expect("proof")
        .expect("current proof");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_millis() as i64;
    let inc = recipe.source_request_id.to_string();
    let activation = MediaSessionActivation {
        incarnation_id: inc.clone(),
        session_id: Uuid::new_v4().to_string(),
        principal: PlaybackPrincipal::LocalUser { user_id: user.id },
        playback_id: "B-playback".into(),
        recovery_epoch: Uuid::new_v4().to_string(),
        expected_predecessor_incarnation_id: None,
        fence_predecessor: true,
        request_id: Some("B-request".into()),
        request_fingerprint: recipe.request_fingerprint().expect("complete fingerprint"),
        owner_node_id: "B-dead".into(),
        recipe_json: serde_json::to_string(&recipe).expect("recipe"),
        response_json: "{}".into(),
        publication_ready_at_ms: MEDIA_SESSION_PUBLICATION_BLOCKED,
        media_origin_ms: 0,
        now_ms: now,
        lease_expires_at_ms: now + 30_000,
        expected_desired_revision: None,
    };
    assert!(matches!(
        store
            .claim_media_session_request(
                &activation.principal,
                "B-request",
                &activation.request_fingerprint,
                "B-playback",
                &inc,
                now,
                now + 30_000
            )
            .await
            .expect("claim"),
        MediaSessionRequestClaim::Acquired { .. }
    ));
    assert!(store
        .assign_media_session_request_owner(&activation.principal, "B-request", &inc, "B-dead", now)
        .await
        .expect("owner"));
    let route = store
        .activate_receiver_media_session(&authority, &activation)
        .await
        .expect("activation")
        .expect("blocked B route")
        .route;
    let dispatch: SchemaText = client
        .query_consistent_map::<SchemaText, _>(
            "SELECT dispatch_envelope AS value FROM sharing_relay_upstream WHERE incarnation_id=$1",
            hiqlite::params!(inc.clone()),
        )
        .await
        .expect("dispatch marker")
        .remove(0);
    assert_eq!(
        dispatch.value, "none",
        "activation writes the no-dispatch marker"
    );
    assert!(store
        .orphaned_receiver_sessions(None, 16)
        .await
        .expect("inventory")
        .orphans
        .is_empty());
    // The dead owner's last renewal, past the takeover grace.
    let lease = now - RECEIVER_ORPHAN_GRACE_MS - 1_000;
    for sql in [
        "UPDATE media_sessions SET lease_expires_at_ms=$1 WHERE incarnation_id=$2",
        "UPDATE job_leases SET expires_at_ms=$1 WHERE resource='session:'||$2",
        "UPDATE media_session_requests SET claim_expires_at_ms=$1 WHERE incarnation_id=$2",
    ] {
        client
            .execute(sql, hiqlite::params!(lease, inc.clone()))
            .await
            .expect("aged lease");
    }
    let mut page = store
        .orphaned_receiver_sessions(None, 16)
        .await
        .expect("inventory");
    assert!(page.unreadable.is_empty());
    let orphan = page.orphans.pop().expect("one orphan");
    assert!(page.orphans.is_empty());
    assert_eq!(orphan.owner().owner_epoch, route.owner_epoch);
    // Two would-be successors race through the actual Raft log: one wins.
    let (first, second) = tokio::join!(
        store.claim_orphaned_receiver_session(&orphan, "B-first"),
        store.claim_orphaned_receiver_session(&orphan, "B-second"),
    );
    let outcomes = [first.expect("first claim"), second.expect("second claim")];
    let winners: Vec<_> = outcomes
        .iter()
        .filter_map(|o| match o {
            ReceiverOrphanClaimOutcome::Claimed(claimed) => Some(claimed.orphan().clone()),
            _ => None,
        })
        .collect();
    assert_eq!(winners.len(), 1, "exactly one exclusive claim");
    assert!(outcomes
        .iter()
        .any(|o| matches!(o, ReceiverOrphanClaimOutcome::Lost)));
    let won = &winners[0];
    assert_eq!(won.owner().owner_epoch, route.owner_epoch + 1);
    let row: SchemaText = client
        .query_consistent_map::<SchemaText, _>(
            "SELECT json_array(s.owner_node_id,s.owner_epoch,s.lease_expires_at_ms,j.owner_node_id,j.fence,j.expires_at_ms,r.owner_node_id) AS value FROM media_sessions s JOIN job_leases j ON j.resource='session:'||s.incarnation_id JOIN media_session_requests r ON r.incarnation_id=s.incarnation_id WHERE s.incarnation_id=$1",
            hiqlite::params!(inc.clone()),
        )
        .await
        .expect("claimed row")
        .remove(0);
    let node = &won.owner().owner_node_id;
    let epoch = won.owner().owner_epoch;
    let claimed_lease = won.owner().lease_expires_at_ms;
    assert_eq!(
        row.value,
        serde_json::json!([node, epoch, claimed_lease, node, epoch, claimed_lease, node])
            .to_string()
    );
    // Every old-epoch writer is fenced, including the dispatch record.
    let authority = store
        .prepare_receiver_session_authority(intent.clone())
        .await
        .expect("proof")
        .expect("current proof");
    let fresh = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_millis() as i64;
    let stale = ReceiverPendingRenewal {
        incarnation_id: inc.clone(),
        owner_node_id: "B-dead".into(),
        owner_epoch: route.owner_epoch,
        request_id: "B-request".into(),
        now_ms: fresh,
        lease_expires_at_ms: fresh + 30_000,
    };
    assert!(!store
        .renew_pending_receiver_session(&authority, &stale)
        .await
        .expect("renew"));
    let envelope = plurx_core::secrets::CredentialKey::from_bytes([9; 32])
        .seal_sharing(
            plurx_core::secrets::SharingSecretPurpose::Upstream,
            Uuid::new_v4(),
            intent.scope.import_id,
            "late dispatch",
        )
        .expect("sealed");
    assert_eq!(
        store
            .record_receiver_dispatch(
                &authority,
                &ReceiverDispatchRecord {
                    owner: stale,
                    envelope,
                }
            )
            .await
            .expect("record"),
        ReceiverSourceWrite::Refused
    );
    let unsealed_witness = OrphanNeverDispatched {
        intent: won.intent().clone(),
        owner: won.owner().clone(),
    };
    assert_eq!(
        store
            .retire_receiver_session(&unsealed_witness)
            .await
            .expect("absent ingress cannot authorize orphan retirement"),
        ReceiverRetirementOutcome::Refused
    );
    seal_metadata_receiver_ingress(&store, &inc).await;
    let mut old_owner = won.owner().clone();
    old_owner.owner_node_id = "B-dead".into();
    old_owner.owner_epoch = route.owner_epoch;
    old_owner.lease_expires_at_ms = lease;
    assert_eq!(
        store
            .retire_receiver_session(&OrphanNeverDispatched {
                intent: won.intent().clone(),
                owner: old_owner,
            })
            .await
            .expect("old retire"),
        ReceiverRetirementOutcome::Refused
    );
    let witness = OrphanNeverDispatched {
        intent: won.intent().clone(),
        owner: won.owner().clone(),
    };
    assert_eq!(
        store
            .retire_receiver_session(&witness)
            .await
            .expect("confirmed retire"),
        ReceiverRetirementOutcome::Applied
    );
    let census = "SELECT json_array((SELECT json_group_array(json_array(state,owner_node_id,owner_epoch,response_json,updated_at_ms)) FROM media_sessions),(SELECT count(*) FROM sharing_relay_upstream),(SELECT count(*) FROM job_leases)) AS value";
    let settled: SchemaText = client
        .query_consistent_map::<SchemaText, _>(census, hiqlite::params!())
        .await
        .expect("census")
        .remove(0);
    assert_eq!(
        store
            .retire_receiver_session(&witness)
            .await
            .expect("replay"),
        ReceiverRetirementOutcome::Replay
    );
    let replayed: SchemaText = client
        .query_consistent_map::<SchemaText, _>(census, hiqlite::params!())
        .await
        .expect("census")
        .remove(0);
    assert_eq!(settled.value, replayed.value, "replay is read-only");
    assert!(settled.value.contains(",0,0]"), "binding and lease removed");
    assert!(store
        .orphaned_receiver_sessions(None, 16)
        .await
        .expect("inventory")
        .orphans
        .is_empty());
}
