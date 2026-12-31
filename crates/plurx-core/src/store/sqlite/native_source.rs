//! Native Source layout and boot authority, installed under the directory lease.
use super::*;
use crate::secrets::CredentialKey;
use crate::sharing_source_sessions::LocalSourceAuthority;

use crate::store::sharing_source_sessions::{
    NATIVE_AUTHORITY_SCHEMA, NATIVE_DISPATCH_GUARD_SCHEMA,
};

impl SqliteStore {
    pub(crate) async fn publish_native_source_authority(
        &self,
        node_id: &str,
        generation: &str,
        master: &CredentialKey,
    ) -> Result<LocalSourceAuthority, StoreError> {
        if self.source_authority.get().is_some() {
            return Err(StoreError::Identity(
                "native Source authority was already published for this store".into(),
            ));
        }
        let authority = LocalSourceAuthority {
            node_id: node_id.to_owned(),
            boot_id: uuid::Uuid::new_v4(),
            master_fingerprint: master.sharing_purpose_master_fingerprint(),
            generation: generation.to_owned(),
        };
        let authority = self.with_conn(move |connection| {
            let tx = connection.unchecked_transaction()?;
            let existing: Option<String> = tx.query_row(
                "SELECT sql FROM sqlite_master WHERE name='sharing_source_local_authority'",
                [],
                |row| row.get(0),
            ).optional()?;
            match existing.as_deref() {
                None => {
                    crate::store::sharing_source_layout::rebuild_native_source_layout(&tx)?;
                }
                Some(NATIVE_AUTHORITY_SCHEMA) => {}
                Some(_) => return Err(StoreError::Migration("unexpected native Source authority schema".into())),
            }
            let exact_guard: bool = tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='sharing_source_dispatch_guard' AND sql=?1)
                     AND NOT EXISTS(SELECT 1 FROM sharing_source_dispatch_guard)
                     AND NOT EXISTS(SELECT 1 FROM sqlite_master WHERE type='trigger' AND tbl_name IN('sharing_source_dispatch_guard','sharing_source_local_authority'))",
                [NATIVE_DISPATCH_GUARD_SCHEMA],
                |row| row.get(0),
            )?;
            if !exact_guard {
                return Err(StoreError::Migration("invalid native Source dispatch guard".into()));
            }
            let changed = tx.execute(
                "INSERT INTO sharing_source_local_authority SELECT 1,?1,?2,?3,?4
                 WHERE EXISTS(SELECT 1 FROM storage_identity WHERE singleton=1 AND node_id=?1 AND generation=?4)
                 ON CONFLICT(singleton) DO UPDATE SET node_id=excluded.node_id,boot_id=excluded.boot_id,
                   master_fingerprint=excluded.master_fingerprint,generation=excluded.generation",
                rusqlite::params![
                    authority.node_id, authority.boot_id.to_string(), authority.master_fingerprint, authority.generation
                ],
            )?;
            if changed != 1 {
                return Err(StoreError::Identity("native Source authority disagrees with the storage identity".into()));
            }
            tx.commit()?;
            Ok(authority)
        }).await?;
        self.source_authority.set(authority.clone()).map_err(|_| {
            StoreError::Identity(
                "native Source authority was already published for this store".into(),
            )
        })?;
        Ok(authority)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        domain::{
            LibraryKind, MediaSessionActivation, MediaSessionEnd, NewLibrary,
            MEDIA_SESSION_PUBLICATION_BLOCKED,
        },
        playback_principal::PlaybackPrincipal,
        sharing::{InvitationRecord, ShareClaim, SourceId},
        sharing_catalogue_details::CatalogueRevisionKey,
        sharing_ingress_custody::IngressRegistration,
        sharing_source_sessions::{
            SourceAuthority, SourceCapacity, SourceClaimOutcome, SourceIntentRead,
            SourcePublicationAuthorityRead, SourceReleaseOutcome, SourceSessionIntent,
            SourceSessionRequest, SourceWriteAuthorityRead,
        },
        storage::{
            backup::restore_native_backup_artifact, open_native_store_at, NativeStoreHandle,
        },
        store::{
            sharing::{wall_clock_ms, Backend},
            sharing_catalogue_details::SourceDetailsRead,
            sharing_purpose_keys::{install_native_purpose_keys, PurposeKeyInstallation},
            sharing_source_ingress_custody::SourceCustodyWrite,
            LibraryStore, MediaSessionStore, SharingSourceDetailsStore,
            SharingSourceIngressCustodyStore, SharingSourceSessionStore, SharingStore,
        },
    };
    use std::path::PathBuf;
    use uuid::Uuid;

    async fn source_request(handle: &NativeStoreHandle) -> SourceSessionIntent {
        let store = &handle.sqlite;
        let library = store
            .create_library(&NewLibrary {
                name: "Source".into(),
                kind: LibraryKind::Movies,
                paths: vec![PathBuf::from("/synthetic")],
                anime: false,
            })
            .await
            .expect("library");
        let now = wall_clock_ms().expect("clock");
        let grant = Uuid::new_v4();
        let invitation = Uuid::new_v4();
        let credential_hash = "b".repeat(64);
        store
            .create_share_invitation(InvitationRecord {
                id: invitation,
                token_hash: "a".repeat(64),
                library_ids: vec![library.id],
                created_at_ms: now,
                expires_at_ms: now + 60_000,
            })
            .await
            .expect("invitation");
        store
            .claim_share(ShareClaim {
                invitation_id: invitation,
                invitation_hash: "a".repeat(64),
                claim_id: Uuid::new_v4(),
                grant_id: grant,
                recipient_server_id: Uuid::new_v4(),
                recipient_name: "Synthetic recipient".into(),
                credential_hash: credential_hash.clone(),
                now_ms: now,
            })
            .await
            .expect("claim invitation");
        store.approve_share(grant, 1, now).await.expect("grant");
        store
            .sharing_txn(vec![
                ("INSERT INTO items(id,library_id,kind,title,sort_title) VALUES(1,$1,'movie','Movie','movie')".into(),vec![library.id.into()]),
                ("INSERT INTO files(id,item_id,path,size,mtime) VALUES(1,1,'/synthetic/movie.mkv',20,1000)".into(),vec![]),
                ("INSERT INTO settings(key,value,updated_at) VALUES('sharing_enabled','true',1) ON CONFLICT(key) DO UPDATE SET value='true'".into(),vec![]),
            ])
            .await
            .expect("Source media and sharing setting");
        let media = SourceId::parse("1").expect("media id");
        let SourceDetailsRead::Authorized(witness) = store
            .source_item_file_witness(&credential_hash, grant, media.clone(), media.clone())
            .await
            .expect("authorized item-file lookup")
        else {
            panic!("native Source witness missing");
        };
        let identity = store.sharing_identity(now).await.expect("Source identity");
        let envelope = store
            .source_catalogue_revision_key(witness.server, witness.epoch)
            .await
            .expect("revision key lookup")
            .expect("installed native revision key");
        let revision = CatalogueRevisionKey::open(&handle.credential_key, identity, &envelope)
            .expect("open revision key")
            .file_revision(&witness)
            .expect("file revision");
        let SourceIntentRead::Ready(intent) = store
            .prepare_source_session_intent(
                SourceSessionRequest {
                    principal: PlaybackPrincipal::sharing(grant, &"c".repeat(64))
                        .expect("sharing principal"),
                    request_id: "native-source".into(),
                    request_fingerprint: "d".repeat(64),
                    playback_id: "native-source-playback".into(),
                    incarnation_id: Uuid::new_v4(),
                    ingress_registry_boot_id: handle.source_authority.boot_id(),
                    now_ms: now,
                    claim_expires_at_ms: now + 60_000,
                    credential_hash,
                    item_id: media.clone(),
                    file_id: media,
                    file_revision: revision,
                },
                &handle.credential_key,
            )
            .await
            .expect("prepare native Source intent")
        else {
            panic!("native Source intent missing");
        };
        *intent
    }

    #[tokio::test]
    async fn native_source_writes_recheck_boot_master_and_storage_generation() {
        let root = tempfile::tempdir().expect("native test directory");
        let handle = open_native_store_at(root.path(), &root.path().join("credentials.key"))
            .await
            .expect("open native store");
        let store = &handle.sqlite;
        assert_eq!(
            store.sharing_read("SELECT json_quote(count(*)) AS payload FROM sqlite_master WHERE name IN ('cluster_nodes','cluster_node_capabilities','sharing_source_schema_installation')", vec![])
                .await.expect("native schema inventory"),
            ["0"]
        );
        let intent = source_request(&handle).await;
        let proof = SourceAuthority::Local(handle.source_authority.clone());
        let mut wrong_boot = handle.source_authority.clone();
        wrong_boot.boot_id = Uuid::new_v4();
        assert!(!matches!(
            store
                .claim_source_media_session(&intent, &SourceAuthority::Local(wrong_boot))
                .await
                .expect("wrong boot refusal"),
            SourceClaimOutcome::Acquired(_)
        ));
        let SourceClaimOutcome::Acquired(binding) = store
            .claim_source_media_session(&intent, &proof)
            .await
            .expect("claim with local proof")
        else {
            panic!("native Source claim missing");
        };
        let assignment = store
            .assign_source_dispatch(&binding, &handle.credential_key, &proof)
            .await
            .expect("assign with local proof")
            .expect("native Source assignment");
        let slot = IngressRegistration {
            node_id: handle.identity.node_id.clone(),
            boot_id: handle.source_authority.boot_id(),
            connection_id: Uuid::new_v4(),
            driver_sequence: 1,
            registration_sequence: 1,
            closed_confirmation: None,
        };
        assert_eq!(
            store
                .register_source_ingress_custody(&assignment, &slot, &proof)
                .await
                .expect("register native ingress"),
            SourceCustodyWrite::Applied
        );
        let SourceWriteAuthorityRead::Ready(authority) = store
            .prepare_source_activation_authority(&assignment, &handle.credential_key, &proof)
            .await
            .expect("prepare native activation")
        else {
            panic!("native Source activation authority missing");
        };
        assert!(store
            .authorize_source_media_preparation(&authority)
            .await
            .expect("native preparation assertion"));

        let now = wall_clock_ms().expect("clock");
        let mut activation = MediaSessionActivation {
            incarnation_id: binding.incarnation_id.to_string(),
            session_id: Uuid::new_v4().to_string(),
            principal: binding.principal.clone(),
            playback_id: binding.playback_id.clone(),
            recovery_epoch: String::new(),
            expected_predecessor_incarnation_id: None,
            fence_predecessor: true,
            request_id: Some(binding.request_id.clone()),
            request_fingerprint: binding.request_fingerprint.clone(),
            owner_node_id: handle.identity.node_id.clone(),
            recipe_json: "{}".into(),
            response_json: "{}".into(),
            publication_ready_at_ms: MEDIA_SESSION_PUBLICATION_BLOCKED,
            media_origin_ms: 0,
            now_ms: now,
            lease_expires_at_ms: now + 60_000,
            expected_desired_revision: None,
        };
        for (table, column, stale, current) in [
            (
                "sharing_source_local_authority",
                "boot_id",
                Uuid::new_v4().to_string(),
                handle.source_authority.boot_id.to_string(),
            ),
            (
                "sharing_source_local_authority",
                "master_fingerprint",
                "0".repeat(64),
                handle.source_authority.master_fingerprint.clone(),
            ),
            (
                "storage_identity",
                "generation",
                Uuid::new_v4().to_string(),
                handle.source_authority.generation.clone(),
            ),
        ] {
            let change = format!("UPDATE {table} SET {column}=$1 WHERE singleton=1");
            store
                .sharing_txn(vec![(change.clone(), vec![stale.into()])])
                .await
                .expect("replace persisted proof component");
            assert!(!store
                .authorize_source_media_preparation(&authority)
                .await
                .expect("stale preparation refused"));
            assert!(store
                .activate_source_media_session(&authority, &activation)
                .await
                .expect("stale activation refused")
                .is_none());
            assert_eq!(
                store.sharing_read("SELECT json_array((SELECT count(*) FROM media_sessions),(SELECT count(*) FROM media_playback_pointers),(SELECT count(*) FROM job_leases),(SELECT count(*) FROM cache_consumer_pins)) AS payload", vec![])
                    .await.expect("check rollback"),
                ["[0,0,0,0]"]
            );
            store
                .sharing_txn(vec![(change, vec![current.into()])])
                .await
                .expect("restore persisted proof component");
        }
        let SourceWriteAuthorityRead::Ready(authority) = store
            .prepare_source_activation_authority(&assignment, &handle.credential_key, &proof)
            .await
            .expect("refresh native activation")
        else {
            panic!("current native Source activation authority missing");
        };
        activation.now_ms = wall_clock_ms().expect("clock");
        activation.lease_expires_at_ms = activation.now_ms + 60_000;
        let created = store
            .activate_source_media_session(&authority, &activation)
            .await
            .expect("current activation write")
            .expect("native Source route");
        assert_eq!(created.route.session_id, activation.session_id);

        let SourcePublicationAuthorityRead::Ready(publication) = store
            .prepare_source_publication_authority(&assignment, &handle.credential_key, &proof)
            .await
            .expect("prepare native publication")
        else {
            panic!("native Source publication authority missing");
        };
        let stale_boot = Uuid::new_v4();
        let boot_sql = "UPDATE sharing_source_local_authority SET boot_id=$1 WHERE singleton=1";
        store
            .sharing_txn(vec![(boot_sql.into(), vec![stale_boot.into()])])
            .await
            .expect("replace publication boot");
        assert!(store
            .complete_source_media_session_publication(&publication)
            .await
            .expect("stale publication refused")
            .is_none());
        assert_eq!(
            store
                .media_session_route_by_incarnation(&activation.incarnation_id)
                .await
                .expect("read blocked route")
                .expect("blocked route")
                .publication_ready_at_ms,
            MEDIA_SESSION_PUBLICATION_BLOCKED
        );
        store
            .sharing_txn(vec![(boot_sql.into(), vec![slot.boot_id.into()])])
            .await
            .expect("restore publication boot");
        let route = store
            .complete_source_media_session_publication(&publication)
            .await
            .expect("current publication write")
            .expect("published Source route");
        assert_eq!(route.publication_ready_at_ms, 0);

        let end = MediaSessionEnd {
            incarnation_id: route.incarnation_id,
            session_id: route.session_id,
            expected_owner_node_id: route.owner_node_id,
            expected_owner_epoch: route.owner_epoch,
            expected_lease_expires_at_ms: route.lease_expires_at_ms,
            terminal_reason: "deleted".into(),
            now_ms: wall_clock_ms().expect("clock"),
        };
        store
            .sharing_txn(vec![(boot_sql.into(), vec![stale_boot.into()])])
            .await
            .expect("replace End boot");
        assert!(store
            .end_media_session_if_owner(&end)
            .await
            .expect("stale End refused")
            .is_none());
        store
            .sharing_txn(vec![(boot_sql.into(), vec![slot.boot_id.into()])])
            .await
            .expect("restore End boot");
        drop(handle);
        let restarted = open_native_store_at(root.path(), &root.path().join("credentials.key"))
            .await
            .expect("restart native store");
        let current_boot = restarted.source_authority.boot_id();
        assert_ne!(current_boot, slot.boot_id);
        assert!(restarted
            .sqlite
            .superseded_source_incarnations(
                &slot.node_id,
                current_boot,
                Some(binding.incarnation_id()),
                None,
                &proof,
                1
            )
            .await
            .expect("stale proof excluded")
            .is_empty());
        let found = restarted
            .sqlite
            .superseded_source_incarnations(
                &slot.node_id,
                current_boot,
                Some(binding.incarnation_id()),
                None,
                &SourceAuthority::Local(restarted.source_authority.clone()),
                1,
            )
            .await
            .expect("observe superseded boot");
        let [incarnation] = found.as_slice() else {
            panic!("superseded native Source incarnation missing");
        };
        assert_eq!(incarnation.dead_boot(), slot.boot_id);
        assert_eq!(
            restarted
                .sqlite
                .seal_source_ingress_custody(incarnation.assignment())
                .await
                .expect("seal superseded native ledger"),
            SourceCustodyWrite::Applied
        );
        assert_eq!(
            restarted
                .sqlite
                .supersede_source_ingress_custody(incarnation.assignment(), &slot)
                .await
                .expect("reconcile superseded native registration"),
            SourceCustodyWrite::Applied
        );
        let ledger = restarted
            .sqlite
            .source_ingress_custody(incarnation.assignment())
            .await
            .expect("read restarted custody")
            .expect("retained custody");
        assert!(ledger.state.settled());
        assert_eq!(
            restarted
                .sqlite
                .end_media_session_if_owner(&end)
                .await
                .expect("End with current boot")
                .expect("ended route")
                .state,
            "ended"
        );
        // The terminal release reads both rows, so while the binding is held
        // neither may expire.
        let rows = "SELECT json_array((SELECT count(*) FROM media_session_requests),(SELECT count(*) FROM media_sessions)) AS payload";
        restarted
            .sqlite
            .maintain_media_sessions(end.now_ms + 3 * 24 * 60 * 60 * 1000)
            .await
            .expect("days of maintenance");
        assert_eq!(
            restarted
                .sqlite
                .sharing_read(rows, vec![])
                .await
                .expect("rows the release reads"),
            ["[1,1]"]
        );
    }

    #[tokio::test]
    async fn native_restore_preserves_old_custody_without_consuming_current_source_slots() {
        let source = tempfile::tempdir().expect("source directory");
        let key_path = source.path().join("credentials.key");
        let handle = open_native_store_at(source.path(), &key_path)
            .await
            .expect("source store");
        let now = wall_clock_ms().expect("clock");
        let identity = handle
            .sqlite
            .sharing_identity(now)
            .await
            .expect("old identity");
        let mut holds = Vec::new();
        for ordinal in 0..8 {
            let grant = Uuid::new_v4();
            let incarnation = Uuid::new_v4();
            let viewer = "c".repeat(64);
            holds.push((
                "INSERT INTO sharing_source_session_bindings(incarnation_id,owner_key,share_grant_id,share_viewer_key,request_id,request_fingerprint,playback_id,source_server_id,catalogue_epoch,library_id,item_id,file_id,file_revision,reservation_state,created_at_ms) VALUES($1,$2,$3,$4,$5,$6,$5,$7,$8,'1','1','1',$9,'held',$10)".into(),
                vec![incarnation.into(), format!("share:{grant}:{viewer}").into(), grant.into(), viewer.into(),
                    format!("retained-{ordinal}").into(), "d".repeat(64).into(), identity.server_id.into(),
                    identity.catalogue_epoch.into(), "e".repeat(64).into(), now.into()],
            ));
            holds.push((
                "INSERT INTO sharing_ingress_custody VALUES('source',$1,$2,$3,1)".into(),
                vec![
                    incarnation.into(),
                    "a".repeat(64).into(),
                    crate::sharing_ingress_custody::IngressCustodyState::default()
                        .encode()
                        .expect("old custody")
                        .into(),
                ],
            ));
        }
        handle
            .sqlite
            .sharing_txn(holds)
            .await
            .expect("retained old holds and custody");
        let backups = tempfile::tempdir().expect("backup destination");
        let (archive, _) = handle
            .sqlite
            .build_native_backup(
                backups.path().to_owned(),
                handle.identity.clone(),
                key_path,
                handle.credential_key.id().to_owned(),
                "fixture".into(),
            )
            .await
            .expect("native backup with all Source slots held");
        drop(handle);

        let destination = tempfile::tempdir().expect("restore directory");
        restore_native_backup_artifact(&archive, destination.path(), None)
            .await
            .expect("restore full Source ledger");
        let restored = open_native_store_at(
            destination.path(),
            &destination.path().join("credentials.key"),
        )
        .await
        .expect("native boot after restore");
        let intent = source_request(&restored).await;
        assert!(matches!(
            restored
                .sqlite
                .claim_source_media_session(
                    &intent,
                    &SourceAuthority::Local(restored.source_authority.clone())
                )
                .await
                .expect("new identity can claim a live Source slot"),
            SourceClaimOutcome::Acquired(_)
        ));
        assert_eq!(
            restored.sqlite.sharing_read(
                "SELECT json_array(count(*),(SELECT count(*) FROM sharing_ingress_custody WHERE principal_kind='source')) AS payload FROM sharing_source_session_bindings WHERE source_server_id=$1 AND reservation_state='held'",
                vec![identity.server_id.into()]
            ).await.expect("retained old rows"),
            ["[8,9]"]
        );
    }

    /// The owner was away for days while its binding was held. Maintenance
    /// used to delete the request its release reads, and the slot was spent
    /// for good.
    #[tokio::test]
    async fn native_maintenance_keeps_the_request_a_held_source_binding_releases_with() {
        let root = tempfile::tempdir().expect("native test directory");
        let handle = open_native_store_at(root.path(), &root.path().join("credentials.key"))
            .await
            .expect("open native store");
        let store = &handle.sqlite;
        let proof = SourceAuthority::Local(handle.source_authority.clone());
        let intent = source_request(&handle).await;
        let SourceClaimOutcome::Acquired(binding) = store
            .claim_source_media_session(&intent, &proof)
            .await
            .expect("claim")
        else {
            panic!("fresh native binding")
        };
        let assignment = store
            .assign_source_dispatch(&binding, &handle.credential_key, &proof)
            .await
            .expect("assign")
            .expect("actual assignment");
        let requests = || async {
            store
                .sharing_read(
                    "SELECT json_quote(count(*)) AS payload FROM media_session_requests",
                    vec![],
                )
                .await
                .expect("request rows")
        };
        let later = wall_clock_ms().expect("clock") + 3 * 24 * 60 * 60 * 1000;
        store
            .maintain_media_sessions(later)
            .await
            .expect("maintenance while held");
        assert_eq!(requests().await, ["1"]);
        assert_eq!(
            store
                .seal_source_ingress_custody(&assignment)
                .await
                .expect("seal empty ledger"),
            SourceCustodyWrite::Applied
        );
        assert_eq!(
            store
                .settle_source_assigned_without_activation(&assignment)
                .await
                .expect("release after days"),
            SourceReleaseOutcome::Released
        );
        store
            .maintain_media_sessions(later)
            .await
            .expect("maintenance after release");
        assert_eq!(requests().await, ["0"]);
        assert!(matches!(
            store
                .claim_source_media_session(&intent, &proof)
                .await
                .expect("late Start"),
            SourceClaimOutcome::Retired(_)
        ));
    }

    /// A process that died between its claims and their owner assignment left
    /// them held for good, and two such claims refused the whole grant. An
    /// older build's maintenance also deleted their request rows.
    #[tokio::test]
    async fn native_restart_releases_claims_no_owner_was_assigned() {
        let root = tempfile::tempdir().expect("native test directory");
        let key = root.path().join("credentials.key");
        let handle = open_native_store_at(root.path(), &key)
            .await
            .expect("open native store");
        let dead = SourceAuthority::Local(handle.source_authority.clone());
        let node = handle.source_authority.node_id().to_owned();
        let dead_boot = handle.source_authority.boot_id();
        let first = source_request(&handle).await;
        let named = |name: &str, boot: Uuid| {
            let mut intent = first.clone();
            intent.request.request_id = name.into();
            intent.request.playback_id = format!("{name}-playback");
            intent.request.incarnation_id = Uuid::new_v4();
            intent.request.ingress_registry_boot_id = boot;
            intent
        };
        let second = named("second", dead_boot);
        for intent in [&first, &second] {
            assert!(matches!(
                handle
                    .sqlite
                    .claim_source_media_session(intent, &dead)
                    .await
                    .expect("claim"),
                SourceClaimOutcome::Acquired(_)
            ));
        }
        // The claiming boot is still current: nothing is orphaned.
        assert!(handle
            .sqlite
            .superseded_unassigned_source_claims(&node, dead_boot, &dead)
            .await
            .expect("live claims")
            .is_empty());
        handle
            .sqlite
            .sharing_txn(vec![(
                "DELETE FROM media_session_requests WHERE request_id='second'".into(),
                vec![],
            )])
            .await
            .expect("an older build's maintenance");
        drop(handle);

        let restarted = open_native_store_at(root.path(), &key)
            .await
            .expect("restart native store");
        let store = &restarted.sqlite;
        let proof = SourceAuthority::Local(restarted.source_authority.clone());
        let boot = restarted.source_authority.boot_id();
        let third = named("third", boot);
        assert!(matches!(
            store
                .claim_source_media_session(&third, &proof)
                .await
                .expect("a new Start"),
            SourceClaimOutcome::Capacity(SourceCapacity::PendingStarts)
        ));
        assert!(store
            .superseded_unassigned_source_claims(&node, dead_boot, &dead)
            .await
            .expect("the dead boot has no authority")
            .is_empty());
        let claims = store
            .superseded_unassigned_source_claims(&node, boot, &proof)
            .await
            .expect("orphaned claims");
        assert_eq!(claims.len(), 2);
        for claim in &claims {
            for outcome in [
                SourceReleaseOutcome::Released,
                SourceReleaseOutcome::ExactReplay,
            ] {
                assert_eq!(
                    store
                        .release_source_never_dispatched(claim)
                        .await
                        .expect("release"),
                    outcome
                );
            }
        }
        for late in [
            named("native-source", boot),
            named("second", boot),
            first.clone(),
        ] {
            let mut late = late;
            late.request.ingress_registry_boot_id = boot;
            late.request.playback_id = if late.request.request_id == "second" {
                second.request.playback_id.clone()
            } else {
                first.request.playback_id.clone()
            };
            assert!(matches!(
                store
                    .claim_source_media_session(&late, &proof)
                    .await
                    .expect("late Start"),
                SourceClaimOutcome::Retired(_)
            ));
        }
        assert!(matches!(
            store
                .claim_source_media_session(&third, &proof)
                .await
                .expect("the grant's slots are back"),
            SourceClaimOutcome::Acquired(_)
        ));
    }

    /// An older build's maintenance deleted both the request and the ended
    /// route of a published playback that was still held.
    #[tokio::test]
    async fn native_restart_settles_a_dispatched_binding_whose_rows_were_deleted() {
        let root = tempfile::tempdir().expect("native test directory");
        let key = root.path().join("credentials.key");
        let handle = open_native_store_at(root.path(), &key)
            .await
            .expect("open native store");
        let dead = SourceAuthority::Local(handle.source_authority.clone());
        let node = handle.source_authority.node_id().to_owned();
        let mut intent = source_request(&handle).await;
        let SourceClaimOutcome::Acquired(binding) = handle
            .sqlite
            .claim_source_media_session(&intent, &dead)
            .await
            .expect("claim")
        else {
            panic!("fresh native binding")
        };
        handle
            .sqlite
            .assign_source_dispatch(&binding, &handle.credential_key, &dead)
            .await
            .expect("assign")
            .expect("actual assignment");
        handle
            .sqlite
            .sharing_txn(vec![
                (
                    "UPDATE sharing_source_session_bindings SET start_resolved_at_ms=created_at_ms"
                        .into(),
                    vec![],
                ),
                ("DELETE FROM media_session_requests".into(), vec![]),
            ])
            .await
            .expect("what the older build left");
        drop(handle);

        let restarted = open_native_store_at(root.path(), &key)
            .await
            .expect("restart native store");
        let store = &restarted.sqlite;
        let proof = SourceAuthority::Local(restarted.source_authority.clone());
        let boot = restarted.source_authority.boot_id();
        let superseded = || async {
            store
                .superseded_source_incarnations(&node, boot, None, None, &proof, 4)
                .await
                .expect("superseded incarnations")
        };
        assert!(store
            .superseded_unassigned_source_claims(&node, boot, &proof)
            .await
            .expect("an owner was assigned")
            .is_empty());
        assert!(superseded().await.is_empty());
        // Repeating it changes nothing.
        for _ in 0..2 {
            store
                .restore_superseded_source_requests(&node, boot, &proof)
                .await
                .expect("restore the request row");
        }
        let found = superseded().await;
        let [found] = found.as_slice() else {
            panic!("one superseded incarnation");
        };
        assert_eq!(found.published(), None);
        assert!(found.lineage_lost());
        assert_eq!(
            store
                .settle_source_superseded_without_route(found)
                .await
                .expect("unsealed ledger"),
            SourceReleaseOutcome::Refused
        );
        assert_eq!(
            store
                .seal_source_ingress_custody(found.assignment())
                .await
                .expect("seal"),
            SourceCustodyWrite::Applied
        );
        assert_eq!(
            store
                .settle_source_assigned_without_activation(found.assignment())
                .await
                .expect("a resolved Start did spawn"),
            SourceReleaseOutcome::Refused
        );
        for outcome in [
            SourceReleaseOutcome::Released,
            SourceReleaseOutcome::ExactReplay,
        ] {
            assert_eq!(
                store
                    .settle_source_superseded_without_route(found)
                    .await
                    .expect("release"),
                outcome
            );
        }
        intent.request.incarnation_id = Uuid::new_v4();
        intent.request.ingress_registry_boot_id = boot;
        assert!(matches!(
            store
                .claim_source_media_session(&intent, &proof)
                .await
                .expect("late Start"),
            SourceClaimOutcome::Retired(_)
        ));
    }

    #[tokio::test]
    async fn native_purpose_key_installation_rolls_back_when_boot_changes_inside_writer() {
        let root = tempfile::tempdir().expect("native test directory");
        let handle = open_native_store_at(root.path(), &root.path().join("credentials.key"))
            .await
            .expect("open native store");
        let store = &handle.sqlite;
        store
            .with_conn(crate::store::sharing::fence_restored_sharing)
            .await
            .expect("fence previous sharing identity and keys");
        let state_sql = "SELECT json_array(state,generation,(SELECT count(*) FROM sharing_identity),(SELECT count(*) FROM sharing_catalogue_keys),(SELECT count(*) FROM sharing_file_locator_keys),(SELECT count(*) FROM sharing_purpose_key_archive)) AS payload FROM sharing_purpose_key_installation";
        let before = store
            .sharing_read(state_sql, vec![])
            .await
            .expect("pending state");
        assert_eq!(before, ["[\"restore_pending\",2,0,0,0,2]"]);
        assert!(install_native_purpose_keys(
            store.as_ref(),
            &CredentialKey::from_bytes([71; 32]),
            &handle.source_authority
        )
        .await
        .is_err());
        let changed_boot = Uuid::new_v4();
        store.sharing_txn(vec![(format!(
            "CREATE TRIGGER purpose_key_boot_race AFTER INSERT ON sharing_catalogue_keys BEGIN UPDATE sharing_source_local_authority SET boot_id='{changed_boot}' WHERE singleton=1; END"
        ), vec![])]).await.expect("stage writer interleave");
        assert_eq!(
            install_native_purpose_keys(
                store.as_ref(),
                &handle.credential_key,
                &handle.source_authority
            )
            .await
            .expect("stale purpose-key transaction result"),
            PurposeKeyInstallation::NotReady
        );
        assert_eq!(
            store
                .sharing_read(state_sql, vec![])
                .await
                .expect("state after refusal"),
            before
        );
        assert_eq!(
            store
                .sharing_read(
                    "SELECT json_quote(boot_id) AS payload FROM sharing_source_local_authority",
                    vec![]
                )
                .await
                .expect("rolled back authority update"),
            [format!("\"{}\"", handle.source_authority.boot_id())]
        );
        store
            .sharing_txn(vec![("DROP TRIGGER purpose_key_boot_race".into(), vec![])])
            .await
            .expect("remove writer interleave");
        assert_eq!(
            install_native_purpose_keys(
                store.as_ref(),
                &handle.credential_key,
                &handle.source_authority
            )
            .await
            .expect("current purpose-key transaction"),
            PurposeKeyInstallation::Ready
        );
        assert_eq!(
            store
                .sharing_read(state_sql, vec![])
                .await
                .expect("new complete installation"),
            ["[\"ready\",3,1,1,1,2]"]
        );
    }
}
