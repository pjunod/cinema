//! Actual candidate writes through both SQLite Store modes.
use super::*;
use crate::{
    cluster::membership::{
        source_admission_members_with_purpose_for_unit_test,
        SHARING_CATALOGUE_ITEM_IDENTITY_CAPABILITY, SHARING_PURPOSE_KEYS_CAPABILITY,
        SHARING_SESSION_PRINCIPAL_CAPABILITY,
    },
    domain::{LibraryKind, NewLibrary},
    playback_principal::PlaybackPrincipal,
    secrets::CredentialKey,
    sharing::{InvitationRecord, ShareClaim, SourceId},
    sharing_catalogue_details::CatalogueRevisionKey,
    store::{
        media_session_principal_rebuild_schema, LibraryStore, MediaSessionStore,
        SharingSourceIngressCustodyStore, SharingStore, SqliteStore,
    },
};
use std::{collections::BTreeSet, path::PathBuf};

#[tokio::test]
async fn sharing_source_authority_seeks_exact_catalogue_keys() {
    let directory = tempfile::tempdir().expect("catalogue plan fixture");
    let path = directory.path().join("source.db");
    let store = SqliteStore::open(&path).expect("file-backed Source Store");
    setup(&store).await;
    let connection =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .expect("read-only plan connection");
    // The guard's schema witness differs between standalone and replicated
    // authority; both shapes must seek the catalogue keys.
    let local = SourceAuthority::Local(crate::sharing_source_sessions::LocalSourceAuthority {
        node_id: "plan".into(),
        boot_id: Uuid::nil(),
        master_fingerprint: String::new(),
        generation: String::new(),
    });
    for authority in [local, proof()] {
        let mut statement = connection
            .prepare(&format!(
                "EXPLAIN QUERY PLAN SELECT 1 WHERE {}",
                authority_guard(&authority, "1=1")
            ))
            .expect("full Source catalogue guard");
        let plan = statement
            .raw_query()
            .mapped(|row| row.get::<_, String>(3))
            .collect::<Result<Vec<_>, _>>()
            .expect("plan details")
            .join("\n");
        assert!(
            plan.contains("SEARCH i USING INTEGER PRIMARY KEY (rowid=?)"),
            "{plan}"
        );
        assert!(
            plan.contains("SEARCH f USING INTEGER PRIMARY KEY (rowid=?)")
                || plan.contains("SEARCH f USING INDEX idx_files_item (item_id=? AND rowid=?)"),
            "{plan}"
        );
    }
}

#[tokio::test]
async fn retiring_a_designation_finds_the_files_jobs_by_index() {
    let directory = tempfile::tempdir().expect("designation plan fixture");
    let path = directory.path().join("source.db");
    let store = SqliteStore::open(&path).expect("file-backed Source Store");
    setup(&store).await;
    let connection = rusqlite::Connection::open(path).expect("plan connection");
    let plan = connection
        .prepare(&format!(
            "EXPLAIN QUERY PLAN SELECT 1 FROM copy_source_owner_designations d WHERE {}",
            designation_retirable("d")
        ))
        .expect("retirement predicate")
        .query_map([], |row| row.get::<_, String>(3))
        .expect("plan rows")
        .collect::<Result<Vec<_>, _>>()
        .expect("plan details")
        .join("\n");
    assert!(
        plan.contains("background_jobs_file_source (kind=? AND <expr>=?"),
        "{plan}"
    );
}

async fn setup(store: &SqliteStore) -> (Uuid, CredentialKey) {
    setup_with_media_id(store, 1).await
}

async fn setup_with_media_id(store: &SqliteStore, media_id: i64) -> (Uuid, CredentialKey) {
    let identity = store.sharing_identity(1000).await.expect("identity");
    let library = store
        .create_library(&NewLibrary {
            name: "Source".into(),
            kind: LibraryKind::Movies,
            paths: vec![PathBuf::from("/synthetic")],
            anime: false,
        })
        .await
        .expect("library")
        .id;
    let library = if media_id == 0 {
        // Genuine retained zero IDs precede the monotonic allocator factory.
        store.sharing_txn(vec![("INSERT INTO libraries(id,name,kind,paths,anime) VALUES(0,'Legacy Source','movies','[]',0)".into(),vec![]),("INSERT INTO items(id,library_id,kind,title,sort_title) VALUES(0,0,'movie','Legacy Movie','legacy movie')".into(),vec![]),("INSERT INTO files(id,item_id,path,size,mtime) VALUES(0,0,'/private/legacy-zero.mkv',20,1000)".into(),vec![])]).await.expect("retained legacy media before factory");
        0
    } else {
        library
    };
    let grant = Uuid::new_v4();
    let invitation = Uuid::new_v4();
    store
        .create_share_invitation(InvitationRecord {
            id: invitation,
            token_hash: "a".repeat(64),
            library_ids: vec![library],
            created_at_ms: 1000,
            expires_at_ms: 2000,
        })
        .await
        .expect("invite");
    store
        .claim_share(ShareClaim {
            invitation_id: invitation,
            invitation_hash: "a".repeat(64),
            claim_id: Uuid::new_v4(),
            grant_id: grant,
            recipient_server_id: Uuid::new_v4(),
            recipient_name: "synthetic".into(),
            credential_hash: "b".repeat(64),
            now_ms: 1001,
        })
        .await
        .expect("claim");
    store.approve_share(grant, 1, 1002).await.expect("approve");
    let credential = CredentialKey::from_bytes([17; 32]);
    let envelope =
        CatalogueRevisionKey::generate_sealed(&credential, identity.clone()).expect("fixture key");
    let mut ddl = super::super::sharing_catalogue_source::candidate_statements();
    ddl.extend(super::super::sharing_catalogue_source::candidate_item_identity_statements());
    ddl.push(super::super::sharing_catalogue_source::CANDIDATE_REVISION_KEY_SCHEMA.into());
    ddl.extend(
        media_session_principal_rebuild_schema()
            .split("-- next statement\n")
            .map(|s| s.trim().trim_end_matches(';').to_owned()),
    );
    ddl.extend(candidate_statements());
    ddl.extend(["CREATE TABLE cluster_nodes(node_id TEXT PRIMARY KEY,raft_id INTEGER,last_seen_at INTEGER,removed_at INTEGER,role TEXT,api_address TEXT,raft_address TEXT)","CREATE TABLE cluster_node_capabilities(node_id TEXT,capability TEXT,last_seen_at INTEGER,PRIMARY KEY(node_id,capability))","CREATE TABLE cluster_node_join_staging(node_id TEXT)","CREATE TABLE cluster_node_removals(node_id TEXT)","CREATE TABLE cluster_node_removal_attempts(node_id TEXT,attempt_id TEXT)","CREATE TABLE cluster_join_tokens(token_hash TEXT,state TEXT,node_id TEXT,raft_id INTEGER)"].into_iter().map(str::to_owned));
    ddl.extend(
        [
            "CREATE TABLE cluster_node_promotions(node_id TEXT,started_at INTEGER)",
            "CREATE TABLE cluster_node_heartbeat_intents(node_id TEXT,last_seen_at INTEGER)",
        ]
        .into_iter()
        .map(str::to_owned),
    );
    store
        .sharing_txn(ddl.into_iter().map(|sql| (sql, vec![])).collect())
        .await
        .expect("all candidate objects");
    let now = now_ms().expect("clock");
    store.sharing_txn(vec![("INSERT INTO sharing_catalogue_keys VALUES(1,$1,$2,$3)".into(),vec![identity.server_id.into(),identity.catalogue_epoch.into(),envelope.as_stored().to_owned().into()]),("INSERT INTO items(id,library_id,kind,title,sort_title) VALUES(1,$1,'movie','Movie','movie')".into(),vec![library.into()]),("INSERT INTO files(id,item_id,path,size,mtime) VALUES(1,1,'/private/synthetic.mkv',20,1000)".into(),vec![]),("INSERT INTO cluster_nodes VALUES('voter',1,$1,NULL,NULL,'api','raft')".into(),vec![now.into()]),("INSERT INTO cluster_node_capabilities VALUES('voter',$1,$3),('voter',$2,$3),('voter',$4,$3),('voter',$5,$3)".into(),vec![SHARING_SESSION_PRINCIPAL_CAPABILITY.to_owned().into(),SHARING_CATALOGUE_ITEM_IDENTITY_CAPABILITY.to_owned().into(),now.into(),SHARING_PURPOSE_KEYS_CAPABILITY.to_owned().into(),format!("sharing_purpose_master_v1:{}",credential.sharing_purpose_master_fingerprint()).into()]),("INSERT INTO settings(key,value,updated_at) VALUES('sharing_enabled','true',1) ON CONFLICT(key) DO UPDATE SET value='true'".into(),vec![])]).await.expect("current Source fixture");
    // These unit rows exercise routing/admission SQL only, never physical
    // driver closure or a production registry owner.
    store
        .sharing_txn(vec![(
            "INSERT INTO cluster_node_capabilities VALUES('voter',$1,$3),('voter',$2,$3)".into(),
            vec![
                crate::cluster::membership::SHARING_INGRESS_CUSTODY_CAPABILITY
                    .to_owned()
                    .into(),
                "sharing_ingress_boot_v1:01a1128a-944d-4f11-9bf2-c7599d355213"
                    .to_owned()
                    .into(),
                now.into(),
            ],
        )])
        .await
        .expect("metadata-only current boot fixture");
    store.sharing_txn(vec![("INSERT INTO cluster_node_capabilities(node_id,capability,last_seen_at) SELECT node_id,$1,last_seen_at FROM cluster_nodes WHERE node_id='voter'".into(),vec![super::super::analysis_coordination::SOURCE_COPY_COORDINATION_CAPABILITY.to_owned().into()])]).await.expect("current Source copy protocol fixture");
    store
        .sharing_txn(
            crate::cluster::membership::sharing_member_admission_guard_schema()
                .into_iter()
                .map(|sql| (sql, vec![]))
                .collect(),
        )
        .await
        .expect("guard factory");
    (grant, credential)
}
async fn intent(
    store: &SqliteStore,
    grant: Uuid,
    credential: &CredentialKey,
    name: &str,
) -> SourceSessionIntent {
    intent_for_media(store, grant, credential, name, 1).await
}

async fn intent_for_media(
    store: &SqliteStore,
    grant: Uuid,
    credential: &CredentialKey,
    name: &str,
    media_id: i64,
) -> SourceSessionIntent {
    let media_id = media_id.to_string();
    let witness = match store
        .source_item_file_witness(
            &"b".repeat(64),
            grant,
            SourceId::parse(&media_id).expect("Source candidate fixture operation"),
            SourceId::parse(&media_id).expect("Source candidate fixture operation"),
        )
        .await
        .expect("Source candidate fixture operation")
    {
        SourceDetailsRead::Authorized(w) => w,
        _ => panic!("witness"),
    };
    let rows=store.sharing_read("SELECT json_object('server_id',server_id,'catalogue_epoch',catalogue_epoch,'created_at_ms',created_at_ms) AS payload FROM sharing_identity",vec![]).await.expect("Source candidate fixture operation");
    let identity = serde_json::from_str(&rows[0]).expect("Source candidate fixture operation");
    let envelope = store
        .source_catalogue_revision_key(witness.server, witness.epoch)
        .await
        .expect("Source candidate fixture operation")
        .expect("Source candidate fixture operation");
    let key = CatalogueRevisionKey::open(credential, identity, &envelope)
        .expect("Source candidate fixture operation");
    let now = now_ms().expect("Source candidate fixture operation");
    match store
        .prepare_source_session_intent(
            SourceSessionRequest {
                principal: PlaybackPrincipal::sharing(grant, &"c".repeat(64))
                    .expect("Source candidate fixture operation"),
                request_id: name.into(),
                request_fingerprint: "d".repeat(64),
                playback_id: format!("p-{name}"),
                incarnation_id: Uuid::new_v4(),
                ingress_registry_boot_id: Uuid::parse_str("01a1128a-944d-4f11-9bf2-c7599d355213")
                    .expect("routing metadata boot, not physical proof"),
                now_ms: now,
                claim_expires_at_ms: now + 60000,
                credential_hash: "b".repeat(64),
                item_id: SourceId::parse(&media_id).expect("Source candidate fixture operation"),
                file_id: SourceId::parse(&media_id).expect("Source candidate fixture operation"),
                file_revision: key
                    .file_revision(&witness)
                    .expect("Source candidate fixture operation"),
            },
            credential,
        )
        .await
        .expect("Source candidate fixture operation")
    {
        SourceIntentRead::Ready(i) => *i,
        _ => panic!("intent"),
    }
}
fn proof() -> SourceAuthority {
    SourceAuthority::Replicated(
        source_admission_members_with_purpose_for_unit_test(
            1,
            &BTreeSet::from([1]),
            now_ms().expect("Source candidate fixture operation"),
            &CredentialKey::from_bytes([17; 32]),
        )
        .expect("Source candidate fixture operation"),
    )
}

#[derive(Clone, Copy, Debug)]
enum AdmissionInterleave {
    Register,
    Ack,
    Seal,
    AckAll,
    RepeatedAck,
    SqlFault,
    WrongOwner,
    WrongRoutingOwner,
    WrongBoot,
    WrongInitialHash,
    MalformedRouting,
    RemoveFloor,
}

/// This wrapper captures a real Store read, commits a real metadata operation,
/// then returns that captured read before admission's atomic assertion. No
/// sleeps or synthetic physical receipt are involved: this qualifies accounting
/// interleavings; the daemon separately authenticates actual driver closures.
struct AdmissionInterleavedStore<'a> {
    store: &'a SqliteStore,
    assignment: &'a SourceDispatchAssignment,
    action: std::sync::Mutex<Option<AdmissionInterleave>>,
    second: crate::sharing_ingress_custody::IngressRegistration,
    writes: Option<&'a std::sync::atomic::AtomicUsize>,
}

#[async_trait::async_trait]
impl super::super::sharing::Backend for AdmissionInterleavedStore<'_> {
    fn sharing_is_replicated(&self) -> bool {
        self.store.sharing_is_replicated()
    }
    async fn sharing_read(
        &self,
        sql: &str,
        values: Vec<super::super::sharing::Value>,
    ) -> Result<Vec<String>, StoreError> {
        let rows = self.store.sharing_read(sql, values).await?;
        let action =
            if sql.starts_with("SELECT json_object('revision',revision,'custody',custody_json)") {
                let mut action = self.action.lock().expect("one interleaving");
                if matches!(
                    *action,
                    Some(AdmissionInterleave::RepeatedAck | AdmissionInterleave::SqlFault)
                ) {
                    *action
                } else {
                    action.take()
                }
            } else {
                None
            };
        if let Some(action) = action {
            use crate::store::sharing_source_ingress_custody::SourceCustodyWrite;
            match action {
                AdmissionInterleave::Register => {
                    assert_eq!(
                        self.store
                            .register_source_ingress_custody(
                                self.assignment,
                                &self.second,
                                &proof()
                            )
                            .await?,
                        SourceCustodyWrite::Applied
                    );
                }
                AdmissionInterleave::Ack | AdmissionInterleave::AckAll => {
                    let current = self
                        .store
                        .source_ingress_custody(self.assignment)
                        .await?
                        .expect("current exact ledger");
                    let open = current.state.open().cloned().collect::<Vec<_>>();
                    let count = if matches!(action, AdmissionInterleave::Ack) {
                        1
                    } else {
                        open.len()
                    };
                    for slot in open.into_iter().take(count) {
                        assert_eq!(
                            self.store
                                .acknowledge_source_ingress_custody(
                                    self.assignment,
                                    &slot,
                                    &"e".repeat(64)
                                )
                                .await?,
                            SourceCustodyWrite::Applied
                        );
                    }
                }
                AdmissionInterleave::Seal => {
                    assert_eq!(
                        self.store
                            .seal_source_ingress_custody(self.assignment)
                            .await?,
                        SourceCustodyWrite::Applied
                    );
                }
                AdmissionInterleave::RepeatedAck => {
                    assert!(matches!(
                        self.store
                            .acknowledge_source_ingress_custody(
                                self.assignment,
                                &self.second,
                                &"e".repeat(64),
                            )
                            .await?,
                        SourceCustodyWrite::Applied | SourceCustodyWrite::ExactReplay
                    ));
                }
                AdmissionInterleave::SqlFault => {}
                AdmissionInterleave::RemoveFloor => {
                    self.store
                        .sharing_txn(vec![(
                            "DELETE FROM cluster_node_capabilities WHERE capability=$1".into(),
                            vec![
                                crate::cluster::membership::SHARING_INGRESS_CUSTODY_CAPABILITY
                                    .to_owned()
                                    .into(),
                            ],
                        )])
                        .await?;
                }
                AdmissionInterleave::WrongOwner => {
                    self.store.sharing_txn(vec![("UPDATE sharing_ingress_custody SET owner_identity=$1,revision=revision+1 WHERE incarnation_id=$2".into(), vec!["f".repeat(64).into(), self.assignment.binding().incarnation_id().into()])]).await?;
                }
                other => {
                    let (path, value) = match other {
                        AdmissionInterleave::WrongRoutingOwner => {
                            ("$.source_routing.owner_node_id", "other".to_owned())
                        }
                        AdmissionInterleave::WrongBoot => (
                            "$.source_routing.registry_boot_id",
                            Uuid::new_v4().to_string(),
                        ),
                        AdmissionInterleave::WrongInitialHash => {
                            ("$.source_routing.initial_credential_hash", "f".repeat(64))
                        }
                        AdmissionInterleave::MalformedRouting => {
                            ("$.source_routing.unexpected", "extra".to_owned())
                        }
                        _ => unreachable!("handled metadata mutation"),
                    };
                    self.store.sharing_txn(vec![("UPDATE sharing_ingress_custody SET custody_json=json_set(custody_json,$1,$2),revision=revision+1 WHERE incarnation_id=$3".into(), vec![path.to_owned().into(), value.into(), self.assignment.binding().incarnation_id().into()])]).await?;
                }
            }
        }
        Ok(rows)
    }
    async fn sharing_txn(
        &self,
        statements: Vec<super::super::sharing::Statement>,
    ) -> Result<Vec<usize>, StoreError> {
        if let Some(writes) = self.writes {
            writes.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        let fault = matches!(
            *self.action.lock().expect("one interleaving"),
            Some(AdmissionInterleave::SqlFault)
        );
        if fault {
            return self
                .store
                .sharing_txn(vec![(
                    "SELECT * FROM source_ack_injected_missing_table".into(),
                    vec![],
                )])
                .await;
        }
        self.store.sharing_txn(statements).await
    }
    async fn sharing_revision_key_rows(&self) -> Result<Vec<String>, StoreError> {
        self.store.sharing_revision_key_rows().await
    }
    async fn sharing_file_locator_key_rows(&self) -> Result<Vec<String>, StoreError> {
        self.store.sharing_file_locator_key_rows().await
    }
    async fn sharing_purpose_archive_rows(&self) -> Result<Vec<String>, StoreError> {
        self.store.sharing_purpose_archive_rows().await
    }
}

#[tokio::test]
async fn sharing_source_ingress_seal_retries_accounting_races_without_losing_closure() {
    use crate::sharing_ingress_custody::IngressRegistration;
    use crate::store::sharing_source_ingress_custody::SourceCustodyWrite;
    for (action, open) in [
        (AdmissionInterleave::Register, 2),
        (AdmissionInterleave::Ack, 0),
        (AdmissionInterleave::AckAll, 0),
        (AdmissionInterleave::Seal, 1),
        (AdmissionInterleave::WrongOwner, 0),
    ] {
        let store = SqliteStore::open_in_memory().expect("actual Store");
        let (grant, credential) = setup(&store).await;
        install_fixture_ingress_context(&store).await;
        let planned = intent(&store, grant, &credential, "seal-interleave").await;
        let binding = match store
            .claim_source_media_session(&planned, &proof())
            .await
            .expect("claim")
        {
            SourceClaimOutcome::Acquired(value) => value,
            _ => panic!("fresh claim"),
        };
        let assignment = store
            .assign_source_dispatch(&binding, &credential, &proof())
            .await
            .expect("assignment")
            .expect("exact owner");
        let first = IngressRegistration {
            node_id: "voter".into(),
            boot_id: planned.request.ingress_registry_boot_id,
            connection_id: Uuid::new_v4(),
            driver_sequence: 1,
            registration_sequence: 1,
            closed_confirmation: None,
        };
        assert_eq!(
            store
                .register_source_ingress_custody(&assignment, &first, &proof())
                .await
                .expect("registration"),
            SourceCustodyWrite::Applied
        );
        let interleaved = AdmissionInterleavedStore {
            store: &store,
            assignment: &assignment,
            action: std::sync::Mutex::new(Some(action)),
            writes: None,
            second: IngressRegistration {
                connection_id: Uuid::new_v4(),
                driver_sequence: 2,
                registration_sequence: 2,
                ..first
            },
        };
        let result = interleaved.seal_source_ingress_custody(&assignment).await;
        if matches!(action, AdmissionInterleave::WrongOwner) {
            assert!(
                result.is_err(),
                "a changed owner is never a retryable accounting race"
            );
            continue;
        }
        assert!(
            matches!(
                result,
                Ok(SourceCustodyWrite::Applied | SourceCustodyWrite::ExactReplay)
            ),
            "{action:?}: {result:?}"
        );
        let ledger = store
            .source_ingress_custody(&assignment)
            .await
            .expect("read")
            .expect("same owner");
        assert!(ledger.state.is_sealed());
        assert_eq!(
            ledger.state.open().count(),
            open,
            "{action:?}: seal preserves every registration and actual acknowledgement"
        );
    }
}

#[tokio::test]
async fn sharing_source_ingress_supersession_requires_a_current_replacement_heartbeat() {
    use crate::cluster::timing::membership::{
        NODE_REACHABLE_WINDOW_MS, SOURCE_MEMBER_OBSERVATION_MAX_AGE_MS,
    };
    use crate::sharing_ingress_custody::IngressRegistration;
    use crate::store::sharing_source_ingress_custody::SourceCustodyWrite;

    // Heartbeat ages are measured to the exact bound, never on runner load.
    let _clock = super::super::sharing::LogicalClock::install();
    let store = SqliteStore::open_in_memory().expect("actual Store");
    let (grant, credential) = setup(&store).await;
    install_fixture_ingress_context(&store).await;
    let planned = intent(&store, grant, &credential, "supersession-heartbeat").await;
    let SourceClaimOutcome::Acquired(binding) = store
        .claim_source_media_session(&planned, &proof())
        .await
        .expect("claim")
    else {
        panic!("fresh claim");
    };
    let assignment = store
        .assign_source_dispatch(&binding, &credential, &proof())
        .await
        .expect("assignment")
        .expect("exact owner");
    let first = IngressRegistration {
        node_id: "voter".into(),
        boot_id: planned.request.ingress_registry_boot_id,
        connection_id: Uuid::new_v4(),
        driver_sequence: 1,
        registration_sequence: 1,
        closed_confirmation: None,
    };
    let second = IngressRegistration {
        connection_id: Uuid::new_v4(),
        driver_sequence: 2,
        registration_sequence: 2,
        ..first.clone()
    };
    let third = IngressRegistration {
        connection_id: Uuid::new_v4(),
        driver_sequence: 3,
        registration_sequence: 3,
        ..first.clone()
    };
    for slot in [&first, &second, &third] {
        assert_eq!(
            store
                .register_source_ingress_custody(&assignment, slot, &proof())
                .await
                .expect("register"),
            SourceCustodyWrite::Applied
        );
    }
    assert_eq!(
        store
            .supersede_source_ingress_custody(&assignment, &first)
            .await
            .expect("unsealed ledger refuses"),
        SourceCustodyWrite::Refused
    );
    assert_eq!(
        store
            .seal_source_ingress_custody(&assignment)
            .await
            .expect("seal"),
        SourceCustodyWrite::Applied
    );
    let original = store
        .source_ingress_custody(&assignment)
        .await
        .expect("read")
        .expect("held ledger");
    let old_boot = format!("sharing_ingress_boot_v1:{}", first.boot_id);
    let replacement = format!("sharing_ingress_boot_v1:{}", Uuid::new_v4());
    for (case, age, marker_delta, marker, retain_old, should_apply) in [
        ("no marker", 0, 0, None, false, false),
        ("same boot", 0, 0, Some(&old_boot), false, false),
        ("old marker retained", 0, 0, Some(&replacement), true, false),
        (
            "timestamp mismatch",
            0,
            -1,
            Some(&replacement),
            false,
            false,
        ),
        (
            "heartbeat expired",
            NODE_REACHABLE_WINDOW_MS + 1,
            0,
            Some(&replacement),
            false,
            false,
        ),
        (
            "clock running ahead",
            // Past the bound by more than the clock reads of one write.
            -(SOURCE_MEMBER_OBSERVATION_MAX_AGE_MS + 1_000),
            0,
            Some(&replacement),
            false,
            false,
        ),
        // The write samples its clock before it commits, so a member's next
        // heartbeat can land first with a later stamp.
        (
            "fresh replacement committed after the write's clock sample",
            -SOURCE_MEMBER_OBSERVATION_MAX_AGE_MS,
            0,
            Some(&replacement),
            false,
            true,
        ),
    ] {
        let node_time = now_ms().expect("heartbeat clock") - age;
        let marker_time = node_time + marker_delta;
        let mut heartbeat = vec![
            ("UPDATE cluster_nodes SET last_seen_at=$1 WHERE node_id='voter'".into(), vec![node_time.into()]),
            ("DELETE FROM cluster_node_capabilities WHERE node_id='voter' AND capability GLOB 'sharing_ingress_boot_v1:*'".into(), vec![]),
        ];
        for capability in marker.into_iter().chain(retain_old.then_some(&old_boot)) {
            heartbeat.push((
                "INSERT INTO cluster_node_capabilities VALUES('voter',$1,$2)".into(),
                vec![capability.clone().into(), marker_time.into()],
            ));
        }
        store
            .sharing_txn(heartbeat)
            .await
            .expect("publish fixture heartbeat");
        let result = store
            .supersede_source_ingress_custody(&assignment, &first)
            .await;
        let current = store
            .source_ingress_custody(&assignment)
            .await
            .expect("read")
            .expect("held ledger");
        if should_apply {
            assert_eq!(
                result.expect("exact replacement closes slot"),
                SourceCustodyWrite::Applied
            );
            assert_eq!(current.state.open().count(), 2);
        } else {
            assert_eq!(
                result.expect("the guarded update can refuse without a Store fault"),
                SourceCustodyWrite::Refused,
                "{case}"
            );
            assert_eq!(current.revision, original.revision, "{case}");
            assert_eq!(current.state.open().count(), 3, "{case}");
        }
    }
    assert_eq!(
        store
            .supersede_source_ingress_custody(&assignment, &first)
            .await
            .expect("exact supersession replay"),
        SourceCustodyWrite::ExactReplay
    );
    let fault = AdmissionInterleavedStore {
        store: &store,
        assignment: &assignment,
        action: std::sync::Mutex::new(Some(AdmissionInterleave::SqlFault)),
        writes: None,
        second: second.clone(),
    };
    assert!(fault
        .supersede_source_ingress_custody(&assignment, &second)
        .await
        .is_err());
    let interleaved = AdmissionInterleavedStore {
        store: &store,
        assignment: &assignment,
        action: std::sync::Mutex::new(Some(AdmissionInterleave::Ack)),
        writes: None,
        second: second.clone(),
    };
    assert_eq!(
        interleaved
            .supersede_source_ingress_custody(&assignment, &second)
            .await
            .expect("ACK wins the ledger revision"),
        SourceCustodyWrite::Refused
    );
    assert_eq!(
        store
            .acknowledge_source_ingress_custody(&assignment, &second, &"e".repeat(64))
            .await
            .expect("exact ACK survives the race"),
        SourceCustodyWrite::ExactReplay
    );
    store
        .sharing_txn(vec![(
            "UPDATE cluster_nodes SET removed_at=last_seen_at WHERE node_id='voter'".into(),
            vec![],
        )])
        .await
        .expect("remove the fixture member");
    assert_eq!(
        store
            .supersede_source_ingress_custody(&assignment, &third)
            .await
            .expect("removed ingress is a refusal"),
        SourceCustodyWrite::Refused,
        "removal forbids supersession even with a matching fresh replacement marker"
    );
    let remaining = store
        .source_ingress_custody(&assignment)
        .await
        .expect("read")
        .expect("held ledger");
    assert_eq!(remaining.state.open().count(), 1);
}

#[tokio::test]
async fn sharing_source_superseded_lookup_requires_exact_durable_owner_and_replacement_boot() {
    let store = SqliteStore::open_in_memory().expect("actual Store");
    let (grant, credential) = setup(&store).await;
    install_fixture_ingress_context(&store).await;
    let planned = intent(&store, grant, &credential, "superseded-owner").await;
    let SourceClaimOutcome::Acquired(binding) = store
        .claim_source_media_session(&planned, &proof())
        .await
        .expect("claim")
    else {
        panic!("fresh claim");
    };
    let assignment = store
        .assign_source_dispatch(&binding, &credential, &proof())
        .await
        .expect("assignment")
        .expect("exact owner");
    let incarnation = binding.incarnation_id();
    let old = planned.request.ingress_registry_boot_id;
    let current = Uuid::new_v4();
    let now = now_ms().expect("current heartbeat");
    store
        .sharing_txn(vec![
            (
                "UPDATE cluster_nodes SET last_seen_at=$1 WHERE node_id='voter'".into(),
                vec![now.into()],
            ),
            (
                "UPDATE cluster_node_capabilities SET last_seen_at=$1 WHERE node_id='voter'".into(),
                vec![now.into()],
            ),
            (
                "DELETE FROM cluster_node_capabilities WHERE node_id='voter' AND capability GLOB 'sharing_ingress_boot_v1:*'".into(),
                vec![],
            ),
            (
                "INSERT INTO cluster_node_capabilities VALUES('voter',$1,$2)".into(),
                vec![
                    format!("sharing_ingress_boot_v1:{current}").into(),
                    now.into(),
                ],
            ),
        ])
        .await
        .expect("certified replacement heartbeat");
    for (owner, boot, exact) in [
        ("another", current, incarnation),
        ("voter", old, incarnation),
        ("voter", Uuid::new_v4(), incarnation),
        ("voter", current, Uuid::new_v4()),
    ] {
        assert!(store
            .superseded_source_incarnations(owner, boot, Some(exact), None, &proof(), 1)
            .await
            .expect("read exact lookup")
            .is_empty());
    }
    let rows = store
        .superseded_source_incarnations("voter", current, Some(incarnation), None, &proof(), 1)
        .await
        .expect("read certified replacement");
    let [found] = rows.as_slice() else {
        panic!("one exact record")
    };
    assert_eq!(found.dead_boot(), old);
    assert_eq!(
        found.assignment().custody_identity(),
        assignment.custody_identity()
    );
    assert!(found.credential_matches(&"b".repeat(64)));
    assert!(!found.released());
    let rows = store
        .superseded_source_incarnations("voter", current, None, Some(incarnation), &proof(), 1)
        .await
        .expect("page after incarnation");
    assert!(rows.is_empty());
    store
        .sharing_txn(vec![(
            "INSERT OR REPLACE INTO cluster_node_capabilities VALUES('voter',$1,$2)".into(),
            vec![format!("sharing_ingress_boot_v1:{old}").into(), now.into()],
        )])
        .await
        .expect("ambiguous boot markers");
    assert!(store
        .superseded_source_incarnations("voter", current, Some(incarnation), None, &proof(), 1)
        .await
        .expect("refuse the ambiguous marker")
        .is_empty());
}

/// Only a replaced or removed owner's unassigned claims are orphans, and an
/// assignment that commits before the release keeps its claim.
#[tokio::test]
async fn sharing_source_unassigned_claims_need_a_replaced_or_removed_owner() {
    for removed in [false, true] {
        let store = SqliteStore::open_in_memory().expect("actual Store");
        let (grant, credential) = setup(&store).await;
        install_fixture_ingress_context(&store).await;
        let mut bindings = Vec::new();
        for name in ["orphaned", "assigned"] {
            let planned = intent(&store, grant, &credential, name).await;
            let SourceClaimOutcome::Acquired(binding) = store
                .claim_source_media_session(&planned, &proof())
                .await
                .expect("claim")
            else {
                panic!("fresh claim");
            };
            bindings.push(binding);
        }
        let old = Uuid::parse_str("01a1128a-944d-4f11-9bf2-c7599d355213").expect("fixture boot");
        let current = Uuid::new_v4();
        // A peer's recovery only ever sees a removed member's claims.
        let owner = if removed { "peer" } else { "voter" };
        let orphans = || async {
            store
                .superseded_unassigned_source_claims(owner, current, &proof())
                .await
                .expect("orphaned claims")
        };
        assert!(orphans().await.is_empty(), "the owner still runs");
        if removed {
            // Unreachable for years is not removed.
            store
                .sharing_txn(vec![(
                    "UPDATE cluster_nodes SET last_seen_at=1 WHERE node_id='voter'".into(),
                    vec![],
                )])
                .await
                .expect("offline owner");
            assert!(orphans().await.is_empty(), "absence proves nothing");
            store
                .sharing_txn(vec![(
                    "UPDATE cluster_nodes SET last_seen_at=(SELECT max(last_seen_at) FROM cluster_node_capabilities WHERE node_id='voter') WHERE node_id='voter'".into(),
                    vec![],
                )])
                .await
                .expect("owner returned");
        }
        let late = |statement: &'static str| store.sharing_txn(vec![(statement.into(), vec![])]);
        if removed {
            late("UPDATE cluster_nodes SET removed_at=last_seen_at WHERE node_id='voter'")
                .await
                .expect("removed owner");
        } else {
            store
                .sharing_txn(vec![(
                    "UPDATE cluster_node_capabilities SET capability=$1 WHERE capability=$2".into(),
                    vec![
                        format!("sharing_ingress_boot_v1:{current}").into(),
                        format!("sharing_ingress_boot_v1:{old}").into(),
                    ],
                )])
                .await
                .expect("replacement boot");
            assert!(store
                .superseded_unassigned_source_claims("voter", old, &proof())
                .await
                .expect("the replaced boot")
                .is_empty());
        }
        let found = orphans().await;
        assert_eq!(found.len(), 2);
        // An assignment that was already on its way commits before the release.
        late("UPDATE sharing_source_session_bindings SET dispatch_generation=1 WHERE request_id='assigned'")
            .await
            .expect("the assignment commits first");
        for claim in &found {
            let outcome = if claim.request_id() == "assigned" {
                SourceReleaseOutcome::Refused
            } else {
                SourceReleaseOutcome::Released
            };
            assert_eq!(
                store
                    .release_source_never_dispatched(claim)
                    .await
                    .expect("release"),
                outcome
            );
        }
        assert!(orphans().await.is_empty());
        // The other order: a released claim can no longer be assigned.
        assert!(store
            .assign_source_dispatch(&bindings[0], &credential, &proof())
            .await
            .expect("late assignment")
            .is_none());
    }
}

#[tokio::test]
async fn sharing_source_ingress_ack_retries_seal_race_without_losing_actual_receipt() {
    use crate::sharing_ingress_custody::IngressRegistration;
    use crate::store::sharing_source_ingress_custody::SourceCustodyWrite;
    let store = SqliteStore::open_in_memory().expect("actual Store");
    let (grant, credential) = setup(&store).await;
    install_fixture_ingress_context(&store).await;
    let planned = intent(&store, grant, &credential, "ack-seal-interleave").await;
    let binding = match store
        .claim_source_media_session(&planned, &proof())
        .await
        .expect("claim")
    {
        SourceClaimOutcome::Acquired(value) => value,
        _ => panic!("fresh claim"),
    };
    let assignment = store
        .assign_source_dispatch(&binding, &credential, &proof())
        .await
        .expect("assignment")
        .expect("exact owner");
    let first = IngressRegistration {
        node_id: "voter".into(),
        boot_id: planned.request.ingress_registry_boot_id,
        connection_id: Uuid::new_v4(),
        driver_sequence: 1,
        registration_sequence: 1,
        closed_confirmation: None,
    };
    assert_eq!(
        store
            .register_source_ingress_custody(&assignment, &first, &proof())
            .await
            .expect("registration"),
        SourceCustodyWrite::Applied
    );
    let interleaved = AdmissionInterleavedStore {
        store: &store,
        assignment: &assignment,
        action: std::sync::Mutex::new(Some(AdmissionInterleave::Seal)),
        writes: None,
        second: first.clone(),
    };
    // A real seal commits after the ACK's captured ledger read. The daemon
    // separately proves that this confirmation comes from actual driver join.
    let result = interleaved
        .acknowledge_source_ingress_custody(&assignment, &first, &"e".repeat(64))
        .await;
    assert_eq!(
        result.expect("an exact-owner seal race cannot discard a joined-driver receipt"),
        SourceCustodyWrite::Applied
    );
    let ledger = store
        .source_ingress_custody(&assignment)
        .await
        .expect("read")
        .expect("same owner");
    assert!(ledger.state.is_sealed());
    assert!(ledger.state.settled());
    assert_eq!(ledger.state.open().count(), 0);
}

#[tokio::test]
async fn sharing_source_ingress_ack_preserves_authority_faults_and_retry_bounds() {
    use crate::sharing_ingress_custody::IngressRegistration;
    use std::sync::atomic::{AtomicUsize, Ordering};
    for (action, expected_writes) in [
        (Some(AdmissionInterleave::WrongOwner), 1),
        (Some(AdmissionInterleave::SqlFault), 1),
        (Some(AdmissionInterleave::RepeatedAck), 4),
        (None, 0),
    ] {
        let store = SqliteStore::open_in_memory().expect("actual Store");
        let (grant, credential) = setup(&store).await;
        install_fixture_ingress_context(&store).await;
        let planned = intent(&store, grant, &credential, "ack-retry-negative").await;
        let binding = match store
            .claim_source_media_session(&planned, &proof())
            .await
            .expect("claim")
        {
            SourceClaimOutcome::Acquired(value) => value,
            _ => panic!("fresh claim"),
        };
        let assignment = store
            .assign_source_dispatch(&binding, &credential, &proof())
            .await
            .expect("assignment")
            .expect("exact owner");
        let first = IngressRegistration {
            node_id: "voter".into(),
            boot_id: planned.request.ingress_registry_boot_id,
            connection_id: Uuid::new_v4(),
            driver_sequence: 1,
            registration_sequence: 1,
            closed_confirmation: None,
        };
        store
            .register_source_ingress_custody(&assignment, &first, &proof())
            .await
            .expect("registration");
        let second = IngressRegistration {
            connection_id: Uuid::new_v4(),
            driver_sequence: 2,
            registration_sequence: 2,
            ..first.clone()
        };
        if matches!(action, Some(AdmissionInterleave::RepeatedAck)) {
            store
                .register_source_ingress_custody(&assignment, &second, &proof())
                .await
                .expect("independent slot for repeated exact accounting ACK");
        }
        let writes = AtomicUsize::new(0);
        let interleaved = AdmissionInterleavedStore {
            store: &store,
            assignment: &assignment,
            action: std::sync::Mutex::new(action),
            second,
            writes: Some(&writes),
        };
        let confirmation = if action.is_some() {
            "e".repeat(64)
        } else {
            String::new()
        };
        let result = interleaved
            .acknowledge_source_ingress_custody(&assignment, &first, &confirmation)
            .await;
        if action.is_none() {
            assert!(
                matches!(
                    result,
                    Ok(crate::store::sharing_source_ingress_custody::SourceCustodyWrite::Refused)
                ),
                "a malformed receipt never reaches a ledger write"
            );
        } else {
            let error =
                result.expect_err("authority/fault/exhausted races cannot acknowledge closure");
            if matches!(action, Some(AdmissionInterleave::SqlFault)) {
                assert!(
                    error
                        .to_string()
                        .contains("source_ack_injected_missing_table"),
                    "the unchanged-ledger SQL error is preserved: {error}"
                );
            }
        }
        assert_eq!(
            writes.load(Ordering::Relaxed),
            expected_writes,
            "{action:?}"
        );
        let ledger = store
            .source_ingress_custody(&assignment)
            .await
            .expect("read");
        if matches!(action, Some(AdmissionInterleave::WrongOwner)) {
            assert!(
                ledger.is_none(),
                "a replaced owner is never adopted by a retry"
            );
        } else {
            let ledger = ledger.expect("same exact owner");
            assert!(
                !ledger.state.settled(),
                "no target-slot closure may be fabricated"
            );
            assert_eq!(ledger.state.open().count(), 1);
            assert!(
                ledger.state.open().any(|slot| slot == &first),
                "the target registration itself must remain open"
            );
        }
    }
}

#[tokio::test]
async fn sharing_source_ingress_initialization_accepts_accounting_but_refuses_changed_authority() {
    use crate::sharing_ingress_custody::IngressRegistration;
    use crate::store::sharing_source_ingress_custody::SourceCustodyWrite;
    for action in [
        AdmissionInterleave::Register,
        AdmissionInterleave::Ack,
        AdmissionInterleave::AckAll,
        AdmissionInterleave::Seal,
        AdmissionInterleave::WrongOwner,
        AdmissionInterleave::WrongRoutingOwner,
        AdmissionInterleave::WrongBoot,
        AdmissionInterleave::WrongInitialHash,
        AdmissionInterleave::MalformedRouting,
        AdmissionInterleave::SqlFault,
    ] {
        let store = SqliteStore::open_in_memory().expect("actual Store");
        let (grant, credential) = setup(&store).await;
        install_fixture_ingress_context(&store).await;
        let planned = intent(&store, grant, &credential, "initialization-interleave").await;
        let binding = match store
            .claim_source_media_session(&planned, &proof())
            .await
            .expect("actual claim")
        {
            SourceClaimOutcome::Acquired(value) => value,
            _ => panic!("fresh claim"),
        };
        let assignment = store
            .assign_source_dispatch(&binding, &credential, &proof())
            .await
            .expect("actual assignment")
            .expect("exact assignment");
        assert_eq!(
            store
                .initialize_source_ingress_custody(&assignment)
                .await
                .expect("empty current ledger"),
            SourceCustodyWrite::ExactReplay,
            "initialization does not require an accepted driver"
        );
        let first = IngressRegistration {
            node_id: "voter".into(),
            boot_id: planned.request.ingress_registry_boot_id,
            connection_id: Uuid::new_v4(),
            driver_sequence: 1,
            registration_sequence: 1,
            closed_confirmation: None,
        };
        let second = IngressRegistration {
            connection_id: Uuid::new_v4(),
            driver_sequence: 2,
            registration_sequence: 2,
            ..first.clone()
        };
        assert_eq!(
            store
                .register_source_ingress_custody(&assignment, &first, &proof())
                .await
                .expect("first registration"),
            SourceCustodyWrite::Applied
        );
        if !matches!(action, AdmissionInterleave::Register) {
            assert_eq!(
                store
                    .register_source_ingress_custody(&assignment, &second, &proof())
                    .await
                    .expect("second registration"),
                SourceCustodyWrite::Applied
            );
        }
        let original = store
            .source_ingress_custody(&assignment)
            .await
            .expect("read")
            .expect("exact ledger");
        let writes = std::sync::atomic::AtomicUsize::new(0);
        let interleaved = AdmissionInterleavedStore {
            store: &store,
            assignment: &assignment,
            action: std::sync::Mutex::new(Some(action)),
            writes: Some(&writes),
            second,
        };
        let result = interleaved
            .initialize_source_ingress_custody(&assignment)
            .await;
        assert_eq!(
            writes.load(std::sync::atomic::Ordering::Relaxed),
            1,
            "one authority assertion, without retries: {action:?}"
        );
        if matches!(
            action,
            AdmissionInterleave::Register | AdmissionInterleave::Ack | AdmissionInterleave::AckAll
        ) {
            assert_eq!(
                result.expect("current owner survives accounting changes"),
                SourceCustodyWrite::ExactReplay,
                "{action:?}"
            );
            let current = store
                .source_ingress_custody(&assignment)
                .await
                .expect("read")
                .expect("same owner");
            let (mutations, open) = match action {
                AdmissionInterleave::Register => (1, 2),
                AdmissionInterleave::Ack => (1, 1),
                AdmissionInterleave::AckAll => (2, 0),
                _ => unreachable!(),
            };
            assert_eq!(
                current.revision,
                original.revision + mutations,
                "initialization must not mutate accounting"
            );
            assert_eq!(current.state.open().count(), open);
            assert!(!current.state.is_sealed());
        } else {
            let error = result.expect_err("changed authority and SQL faults remain errors");
            if matches!(action, AdmissionInterleave::SqlFault) {
                assert!(
                    error
                        .to_string()
                        .contains("source_ack_injected_missing_table"),
                    "preserve the actual SQL fault: {error}"
                );
            }
        }
    }
}

#[tokio::test]
async fn sharing_source_ingress_admission_accepts_current_accounting_but_refuses_changed_authority()
{
    use crate::sharing_ingress_custody::IngressRegistration;
    use crate::store::sharing_source_ingress_custody::SourceCustodyWrite;
    for action in [
        AdmissionInterleave::Register,
        AdmissionInterleave::Ack,
        AdmissionInterleave::Seal,
        AdmissionInterleave::AckAll,
        AdmissionInterleave::WrongOwner,
        AdmissionInterleave::WrongRoutingOwner,
        AdmissionInterleave::WrongBoot,
        AdmissionInterleave::WrongInitialHash,
        AdmissionInterleave::MalformedRouting,
        AdmissionInterleave::RemoveFloor,
    ] {
        let store = SqliteStore::open_in_memory().expect("actual Store");
        let (grant, credential) = setup(&store).await;
        install_fixture_ingress_context(&store).await;
        let planned = intent(&store, grant, &credential, "admission-interleave").await;
        let binding = match store
            .claim_source_media_session(&planned, &proof())
            .await
            .expect("actual claim")
        {
            SourceClaimOutcome::Acquired(value) => value,
            _ => panic!("fresh claim"),
        };
        let assignment = store
            .assign_source_dispatch(&binding, &credential, &proof())
            .await
            .expect("actual assignment")
            .expect("exact assignment");
        let boot = planned.request.ingress_registry_boot_id;
        let first = IngressRegistration {
            node_id: "voter".into(),
            boot_id: boot,
            connection_id: Uuid::new_v4(),
            driver_sequence: 1,
            registration_sequence: 1,
            closed_confirmation: None,
        };
        let second = IngressRegistration {
            connection_id: Uuid::new_v4(),
            driver_sequence: 2,
            registration_sequence: 2,
            ..first.clone()
        };
        assert_eq!(
            store
                .register_source_ingress_custody(&assignment, &first, &proof())
                .await
                .expect("first metadata registration"),
            SourceCustodyWrite::Applied
        );
        if !matches!(action, AdmissionInterleave::Register) {
            assert_eq!(
                store
                    .register_source_ingress_custody(&assignment, &second, &proof())
                    .await
                    .expect("second metadata registration"),
                SourceCustodyWrite::Applied
            );
        }
        let retained = store
            .prepare_source_ingress_admission(&assignment, boot, &proof())
            .await
            .expect("initial admission")
            .expect("current open registration");
        let original_revision = store
            .source_ingress_custody(&assignment)
            .await
            .expect("read")
            .expect("exact ledger")
            .revision;
        let interleaved = AdmissionInterleavedStore {
            store: &store,
            assignment: &assignment,
            action: std::sync::Mutex::new(Some(action)),
            writes: None,
            second,
        };
        let result = interleaved
            .prepare_source_ingress_admission(&assignment, boot, &proof())
            .await;
        if matches!(
            action,
            AdmissionInterleave::Register | AdmissionInterleave::Ack
        ) {
            let permission = result
                .expect("benign accounting cannot become a Store error")
                .expect("current authority still admits");
            assert!(permission.assignment().same_identity(&assignment));
            assert!(
                store
                    .source_ingress_custody(&assignment)
                    .await
                    .expect("read")
                    .expect("ledger")
                    .revision
                    > original_revision,
                "the actual accounting mutation committed between read and assertion"
            );
        } else {
            assert!(
                result.is_err() || result.expect("ordinary refusal").is_none(),
                "changed current authority must refuse: {action:?}"
            );
        }
        if matches!(action, AdmissionInterleave::AckAll) {
            assert!(
                store
                    .refresh_source_ingress_admission(&retained, &proof())
                    .await
                    .expect("retained refresh")
                    .is_some(),
                "an already admitted producer permits ordinary zero-open gaps while unsealed"
            );
        }
    }
}

/// These Store fixtures never admit an accepted HTTP driver or producer. They
/// qualify SQL accounting, not physical closure. Advance their exact retained
/// empty ledger through the production CAS; do not bypass the sealed predicate
/// or manufacture a joined-driver receipt from metadata.
async fn install_fixture_ingress_context(store: &SqliteStore) {
    // This SQL-only fixture installs the canonical private cleanup context.
    // It admitted no transport or producer; these rows are not physical proof.
    use crate::store::sharing_source_schema as layout;
    store.sharing_txn(vec![
        ("CREATE TABLE cluster_meta (singleton INTEGER PRIMARY KEY CHECK(singleton=1),schema_version INTEGER NOT NULL,protocol_min INTEGER NOT NULL,protocol_max INTEGER NOT NULL,migrated_at INTEGER NOT NULL) STRICT".into(), vec![]),
        (layout::BOOT_INTENTS_SCHEMA.into(), vec![]),
        (layout::INSTALLATION_SCHEMA.into(), vec![]),
        (layout::TRANSACTION_SCHEMA.into(), vec![]),
        ("INSERT INTO cluster_meta VALUES(1,$1,1,1,1)".into(), vec![layout::SOURCE_SCHEMA_VERSION.into()]),
        ("INSERT INTO sharing_source_schema_installation VALUES(1,$1,$2,1)".into(), vec![layout::SOURCE_LAYOUT_VERSION.into(), "a".repeat(64).into()]),
        ("INSERT INTO sharing_source_schema_transaction_guard VALUES(1,1)".into(), vec![]),
    ]).await.expect("actual private schema cleanup context");
}

async fn seal_fixture_owned_empty_ingress(
    store: &SqliteStore,
    assignment: &SourceDispatchAssignment,
) {
    install_fixture_ingress_context(store).await;
    let snapshot = store
        .source_ingress_custody(assignment)
        .await
        .expect("exact fixture custody read")
        .expect("retained fixture ledger");
    assert!(!snapshot.state.is_sealed());
    assert_eq!(
        snapshot.state.open().count(),
        0,
        "fixture construction registered no transport"
    );
    assert_eq!(
        store
            .seal_source_ingress_custody(assignment)
            .await
            .expect("guarded fixture seal"),
        crate::store::sharing_source_ingress_custody::SourceCustodyWrite::Applied
    );
    let sealed = store
        .source_ingress_custody(assignment)
        .await
        .expect("sealed fixture read")
        .expect("same retained ledger");
    assert!(sealed.state.settled());
}

#[tokio::test]
async fn sharing_source_retained_zero_media_ids_claim_assign_and_release() {
    let directory = tempfile::tempdir().expect("zero ID fixture");
    for store in [
        SqliteStore::open_in_memory().expect("memory"),
        SqliteStore::open(&directory.path().join("zero.db")).expect("pool"),
    ] {
        let (grant, key) = setup_with_media_id(&store, 0).await;
        let request = intent_for_media(&store, grant, &key, "zero-media", 0).await;
        let SourceClaimOutcome::Acquired(binding) = store
            .claim_source_media_session(&request, &proof())
            .await
            .expect("legacy zero admission")
        else {
            panic!("zero media must claim")
        };
        assert_eq!(binding.library_id().as_str(), "0");
        assert_eq!(binding.item_id().as_str(), "0");
        assert_eq!(binding.file_id().as_str(), "0");
        let assignment = store
            .assign_source_dispatch(&binding, &key, &proof())
            .await
            .expect("zero dispatch")
            .expect("assigned zero media");
        assert_eq!(
            store
                .settle_source_assigned_without_activation(&assignment)
                .await
                .expect("unsealed custody refuses release"),
            SourceReleaseOutcome::Refused
        );
        seal_fixture_owned_empty_ingress(&store, &assignment).await;
        assert_eq!(
            store
                .settle_source_assigned_without_activation(&assignment)
                .await
                .expect("never activated zero release"),
            SourceReleaseOutcome::Released
        );
    }
}
async fn count(store: &SqliteStore, table: &str) -> i64 {
    store
        .sharing_read(
            &format!("SELECT json_quote(count(*)) AS payload FROM {table}"),
            vec![],
        )
        .await
        .expect("Source candidate fixture operation")[0]
        .parse()
        .expect("Source candidate fixture operation")
}

#[tokio::test]
async fn sharing_source_dispatch_assignment_current_rotation_and_corruption_fences() {
    let dir = tempfile::tempdir().expect("fixture directory");
    for store in [
        SqliteStore::open_in_memory().expect("memory store"),
        SqliteStore::open(&dir.path().join("dispatch.db")).expect("pooled store"),
    ] {
        let (grant, key) = setup(&store).await;
        let first = intent(&store, grant, &key, "dispatch-one").await;
        let second = intent(&store, grant, &key, "dispatch-two").await;
        let SourceClaimOutcome::Acquired(first) = store
            .claim_source_media_session(&first, &proof())
            .await
            .expect("first claim")
        else {
            panic!("acquired first")
        };
        let SourceClaimOutcome::Acquired(second) = store
            .claim_source_media_session(&second, &proof())
            .await
            .expect("second claim")
        else {
            panic!("acquired second")
        };
        // Current stored credential changes; the binding is not keyed by the
        // old peer token and the trusted assignment uses current authority.
        store
            .sharing_txn(vec![(
                "UPDATE sharing_exports SET token_hash=$1 WHERE id=$2".into(),
                vec!["f".repeat(64).into(), grant.into()],
            )])
            .await
            .expect("rotate fixture credential");
        let assigned = store
            .assign_source_dispatch(&first, &key, &proof())
            .await
            .expect("assignment write")
            .expect("actual local assignment");
        assert_eq!(assigned.owner_node_id(), "voter");
        assert_eq!(assigned.dispatch_generation(), 1);
        assert!(assigned
            .validate_observation_freshness(now_ms().expect("clock") + 6000)
            .is_err());
        assert_eq!(assigned.binding().incarnation_id(), first.incarnation_id());
        let replay = store
            .assign_source_dispatch(&first, &key, &proof())
            .await
            .expect("assignment replay")
            .expect("same committed assignment");
        assert_eq!(replay.binding().incarnation_id(), first.incarnation_id());
        assert_eq!(
            store
                .release_source_never_dispatched(&first)
                .await
                .expect("release refusal"),
            SourceReleaseOutcome::Refused
        );
        store
            .sharing_txn(vec![(
                "UPDATE settings SET value='false' WHERE key='sharing_enabled'".into(),
                vec![],
            )])
            .await
            .expect("saved switch off");
        assert!(store
            .assign_source_dispatch(&second, &key, &proof())
            .await
            .expect("disabled assignment")
            .is_none());
        let unchanged = binding_row(&store, &second.principal.owner_key(), &second.request_id)
            .await
            .expect("binding")
            .expect("retained second");
        assert_eq!(unchanged.dispatch, 0);
        assert!(unchanged.request_owner.is_none());
        store.sharing_txn(vec![("UPDATE settings SET value='true' WHERE key='sharing_enabled'".into(), vec![]),("UPDATE sharing_source_session_bindings SET dispatch_generation=1 WHERE incarnation_id=$1".into(), vec![second.incarnation_id.into()])]).await.expect("inject incomplete dispatch pair");
        assert!(store
            .assign_source_dispatch(&second, &key, &proof())
            .await
            .expect("corruption refusal")
            .is_none());
        let unchanged = binding_row(&store, &second.principal.owner_key(), &second.request_id)
            .await
            .expect("binding after refusal")
            .expect("retained corrupted pair");
        assert_eq!(unchanged.dispatch, 1);
        assert!(unchanged.request_owner.is_none());
        assert_eq!(count(&store, "media_sessions").await, 0);
        assert_eq!(count(&store, "job_leases").await, 0);
    }
}

#[tokio::test]
async fn sharing_source_activation_authority_assertion_rolls_back_and_preserves_faults() {
    let dir = tempfile::tempdir().expect("fixture directory");
    for store in [
        SqliteStore::open_in_memory().expect("memory"),
        SqliteStore::open(&dir.path().join("activation-guard.db")).expect("pool"),
    ] {
        let (grant, key) = setup(&store).await;
        let intent = intent(&store, grant, &key, "guarded-start").await;
        let SourceClaimOutcome::Acquired(binding) = store
            .claim_source_media_session(&intent, &proof())
            .await
            .expect("claim")
        else {
            panic!("acquired")
        };
        let assignment = store
            .assign_source_dispatch(&binding, &key, &proof())
            .await
            .expect("assignment")
            .expect("assigned local worker");
        let SourceWriteAuthorityRead::Ready(authority) = store
            .prepare_source_activation_authority(&assignment, &key, &proof())
            .await
            .expect("private authority")
        else {
            panic!("current witness")
        };
        let now = now_ms().expect("clock");
        let activation = crate::domain::MediaSessionActivation {
            incarnation_id: binding.incarnation_id.to_string(),
            session_id: Uuid::new_v4().to_string(),
            principal: binding.principal.clone(),
            playback_id: binding.playback_id.clone(),
            recovery_epoch: String::new(),
            expected_predecessor_incarnation_id: None,
            fence_predecessor: true,
            request_id: Some(binding.request_id.clone()),
            request_fingerprint: binding.request_fingerprint.clone(),
            owner_node_id: "voter".into(),
            recipe_json: "{}".into(),
            response_json: "{}".into(),
            publication_ready_at_ms: crate::domain::MEDIA_SESSION_PUBLICATION_BLOCKED,
            media_origin_ms: 0,
            now_ms: now,
            lease_expires_at_ms: now + 60000,
            expected_desired_revision: None,
        };
        store
            .sharing_txn(vec![(
                "UPDATE settings SET value='false' WHERE key='sharing_enabled'".into(),
                vec![],
            )])
            .await
            .expect("toggle race");
        let guard = source_activation_guard(&authority, &activation)
            .expect("closed assertion")
            .expect("matching tuple");
        let error=store.sharing_txn(vec![guard,("INSERT INTO job_leases(resource,owner_node_id,fence,revision,expires_at_ms,updated_at_ms) VALUES('guard-sentinel','voter',1,1,$1,$2)".into(),vec![(now+60000).into(),now.into()])]).await.expect_err("same transaction refuses");
        assert!(source_write_refused(&error));
        assert_eq!(count(&store, "job_leases").await, 0);
        store
            .sharing_txn(vec![(
                "UPDATE settings SET value='true' WHERE key='sharing_enabled'".into(),
                vec![],
            )])
            .await
            .expect("enable");
        let guard = source_activation_guard(&authority, &activation)
            .expect("valid assertion")
            .expect("matching authority");
        let error=store.sharing_txn(vec![guard,("INSERT INTO job_leases(resource,owner_node_id,fence,revision,expires_at_ms,updated_at_ms) VALUES(NULL,'voter',1,1,$1,$2)".into(),vec![(now+60000).into(),now.into()])]).await.expect_err("genuine storage fault");
        assert!(!source_write_refused(&error));
        assert_eq!(count(&store, "job_leases").await, 0);
        store
            .sharing_txn(vec![(
                "UPDATE files SET path='/private/replacement.mkv' WHERE id=1".into(),
                vec![],
            )])
            .await
            .expect("file race");
        assert!(matches!(
            store
                .prepare_source_activation_authority(&assignment, &key, &proof())
                .await
                .expect("revalidate actual file"),
            SourceWriteAuthorityRead::Unavailable
        ));
        assert_eq!(count(&store, "media_sessions").await, 0);
    }
}

#[tokio::test]
async fn sharing_source_sqlite_first_activation_current_authority_and_lineage() {
    let dir = tempfile::tempdir().expect("fixture directory");
    for store in [
        SqliteStore::open_in_memory().expect("memory"),
        SqliteStore::open(&dir.path().join("source-activation.db")).expect("pool"),
    ] {
        let (grant, key) = setup(&store).await;
        let request = intent(&store, grant, &key, "first-activation").await;
        let SourceClaimOutcome::Acquired(binding) = store
            .claim_source_media_session(&request, &proof())
            .await
            .expect("claim")
        else {
            panic!("Source reservation")
        };
        let assignment = store
            .assign_source_dispatch(&binding, &key, &proof())
            .await
            .expect("assignment")
            .expect("actual local worker");
        let SourceWriteAuthorityRead::Ready(authority) = store
            .prepare_source_activation_authority(&assignment, &key, &proof())
            .await
            .expect("authority")
        else {
            panic!("current private witness")
        };
        let now = now_ms().expect("clock");
        let mut activation = crate::domain::MediaSessionActivation {
            incarnation_id: binding.incarnation_id.to_string(),
            session_id: Uuid::new_v4().to_string(),
            principal: binding.principal.clone(),
            playback_id: binding.playback_id.clone(),
            recovery_epoch: String::new(),
            expected_predecessor_incarnation_id: None,
            fence_predecessor: true,
            request_id: Some(binding.request_id.clone()),
            request_fingerprint: binding.request_fingerprint.clone(),
            owner_node_id: "voter".into(),
            recipe_json: "{}".into(),
            response_json: "{}".into(),
            publication_ready_at_ms: crate::domain::MEDIA_SESSION_PUBLICATION_BLOCKED,
            media_origin_ms: 0,
            now_ms: now,
            lease_expires_at_ms: now + 60000,
            expected_desired_revision: None,
        };
        assert!(
            store.activate_media_session(&activation).await.is_err(),
            "ordinary Shared entry remains closed"
        );
        store
            .sharing_txn(vec![(
                "UPDATE settings SET value='false' WHERE key='sharing_enabled'".into(),
                vec![],
            )])
            .await
            .expect("switch race");
        assert!(store
            .activate_source_media_session(&authority, &activation)
            .await
            .expect("typed switch refusal")
            .is_none());
        for table in ["media_sessions", "media_playback_pointers", "job_leases"] {
            assert_eq!(count(&store, table).await, 0);
        }
        store.sharing_txn(vec![("UPDATE settings SET value='true' WHERE key='sharing_enabled'".into(),vec![]),("INSERT INTO job_leases(resource,owner_node_id,fence,revision,expires_at_ms,updated_at_ms) VALUES($1,'foreign',1,1,$2,$3)".into(),vec![format!("session:{}",binding.incarnation_id).into(),(now+90000).into(),now.into()]),("INSERT INTO cache_consumer_pins(storage_id,recipe_hash,generation_id,consumer_kind,consumer_id,consumer_epoch,expires_at_ms) VALUES('foreign','foreign','foreign','media_session',$1,1,1)".into(),vec![binding.incarnation_id.into()])]).await.expect("foreign retained resources");
        assert!(store
            .activate_source_media_session(&authority, &activation)
            .await
            .expect("foreign lineage refusal")
            .is_none());
        assert!(matches!(
            store
                .prepare_source_activation_authority(&assignment, &key, &proof())
                .await
                .expect("foreign mint refusal"),
            SourceWriteAuthorityRead::Unavailable
        ));
        let rows = store
            .sharing_read(
                "SELECT json_quote(expires_at_ms) AS payload FROM job_leases WHERE resource=$1",
                vec![format!("session:{}", binding.incarnation_id).into()],
            )
            .await
            .expect("preserved expiry");
        assert_eq!(rows[0], (now + 90000).to_string());
        assert_eq!(count(&store, "cache_consumer_pins").await, 1);
        store
            .sharing_txn(vec![
                (
                    "DELETE FROM job_leases WHERE resource=$1".into(),
                    vec![format!("session:{}", binding.incarnation_id).into()],
                ),
                (
                    "DELETE FROM cache_consumer_pins WHERE consumer_id=$1".into(),
                    vec![binding.incarnation_id.into()],
                ),
            ])
            .await
            .expect("remove only fixture injections");
        store
            .sharing_txn(vec![(
                "UPDATE files SET path='/private/replacement.mkv' WHERE id=1".into(),
                vec![],
            )])
            .await
            .expect("private file race");
        assert!(store
            .activate_source_media_session(&authority, &activation)
            .await
            .expect("same-write file refusal")
            .is_none());
        store
            .sharing_txn(vec![(
                "UPDATE files SET path='/private/synthetic.mkv' WHERE id=1".into(),
                vec![],
            )])
            .await
            .expect("restore fixture file");
        let SourceWriteAuthorityRead::Ready(authority) = store
            .prepare_source_activation_authority(&assignment, &key, &proof())
            .await
            .expect("fresh authority")
        else {
            panic!("restored file authority")
        };
        activation.now_ms = now_ms().expect("clock");
        activation.lease_expires_at_ms = activation.now_ms + 60000;
        let mut foreign = activation.clone();
        foreign.principal =
            PlaybackPrincipal::sharing(grant, &"e".repeat(64)).expect("other viewer");
        assert!(store
            .activate_source_media_session(&authority, &foreign)
            .await
            .expect("foreign tuple refusal")
            .is_none());
        store.sharing_txn(vec![("CREATE TRIGGER source_activation_storage_fault BEFORE INSERT ON media_sessions BEGIN SELECT RAISE(ABORT,'source_activation_fixture_fault'); END".into(),vec![])]).await.expect("actual writer fault fixture");
        let error = store
            .activate_source_media_session(&authority, &activation)
            .await
            .expect_err("genuine database fault propagates");
        assert!(!source_write_refused(&error));
        assert_eq!(count(&store, "job_leases").await, 0);
        assert_eq!(count(&store, "media_sessions").await, 0);
        store
            .sharing_txn(vec![(
                "DROP TRIGGER source_activation_storage_fault".into(),
                vec![],
            )])
            .await
            .expect("remove only fixture fault");
        // Fault propagation and race refusals above may consume the five-second
        // authority/operation lifetime. The successful write needs a fresh proof.
        let SourceWriteAuthorityRead::Ready(authority) = store
            .prepare_source_activation_authority(&assignment, &key, &proof())
            .await
            .expect("fresh authority after fault checks")
        else {
            panic!("restored first-activation authority")
        };
        activation.now_ms = now_ms().expect("clock");
        activation.lease_expires_at_ms = activation.now_ms + 60000;
        let created = store
            .activate_source_media_session(&authority, &activation)
            .await
            .expect("guarded first activation")
            .expect("Source route");
        assert_eq!(created.route.principal, binding.principal);
        assert_eq!(created.route.session_id, activation.session_id);
        assert_eq!(
            created.route.publication_ready_at_ms,
            crate::domain::MEDIA_SESSION_PUBLICATION_BLOCKED
        );
        let old_expiry = created.route.lease_expires_at_ms;
        activation.lease_expires_at_ms += 60000;
        // Replay still requires a fresh operation and current authority. The
        // earlier fault/race checks may consume their five-second lifetime.
        let mut expired = activation.clone();
        expired.now_ms = now_ms().expect("clock") - 5001;
        assert!(store
            .activate_source_media_session(&authority, &expired)
            .await
            .expect("expired operation refusal")
            .is_none());
        let SourceWriteAuthorityRead::Ready(replay_authority) = store
            .prepare_source_activation_authority(&assignment, &key, &proof())
            .await
            .expect("current replay authority")
        else {
            panic!("same route remains authorized")
        };
        activation.now_ms = now_ms().expect("clock");
        let replay = store
            .activate_source_media_session(&replay_authority, &activation)
            .await
            .expect("exact replay")
            .expect("same route");
        assert_eq!(
            replay.route.lease_expires_at_ms, old_expiry,
            "replay cannot renew"
        );
        assert_eq!(count(&store, "media_sessions").await, 1);
        assert_eq!(count(&store, "media_playback_pointers").await, 1);
        let retained = binding_row(&store, &binding.principal.owner_key(), &binding.request_id)
            .await
            .expect("binding")
            .expect("held obligation");
        assert_eq!(retained.reservation, "held");
        assert!(retained.start_resolved.is_none());
        assert_eq!(
            store
                .release_source_never_dispatched(&binding)
                .await
                .expect("release refusal"),
            SourceReleaseOutcome::Refused
        );
    }
}
#[tokio::test]
async fn sharing_source_claim_atomic_replay_caps_authority_and_never_dispatched_release() {
    let dir = tempfile::tempdir().expect("Source candidate fixture operation");
    for store in [
        SqliteStore::open_in_memory().expect("Source candidate fixture operation"),
        SqliteStore::open(&dir.path().join("source.db"))
            .expect("Source candidate fixture operation"),
    ] {
        let (grant, credential) = setup(&store).await;
        let first = intent(&store, grant, &credential, "first").await;
        let binding = match store
            .claim_source_media_session(&first, &proof())
            .await
            .expect("claim")
        {
            SourceClaimOutcome::Acquired(b) => b,
            _ => panic!("acquired"),
        };
        assert_eq!(count(&store, "sharing_source_session_bindings").await, 1);
        assert_eq!(count(&store, "media_session_requests").await, 1);
        let retry = intent(&store, grant, &credential, "first").await;
        match store
            .claim_source_media_session(&retry, &proof())
            .await
            .expect("Source candidate fixture operation")
        {
            SourceClaimOutcome::InFlight(b) => {
                assert_eq!(b.incarnation_id(), binding.incarnation_id())
            }
            _ => panic!("exact replay"),
        };
        let second = intent(&store, grant, &credential, "second").await;
        assert!(matches!(
            store
                .claim_source_media_session(&second, &proof())
                .await
                .expect("Source candidate fixture operation"),
            SourceClaimOutcome::Acquired(_)
        ));
        let third = intent(&store, grant, &credential, "third").await;
        assert!(matches!(
            store
                .claim_source_media_session(&third, &proof())
                .await
                .expect("Source candidate fixture operation"),
            SourceClaimOutcome::Capacity(SourceCapacity::PendingStarts)
        ));
        assert_eq!(
            count(&store, "sharing_source_session_bindings").await,
            2,
            "failed proposal rolls back"
        );
        store
            .sharing_txn(vec![(
                "UPDATE settings SET value='false' WHERE key='sharing_enabled'".into(),
                vec![],
            )])
            .await
            .expect("Source candidate fixture operation");
        assert!(matches!(
            store
                .claim_source_media_session(&third, &proof())
                .await
                .expect("Source candidate fixture operation"),
            SourceClaimOutcome::Unavailable
        ));
        store
            .sharing_txn(vec![(
                "UPDATE settings SET value=$1 WHERE key='sharing_enabled'".into(),
                vec![format!("{}true", " ".repeat(100000)).into()],
            )])
            .await
            .expect("bounded invalid saved switch fixture");
        assert!(matches!(
            store
                .claim_source_media_session(&third, &proof())
                .await
                .expect("bounded saved choice refusal"),
            SourceClaimOutcome::Unavailable
        ));
        assert_eq!(
            store
                .release_source_never_dispatched(&binding)
                .await
                .expect("Source candidate fixture operation"),
            SourceReleaseOutcome::Released,
            "disabled sharing permits proven retirement"
        );
        assert_eq!(
            store
                .release_source_never_dispatched(&binding)
                .await
                .expect("Source candidate fixture operation"),
            SourceReleaseOutcome::ExactReplay
        );
        store
            .sharing_txn(vec![(
                "UPDATE settings SET value='true' WHERE key='sharing_enabled'".into(),
                vec![],
            )])
            .await
            .expect("Source candidate fixture operation");
        assert!(matches!(
            store
                .claim_source_media_session(&retry, &proof())
                .await
                .expect("Source candidate fixture operation"),
            SourceClaimOutcome::Retired(_)
        ));
        assert!(matches!(
            store
                .claim_source_media_session(&third, &proof())
                .await
                .expect("Source candidate fixture operation"),
            SourceClaimOutcome::Acquired(_)
        ));
        let fourth = intent(&store, grant, &credential, "fourth").await;
        store
            .sharing_txn(vec![(
                "UPDATE files SET path='/private/replaced.mkv' WHERE id=1".into(),
                vec![],
            )])
            .await
            .expect("Source candidate fixture operation");
        assert!(matches!(
            store
                .claim_source_media_session(&fourth, &proof())
                .await
                .expect("Source candidate fixture operation"),
            SourceClaimOutcome::Unavailable
        ));
        assert_eq!(count(&store, "sharing_source_session_bindings").await, 3);
    }
}

fn unadmitted(intent: &SourceSessionIntent) -> UnadmittedSourceRequest {
    let PlaybackPrincipal::Sharing { viewer_key, .. } = &intent.request.principal else {
        panic!("sharing principal")
    };
    UnadmittedSourceRequest {
        credential_hash: intent.request.credential_hash.clone(),
        viewer_key: viewer_key.as_str().to_owned(),
        request_id: intent.request.request_id.clone(),
        request_fingerprint: intent.request.request_fingerprint.clone(),
        playback_id: intent.request.playback_id.clone(),
        source_server_id: intent.witness.server,
        catalogue_epoch: intent.witness.epoch,
        library_id: intent.witness.library.clone(),
        item_id: intent.witness.item.clone(),
        file_id: intent.witness.file.clone(),
        file_revision: intent.request.file_revision.clone(),
    }
}

/// An End for a request the Source never admitted settles by making that
/// permanent: the late Start can no longer claim. Whichever of the two commits
/// first wins, and a claim that won is never settled from here.
#[tokio::test]
async fn sharing_source_unadmitted_end_fences_the_late_claim() {
    let dir = tempfile::tempdir().expect("fixture directory");
    for store in [
        SqliteStore::open_in_memory().expect("memory store"),
        SqliteStore::open(&dir.path().join("fence.db")).expect("pooled store"),
    ] {
        let (grant, key) = setup(&store).await;
        let late = intent(&store, grant, &key, "late").await;
        let fenced = store
            .fence_unadmitted_source_request(&unadmitted(&late))
            .await
            .expect("fence")
            .expect("never admitted");
        let replay = store
            .fence_unadmitted_source_request(&unadmitted(&late))
            .await
            .expect("fence replay")
            .expect("the same fence");
        assert!(fenced.is_released() && replay.same_identity(&fenced));
        match store
            .claim_source_media_session(&late, &proof())
            .await
            .expect("late claim")
        {
            SourceClaimOutcome::Retired(binding) => {
                assert_eq!(binding.incarnation_id(), fenced.incarnation_id())
            }
            _ => panic!("a fenced request can never be admitted"),
        }
        for table in [
            "media_session_requests",
            "sharing_ingress_custody",
            "copy_source_owner_designations",
        ] {
            assert_eq!(count(&store, table).await, 0, "{table}");
        }
        // Another request of the same grant still starts, and once it has a
        // binding only its owner may settle it.
        let live = intent(&store, grant, &key, "live").await;
        let SourceClaimOutcome::Acquired(binding) = store
            .claim_source_media_session(&live, &proof())
            .await
            .expect("live claim")
        else {
            panic!("the fence holds no slot")
        };
        assert!(store
            .fence_unadmitted_source_request(&unadmitted(&live))
            .await
            .expect("claimed request")
            .is_none());
        assert_eq!(
            store
                .release_source_never_dispatched(&binding)
                .await
                .expect("owner release"),
            SourceReleaseOutcome::Released
        );
        assert!(store
            .fence_unadmitted_source_request(&unadmitted(&live))
            .await
            .expect("released claim")
            .is_none());
        // Same request id, another file: not the End this fence answered.
        let mut other = unadmitted(&late);
        other.file_id = SourceId::parse("2").expect("file");
        assert!(store
            .fence_unadmitted_source_request(&other)
            .await
            .expect("other file")
            .is_none());
        let mut stranger = unadmitted(&late);
        stranger.credential_hash = "9".repeat(64);
        assert!(store
            .fence_unadmitted_source_request(&stranger)
            .await
            .expect("unknown credential")
            .is_none());
        // The grant ended: its receiver still owes, and gets, its End.
        store
            .sharing_txn(vec![(
                "UPDATE sharing_exports SET state='revoked'".into(),
                vec![],
            )])
            .await
            .expect("grant ends");
        let mut ended = unadmitted(&late);
        ended.request_id = "ended".into();
        assert!(store
            .fence_unadmitted_source_request(&ended)
            .await
            .expect("ended grant")
            .is_some());
    }
}

/// A receiver ends with the credential it dispatched with. A rotation since
/// then, however long ago, does not strand that End; a credential the grant
/// never had, or lost two rotations back, still names nothing.
#[tokio::test]
async fn sharing_source_unadmitted_end_accepts_the_credential_its_rotation_replaced() {
    let store = SqliteStore::open_in_memory().expect("memory store");
    let (grant, key) = setup(&store).await;
    let late = intent(&store, grant, &key, "late").await;
    let dispatched = unadmitted(&late);
    let rotate = |old: String, new: String, now: i64| {
        let store = &store;
        async move {
            assert!(matches!(
                store
                    .rotate_share(grant, Uuid::new_v4(), &old, &new, now)
                    .await
                    .expect("rotation"),
                crate::sharing::MutationOutcome::Applied
            ));
        }
    };
    // Long expired by the wall clock the fence reads.
    let first = "1".repeat(64);
    rotate(dispatched.credential_hash.clone(), first.clone(), 2000).await;
    let fence = store
        .fence_unadmitted_source_request(&dispatched)
        .await
        .expect("fence")
        .expect("the replaced credential still ends");
    let mut current = dispatched.clone();
    current.credential_hash = first.clone();
    assert!(store
        .fence_unadmitted_source_request(&current)
        .await
        .expect("current credential")
        .expect("the same fence")
        .same_identity(&fence));
    rotate(
        first,
        "2".repeat(64),
        2001 + crate::sharing::ROTATION_TTL_MS,
    )
    .await;
    let mut older = dispatched;
    older.request_id = "older".into();
    assert!(store
        .fence_unadmitted_source_request(&older)
        .await
        .expect("older credential")
        .is_none());
}

/// One grant writes only its own allowance of fences a day, and the allowance
/// comes back without deleting a fence: a Start may arrive at any age.
#[tokio::test]
async fn sharing_source_unadmitted_fences_are_bounded_by_day_and_never_pruned() {
    let store = SqliteStore::open_in_memory().expect("memory store");
    let (grant, key) = setup(&store).await;
    let real = intent(&store, grant, &key, "real").await;
    let SourceClaimOutcome::Acquired(real) = store
        .claim_source_media_session(&real, &proof())
        .await
        .expect("claim")
    else {
        panic!("acquired")
    };
    assert_eq!(
        store
            .release_source_never_dispatched(&real)
            .await
            .expect("release"),
        SourceReleaseOutcome::Released
    );
    let template = unadmitted(&intent(&store, grant, &key, "fence").await);
    let request = |index: i64| UnadmittedSourceRequest {
        request_id: format!("fence-{index}"),
        credential_hash: template.credential_hash.clone(),
        viewer_key: template.viewer_key.clone(),
        request_fingerprint: template.request_fingerprint.clone(),
        playback_id: format!("p-fence-{index}"),
        source_server_id: template.source_server_id,
        catalogue_epoch: template.catalogue_epoch,
        library_id: template.library_id.clone(),
        item_id: template.item_id.clone(),
        file_id: template.file_id.clone(),
        file_revision: template.file_revision.clone(),
    };
    let now = now_ms().expect("clock");
    for index in 0..MAX_GRANT_FENCES {
        assert!(fence_unadmitted(&store, &request(index), now)
            .await
            .expect("fence")
            .is_some());
    }
    assert!(fence_unadmitted(&store, &request(MAX_GRANT_FENCES), now)
        .await
        .expect("limit")
        .is_none());
    let next = intent(&store, grant, &key, "next").await;
    let SourceClaimOutcome::Acquired(next) = store
        .claim_source_media_session(&next, &proof())
        .await
        .expect("claim at the fence limit")
    else {
        panic!("fences never refuse a Start")
    };
    assert_eq!(
        count(&store, "sharing_source_session_bindings").await,
        MAX_GRANT_FENCES + 2
    );
    let later = now + GRANT_START_WINDOW_MS + 1;
    assert!(fence_unadmitted(&store, &request(MAX_GRANT_FENCES), later)
        .await
        .expect("next day")
        .is_some());
    assert_eq!(
        count(&store, "sharing_source_session_bindings").await,
        MAX_GRANT_FENCES + 3,
        "every fence and both claims stand"
    );
    let late = intent(&store, grant, &key, "fence-0").await;
    assert!(
        matches!(
            store
                .claim_source_media_session(&late, &proof())
                .await
                .expect("Start older than a day"),
            SourceClaimOutcome::Retired(_)
        ),
        "a fenced request can never be admitted, whatever its age"
    );
    drop(next);
}

const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// Give `request`'s grant `rows` released bindings resolved at `at`, copied
/// from the one it names. Accounting rows only.
async fn seed_released(store: &SqliteStore, request: &str, prefix: &str, rows: i64, at: i64) {
    let tag = format!(
        "{:012x}",
        prefix.bytes().fold(0u64, |a, b| a * 31 + u64::from(b))
    );
    store.sharing_txn(vec![(format!("WITH RECURSIVE n(x) AS(VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<{rows}) INSERT INTO sharing_source_session_bindings(incarnation_id,owner_key,share_grant_id,share_viewer_key,request_id,request_fingerprint,playback_id,source_server_id,catalogue_epoch,library_id,item_id,file_id,file_revision,reservation_state,start_resolved_at_ms,dispatch_generation,created_at_ms,released_at_ms,release_fingerprint) SELECT printf('%08x-0000-4000-a000-{tag}',x),owner_key,share_grant_id,share_viewer_key,'{prefix}-'||x,request_fingerprint,'{prefix}-'||x,source_server_id,catalogue_epoch,library_id,item_id,file_id,file_revision,'released',{at},1,1,{at},request_fingerprint FROM n,sharing_source_session_bindings WHERE request_id='{request}'"),vec![])]).await.expect("released history");
}

/// The table used to refuse every new Start, of every grant, once it had ever
/// held 4,096 rows, because nothing deletes a released one.
#[tokio::test]
async fn sharing_source_lifetime_history_never_refuses_a_new_start() {
    let dir = tempfile::tempdir().expect("history fixture");
    for store in [
        SqliteStore::open_in_memory().expect("memory"),
        SqliteStore::open(&dir.path().join("history.db")).expect("pool"),
    ] {
        let (grant, credential) = setup(&store).await;
        let first = intent(&store, grant, &credential, "first").await;
        assert!(matches!(
            store
                .claim_source_media_session(&first, &proof())
                .await
                .expect("claim"),
            SourceClaimOutcome::Acquired(_)
        ));
        let old = now_ms().expect("clock") - DAY_MS - 60_000;
        seed_released(&store, "first", "old", 3 * MAX_GRANT_WINDOW_STARTS, old).await;
        let retry = intent(&store, grant, &credential, "first").await;
        assert!(matches!(
            store
                .claim_source_media_session(&retry, &proof())
                .await
                .expect("exact replay"),
            SourceClaimOutcome::InFlight(_)
        ));
        let late = intent(&store, grant, &credential, "old-7").await;
        assert!(
            !matches!(
                store
                    .claim_source_media_session(&late, &proof())
                    .await
                    .expect("late Start"),
                SourceClaimOutcome::Acquired(_)
            ),
            "history still refuses its own late Start"
        );
        let next = intent(&store, grant, &credential, "next").await;
        assert!(matches!(
            store
                .claim_source_media_session(&next, &proof())
                .await
                .expect("new Start"),
            SourceClaimOutcome::Acquired(_)
        ));
    }
}

/// Request and route rows go after a day. The binding alone then has to
/// refuse the late Start and answer the late End.
#[tokio::test]
async fn sharing_source_released_binding_outlives_its_request_row() {
    let dir = tempfile::tempdir().expect("retention fixture");
    for store in [
        SqliteStore::open_in_memory().expect("memory"),
        SqliteStore::open(&dir.path().join("retention.db")).expect("pool"),
    ] {
        let (grant, key) = setup(&store).await;
        let request = intent(&store, grant, &key, "kept").await;
        let SourceClaimOutcome::Acquired(binding) = store
            .claim_source_media_session(&request, &proof())
            .await
            .expect("claim")
        else {
            panic!("fresh binding")
        };
        let assignment = store
            .assign_source_dispatch(&binding, &key, &proof())
            .await
            .expect("assign")
            .expect("actual assignment");
        seal_fixture_owned_empty_ingress(&store, &assignment).await;
        assert_eq!(
            store
                .settle_source_assigned_without_activation(&assignment)
                .await
                .expect("release"),
            SourceReleaseOutcome::Released
        );
        // What a day of maintenance leaves. The native and replicated Store
        // tests run the maintenance itself.
        store
            .sharing_txn(vec![("DELETE FROM media_session_requests".into(), vec![])])
            .await
            .expect("settled request row expires");
        assert_eq!(count(&store, "sharing_source_session_bindings").await, 1);
        let late = intent(&store, grant, &key, "kept").await;
        assert!(matches!(
            store
                .claim_source_media_session(&late, &proof())
                .await
                .expect("late Start"),
            SourceClaimOutcome::Retired(_)
        ));
        let named = unadmitted(&late);
        for (hash, viewer, found) in [
            (
                named.credential_hash.clone(),
                named.viewer_key.clone(),
                true,
            ),
            ("9".repeat(64), named.viewer_key.clone(), false),
            (named.credential_hash.clone(), "9".repeat(64), false),
        ] {
            let route = store
                .lookup_source_ingress_route(
                    &hash,
                    &viewer,
                    &named.request_id,
                    named.source_server_id,
                    named.catalogue_epoch,
                    named.library_id.as_str(),
                    named.item_id.as_str(),
                    named.file_id.as_str(),
                    named.file_revision.as_str(),
                )
                .await
                .expect("late End route");
            assert_eq!(route.is_some(), found);
            if let Some(route) = route {
                assert!(route.released && route.sealed);
                assert_eq!(route.incarnation_id, binding.incarnation_id());
                assert_eq!(route.owner_identity, assignment.custody_identity());
                assert_eq!(route.released_lineage(), None);
            }
        }
        // A fence can never stand in for a claim that ran.
        assert!(store
            .fence_unadmitted_source_request(&named)
            .await
            .expect("claimed request")
            .is_none());
        assert_eq!(
            designation_owner_for(&store, &late).await,
            None,
            "a pruned request row does not pin the file to its first owner"
        );
        let next = intent(&store, grant, &key, "after").await;
        assert!(matches!(
            store
                .claim_source_media_session(&next, &proof())
                .await
                .expect("re-election"),
            SourceClaimOutcome::Acquired(_)
        ));
        assert_eq!(
            designation_owner_for(&store, &next).await.as_deref(),
            Some("voter"),
            "a held peer keeps the file"
        );
    }
}

/// History has no size bound, so nothing on a Start, Locate or End path may
/// walk it.
#[tokio::test]
async fn sharing_source_paths_never_scan_released_history() {
    let directory = tempfile::tempdir().expect("history plan fixture");
    let path = directory.path().join("history-plan.db");
    let store = SqliteStore::open(&path).expect("file-backed Source Store");
    setup(&store).await;
    let connection = rusqlite::Connection::open(path).expect("plan connection");
    let plan = |sql: &str| {
        connection
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .expect("statement")
            // Unbound parameters read as NULL; a plan needs no values.
            .raw_query()
            .mapped(|row| row.get::<_, String>(3))
            .collect::<Result<Vec<_>, _>>()
            .expect("plan details")
    };
    let window = window_starts("'grant'", "1");
    for sql in [
        format!(
            "SELECT 1 FROM copy_source_owner_designations d WHERE {}",
            designation_retirable("d")
        ),
        format!("{} SELECT * FROM counts,pending", occupancy(true).replace("$5", "'grant'")),
        format!("{} SELECT * FROM counts,pending", occupancy(false).replace("$5", "'grant'")),
        format!("SELECT {window}"),
        format!("SELECT {}", coherent_bindings()),
        format!("SELECT count(*) FROM sharing_source_session_bindings b WHERE b.share_grant_id='grant' AND b.start_resolved_at_ms>=1 AND {FENCE_ROW}"),
        super::super::sharing_source_ingress_custody::ROUTE_SQL.to_owned(),
    ] {
        let steps = plan(&sql);
        if sql.contains("start_resolved_at_ms>=") {
            assert!(
                steps
                    .iter()
                    .any(|step| step.contains("start_resolved_at_ms>?")),
                "the window must be an index range: {steps:#?}"
            );
        }
        for step in &steps {
            let table = step.split_whitespace().nth(1).unwrap_or_default();
            assert!(
                !(step.starts_with("SCAN")
                    && [
                        "peer",
                        "old",
                        "r",
                        "b",
                        "c",
                        "recent",
                        "sharing_source_session_bindings",
                    ]
                    .contains(&table)),
                "{step}\n{steps:#?}\n{sql}"
            );
        }
    }
}

async fn more_grant(store: &SqliteStore, template: Uuid, index: usize) -> Uuid {
    let grant = Uuid::new_v4();
    let invitation = Uuid::new_v4();
    // Fixture only: distinct approved grants preserve the same current credential
    // so the capacity scenario varies grant identity, not Source file identity.
    store.sharing_txn(vec![("INSERT INTO sharing_invitations SELECT $1,$2,library_ids_json,created_at_ms,expires_at_ms,'consumed',NULL,NULL FROM sharing_invitations LIMIT 1".into(),vec![invitation.into(),format!("{index:064x}").into()]),("INSERT INTO sharing_exports SELECT $1,$2,recipient_server_id,recipient_name,$3,scope_generation,credential_generation,catalogue_generation,mutation_generation,state,pending_expires_at_ms,created_at_ms,updated_at_ms FROM sharing_exports WHERE id=$4".into(),vec![grant.into(),invitation.into(),format!("{:064x}",index+100).into(),template.into()]),("INSERT INTO sharing_export_libraries SELECT $1,library_id FROM sharing_export_libraries WHERE grant_id=$2".into(),vec![grant.into(),template.into()])]).await.expect("Source candidate fixture operation");
    grant
}
async fn intent_hash(
    store: &SqliteStore,
    grant: Uuid,
    credential: &CredentialKey,
    name: &str,
    hash: String,
) -> SourceSessionIntent {
    let witness = match store
        .source_item_file_witness(
            &hash,
            grant,
            SourceId::parse("1").expect("Source candidate fixture operation"),
            SourceId::parse("1").expect("Source candidate fixture operation"),
        )
        .await
        .expect("Source candidate fixture operation")
    {
        SourceDetailsRead::Authorized(w) => w,
        _ => panic!("current witness"),
    };
    let rows=store.sharing_read("SELECT json_object('server_id',server_id,'catalogue_epoch',catalogue_epoch,'created_at_ms',created_at_ms) AS payload FROM sharing_identity",vec![]).await.expect("Source candidate fixture operation");
    let envelope = store
        .source_catalogue_revision_key(witness.server, witness.epoch)
        .await
        .expect("Source candidate fixture operation")
        .expect("Source candidate fixture operation");
    let key = CatalogueRevisionKey::open(
        credential,
        serde_json::from_str(&rows[0]).expect("Source candidate fixture operation"),
        &envelope,
    )
    .expect("Source candidate fixture operation");
    let now = now_ms().expect("Source candidate fixture operation");
    match store
        .prepare_source_session_intent(
            SourceSessionRequest {
                principal: PlaybackPrincipal::sharing(grant, &"c".repeat(64))
                    .expect("Source candidate fixture operation"),
                request_id: name.into(),
                request_fingerprint: "d".repeat(64),
                playback_id: format!("p-{name}"),
                incarnation_id: Uuid::new_v4(),
                ingress_registry_boot_id: Uuid::parse_str("01a1128a-944d-4f11-9bf2-c7599d355213")
                    .expect("routing metadata boot, not physical proof"),
                now_ms: now,
                claim_expires_at_ms: now + 60000,
                credential_hash: hash,
                item_id: SourceId::parse("1").expect("Source candidate fixture operation"),
                file_id: SourceId::parse("1").expect("Source candidate fixture operation"),
                file_revision: key
                    .file_revision(&witness)
                    .expect("Source candidate fixture operation"),
            },
            credential,
        )
        .await
        .expect("Source candidate fixture operation")
    {
        SourceIntentRead::Ready(i) => *i,
        _ => panic!("intent"),
    }
}
#[tokio::test]
async fn sharing_source_one_stream_share_allows_only_a_bounded_successor() {
    use SourceClaimOutcome::{Acquired, Capacity};
    let store = SqliteStore::open_in_memory().expect("store");
    let (grant, credential) = setup(&store).await;
    store.sharing_txn(vec![(
        r#"INSERT INTO sharing_export_limits(grant_id,limits_json) VALUES($1,'{"max_streams":1}')"#.into(),
        vec![grant.into()],
    )]).await.expect("one stream on this share");

    let playing = intent(&store, grant, &credential, "playing").await;
    let successor = intent(&store, grant, &credential, "step-down").await;
    assert_ne!(playing.request.playback_id, successor.request.playback_id);
    let members = proof();
    let Acquired(binding) = store
        .claim_source_media_session(&playing, &members)
        .await
        .expect("first claim")
    else {
        panic!("first viewer starts")
    };
    // The old Start resolved, but its binding remains live until publication.
    store.sharing_txn(vec![(
        "UPDATE sharing_source_session_bindings SET start_resolved_at_ms=created_at_ms WHERE incarnation_id=$1".into(),
        vec![binding.incarnation_id().into()],
    )]).await.expect("retain predecessor");
    assert!(matches!(
        store
            .claim_source_media_session(&successor, &members)
            .await
            .expect("step down"),
        Acquired(_)
    ));

    let third = intent(&store, grant, &credential, "third-owner").await;
    let mut outsider = intent(&store, grant, &credential, "second-viewer").await;
    outsider.request.principal =
        PlaybackPrincipal::sharing(grant, &"e".repeat(64)).expect("viewer");
    for denied in [third, outsider] {
        assert!(matches!(
            store
                .claim_source_media_session(&denied, &members)
                .await
                .expect("reject"),
            Capacity(SourceCapacity::GrantSlots)
        ));
    }
    assert_eq!(count(&store, "sharing_source_session_bindings").await, 2);
}

#[tokio::test]
async fn sharing_source_limit_is_atomic_and_scoped_to_the_grant() {
    let store = SqliteStore::open_in_memory().expect("store");
    let (grant, credential) = setup(&store).await;
    store.sharing_txn(vec![(
        r#"INSERT INTO settings(key,value) VALUES('sharing.limits.source_default','{"max_streams":1}')"#.into(),
        vec![],
    )]).await.expect("source default");
    let first = intent(&store, grant, &credential, "viewer-a").await;
    let mut second = intent(&store, grant, &credential, "viewer-b").await;
    second.request.principal = PlaybackPrincipal::sharing(grant, &"e".repeat(64)).expect("viewer");
    let members = proof();
    let (a, b) = tokio::join!(
        store.claim_source_media_session(&first, &members),
        store.claim_source_media_session(&second, &members)
    );
    use SourceClaimOutcome::{Acquired, Capacity};
    assert!(matches!(
        (a.expect("claim"), b.expect("claim")),
        (Acquired(_), Capacity(SourceCapacity::GrantSlots))
            | (Capacity(SourceCapacity::GrantSlots), Acquired(_))
    ));
    let other = more_grant(&store, grant, 1).await;
    store.sharing_txn(vec![(
        r#"INSERT INTO sharing_export_limits(grant_id,limits_json) VALUES($1,'{"max_streams":2}')"#.into(),
        vec![other.into()],
    )]).await.expect("override the default for another grant");
    let third = intent_hash(
        &store,
        other,
        &credential,
        "other-viewer",
        format!("{:064x}", 101),
    )
    .await;
    assert!(matches!(
        store
            .claim_source_media_session(&third, &proof())
            .await
            .expect("another grant"),
        Acquired(_)
    ));
    let mut fourth = intent_hash(
        &store,
        other,
        &credential,
        "other-second",
        format!("{:064x}", 101),
    )
    .await;
    fourth.request.principal = PlaybackPrincipal::sharing(other, &"f".repeat(64)).expect("viewer");
    assert!(matches!(
        store
            .claim_source_media_session(&fourth, &proof())
            .await
            .expect("override"),
        Acquired(_)
    ));
}

#[tokio::test]
async fn sharing_source_capacity_keeps_expired_and_resolved_starts_until_proven_release() {
    let dir = tempfile::tempdir().expect("Source candidate fixture operation");
    for store in [
        SqliteStore::open_in_memory().expect("Source candidate fixture operation"),
        SqliteStore::open(&dir.path().join("caps.db")).expect("Source candidate fixture operation"),
    ] {
        let (grant, credential) = setup(&store).await;
        let mut bindings = Vec::new();
        for n in 0..4 {
            let mut i = intent(&store, grant, &credential, &format!("grant-{n}")).await;
            i.request.principal = PlaybackPrincipal::sharing(grant, &format!("{n:064x}")).unwrap();
            let b = match store
                .claim_source_media_session(&i, &proof())
                .await
                .expect("Source candidate fixture operation")
            {
                SourceClaimOutcome::Acquired(b) => b,
                _ => panic!("held"),
            };
            bindings.push(b);
            store.sharing_txn(vec![("UPDATE sharing_source_session_bindings SET start_resolved_at_ms=created_at_ms WHERE incarnation_id=$1".into(),vec![bindings.last().expect("Source candidate fixture operation").incarnation_id().into()]),("UPDATE media_session_requests SET state='failed',claim_expires_at_ms=1 WHERE request_id=$1".into(),vec![format!("grant-{n}").into()])]).await.expect("Source candidate fixture operation");
        }
        let fifth = intent(&store, grant, &credential, "grant-5").await;
        assert!(
            matches!(
                store
                    .claim_source_media_session(&fifth, &proof())
                    .await
                    .expect("Source candidate fixture operation"),
                SourceClaimOutcome::Capacity(SourceCapacity::GrantSlots)
            ),
            "expired/failed request is not physical release"
        );
        for index in 1..=2 {
            let other = more_grant(&store, grant, index).await;
            for n in 0..2 {
                let mut i = intent_hash(
                    &store,
                    other,
                    &credential,
                    &format!("other-{index}-{n}"),
                    format!("{:064x}", index + 100),
                )
                .await;
                i.request.principal =
                    PlaybackPrincipal::sharing(other, &format!("{n:064x}")).unwrap();
                assert!(matches!(
                    store
                        .claim_source_media_session(&i, &proof())
                        .await
                        .expect("Source candidate fixture operation"),
                    SourceClaimOutcome::Acquired(_)
                ));
            }
        }
        let other = more_grant(&store, grant, 3).await;
        let ninth = intent_hash(&store, other, &credential, "ninth", format!("{:064x}", 103)).await;
        assert!(matches!(
            store
                .claim_source_media_session(&ninth, &proof())
                .await
                .expect("Source candidate fixture operation"),
            SourceClaimOutcome::Capacity(SourceCapacity::SourceSlots)
        ));
        assert_eq!(count(&store, "sharing_source_session_bindings").await, 8);
        // Both viewer limits are full. Another incarnation of the same
        // viewer costs no new slot, but must acquire its own binding.
        let mut successor = intent(&store, grant, &credential, "replacement").await;
        successor.request.principal =
            PlaybackPrincipal::sharing(grant, &format!("{:064x}", 1)).unwrap();
        assert!(matches!(
            store
                .claim_source_media_session(&successor, &proof())
                .await
                .unwrap(),
            SourceClaimOutcome::Acquired(_)
        ));
        let mut third = intent(&store, grant, &credential, "third-overlap").await;
        third.request.principal = successor.request.principal.clone();
        assert!(matches!(
            store
                .claim_source_media_session(&third, &proof())
                .await
                .unwrap(),
            SourceClaimOutcome::Capacity(SourceCapacity::GrantSlots)
        ));
        assert_eq!(count(&store, "sharing_source_session_bindings").await, 9);
        assert_eq!(
            store
                .release_source_never_dispatched(&bindings[0])
                .await
                .expect("Source candidate fixture operation"),
            SourceReleaseOutcome::Refused,
            "resolved start is not never-dispatched proof"
        );
    }
}
#[tokio::test]
async fn sharing_source_request_insert_failure_rolls_back_and_foreign_pin_blocks_release() {
    let store = SqliteStore::open_in_memory().expect("Source candidate fixture operation");
    let (grant, credential) = setup(&store).await;
    let i = intent(&store, grant, &credential, "injected").await;
    store.sharing_txn(vec![("CREATE TRIGGER source_test_request_failure BEFORE INSERT ON media_session_requests WHEN NEW.request_id='injected' BEGIN SELECT RAISE(ABORT,'injected request failure'); END".into(),vec![])]).await.expect("Source candidate fixture operation");
    assert!(store
        .claim_source_media_session(&i, &proof())
        .await
        .is_err());
    assert_eq!(count(&store, "sharing_source_session_bindings").await, 0);
    assert_eq!(count(&store, "media_session_requests").await, 0);
    store
        .sharing_txn(vec![(
            "DROP TRIGGER source_test_request_failure".into(),
            vec![],
        )])
        .await
        .expect("Source candidate fixture operation");
    let b = match store
        .claim_source_media_session(&i, &proof())
        .await
        .expect("Source candidate fixture operation")
    {
        SourceClaimOutcome::Acquired(b) => b,
        _ => panic!("acquired"),
    };
    store.sharing_txn(vec![("INSERT INTO cache_consumer_pins(storage_id,recipe_hash,generation_id,consumer_kind,consumer_id,consumer_epoch,expires_at_ms) VALUES('foreign','foreign','foreign','media_session',$1,1,1)".into(),vec![b.incarnation_id().into()])]).await.expect("Source candidate fixture operation");
    assert_eq!(
        store
            .release_source_never_dispatched(&b)
            .await
            .expect("Source candidate fixture operation"),
        SourceReleaseOutcome::Refused
    );
    assert_eq!(count(&store, "cache_consumer_pins").await, 1);
    store
        .sharing_txn(vec![(
            "DELETE FROM cache_consumer_pins WHERE storage_id='foreign'".into(),
            vec![],
        )])
        .await
        .expect("Source candidate fixture operation");
    assert_eq!(
        store
            .release_source_never_dispatched(&b)
            .await
            .expect("Source candidate fixture operation"),
        SourceReleaseOutcome::Released
    );
}
#[tokio::test]
async fn sharing_source_schema_and_request_corruption_refuse_without_repair() {
    let dir = tempfile::tempdir().expect("Source candidate fixture operation");
    for store in [
        SqliteStore::open_in_memory().expect("Source candidate fixture operation"),
        SqliteStore::open(&dir.path().join("corrupt.db"))
            .expect("Source candidate fixture operation"),
    ] {
        let (grant, credential) = setup(&store).await;
        let first = intent(&store, grant, &credential, "first").await;
        let b = match store
            .claim_source_media_session(&first, &proof())
            .await
            .expect("Source candidate fixture operation")
        {
            SourceClaimOutcome::Acquired(b) => b,
            _ => panic!("acquired"),
        };
        let foreign = Uuid::new_v4();
        let foreign_owner = PlaybackPrincipal::sharing(foreign, &"c".repeat(64))
            .expect("Source candidate fixture operation")
            .owner_key();
        store.sharing_txn(vec![("UPDATE media_session_requests SET owner_key=$1,share_grant_id=$2 WHERE request_id='first'".into(),vec![foreign_owner.into(),foreign.into()])]).await.expect("Source candidate fixture operation");
        assert!(
            matches!(
                store
                    .claim_source_media_session(&first, &proof())
                    .await
                    .expect("Source candidate fixture operation"),
                SourceClaimOutcome::Unavailable
            ),
            "foreign canonical principal cannot borrow another binding"
        );
        store.sharing_txn(vec![("UPDATE media_session_requests SET owner_key=$1,share_grant_id=$2 WHERE request_id='first'".into(),vec![first.request.principal.owner_key().into(),grant.into()])]).await.expect("Source candidate fixture operation");
        store
            .sharing_txn(vec![(
                "DELETE FROM media_session_requests WHERE request_id='first'".into(),
                vec![],
            )])
            .await
            .expect("Source candidate fixture operation");
        assert!(
            matches!(
                store
                    .claim_source_media_session(&first, &proof())
                    .await
                    .expect("Source candidate fixture operation"),
                SourceClaimOutcome::Unavailable
            ),
            "dangling reservation is not a usable replay"
        );
        assert_eq!(count(&store, "sharing_source_session_bindings").await, 1);
        assert!(
            store
                .sharing_txn(vec![(
                    "DELETE FROM sharing_source_session_bindings WHERE incarnation_id=$1".into(),
                    vec![b.incarnation_id().into()]
                )])
                .await
                .is_err(),
            "held obligations cannot be pruned"
        );
        let next = intent(&store, grant, &credential, "next").await;
        store
            .sharing_txn(vec![(
                "ALTER TABLE media_session_requests ADD COLUMN spoofed INTEGER".into(),
                vec![],
            )])
            .await
            .expect("Source candidate fixture operation");
        assert!(
            matches!(
                store
                    .claim_source_media_session(&next, &proof())
                    .await
                    .expect("Source candidate fixture operation"),
                SourceClaimOutcome::Unavailable
            ),
            "names and owner PK alone do not qualify canonical schema"
        );
        assert_eq!(count(&store, "sharing_source_session_bindings").await, 1);
        assert_eq!(count(&store, "media_session_requests").await, 0);
    }
}
#[tokio::test]
async fn sharing_source_day_allowance_is_per_grant_and_preserves_exact_replay() {
    let store = SqliteStore::open_in_memory().expect("Source candidate fixture operation");
    let (grant, credential) = setup(&store).await;
    let first = intent(&store, grant, &credential, "first").await;
    assert!(matches!(
        store
            .claim_source_media_session(&first, &proof())
            .await
            .expect("Source candidate fixture operation"),
        SourceClaimOutcome::Acquired(_)
    ));
    let recent = now_ms().expect("clock") - 60_000;
    seed_released(&store, "first", "recent", MAX_GRANT_WINDOW_STARTS, recent).await;
    let retry = intent(&store, grant, &credential, "first").await;
    assert!(matches!(
        store
            .claim_source_media_session(&retry, &proof())
            .await
            .expect("Source candidate fixture operation"),
        SourceClaimOutcome::InFlight(_)
    ));
    let next = intent(&store, grant, &credential, "next").await;
    assert!(matches!(
        store
            .claim_source_media_session(&next, &proof())
            .await
            .expect("Source candidate fixture operation"),
        SourceClaimOutcome::Capacity(SourceCapacity::GrantWindow)
    ));
    let other = more_grant(&store, grant, 1).await;
    let other = intent_hash(&store, other, &credential, "other", format!("{:064x}", 101)).await;
    assert!(
        matches!(
            store
                .claim_source_media_session(&other, &proof())
                .await
                .expect("another grant"),
            SourceClaimOutcome::Acquired(_)
        ),
        "one grant's allowance is not another's"
    );
}

#[tokio::test]
async fn sharing_source_replay_conflict_does_not_bypass_revoked_current_authority() {
    let store = SqliteStore::open_in_memory().expect("SQLite");
    let (grant, credential) = setup(&store).await;
    let first = intent(&store, grant, &credential, "first").await;
    assert!(matches!(
        store
            .claim_source_media_session(&first, &proof())
            .await
            .expect("initial claim"),
        SourceClaimOutcome::Acquired(_)
    ));
    let mut changed = intent(&store, grant, &credential, "first").await;
    changed.request.request_fingerprint = "e".repeat(64);
    assert!(matches!(
        store
            .claim_source_media_session(&changed, &proof())
            .await
            .expect("authorized changed identity"),
        SourceClaimOutcome::Conflict
    ));
    store
        .sharing_txn(vec![(
            "UPDATE sharing_exports SET state='disabled' WHERE id=$1".into(),
            vec![grant.into()],
        )])
        .await
        .expect("grant disabled between intent and replay");
    assert!(matches!(
        store
            .claim_source_media_session(&changed, &proof())
            .await
            .expect("current authority refusal"),
        SourceClaimOutcome::Unavailable
    ));
    assert_eq!(count(&store, "sharing_source_session_bindings").await, 1);
}

// Reuse the candidate Store/member fixture. This is a published SQL route,
// not evidence of physical producer admission or native playback readiness.
async fn renewal_snapshot_published_fixture(
    store: &SqliteStore,
    name: &str,
) -> (SourceDispatchAssignment, CredentialKey) {
    let (grant, key) = setup(store).await;
    let request = intent(store, grant, &key, name).await;
    let SourceClaimOutcome::Acquired(binding) = store
        .claim_source_media_session(&request, &proof())
        .await
        .expect("claim")
    else {
        panic!("Source reservation")
    };
    let assignment = store
        .assign_source_dispatch(&binding, &key, &proof())
        .await
        .expect("assignment")
        .expect("actual local worker");
    let SourceWriteAuthorityRead::Ready(authority) = store
        .prepare_source_activation_authority(&assignment, &key, &proof())
        .await
        .expect("authority")
    else {
        panic!("current private witness")
    };
    let now = now_ms().expect("clock");
    let activation = crate::domain::MediaSessionActivation {
        incarnation_id: binding.incarnation_id.to_string(),
        session_id: Uuid::new_v4().to_string(),
        principal: binding.principal.clone(),
        playback_id: binding.playback_id.clone(),
        recovery_epoch: String::new(),
        expected_predecessor_incarnation_id: None,
        fence_predecessor: true,
        request_id: Some(binding.request_id.clone()),
        request_fingerprint: binding.request_fingerprint.clone(),
        owner_node_id: "voter".into(),
        recipe_json: "{}".into(),
        response_json: "{}".into(),
        publication_ready_at_ms: crate::domain::MEDIA_SESSION_PUBLICATION_BLOCKED,
        media_origin_ms: 0,
        now_ms: now,
        lease_expires_at_ms: now + 60000,
        expected_desired_revision: None,
    };
    store
        .activate_source_media_session(&authority, &activation)
        .await
        .expect("guarded activation")
        .expect("Source route");
    store.sharing_txn(vec![("UPDATE media_sessions SET publication_ready_at_ms=0,produced_playable_through_ms=1600,fetched_through_ms=600,media_sequence=3 WHERE incarnation_id=$1".into(),vec![binding.incarnation_id.into()]),("UPDATE media_session_requests SET state='resolved',response_json='{}' WHERE incarnation_id=$1".into(),vec![binding.incarnation_id.into()]),("UPDATE sharing_source_session_bindings SET start_resolved_at_ms=$2 WHERE incarnation_id=$1".into(),vec![binding.incarnation_id.into(),now.into()])]).await.expect("fixture-only published route with actual stored frontiers");
    (assignment, key)
}

async fn renewal_snapshot_state(
    store: &SqliteStore,
    assignment: &SourceDispatchAssignment,
) -> String {
    let rows=store.sharing_read("SELECT json_object('incarnation',s.incarnation_id,'epoch',s.owner_epoch,'lease',s.lease_expires_at_ms,'revision',j.revision,'produced',s.produced_playable_through_ms,'fetched',s.fetched_through_ms,'sequence',s.media_sequence) AS payload FROM media_sessions s JOIN job_leases j ON j.resource='session:'||s.incarnation_id AND j.owner_node_id=s.owner_node_id AND j.fence=s.owner_epoch WHERE s.incarnation_id=$1",vec![assignment.binding().incarnation_id().to_string().into()]).await.expect("exact route/lease state");
    assert_eq!(rows.len(), 1);
    rows[0].clone()
}

#[tokio::test]
async fn sharing_source_owned_renewal_snapshot_preserves_progress_revision_and_cross_binding() {
    let dir = tempfile::tempdir().expect("fixture directory");
    for store in [
        SqliteStore::open_in_memory().expect("memory"),
        SqliteStore::open(&dir.path().join("renewal-snapshot.db")).expect("pool"),
    ] {
        let other = SqliteStore::open_in_memory().expect("other actual Store");
        let (assignment, key) = renewal_snapshot_published_fixture(&store, "snapshot-a").await;
        let (other_assignment, _) = renewal_snapshot_published_fixture(&other, "snapshot-b").await;
        let SourceOwnedRouteAuthorityRead::Ready(owned) = store
            .prepare_source_owned_route_authority(&assignment, &key, &proof())
            .await
            .expect("owned observation")
        else {
            panic!("current owned route")
        };
        let state_a = renewal_snapshot_state(&store, &assignment).await;
        let state_b = renewal_snapshot_state(&other, &other_assignment).await;
        assert!(owned.renewal_snapshot_for(&other_assignment).is_none());
        assert!(!owned.same_lease_after_heartbeat(&owned));
        let captured_now = now_ms().expect("clock");
        let observed_members = |at| {
            source_admission_members_with_purpose_for_unit_test(1, &BTreeSet::from([1]), at, &key)
                .map(SourceAuthority::Replicated)
                .expect("matching member floor")
        };
        let mut before_heartbeat = (*owned).clone();
        before_heartbeat.assignment.members = observed_members(captured_now - 1);
        let mut after_heartbeat = (*owned).clone();
        after_heartbeat.assignment.members = observed_members(captured_now);
        assert!(before_heartbeat.same_lease_after_heartbeat(&after_heartbeat));
        let mut changed_owner = after_heartbeat.clone();
        changed_owner.assignment.owner_node_id = "different-owner".into();
        assert!(!before_heartbeat.same_lease_after_heartbeat(&changed_owner));

        // A consistent read can see a heartbeat newer than the timestamp
        // bound before the query, but it still cannot mint future authority.
        let set_heartbeat = |at: i64| {
            vec![
                (
                    "UPDATE cluster_nodes SET last_seen_at=$1 WHERE node_id='voter'".into(),
                    vec![at.into()],
                ),
                (
                    "UPDATE cluster_node_capabilities SET last_seen_at=$1 WHERE node_id='voter'"
                        .into(),
                    vec![at.into()],
                ),
            ]
        };
        store
            .sharing_txn(set_heartbeat(captured_now + 60_000))
            .await
            .expect("install matching but future heartbeat");
        assert!(matches!(
            store
                .prepare_source_owned_route_authority(&assignment, &key, &proof())
                .await
                .expect("future read refusal"),
            SourceOwnedRouteAuthorityRead::Unavailable(SourceRouteUnavailable::MembershipStale)
        ));
        store
            .sharing_txn(set_heartbeat(now_ms().expect("clock")))
            .await
            .expect("restore real heartbeat time");

        let mut mismatched = owned
            .renewal_snapshot_for(&assignment)
            .expect("matching dispatch");
        mismatched.incarnation_id = other_assignment.binding().incarnation_id().to_string();
        assert!(store
            .renew_source_media_session(
                &owned,
                &mismatched,
                now_ms().expect("clock"),
                owned.lease_expires_at_ms + 60000,
            )
            .await
            .expect("Core cross-binding refusal")
            .is_none());
        assert_eq!(renewal_snapshot_state(&store, &assignment).await, state_a);
        assert_eq!(
            renewal_snapshot_state(&other, &other_assignment).await,
            state_b
        );

        let SourceOwnedRouteAuthorityRead::Ready(observed) = store
            .prepare_source_owned_route_authority(&assignment, &key, &proof())
            .await
            .expect("fresh snapshot")
        else {
            panic!("owned snapshot")
        };
        let snapshot = observed
            .renewal_snapshot_for(&assignment)
            .expect("same dispatch");
        assert_eq!(snapshot.owner_epoch, 1);
        assert_eq!(snapshot.produced_playable_through_ms, 1600);
        assert_eq!(snapshot.fetched_through_ms, 600);
        assert_eq!(snapshot.media_sequence, 3);
        // A producer observation advances progress after this snapshot, without
        // replacing its exact lease. Renewal must retain every larger frontier.
        store.sharing_txn(vec![("UPDATE media_sessions SET produced_playable_through_ms=2400,fetched_through_ms=900,media_sequence=5 WHERE incarnation_id=$1".into(),vec![assignment.binding().incarnation_id().into()])]).await.expect("concurrent stored progress");
        let expiry = observed.lease_expires_at_ms + 60000;
        let renewed = store
            .renew_source_media_session(&observed, &snapshot, now_ms().expect("clock"), expiry)
            .await
            .expect("snapshot renewal")
            .expect("live same owner");
        assert_eq!(renewed.produced_playable_through_ms, 2400);
        assert_eq!(renewed.fetched_through_ms, 900);
        assert_eq!(renewed.media_sequence, 5);
        let SourceOwnedRouteAuthorityRead::Ready(fresh) = store
            .prepare_source_owned_route_authority(&assignment, &key, &proof())
            .await
            .expect("advanced lease observation")
        else {
            panic!("renewed owned route")
        };
        assert!(observed.renewed_by_same_owner(&fresh));
        assert_eq!(fresh.lease_revision, observed.lease_revision + 1);
        let state_after_competing_renewal = renewal_snapshot_state(&store, &assignment).await;
        assert!(store
            .renew_source_media_session(
                &observed,
                &snapshot,
                now_ms().expect("clock"),
                expiry + 60000
            )
            .await
            .expect("old revision refuses")
            .is_none());
        assert_eq!(
            renewal_snapshot_state(&store, &assignment).await,
            state_after_competing_renewal
        );
        let fresh_snapshot = fresh
            .renewal_snapshot_for(&assignment)
            .expect("same owner, newer lease");
        let retried = store
            .renew_source_media_session(
                &fresh,
                &fresh_snapshot,
                now_ms().expect("clock"),
                expiry + 60000,
            )
            .await
            .expect("legitimate same-owner revision retry")
            .expect("new revision renews");
        assert_eq!(retried.produced_playable_through_ms, 2400);
        assert_eq!(retried.fetched_through_ms, 900);
        assert_eq!(retried.media_sequence, 5);
    }
}

#[tokio::test]
async fn sharing_source_owned_renewal_current_authority_and_exact_lease() {
    let dir = tempfile::tempdir().expect("fixture directory");
    for store in [
        SqliteStore::open_in_memory().expect("memory"),
        SqliteStore::open(&dir.path().join("source-activation.db")).expect("pool"),
    ] {
        let (grant, key) = setup(&store).await;
        let request = intent(&store, grant, &key, "first-activation").await;
        let SourceClaimOutcome::Acquired(binding) = store
            .claim_source_media_session(&request, &proof())
            .await
            .expect("claim")
        else {
            panic!("Source reservation")
        };
        let assignment = store
            .assign_source_dispatch(&binding, &key, &proof())
            .await
            .expect("assignment")
            .expect("actual local worker");
        let SourceWriteAuthorityRead::Ready(authority) = store
            .prepare_source_activation_authority(&assignment, &key, &proof())
            .await
            .expect("authority")
        else {
            panic!("current private witness")
        };
        let now = now_ms().expect("clock");
        let activation = crate::domain::MediaSessionActivation {
            incarnation_id: binding.incarnation_id.to_string(),
            session_id: Uuid::new_v4().to_string(),
            principal: binding.principal.clone(),
            playback_id: binding.playback_id.clone(),
            recovery_epoch: String::new(),
            expected_predecessor_incarnation_id: None,
            fence_predecessor: true,
            request_id: Some(binding.request_id.clone()),
            request_fingerprint: binding.request_fingerprint.clone(),
            owner_node_id: "voter".into(),
            recipe_json: "{}".into(),
            response_json: "{}".into(),
            publication_ready_at_ms: crate::domain::MEDIA_SESSION_PUBLICATION_BLOCKED,
            media_origin_ms: 0,
            now_ms: now,
            lease_expires_at_ms: now + 60000,
            expected_desired_revision: None,
        };
        let created = store
            .activate_source_media_session(&authority, &activation)
            .await
            .expect("guarded activation")
            .expect("Source route");
        assert!(matches!(
            store
                .prepare_source_owned_route_authority(&assignment, &key, &proof())
                .await
                .expect("unresolved mint"),
            SourceOwnedRouteAuthorityRead::Unavailable(SourceRouteUnavailable::NotPublished)
        ));
        // Fixture-only published state: this test qualifies current-owner
        // renewal, not a producer or a production readiness transition.
        store.sharing_txn(vec![("UPDATE media_sessions SET publication_ready_at_ms=0 WHERE incarnation_id=$1".into(),vec![binding.incarnation_id.into()]),("UPDATE media_session_requests SET state='resolved',response_json='{}' WHERE incarnation_id=$1".into(),vec![binding.incarnation_id.into()]),("UPDATE sharing_source_session_bindings SET start_resolved_at_ms=$2 WHERE incarnation_id=$1".into(),vec![binding.incarnation_id.into(),now.into()])]).await.expect("fixture-only resolved route");
        let SourceOwnedRouteAuthorityRead::Ready(owned) = store
            .prepare_source_owned_route_authority(&assignment, &key, &proof())
            .await
            .expect("owned witness")
        else {
            panic!("current owned route")
        };
        let renewal = crate::domain::MediaSessionRenewal {
            incarnation_id: binding.incarnation_id.to_string(),
            owner_epoch: 1,
            produced_playable_through_ms: 1000,
            fetched_through_ms: 500,
            media_sequence: 1,
        };
        let at = now_ms().expect("clock");
        let expiry = created.route.lease_expires_at_ms + 60000;
        assert!(store
            .renew_media_sessions("voter", std::slice::from_ref(&renewal), at, expiry)
            .await
            .expect("ordinary refusal")
            .is_empty());
        store
            .sharing_txn(vec![(
                "UPDATE settings SET value='false' WHERE key='sharing_enabled'".into(),
                vec![],
            )])
            .await
            .expect("off race");
        assert!(store
            .renew_source_media_session(&owned, &renewal, at, expiry)
            .await
            .expect("typed refusal")
            .is_none());
        assert_eq!(
            store
                .media_session_route_by_incarnation(&renewal.incarnation_id)
                .await
                .expect("route")
                .expect("retained")
                .lease_expires_at_ms,
            created.route.lease_expires_at_ms
        );
        store
            .sharing_txn(vec![
                (
                    "UPDATE settings SET value='true' WHERE key='sharing_enabled'".into(),
                    vec![],
                ),
                (
                    "UPDATE files SET path='/private/changed.mkv' WHERE id=1".into(),
                    vec![],
                ),
            ])
            .await
            .expect("file race");
        assert!(store
            .renew_source_media_session(&owned, &renewal, at, expiry)
            .await
            .expect("file refusal")
            .is_none());
        store
            .sharing_txn(vec![(
                "UPDATE files SET path='/private/synthetic.mkv' WHERE id=1".into(),
                vec![],
            )])
            .await
            .expect("restore fixture");
        let SourceOwnedRouteAuthorityRead::Ready(owned) = store
            .prepare_source_owned_route_authority(&assignment, &key, &proof())
            .await
            .expect("fresh witness")
        else {
            panic!("restored owned witness")
        };
        store.sharing_txn(vec![("UPDATE job_leases SET owner_node_id='foreign' WHERE resource=$1".into(),vec![format!("session:{}",binding.incarnation_id).into()]),("INSERT INTO cache_consumer_pins(storage_id,recipe_hash,generation_id,consumer_kind,consumer_id,consumer_epoch,expires_at_ms) VALUES('foreign','foreign','foreign','media_session','unrelated-retained',2,1)".into(),vec![])]).await.expect("foreign lease and pin fixture");
        assert!(store
            .renew_source_media_session(&owned, &renewal, now_ms().expect("clock"), expiry)
            .await
            .expect("foreign lease refusal")
            .is_none());
        assert!(matches!(
            store
                .prepare_source_owned_route_authority(&assignment, &key, &proof())
                .await
                .expect("foreign lease mint refusal"),
            SourceOwnedRouteAuthorityRead::Unavailable(SourceRouteUnavailable::Refused)
        ));
        let rows=store.sharing_read("SELECT json_object('node',owner_node_id,'expiry',expires_at_ms) AS payload FROM job_leases WHERE resource=$1",vec![format!("session:{}",binding.incarnation_id).into()]).await.expect("foreign unchanged");
        let row: serde_json::Value = serde_json::from_str(&rows[0]).expect("row");
        assert_eq!(row["node"], "foreign");
        assert_eq!(row["expiry"], created.route.lease_expires_at_ms);
        store
            .sharing_txn(vec![(
                "UPDATE job_leases SET owner_node_id='voter' WHERE resource=$1".into(),
                vec![format!("session:{}", binding.incarnation_id).into()],
            )])
            .await
            .expect("restore only injected lease owner");
        store.sharing_txn(vec![("CREATE TRIGGER source_renewal_fault BEFORE UPDATE OF lease_expires_at_ms ON media_sessions BEGIN SELECT RAISE(ABORT,'source_renewal_fixture_fault'); END".into(),vec![])]).await.expect("writer fault");
        let error = store
            .renew_source_media_session(&owned, &renewal, now_ms().expect("clock"), expiry)
            .await
            .expect_err("real fault");
        assert!(!source_write_refused(&error));
        let rows = store
            .sharing_read(
                "SELECT json_quote(expires_at_ms) AS payload FROM job_leases WHERE resource=$1",
                vec![format!("session:{}", binding.incarnation_id).into()],
            )
            .await
            .expect("lease rollback");
        assert_eq!(rows[0], created.route.lease_expires_at_ms.to_string());
        store
            .sharing_txn(vec![("DROP TRIGGER source_renewal_fault".into(), vec![])])
            .await
            .expect("remove fixture fault");
        let renewed = store
            .renew_source_media_session(&owned, &renewal, now_ms().expect("clock"), expiry)
            .await
            .expect("guarded renewal")
            .expect("same owner");
        assert_eq!(renewed.lease_expires_at_ms, expiry);
        assert_eq!(renewed.produced_playable_through_ms, 1000);
        assert!(store
            .renew_source_media_session(&owned, &renewal, now_ms().expect("clock"), expiry + 60000)
            .await
            .expect("stale lease proof")
            .is_none());
        let SourceOwnedRouteAuthorityRead::Ready(fresh) = store
            .prepare_source_owned_route_authority(&assignment, &key, &proof())
            .await
            .expect("fresh lease proof")
        else {
            panic!("renewed owned route")
        };
        assert_eq!(fresh.lease_revision, owned.lease_revision + 1);
        let rows=store.sharing_read("SELECT json_quote(expires_at_ms) AS payload FROM cache_consumer_pins WHERE consumer_id='unrelated-retained'",vec![]).await.expect("foreign pin retained");
        assert_eq!(rows[0], "1");
        tokio::time::sleep(std::time::Duration::from_millis(5100)).await;
        assert!(store
            .renew_source_media_session(&fresh, &renewal, now_ms().expect("clock"), expiry + 60000)
            .await
            .expect("delayed current observation refused")
            .is_none());
        let SourceOwnedRouteAuthorityRead::Ready(current) = store
            .prepare_source_owned_route_authority(&assignment, &key, &proof())
            .await
            .expect("old assignment fresh observation")
        else {
            panic!("old assignment is lineage, not a perpetual freshness veto")
        };
        assert!(store
            .renew_source_media_session(
                &current,
                &renewal,
                now_ms().expect("clock"),
                expiry + 60000
            )
            .await
            .expect("fresh observation renews old assignment")
            .is_some());
        assert_eq!(
            binding_row(&store, &binding.principal.owner_key(), &binding.request_id)
                .await
                .expect("binding")
                .expect("retained")
                .reservation,
            "held"
        );
        assert_eq!(
            store
                .release_source_never_dispatched(&binding)
                .await
                .expect("release stays closed"),
            SourceReleaseOutcome::Refused
        );
    }
}

/// Commits a real same-owner lease renewal, by revision only, before each of
/// the first `renewals` guard reads: the interleaving a Status, a resource
/// and the heartbeat produce when they renew one session concurrently.
struct RenewingBetweenReads<'a> {
    store: &'a SqliteStore,
    incarnation: Uuid,
    renewals: std::sync::atomic::AtomicUsize,
}

#[async_trait::async_trait]
impl super::super::sharing::Backend for RenewingBetweenReads<'_> {
    fn sharing_is_replicated(&self) -> bool {
        self.store.sharing_is_replicated()
    }
    async fn sharing_read(
        &self,
        sql: &str,
        values: Vec<super::super::sharing::Value>,
    ) -> Result<Vec<String>, StoreError> {
        if sql.starts_with("SELECT json_object('ready',CASE WHEN")
            && self
                .renewals
                .fetch_update(
                    std::sync::atomic::Ordering::SeqCst,
                    std::sync::atomic::Ordering::SeqCst,
                    |left| left.checked_sub(1),
                )
                .is_ok()
        {
            self.store
                .sharing_txn(vec![(
                    "UPDATE job_leases SET revision=revision+1 WHERE resource=$1".into(),
                    vec![format!("session:{}", self.incarnation).into()],
                )])
                .await?;
        }
        self.store.sharing_read(sql, values).await
    }
    async fn sharing_txn(
        &self,
        statements: Vec<super::super::sharing::Statement>,
    ) -> Result<Vec<usize>, StoreError> {
        self.store.sharing_txn(statements).await
    }
    async fn sharing_revision_key_rows(&self) -> Result<Vec<String>, StoreError> {
        self.store.sharing_revision_key_rows().await
    }
    async fn sharing_file_locator_key_rows(&self) -> Result<Vec<String>, StoreError> {
        self.store.sharing_file_locator_key_rows().await
    }
    async fn sharing_purpose_archive_rows(&self) -> Result<Vec<String>, StoreError> {
        self.store.sharing_purpose_archive_rows().await
    }
}

/// Each reason an owned route is unavailable, produced by the Store state
/// that causes it, says whether it passes on its own. A stale membership
/// observation and a guard lost to this owner's own renewals pass; a route
/// another owner holds does not.
#[tokio::test]
async fn sharing_source_owned_route_refusals_say_whether_they_pass() {
    let store = SqliteStore::open_in_memory().expect("memory");
    let (grant, key) = setup(&store).await;
    let request = intent(&store, grant, &key, "first-activation").await;
    let SourceClaimOutcome::Acquired(binding) = store
        .claim_source_media_session(&request, &proof())
        .await
        .expect("claim")
    else {
        panic!("Source reservation")
    };
    let assignment = store
        .assign_source_dispatch(&binding, &key, &proof())
        .await
        .expect("assignment")
        .expect("actual local worker");
    let SourceWriteAuthorityRead::Ready(authority) = store
        .prepare_source_activation_authority(&assignment, &key, &proof())
        .await
        .expect("authority")
    else {
        panic!("current private witness")
    };
    let now = now_ms().expect("clock");
    store
        .activate_source_media_session(
            &authority,
            &crate::domain::MediaSessionActivation {
                incarnation_id: binding.incarnation_id.to_string(),
                session_id: Uuid::new_v4().to_string(),
                principal: binding.principal.clone(),
                playback_id: binding.playback_id.clone(),
                recovery_epoch: String::new(),
                expected_predecessor_incarnation_id: None,
                fence_predecessor: true,
                request_id: Some(binding.request_id.clone()),
                request_fingerprint: binding.request_fingerprint.clone(),
                owner_node_id: "voter".into(),
                recipe_json: "{}".into(),
                response_json: "{}".into(),
                publication_ready_at_ms: crate::domain::MEDIA_SESSION_PUBLICATION_BLOCKED,
                media_origin_ms: 0,
                now_ms: now,
                lease_expires_at_ms: now + 60000,
                expected_desired_revision: None,
            },
        )
        .await
        .expect("guarded activation")
        .expect("Source route");
    let unavailable = |read: SourceOwnedRouteAuthorityRead| match read {
        SourceOwnedRouteAuthorityRead::Unavailable(reason) => Some(reason),
        _ => None,
    };
    let pending = unavailable(
        store
            .prepare_source_owned_route_authority(&assignment, &key, &proof())
            .await
            .expect("pending read"),
    )
    .expect("unpublished route");
    assert_eq!(pending, SourceRouteUnavailable::NotPublished);
    assert!(pending.passes());
    // Fixture-only published state, as in the renewal test above.
    store.sharing_txn(vec![("UPDATE media_sessions SET publication_ready_at_ms=0 WHERE incarnation_id=$1".into(),vec![binding.incarnation_id.into()]),("UPDATE media_session_requests SET state='resolved',response_json='{}' WHERE incarnation_id=$1".into(),vec![binding.incarnation_id.into()]),("UPDATE sharing_source_session_bindings SET start_resolved_at_ms=$2 WHERE incarnation_id=$1".into(),vec![binding.incarnation_id.into(),now.into()])]).await.expect("fixture-only resolved route");

    // A membership observed too long ago forms no write guard; a fresher
    // observation does.
    let stale = source_admission_members_with_purpose_for_unit_test(
        1,
        &BTreeSet::from([1]),
        now - 3_600_000,
        &CredentialKey::from_bytes([17; 32]),
    )
    .map(SourceAuthority::Replicated)
    .expect("stale observation");
    let reason = unavailable(
        store
            .prepare_source_owned_route_authority(&assignment, &key, &stale)
            .await
            .expect("stale read"),
    )
    .expect("stale membership refused");
    assert_eq!(reason, SourceRouteUnavailable::MembershipStale);
    assert!(reason.passes());

    // One renewal between the observation and its guard is re-observed.
    let once = RenewingBetweenReads {
        store: &store,
        incarnation: binding.incarnation_id,
        renewals: 1.into(),
    };
    assert!(matches!(
        prepare_owned_route(&once, &assignment, &key, &proof())
            .await
            .expect("re-observed read"),
        SourceOwnedRouteAuthorityRead::Ready(_)
    ));
    // Renewals on every attempt exhaust the re-observation, and that passes.
    let always = RenewingBetweenReads {
        store: &store,
        incarnation: binding.incarnation_id,
        renewals: usize::MAX.into(),
    };
    let reason = unavailable(
        prepare_owned_route(&always, &assignment, &key, &proof())
            .await
            .expect("racing read"),
    )
    .expect("every guard lost");
    assert_eq!(reason, SourceRouteUnavailable::RaceExhausted);
    assert!(reason.passes());

    // A route another owner holds is refused, and that does not pass.
    store
        .sharing_txn(vec![(
            "UPDATE job_leases SET owner_node_id='foreign' WHERE resource=$1".into(),
            vec![format!("session:{}", binding.incarnation_id).into()],
        )])
        .await
        .expect("foreign lease fixture");
    let reason = unavailable(
        store
            .prepare_source_owned_route_authority(&assignment, &key, &proof())
            .await
            .expect("foreign read"),
    )
    .expect("foreign route refused");
    assert_eq!(reason, SourceRouteUnavailable::Refused);
    assert!(!reason.passes());
}

#[tokio::test]
async fn sharing_source_publication_atomic_ready_zero_and_exact_replay() {
    let dir = tempfile::tempdir().expect("directory");
    for store in [
        SqliteStore::open_in_memory().expect("memory"),
        SqliteStore::open(&dir.path().join("source-publication.db")).expect("pool"),
    ] {
        let (grant, key) = setup(&store).await;
        let request = intent(&store, grant, &key, "publication").await;
        let SourceClaimOutcome::Acquired(binding) = store
            .claim_source_media_session(&request, &proof())
            .await
            .expect("claim")
        else {
            panic!("binding")
        };
        let assignment = store
            .assign_source_dispatch(&binding, &key, &proof())
            .await
            .expect("assignment")
            .expect("worker");
        let SourceWriteAuthorityRead::Ready(authority) = store
            .prepare_source_activation_authority(&assignment, &key, &proof())
            .await
            .expect("activation authority")
        else {
            panic!("authority")
        };
        let now = now_ms().expect("clock");
        let activation = crate::domain::MediaSessionActivation {
            incarnation_id: binding.incarnation_id.to_string(),
            session_id: Uuid::new_v4().to_string(),
            principal: binding.principal.clone(),
            playback_id: binding.playback_id.clone(),
            recovery_epoch: String::new(),
            expected_predecessor_incarnation_id: None,
            fence_predecessor: true,
            request_id: Some(binding.request_id.clone()),
            request_fingerprint: binding.request_fingerprint.clone(),
            owner_node_id: "voter".into(),
            recipe_json: "{}".into(),
            response_json: "{}".into(),
            publication_ready_at_ms: crate::domain::MEDIA_SESSION_PUBLICATION_BLOCKED,
            media_origin_ms: 0,
            now_ms: now,
            lease_expires_at_ms: now + 60000,
            expected_desired_revision: None,
        };
        store
            .activate_source_media_session(&authority, &activation)
            .await
            .expect("activation")
            .expect("blocked route");
        assert!(
            store
                .publish_media_session_activation(
                    &binding.principal,
                    &binding.request_id,
                    &binding.incarnation_id.to_string(),
                    now
                )
                .await
                .is_err(),
            "ordinary Shared publication stays closed"
        );
        let SourcePublicationAuthorityRead::Ready(publication) = store
            .prepare_source_publication_authority(&assignment, &key, &proof())
            .await
            .expect("publication permission")
        else {
            panic!("blocked permission")
        };
        store
            .sharing_txn(vec![(
                "UPDATE settings SET value='false' WHERE key='sharing_enabled'".into(),
                vec![],
            )])
            .await
            .expect("switch off");
        assert!(store
            .complete_source_media_session_publication(&publication)
            .await
            .expect("switch refusal")
            .is_none());
        assert_eq!(
            store
                .media_session_route_by_incarnation(&binding.incarnation_id.to_string())
                .await
                .expect("route")
                .expect("held route")
                .publication_ready_at_ms,
            crate::domain::MEDIA_SESSION_PUBLICATION_BLOCKED
        );
        store.sharing_txn(vec![("UPDATE settings SET value='true' WHERE key='sharing_enabled'".into(),vec![]),("CREATE TRIGGER source_publication_ignore BEFORE UPDATE OF start_resolved_at_ms ON sharing_source_session_bindings BEGIN SELECT RAISE(IGNORE); END".into(),vec![])]).await.expect("ignored accounting writer");
        assert!(store
            .complete_source_media_session_publication(&publication)
            .await
            .expect("coupled rollback refusal")
            .is_none());
        assert_eq!(
            store
                .media_session_route_by_incarnation(&binding.incarnation_id.to_string())
                .await
                .expect("route")
                .expect("rollback route")
                .publication_ready_at_ms,
            crate::domain::MEDIA_SESSION_PUBLICATION_BLOCKED
        );
        let rows=store.sharing_read("SELECT json_quote(state) AS payload FROM media_session_requests WHERE incarnation_id=$1",vec![binding.incarnation_id.into()]).await.expect("request rollback");
        assert_eq!(rows, vec!["\"starting\"".to_owned()]);
        store
            .sharing_txn(vec![(
                "DROP TRIGGER source_publication_ignore".into(),
                vec![],
            )])
            .await
            .expect("fault removed");
        let route = store
            .complete_source_media_session_publication(&publication)
            .await
            .expect("publication")
            .expect("ready route");
        assert_eq!(route.publication_ready_at_ms, 0);
        assert_eq!(route.principal, binding.principal);
        assert_eq!(route.session_id, activation.session_id);
        assert!(
            matches!(store.claim_source_media_session(&request,&proof()).await.expect("ready-zero exact replay"),SourceClaimOutcome::Resolved{binding:replayed,..} if replayed.same_identity(&binding))
        );
        assert!(store
            .complete_source_media_session_publication(&publication)
            .await
            .expect("old pending phase refuses")
            .is_none());
        let SourcePublicationAuthorityRead::Ready(replay) = store
            .prepare_source_publication_authority(&assignment, &key, &proof())
            .await
            .expect("published exact permission")
        else {
            panic!("published permission")
        };
        assert_eq!(
            store
                .complete_source_media_session_publication(&replay)
                .await
                .expect("exact publication replay")
                .expect("same route")
                .session_id,
            route.session_id
        );
        assert_eq!(count(&store, "sharing_source_session_bindings").await, 1);
        let held=store.sharing_read("SELECT json_quote(reservation_state) AS payload FROM sharing_source_session_bindings",vec![]).await.expect("held capacity");
        assert_eq!(held, vec!["\"held\"".to_owned()]);
    }
}

#[tokio::test]
async fn sharing_source_assigned_no_spawn_settlement_is_atomic_and_independent_of_grant() {
    let dir = tempfile::tempdir().expect("fixture directory");
    for store in [
        SqliteStore::open_in_memory().expect("memory"),
        SqliteStore::open(&dir.path().join("no-spawn.db")).expect("pooled"),
    ] {
        let (grant, key) = setup(&store).await;
        let intent = intent(&store, grant, &key, "no-spawn").await;
        let SourceClaimOutcome::Acquired(binding) = store
            .claim_source_media_session(&intent, &proof())
            .await
            .expect("claim")
        else {
            panic!("acquired")
        };
        let assignment = store
            .assign_source_dispatch(&binding, &key, &proof())
            .await
            .expect("assignment")
            .expect("actual worker");
        assert_eq!(
            store
                .settle_source_assigned_without_activation(&assignment)
                .await
                .expect("unsealed custody retains capacity"),
            SourceReleaseOutcome::Refused
        );
        seal_fixture_owned_empty_ingress(&store, &assignment).await;
        assert_eq!(
            store
                .release_source_never_dispatched(&binding)
                .await
                .expect("ordinary release"),
            SourceReleaseOutcome::Refused
        );
        let resource = format!("session:{}", binding.incarnation_id());
        let now = now_ms().expect("clock");
        store.sharing_txn(vec![("INSERT INTO job_leases(resource,owner_node_id,fence,revision,expires_at_ms,updated_at_ms) VALUES($1,'foreign',1,1,$2,$3)".into(),vec![resource.clone().into(),(now+60000).into(),now.into()])]).await.expect("foreign physical obligation");
        assert_eq!(
            store
                .settle_source_assigned_without_activation(&assignment)
                .await
                .expect("fenced"),
            SourceReleaseOutcome::Refused
        );
        assert_eq!(count(&store, "job_leases").await, 1);
        store.sharing_txn(vec![("DELETE FROM job_leases WHERE resource=$1".into(),vec![resource.into()]),("UPDATE settings SET value='false' WHERE key='sharing_enabled'".into(),vec![]),("UPDATE sharing_exports SET state='revoked' WHERE id=$1".into(),vec![grant.into()]),("CREATE TRIGGER refuse_no_spawn_request BEFORE UPDATE OF state ON media_session_requests WHEN NEW.state='failed' BEGIN SELECT RAISE(IGNORE); END".into(),vec![])]).await.expect("disabled revoked accounting fault");
        assert_eq!(
            store
                .settle_source_assigned_without_activation(&assignment)
                .await
                .expect("atomic rollback"),
            SourceReleaseOutcome::Refused
        );
        let state=store.sharing_read("SELECT reservation_state AS payload FROM sharing_source_session_bindings WHERE incarnation_id=$1",vec![binding.incarnation_id().into()]).await.expect("binding");
        assert_eq!(state, ["held"]);
        store
            .sharing_txn(vec![(
                "DROP TRIGGER refuse_no_spawn_request".into(),
                vec![],
            )])
            .await
            .expect("restore writer");
        assert_eq!(
            store
                .settle_source_assigned_without_activation(&assignment)
                .await
                .expect("owned SQL settlement"),
            SourceReleaseOutcome::Released
        );
        assert_eq!(
            store
                .settle_source_assigned_without_activation(&assignment)
                .await
                .expect("exact replay"),
            SourceReleaseOutcome::ExactReplay
        );
        let state = store
            .sharing_read(
                "SELECT state AS payload FROM media_session_requests WHERE incarnation_id=$1",
                vec![binding.incarnation_id().into()],
            )
            .await
            .expect("request");
        assert_eq!(state, ["failed"]);
    }
}

#[tokio::test]
async fn sharing_source_terminal_settlement_fences_physical_rows_and_rolls_back() {
    let dir = tempfile::tempdir().expect("directory");
    for published in [false, true] {
        for store in [
            SqliteStore::open_in_memory().expect("memory"),
            SqliteStore::open(&dir.path().join(format!("terminal-{published}.db")))
                .expect("pooled"),
        ] {
            let (grant, key) = setup(&store).await;
            let intent = intent(&store, grant, &key, "terminal-worker").await;
            let SourceClaimOutcome::Acquired(binding) = store
                .claim_source_media_session(&intent, &proof())
                .await
                .expect("claim")
            else {
                panic!("acquired")
            };
            let assignment = store
                .assign_source_dispatch(&binding, &key, &proof())
                .await
                .expect("assign")
                .expect("owned");
            let SourceWriteAuthorityRead::Ready(authority) = store
                .prepare_source_activation_authority(&assignment, &key, &proof())
                .await
                .expect("authority")
            else {
                panic!("ready")
            };
            let now = now_ms().expect("clock");
            let activation = crate::domain::MediaSessionActivation {
                incarnation_id: binding.incarnation_id().to_string(),
                session_id: Uuid::new_v4().to_string(),
                principal: binding.principal().clone(),
                playback_id: binding.playback_id().to_owned(),
                recovery_epoch: String::new(),
                expected_predecessor_incarnation_id: None,
                fence_predecessor: true,
                request_id: Some(binding.request_id().to_owned()),
                request_fingerprint: binding.request_fingerprint().to_owned(),
                owner_node_id: "voter".into(),
                recipe_json: "{}".into(),
                response_json: "{}".into(),
                publication_ready_at_ms: crate::domain::MEDIA_SESSION_PUBLICATION_BLOCKED,
                media_origin_ms: 0,
                now_ms: now,
                lease_expires_at_ms: now + 60000,
                expected_desired_revision: None,
            };
            let mut route = store
                .activate_source_media_session(&authority, &activation)
                .await
                .expect("activate")
                .expect("route")
                .route;
            assert_eq!(
                store
                    .settle_source_terminal_worker(&assignment, &route)
                    .await
                    .expect("live refusal"),
                SourceReleaseOutcome::Refused
            );
            if published {
                let SourcePublicationAuthorityRead::Ready(permission) = store
                    .prepare_source_publication_authority(&assignment, &key, &proof())
                    .await
                    .expect("publication")
                else {
                    panic!("publication permission")
                };
                route = store
                    .complete_source_media_session_publication(&permission)
                    .await
                    .expect("publish")
                    .expect("published route");
            }
            store
                .sharing_txn(vec![(
                    "UPDATE settings SET value='false' WHERE key='sharing_enabled'".into(),
                    vec![],
                )])
                .await
                .expect("off");
            if !published {
                // Canonical revoke makes route and job lease zero and fails
                // the request. Published disabled cleanup keeps replay data.
                store
                    .sharing_txn(vec![(
                        "UPDATE sharing_exports SET state='revoked' WHERE id=$1".into(),
                        vec![grant.into()],
                    )])
                    .await
                    .expect("revoked unpublished start");
            }
            let terminal = store
                .end_media_session_if_owner(&crate::domain::MediaSessionEnd {
                    incarnation_id: route.incarnation_id.clone(),
                    session_id: route.session_id.clone(),
                    expected_owner_node_id: route.owner_node_id.clone(),
                    expected_owner_epoch: route.owner_epoch,
                    expected_lease_expires_at_ms: route.lease_expires_at_ms,
                    terminal_reason: if published { "deleted" } else { "revoked" }.into(),
                    now_ms: now_ms().expect("clock"),
                })
                .await
                .expect("exact terminal")
                .expect("retained terminal");
            assert_eq!(terminal.lease_expires_at_ms == 0, !published);
            assert_eq!(
                store
                    .settle_source_terminal_worker(&assignment, &terminal)
                    .await
                    .expect("terminal metadata alone cannot discharge unsealed custody"),
                SourceReleaseOutcome::Refused
            );
            seal_fixture_owned_empty_ingress(&store, &assignment).await;
            let mut foreign = terminal.clone();
            foreign.session_id = Uuid::new_v4().to_string();
            assert_eq!(
                store
                    .settle_source_terminal_worker(&assignment, &foreign)
                    .await
                    .expect("foreign session refuses"),
                SourceReleaseOutcome::Refused
            );
            store
                .sharing_txn(vec![(
                    "UPDATE job_leases SET owner_node_id='foreign' WHERE resource='session:'||$1"
                        .into(),
                    vec![binding.incarnation_id().into()],
                )])
                .await
                .expect("foreign lease corruption");
            assert_eq!(
                store
                    .settle_source_terminal_worker(&assignment, &terminal)
                    .await
                    .expect("foreign lease refuses"),
                SourceReleaseOutcome::Refused
            );
            assert_eq!(count(&store, "job_leases").await, 1);
            store.sharing_txn(vec![("UPDATE job_leases SET owner_node_id='voter' WHERE resource='session:'||$1".into(),vec![binding.incarnation_id().into()]),("INSERT INTO cache_consumer_pins(storage_id,recipe_hash,generation_id,consumer_kind,consumer_id,consumer_epoch,expires_at_ms) VALUES('foreign','foreign','foreign','media_session',$1,2,0)".into(),vec![binding.incarnation_id().into()])]).await.expect("foreign pin");
            assert_eq!(
                store
                    .settle_source_terminal_worker(&assignment, &terminal)
                    .await
                    .expect("foreign pin refuses"),
                SourceReleaseOutcome::Refused
            );
            assert_eq!(count(&store, "cache_consumer_pins").await, 1);
            store.sharing_txn(vec![("DELETE FROM cache_consumer_pins WHERE storage_id='foreign'".into(),vec![]),("CREATE TRIGGER ignore_terminal_request BEFORE UPDATE OF updated_at_ms ON media_session_requests BEGIN SELECT RAISE(IGNORE); END".into(),vec![])]).await.expect("accounting fault");
            assert_eq!(
                store
                    .settle_source_terminal_worker(&assignment, &terminal)
                    .await
                    .expect("rollback"),
                SourceReleaseOutcome::Refused
            );
            assert_eq!(
                count(&store, "job_leases").await,
                1,
                "lease deletion rolls back"
            );
            let held = store
                .sharing_read(
                    "SELECT reservation_state AS payload FROM sharing_source_session_bindings",
                    vec![],
                )
                .await
                .expect("held");
            assert_eq!(held, ["held"]);
            store
                .sharing_txn(vec![(
                    "DROP TRIGGER ignore_terminal_request".into(),
                    vec![],
                )])
                .await
                .expect("restore accounting");
            assert_eq!(
                store
                    .settle_source_terminal_worker(&assignment, &terminal)
                    .await
                    .expect("SQL accounting permission"),
                SourceReleaseOutcome::Released
            );
            assert_eq!(
                store
                    .settle_source_terminal_worker(&assignment, &terminal)
                    .await
                    .expect("exact terminal replay"),
                SourceReleaseOutcome::ExactReplay
            );
            assert_eq!(count(&store, "job_leases").await, 0);
            let request_state = store
                .sharing_read(
                    "SELECT state AS payload FROM media_session_requests WHERE incarnation_id=$1",
                    vec![binding.incarnation_id().into()],
                )
                .await
                .expect("retained request");
            assert_eq!(
                request_state,
                [if published { "resolved" } else { "failed" }]
            );

            assert_eq!(
                count(&store, "media_sessions").await,
                1,
                "canonical terminal route retained"
            );
        }
    }
}

#[tokio::test]
async fn sharing_source_index_permission_and_bounded_evidence_preserve_lineage() {
    let dir = tempfile::tempdir().expect("directory");
    for store in [
        SqliteStore::open_in_memory().expect("memory"),
        SqliteStore::open(&dir.path().join("source-index-permission.db")).expect("pool"),
    ] {
        let (grant, key) = setup(&store).await;
        store
            .sharing_txn(vec![(
                "UPDATE files SET probe_json='{}' WHERE id=1".into(),
                vec![],
            )])
            .await
            .expect("stored bounded completion data");
        let request = intent(&store, grant, &key, "index-permission").await;
        let SourceClaimOutcome::Acquired(binding) = store
            .claim_source_media_session(&request, &proof())
            .await
            .expect("claim")
        else {
            panic!("binding")
        };
        let assignment = store
            .assign_source_dispatch(&binding, &key, &proof())
            .await
            .expect("assignment")
            .expect("worker");
        let SourceWriteAuthorityRead::Ready(authority) = store
            .prepare_source_activation_authority(&assignment, &key, &proof())
            .await
            .expect("authority")
        else {
            panic!("current authority")
        };
        assert!(store
            .authorize_source_media_preparation(&authority)
            .await
            .expect("current preactivation permission"));
        assert_eq!(
            store
                .source_index_probe_evidence(&authority)
                .await
                .expect("bounded evidence"),
            Some("{}".into())
        );
        store
            .sharing_txn(vec![(
                "UPDATE files SET probe_json=$1 WHERE id=1".into(),
                vec!["x".repeat(1048577).into()],
            )])
            .await
            .expect("concurrent oversized probe");
        assert_eq!(
            store
                .source_index_probe_evidence(&authority)
                .await
                .expect("bounded SQL refusal"),
            None
        );
        assert!(!store
            .authorize_source_media_preparation(&authority)
            .await
            .expect("changed witness refusal"));
        store
            .sharing_txn(vec![(
                "UPDATE files SET probe_json='{}' WHERE id=1".into(),
                vec![],
            )])
            .await
            .expect("restore exact file evidence");
        assert!(store
            .authorize_source_media_preparation(&authority)
            .await
            .expect("exact witness"));
        let resource = format!("session:{}", binding.incarnation_id);
        store.sharing_txn(vec![("INSERT INTO job_leases(resource,owner_node_id,fence,revision,expires_at_ms,updated_at_ms) VALUES($1,'foreign-node',7,9,1,1)".into(),vec![resource.clone().into()])])
            .await.expect("foreign retained physical lineage");
        assert!(!store
            .authorize_source_media_preparation(&authority)
            .await
            .expect("foreign lease refuses preparation"));
        assert_eq!(count(&store, "job_leases").await, 1);
        store.sharing_txn(vec![("DELETE FROM job_leases WHERE resource=$1".into(),vec![resource.into()]),("UPDATE media_session_requests SET request_fingerprint=$1 WHERE incarnation_id=$2".into(),vec!["e".repeat(64).into(),binding.incarnation_id.into()])])
            .await.expect("request lineage corruption");
        assert!(!store
            .authorize_source_media_preparation(&authority)
            .await
            .expect("foreign fingerprint refuses"));
        assert_eq!(count(&store, "media_sessions").await, 0);
        assert_eq!(count(&store, "sharing_source_session_bindings").await, 1);
        store
            .sharing_txn(vec![(
                "DROP TABLE cluster_node_capabilities".into(),
                vec![],
            )])
            .await
            .expect("actual schema fault");
        assert!(
            store
                .authorize_source_media_preparation(&authority)
                .await
                .is_err(),
            "genuine database failure must not become an authority refusal"
        );
    }
}

#[tokio::test]
async fn sharing_source_retained_planned_intent_fences_only_exact_boot_bound_uninvoked_g0() {
    let dir = tempfile::tempdir().expect("Source g0 fixture");
    for store in [
        SqliteStore::open_in_memory().expect("memory Source"),
        SqliteStore::open(&dir.path().join("uncertain-g0.db")).expect("file Source"),
    ] {
        let (grant, credential) = setup(&store).await;
        let planned = intent(&store, grant, &credential, "uncertain-g0").await;
        assert_eq!(
            store
                .release_source_uncertain_uninvoked_claim(&planned)
                .await
                .expect("missing exact claim"),
            SourceReleaseOutcome::Refused,
            "absence cannot discharge an uncertain invocation"
        );
        let acquired = match store
            .claim_source_media_session(&planned, &proof())
            .await
            .expect("actual claim mutation")
        {
            SourceClaimOutcome::Acquired(value) => value,
            _ => panic!("fresh fixture claim"),
        };
        // These definitions exercise the exact SQL fence. Only the daemon's
        // joined actual pre-factory invocation can retain its cleanup receipt.
        let adopted = intent(&store, grant, &credential, "uncertain-g0").await;
        assert_ne!(adopted.request.incarnation_id, acquired.incarnation_id());
        assert_eq!(
            store
                .release_source_uncertain_uninvoked_claim(&adopted)
                .await
                .expect("historical nonce refusal"),
            SourceReleaseOutcome::Refused
        );
        let mut wrong_boot = planned.clone();
        wrong_boot.request.ingress_registry_boot_id = Uuid::new_v4();
        assert_eq!(
            store
                .release_source_uncertain_uninvoked_claim(&wrong_boot)
                .await
                .expect("foreign boot refusal"),
            SourceReleaseOutcome::Refused
        );
        assert_eq!(
            store
                .release_source_uncertain_uninvoked_claim(&planned)
                .await
                .expect("exact retained planned fence"),
            SourceReleaseOutcome::Released
        );
        assert_eq!(
            store
                .release_source_uncertain_uninvoked_claim(&planned)
                .await
                .expect("exact retry"),
            SourceReleaseOutcome::ExactReplay
        );

        let assigned_intent = intent(&store, grant, &credential, "historical-g1").await;
        let binding = match store
            .claim_source_media_session(&assigned_intent, &proof())
            .await
            .expect("second claim")
        {
            SourceClaimOutcome::Acquired(value) => value,
            _ => panic!("fresh assigned fixture"),
        };
        store
            .assign_source_dispatch(&binding, &credential, &proof())
            .await
            .expect("actual dispatch assignment")
            .expect("assigned");
        assert_eq!(
            store
                .release_source_uncertain_uninvoked_claim(&assigned_intent)
                .await
                .expect("g1 remains owned"),
            SourceReleaseOutcome::Refused,
            "a joined pre-factory intent cannot settle an already assigned incarnation"
        );
    }
}

#[tokio::test]
async fn source_owner_designation_is_part_of_claim_and_wrong_owner_refusal_is_unassigned() {
    let store = SqliteStore::open_in_memory().expect("Store");
    let (grant, credential) = setup(&store).await;
    let first = intent(&store, grant, &credential, "designation-first").await;
    let binding = match store
        .claim_source_media_session(&first, &proof())
        .await
        .expect("claim")
    {
        SourceClaimOutcome::Acquired(binding) => binding,
        _ => panic!("first claim"),
    };
    let designated = store
        .source_copy_designated_owner(
            binding.source_server_id(),
            binding.catalogue_epoch(),
            binding.file_id(),
            binding.file_revision(),
        )
        .await
        .expect("designation");
    assert_eq!(designated.as_deref(), Some("voter"));
    // Stand in for the other winner of the immutable designation CAS before
    // this new request exists. This is metadata only, never a physical receipt.
    store.sharing_txn(vec![("UPDATE copy_source_owner_designations SET owner_node_id='other-source' WHERE server_id=$1 AND catalogue_epoch=$2 AND file_id=$3 AND file_revision=$4".into(),vec![binding.source_server_id().into(),binding.catalogue_epoch().into(),binding.file_id().as_str().to_owned().into(),binding.file_revision().as_str().to_owned().into()])]).await.expect("other designated origin");
    let other = intent(&store, grant, &credential, "designation-loser").await;
    assert!(matches!(
        store
            .claim_source_media_session(&other, &proof())
            .await
            .expect("exact CAS refusal"),
        SourceClaimOutcome::RetargetUnassigned
    ));
    let rows=store.sharing_read("SELECT json_quote(count(*)) AS payload FROM sharing_source_session_bindings WHERE owner_key=$1 AND request_id=$2",vec![other.request.principal.owner_key().into(),other.request.request_id.clone().into()]).await.expect("no binding");
    assert_eq!(rows, vec!["0"]);
    let rows=store.sharing_read("SELECT json_quote(count(*)) AS payload FROM media_session_requests WHERE owner_key=$1 AND request_id=$2",vec![other.request.principal.owner_key().into(),other.request.request_id.clone().into()]).await.expect("no request");
    assert_eq!(rows, vec!["0"]);
    // An existing exact request never turns into unassigned-retarget merely
    // because another placement hint is now present.
    assert!(!matches!(
        store
            .claim_source_media_session(&first, &proof())
            .await
            .expect("existing request"),
        SourceClaimOutcome::RetargetUnassigned
    ));
}

#[tokio::test]
async fn sharing_source_receiver_normalizer_requires_same_current_sender_boot_observation() {
    let dir = tempfile::tempdir().expect("normalizer fixture");
    for store in [
        SqliteStore::open_in_memory().expect("memory"),
        SqliteStore::open(&dir.path().join("normalizer.db")).expect("pool"),
    ] {
        setup(&store).await;
        let boot = Uuid::parse_str("01a1128a-944d-4f11-9bf2-c7599d355213").expect("fixture boot");
        assert!(store
            .source_copy_coordination_boot_capable("voter", boot)
            .await
            .expect("current normalizer"));
        assert!(!store
            .source_copy_coordination_boot_capable("voter", Uuid::new_v4())
            .await
            .expect("wrong boot"));
        store.sharing_txn(vec![("UPDATE cluster_node_capabilities SET last_seen_at=last_seen_at-1 WHERE capability=$1".into(),vec![super::super::analysis_coordination::SOURCE_COPY_COORDINATION_CAPABILITY.to_owned().into()])]).await.expect("stale marker");
        assert!(!store
            .source_copy_coordination_boot_capable("voter", boot)
            .await
            .expect("stale capability"));
        store.sharing_txn(vec![("UPDATE cluster_node_capabilities SET last_seen_at=(SELECT last_seen_at FROM cluster_nodes WHERE node_id='voter') WHERE capability=$1".into(),vec![super::super::analysis_coordination::SOURCE_COPY_COORDINATION_CAPABILITY.to_owned().into()]),("UPDATE cluster_nodes SET removed_at=last_seen_at WHERE node_id='voter'".into(),vec![])]).await.expect("removed sender");
        assert!(!store
            .source_copy_coordination_boot_capable("voter", boot)
            .await
            .expect("removed sender fails closed"));
    }
}

async fn designation_owner_for(
    store: &SqliteStore,
    request: &SourceSessionIntent,
) -> Option<String> {
    store
        .source_copy_designated_owner(
            request.witness.server,
            request.witness.epoch,
            &request.request.file_id,
            &request.request.file_revision,
        )
        .await
        .expect("current designation lookup")
}

#[tokio::test]
async fn sharing_source_designation_offline_or_new_boot_never_retires_unresolved_anchor() {
    let dir = tempfile::tempdir().expect("designation fixture");
    for store in [
        SqliteStore::open_in_memory().expect("memory"),
        SqliteStore::open(&dir.path().join("held-designation.db")).expect("pool"),
    ] {
        let (grant, key) = setup(&store).await;
        let request = intent(&store, grant, &key, "held-designation").await;
        let SourceClaimOutcome::Acquired(binding) = store
            .claim_source_media_session(&request, &proof())
            .await
            .expect("first claim")
        else {
            panic!("fresh binding")
        };
        assert_eq!(
            designation_owner_for(&store, &request).await.as_deref(),
            Some("voter")
        );
        // A restart while still a member: a removed member may rejoin only
        // through a fresh join, so the boot fault comes before the removal.
        store.sharing_txn(vec![("UPDATE cluster_node_capabilities SET capability=$1 WHERE capability GLOB 'sharing_ingress_boot_v1:*'".into(),vec![format!("sharing_ingress_boot_v1:{}",Uuid::new_v4()).into()])]).await.expect("restart fault");
        assert_eq!(
            designation_owner_for(&store, &request).await.as_deref(),
            Some("voter"),
            "new boot does not settle the old invocation"
        );
        store
            .sharing_txn(vec![(
                "UPDATE cluster_nodes SET removed_at=1 WHERE node_id='voter'".into(),
                vec![],
            )])
            .await
            .expect("offline/removal fault");
        assert_eq!(
            designation_owner_for(&store, &request).await.as_deref(),
            Some("voter"),
            "offline does not prove physical stop"
        );
        let retained = binding_row(
            &store,
            &binding.principal().owner_key(),
            binding.request_id(),
        )
        .await
        .expect("retained binding")
        .expect("not erased")
        .handle()
        .expect("exact identity");
        assert!(retained.same_identity(&binding));
        assert!(!retained.is_released());
        assert_eq!(count(&store, "sharing_source_session_bindings").await, 1);
        assert_eq!(
            count(&store, "sharing_ingress_custody").await,
            1,
            "no synthetic physical release"
        );
    }
}

#[tokio::test]
async fn sharing_source_designation_settled_anchor_re_elects_only_after_all_file_work_stops() {
    let dir = tempfile::tempdir().expect("designation lifecycle fixture");
    for store in [
        SqliteStore::open_in_memory().expect("memory"),
        SqliteStore::open(&dir.path().join("settled-designation.db")).expect("pool"),
    ] {
        let (grant, key) = setup(&store).await;
        let request = intent(&store, grant, &key, "old-designation").await;
        let SourceClaimOutcome::Acquired(binding) = store
            .claim_source_media_session(&request, &proof())
            .await
            .expect("claim")
        else {
            panic!("fresh binding")
        };
        let assignment = store
            .assign_source_dispatch(&binding, &key, &proof())
            .await
            .expect("assign")
            .expect("actual assignment");
        assert_eq!(
            store
                .settle_source_assigned_without_activation(&assignment)
                .await
                .expect("unsealed refuse"),
            SourceReleaseOutcome::Refused
        );
        assert_eq!(
            designation_owner_for(&store, &request).await.as_deref(),
            Some("voter")
        );
        seal_fixture_owned_empty_ingress(&store, &assignment).await;
        assert_eq!(
            store
                .settle_source_assigned_without_activation(&assignment)
                .await
                .expect("proven never spawned fixture"),
            SourceReleaseOutcome::Released
        );
        assert_eq!(
            designation_owner_for(&store, &request).await,
            None,
            "exact settled file is eligible, without erasing its epoch"
        );
        // Interrupted persisted Analysis states are injected only to exercise
        // retirement refusal. They do not fabricate a physical stop receipt.
        store.sharing_txn(vec![("INSERT INTO analysis_requests(request_id,file_id,source_size,source_mtime,component,pipeline_version,video_identity,requested_generation,priority,trigger,force_rebuild,target_node_id,state,not_before_ms,created_at_ms,updated_at_ms) VALUES('designation-blocker',1,20,1000,'fragment_index','lifecycle-test','abcd','lifecycle-generation','normal','background',0,'voter','queued',0,1,1)".into(),vec![])]).await.expect("queued file work");
        assert_eq!(
            designation_owner_for(&store, &request).await,
            None,
            "an unclaimed request holds no reader"
        );
        store.sharing_txn(vec![("UPDATE analysis_requests SET state='running',owner_node_id='voter',fence=fence+1,lease_expires_ms=9000000000000 WHERE request_id='designation-blocker'".into(),vec![])]).await.expect("claimed file work");
        assert_eq!(
            designation_owner_for(&store, &request).await.as_deref(),
            Some("voter"),
            "unfinished claim blocks retirement"
        );
        store.sharing_txn(vec![("UPDATE analysis_requests SET state='failed',lease_expires_ms=1 WHERE request_id='designation-blocker'".into(),vec![]),("INSERT INTO analysis_coordination_roles(request_id,file_id,source_size,source_mtime,origin_node_id,object_version,video_identity,contract_version,requested_generation,phase_sequence,active_custody_id,physical_node_id,physical_fence) VALUES('designation-blocker',1,20,1000,'voter','held-object','abcd',1,'lifecycle-generation',1,$1,'voter',1)".into(),vec![Uuid::new_v4().to_string().into()])]).await.expect("interrupted physical phase fault");
        assert_eq!(
            designation_owner_for(&store, &request).await.as_deref(),
            Some("voter"),
            "expired lease does not settle a physical phase"
        );
        // No actual reader was created by this fixture. Removing its injected
        // phase restores the proven no-spawn Source settlement above.
        store.sharing_txn(vec![("UPDATE analysis_coordination_roles SET active_custody_id=NULL,physical_node_id=NULL,physical_fence=NULL WHERE request_id='designation-blocker'".into(),vec![]),("DELETE FROM source_leases".into(),vec![])]).await.expect("remove injected fault");
        assert_eq!(designation_owner_for(&store, &request).await, None);
        let next = intent(&store, grant, &key, "new-designation").await;
        let SourceClaimOutcome::Acquired(next_binding) = store
            .claim_source_media_session(&next, &proof())
            .await
            .expect("atomic re-election")
        else {
            panic!("fresh successor")
        };
        let epochs = store.sharing_read("SELECT json_array(designation_epoch,anchor_incarnation_id) AS payload FROM copy_source_owner_designations",vec![]).await.expect("persisted epoch");
        assert_eq!(
            epochs,
            vec![serde_json::json!([2, next_binding.incarnation_id()]).to_string()]
        );
        let guarded = format!("SELECT json_quote(EXISTS(SELECT 1 FROM sharing_source_session_bindings b WHERE b.incarnation_id=$1 AND {})) AS payload",designation_fence_guard("b"));
        assert_eq!(
            store
                .sharing_read(&guarded, vec![binding.incarnation_id().into()])
                .await
                .expect("old epoch guard"),
            vec!["0".to_owned()]
        );
        assert_eq!(
            store
                .sharing_read(&guarded, vec![next_binding.incarnation_id().into()])
                .await
                .expect("new epoch guard"),
            vec!["1".to_owned()]
        );
        assert_eq!(
            designation_owner_for(&store, &next).await.as_deref(),
            Some("voter"),
            "new unresolved anchor cannot be replaced again"
        );
        assert_eq!(count(&store, "copy_source_designation_bindings").await, 2);
    }
}

/// A file's index work can wait for days. While it only waits it reads nothing,
/// so a file designated to a node that has left must still find a new owner.
#[tokio::test]
async fn waiting_file_work_does_not_keep_a_file_on_a_departed_owner() {
    use crate::store::background_jobs::{
        BackgroundJobStore, ClaimJob, ClaimOutcome, EnqueueJob, JobKind, JobPayload, JobRequest,
        JOB_LEASE_MS,
    };

    for (label, component, state) in [
        ("queued index", "fragment_index", "queued"),
        ("submitted index", "fragment_index", "submitted"),
        ("queued subtitles", "subtitle_source", "queued"),
    ] {
        let store = SqliteStore::open_in_memory().expect("memory");
        let (grant, key) = setup(&store).await;
        let old = intent(&store, grant, &key, "departed-owner").await;
        let SourceClaimOutcome::Acquired(binding) = store
            .claim_source_media_session(&old, &proof())
            .await
            .expect("claim")
        else {
            panic!("fresh binding")
        };
        let assignment = store
            .assign_source_dispatch(&binding, &key, &proof())
            .await
            .expect("assign")
            .expect("actual assignment");
        seal_fixture_owned_empty_ingress(&store, &assignment).await;
        assert_eq!(
            store
                .settle_source_assigned_without_activation(&assignment)
                .await
                .expect("settled"),
            SourceReleaseOutcome::Released
        );
        store
            .sharing_txn(vec![
                (
                    "UPDATE copy_source_owner_designations SET owner_node_id='departed'".into(),
                    vec![],
                ),
                (
                    "INSERT INTO analysis_requests(request_id,file_id,source_size,source_mtime,component,pipeline_version,video_identity,requested_generation,priority,trigger,force_rebuild,target_node_id,state,not_before_ms,created_at_ms,updated_at_ms) VALUES('waiting',1,20,1000,$1,'waiting-test','abcd','waiting-generation','normal','background',0,'voter',$2,0,1,1)".into(),
                    vec![component.to_owned().into(), state.to_owned().into()],
                ),
            ])
            .await
            .expect("waiting file work");
        let job_id = Uuid::new_v4().to_string();
        store
            .enqueue_job(EnqueueJob {
                id: job_id.clone(),
                payload: JobPayload::FragmentIndexBuild {
                    file_id: 1,
                    source_generation: "source:1".into(),
                    source_size: 20,
                    source_mtime: 1000,
                    source_sha256: "d".repeat(64),
                    cache_key: "c".repeat(64),
                    pipeline_digest: "a".repeat(64),
                },
                dedupe_key: "fragment:1".into(),
                priority: 1,
                not_before_ms: 1000,
                now_ms: 1000,
                request: JobRequest {
                    scope: "user:1".into(),
                    request_id: Uuid::new_v4().to_string(),
                    request_digest: "b".repeat(64),
                    consumer_kind: "analysis".into(),
                    consumer_ref: "analysis:1".into(),
                    target_node_id: None,
                    deadline_ms: None,
                    retain_identity: false,
                },
            })
            .await
            .expect("waiting job");
        assert_eq!(designation_owner_for(&store, &old).await, None, "{label}");

        // A claimed job reads the file, and keeps its lease if it is abandoned.
        let claim = |revision, now_ms| ClaimJob {
            job_id: job_id.clone(),
            expected_revision: revision,
            node_id: "voter".into(),
            boot_id: Uuid::new_v4().to_string(),
            claim_id: Uuid::new_v4().to_string(),
            kind: JobKind::FragmentIndexBuild,
            payload_version: 1,
            now_ms,
            dispatched_at_ms: now_ms,
        };
        let ClaimOutcome::Claimed { job } =
            store.claim_job(claim(0, 1000)).await.expect("claim job")
        else {
            panic!("{label}: the job runs")
        };
        let next = intent(&store, grant, &key, "successor").await;
        assert_eq!(
            designation_owner_for(&store, &next).await.as_deref(),
            Some("departed"),
            "{label}: a running job blocks"
        );
        assert!(
            !matches!(
                store.claim_source_media_session(&next, &proof()).await,
                Ok(SourceClaimOutcome::Acquired(_))
            ),
            "{label}: the claim uses the same rule as the lookup"
        );
        assert_eq!(count(&store, "source_leases").await, 1, "{label}");
        let lapsed = job.updated_at_ms + JOB_LEASE_MS + 1;
        store
            .sharing_txn(vec![("UPDATE background_jobs SET state='queued',owner_node_id=NULL,owner_boot_id=NULL,claim_id=NULL,lease_expires_ms=NULL,updated_at_ms=$1".into(), vec![lapsed.into()])])
            .await
            .expect("abandoned job");
        assert_eq!(count(&store, "source_leases").await, 1, "{label}");
        assert_eq!(
            designation_owner_for(&store, &next).await.as_deref(),
            Some("departed"),
            "{label}: an abandoned reader's lease blocks"
        );
        store
            .sharing_txn(vec![("DELETE FROM source_leases".into(), vec![])])
            .await
            .expect("reader gone");

        let SourceClaimOutcome::Acquired(_) = store
            .claim_source_media_session(&next, &proof())
            .await
            .expect("re-election")
        else {
            panic!("{label}: a new owner serves the file")
        };
        assert_eq!(
            store
                .sharing_read(
                    "SELECT json_array(owner_node_id,designation_epoch) AS payload FROM copy_source_owner_designations",
                    vec![],
                )
                .await
                .expect("designation"),
            vec![r#"["voter",2]"#.to_owned()],
            "{label}"
        );
        // The waiting job is untouched and can still be claimed.
        assert!(
            matches!(
                store
                    .claim_job(claim(job.revision, lapsed + 1))
                    .await
                    .expect("claim after re-election"),
                ClaimOutcome::Claimed { .. }
            ),
            "{label}"
        );
    }
}

#[derive(Clone, Copy)]
enum PreparationInterleave {
    HeartbeatAfterWriteWindow,
    FileChangedWithoutHeartbeat,
    StoreError,
    ObservationExpiredAfterAssertion,
}
/// Executes unchanged production assertions through the actual Store, placing
/// one metadata operation after SQL clock binding and before its transaction.
struct PreparationInterleavedStore<'a> {
    store: &'a SqliteStore,
    at: usize,
    repeat: bool,
    action: PreparationInterleave,
    assertions: std::sync::atomic::AtomicUsize,
}
#[async_trait::async_trait]
impl super::super::sharing::Backend for PreparationInterleavedStore<'_> {
    fn sharing_is_replicated(&self) -> bool {
        self.store.sharing_is_replicated()
    }
    async fn sharing_read(&self, sql: &str, values: Vec<Value>) -> Result<Vec<String>, StoreError> {
        self.store.sharing_read(sql, values).await
    }
    async fn sharing_txn(&self, statements: Vec<Statement>) -> Result<Vec<usize>, StoreError> {
        // Already-assigned authority acquisition and preparation are both
        // assertion-only. No generation-0 ownership UPDATE may enter here.
        assert_eq!(statements.len(), 1);
        assert!(statements[0]
            .0
            .starts_with("INSERT INTO sharing_source_session_bindings("));
        assert!(statements[0].0.contains("SELECT NULL"));
        let call = self
            .assertions
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1;
        if self.repeat || call == self.at {
            match self.action {
                PreparationInterleave::HeartbeatAfterWriteWindow => {
                    let Value::Integer(upper) = &statements[0].1[2] else {
                        panic!("bound production upper timestamp")
                    };
                    // The SQL fence admits heartbeats within the write window.
                    // Model a paused assertion that resumes after it expires.
                    let window =
                        crate::cluster::timing::membership::SOURCE_MEMBER_OBSERVATION_MAX_AGE_MS;
                    super::super::sharing::LogicalClock::advance(window);
                    let heartbeat = now_ms()?;
                    assert!(heartbeat > *upper + window);
                    self.store.sharing_txn(vec![
                        ("UPDATE cluster_nodes SET last_seen_at=$1 WHERE node_id='voter'".into(), vec![heartbeat.into()]),
                        ("UPDATE cluster_node_capabilities SET last_seen_at=$1 WHERE node_id='voter'".into(), vec![heartbeat.into()]),
                    ]).await?;
                }
                PreparationInterleave::FileChangedWithoutHeartbeat => {
                    self.store
                        .sharing_txn(vec![(
                            "UPDATE files SET size=size+1 WHERE id=1".into(),
                            vec![],
                        )])
                        .await?;
                }
                PreparationInterleave::StoreError => return Err(invalid()),
                PreparationInterleave::ObservationExpiredAfterAssertion => {}
            }
        }
        let result = self.store.sharing_txn(statements).await;
        if result.is_ok()
            && (self.repeat || call == self.at)
            && matches!(
                self.action,
                PreparationInterleave::ObservationExpiredAfterAssertion
            )
        {
            super::super::sharing::LogicalClock::advance(6000);
        }
        result
    }
    async fn sharing_revision_key_rows(&self) -> Result<Vec<String>, StoreError> {
        self.store.sharing_revision_key_rows().await
    }
    async fn sharing_file_locator_key_rows(&self) -> Result<Vec<String>, StoreError> {
        self.store.sharing_file_locator_key_rows().await
    }
    async fn sharing_purpose_archive_rows(&self) -> Result<Vec<String>, StoreError> {
        self.store.sharing_purpose_archive_rows().await
    }
}
async fn preparation_members(store: &SqliteStore) -> SourceAuthority {
    let rows = store.sharing_read("SELECT json_quote(MAX(last_seen_at)) AS payload FROM cluster_nodes WHERE removed_at IS NULL", vec![]).await.expect("actual heartbeat");
    let heartbeat: i64 = serde_json::from_str(&rows[0]).expect("heartbeat timestamp");
    SourceAuthority::Replicated(
        crate::cluster::membership::source_preparation_members_for_unit_test(
            now_ms().expect("completed observation"),
            heartbeat,
            &CredentialKey::from_bytes([17; 32]),
        )
        .expect("timestamp-accurate fixture observation"),
    )
}
async fn preparation_reservation(
    store: &SqliteStore,
) -> (SourceBindingHandle, SourceSessionIntent, CredentialKey) {
    let (grant, credential) = setup(store).await;
    let request = intent(store, grant, &credential, "preparation-heartbeat").await;
    let SourceClaimOutcome::Acquired(binding) = store
        .claim_source_media_session(&request, &proof())
        .await
        .expect("claim")
    else {
        panic!("Source reservation")
    };
    (binding, request, credential)
}
async fn preparation_seed(store: &SqliteStore) -> (SourceSessionWriteAuthority, CredentialKey) {
    let (binding, _, credential) = preparation_reservation(store).await;
    let assignment = store
        .assign_source_dispatch(&binding, &credential, &proof())
        .await
        .expect("assignment")
        .expect("exact owner");
    let SourceWriteAuthorityRead::Ready(authority) = store
        .prepare_source_activation_authority(&assignment, &credential, &proof())
        .await
        .expect("seed")
    else {
        panic!("current exact activation witness")
    };
    (*authority, credential)
}
async fn assert_preparation_unadmitted(store: &SqliteStore) {
    for table in [
        "media_sessions",
        "job_leases",
        "cache_consumer_pins",
        "media_session_preparations",
    ] {
        assert_eq!(
            count(store, table).await,
            0,
            "assertion admits nothing in {table}"
        );
    }
    assert_eq!(count(store, "sharing_source_session_bindings").await, 1);
}

#[tokio::test]
async fn sharing_source_preparation_refresh_recovers_only_same_floor_heartbeat() {
    let _clock = super::super::sharing::LogicalClock::install();
    let dir = tempfile::tempdir().expect("directory");
    for at in [1, 2] {
        for store in [
            SqliteStore::open_in_memory().expect("memory"),
            SqliteStore::open(&dir.path().join(format!("preparation-{at}.db"))).expect("pool"),
        ] {
            let (authority, credential) = preparation_seed(&store).await;
            let mut refresh = authority.preparation_scope().refresh();
            let interleaved = PreparationInterleavedStore {
                store: &store,
                at,
                repeat: false,
                action: PreparationInterleave::HeartbeatAfterWriteWindow,
                assertions: std::sync::atomic::AtomicUsize::new(0),
            };
            let before = preparation_members(&store).await;
            assert!(matches!(
                prepare_media_authority(&interleaved, &mut refresh, &credential, &before)
                    .await
                    .expect("guarded attempt"),
                SourcePreparationAuthorityRead::NoAdmission(_)
            ));
            assert_preparation_unadmitted(&store).await;
            let fresh = preparation_members(&store).await;
            assert!(before.refreshed_after_heartbeat(&fresh));
            let SourcePreparationAuthorityRead::Ready(recovered) =
                prepare_media_authority(&interleaved, &mut refresh, &credential, &fresh)
                    .await
                    .expect("bounded same-floor reauthorization")
            else {
                panic!("same startup recovers after benign heartbeat")
            };
            assert!(authority.assignment.same_identity(&recovered.assignment));
            assert_eq!(
                authority.intent.request.claim_expires_at_ms,
                recovered.intent.request.claim_expires_at_ms
            );
            assert_eq!(
                authority.intent.request.credential_hash,
                recovered.intent.request.credential_hash
            );
            assert_eq!(
                authority.intent.request.ingress_registry_boot_id,
                recovered.intent.request.ingress_registry_boot_id
            );
            assert_preparation_unadmitted(&store).await;
        }
    }
}

#[tokio::test]
async fn sharing_source_preparation_refresh_refuses_changed_scope_and_generation_zero() {
    let _clock = super::super::sharing::LogicalClock::install();
    for changed in 0..6 {
        let store = SqliteStore::open_in_memory().expect("memory");
        let (mut seed, credential) = if changed == 5 {
            let (binding, intent, credential) = preparation_reservation(&store).await;
            // Negative input only: the real reservation has never been assigned.
            // It cannot furnish valid preparation authority; the helper must
            // reject its generation-zero scope before any ownership operation.
            (
                SourceSessionWriteAuthority {
                    assignment: SourceDispatchAssignment {
                        binding,
                        owner_node_id: "voter".into(),
                        dispatch_generation: 0,
                        members: proof(),
                    },
                    intent: Box::new(intent),
                },
                credential,
            )
        } else {
            preparation_seed(&store).await
        };
        match changed {
            0 => seed.assignment.owner_node_id = "other-owner".into(),
            1 => seed.intent.request.claim_expires_at_ms += 1,
            2 => seed.intent.request.ingress_registry_boot_id = Uuid::new_v4(),
            3 => seed.intent.request.credential_hash = "e".repeat(64),
            4 => {
                seed.assignment.members = source_admission_members_with_purpose_for_unit_test(
                    1,
                    &BTreeSet::from([1, 2]),
                    now_ms().expect("clock"),
                    &credential,
                )
                .map(SourceAuthority::Replicated)
                .expect("changed roster")
            }
            5 => {}
            _ => unreachable!(),
        }
        let mut refresh = seed.preparation_scope().refresh();
        let observed = PreparationInterleavedStore {
            store: &store,
            at: usize::MAX,
            repeat: false,
            action: PreparationInterleave::StoreError,
            assertions: std::sync::atomic::AtomicUsize::new(0),
        };
        assert!(matches!(
            prepare_media_authority(
                &observed,
                &mut refresh,
                &credential,
                &preparation_members(&store).await
            )
            .await
            .expect("scope refusal"),
            SourcePreparationAuthorityRead::Unavailable
        ));
        if changed == 5 {
            assert_eq!(
                observed
                    .assertions
                    .load(std::sync::atomic::Ordering::SeqCst),
                0,
                "an unassigned reservation executes no refresh transaction"
            );
            let rows = store.sharing_read("SELECT json_array(b.dispatch_generation,r.owner_node_id) AS payload FROM sharing_source_session_bindings b JOIN media_session_requests r ON r.owner_key=b.owner_key AND r.request_id=b.request_id AND r.incarnation_id=b.incarnation_id", vec![]).await.expect("unchanged unassigned reservation");
            assert_eq!(rows, ["[0,null]"]);
        }
        assert_preparation_unadmitted(&store).await;
    }
}

#[tokio::test]
async fn sharing_source_preparation_refresh_never_retries_errors_unchanged_refusal_or_exhaustion() {
    let _clock = super::super::sharing::LogicalClock::install();
    for action in [
        PreparationInterleave::FileChangedWithoutHeartbeat,
        PreparationInterleave::StoreError,
        PreparationInterleave::HeartbeatAfterWriteWindow,
    ] {
        let store = SqliteStore::open_in_memory().expect("memory");
        let (authority, credential) = preparation_seed(&store).await;
        let mut refresh = authority.preparation_scope().refresh();
        let interleaved = PreparationInterleavedStore {
            store: &store,
            at: 1,
            repeat: true,
            action,
            assertions: std::sync::atomic::AtomicUsize::new(0),
        };
        if matches!(action, PreparationInterleave::HeartbeatAfterWriteWindow) {
            for _ in 0..4 {
                assert!(matches!(
                    prepare_media_authority(
                        &interleaved,
                        &mut refresh,
                        &credential,
                        &preparation_members(&store).await
                    )
                    .await
                    .expect("typed no admission"),
                    SourcePreparationAuthorityRead::NoAdmission(_)
                ));
            }
        } else {
            let result = prepare_media_authority(
                &interleaved,
                &mut refresh,
                &credential,
                &preparation_members(&store).await,
            )
            .await;
            match action {
                PreparationInterleave::StoreError => assert!(result.is_err()),
                _ => assert!(matches!(
                    result.expect("typed rejection"),
                    SourcePreparationAuthorityRead::NoAdmission(_)
                )),
            }
        }
        let calls = interleaved
            .assertions
            .load(std::sync::atomic::Ordering::SeqCst);
        assert!(matches!(
            prepare_media_authority(
                &interleaved,
                &mut refresh,
                &credential,
                &preparation_members(&store).await
            )
            .await
            .expect("terminal refusal"),
            SourcePreparationAuthorityRead::Unavailable
        ));
        assert_eq!(
            interleaved
                .assertions
                .load(std::sync::atomic::Ordering::SeqCst),
            calls,
            "no additional guarded operation"
        );
        assert_preparation_unadmitted(&store).await;
    }
}

#[tokio::test]
async fn sharing_source_preparation_expired_preflight_is_terminal_without_assertion_retry() {
    let _clock = super::super::sharing::LogicalClock::install();
    let dir = tempfile::tempdir().expect("directory");
    for store in [
        SqliteStore::open_in_memory().expect("memory"),
        SqliteStore::open(&dir.path().join("preparation-expired.db")).expect("pool"),
    ] {
        let (authority, credential) = preparation_seed(&store).await;
        let mut refresh = authority.preparation_scope().refresh();
        let interleaved = PreparationInterleavedStore {
            store: &store,
            at: 1,
            repeat: false,
            action: PreparationInterleave::ObservationExpiredAfterAssertion,
            assertions: std::sync::atomic::AtomicUsize::new(0),
        };
        // The assigned-authority assertion succeeds, then the observation
        // expires before final preparation builds any SQL. This is terminal;
        // it is not an assertion rejection and cannot enable another attempt.
        assert!(matches!(
            prepare_media_authority(
                &interleaved,
                &mut refresh,
                &credential,
                &preparation_members(&store).await
            )
            .await
            .expect("expired preparation preflight"),
            SourcePreparationAuthorityRead::Unavailable
        ));
        assert_eq!(
            interleaved
                .assertions
                .load(std::sync::atomic::Ordering::SeqCst),
            1
        );
        assert!(matches!(
            prepare_media_authority(
                &interleaved,
                &mut refresh,
                &credential,
                &preparation_members(&store).await
            )
            .await
            .expect("terminal refresh state"),
            SourcePreparationAuthorityRead::Unavailable
        ));
        assert_eq!(
            interleaved
                .assertions
                .load(std::sync::atomic::Ordering::SeqCst),
            1,
            "no final assertion or retry executed"
        );
        assert_preparation_unadmitted(&store).await;
    }
}

/// Move every member's heartbeat, and the proofs published with it, to `at`.
async fn heartbeat_at(store: &SqliteStore, at: i64) {
    store
        .sharing_txn(vec![
            (
                "UPDATE cluster_node_capabilities SET last_seen_at=$1 WHERE node_id IN (SELECT node_id FROM cluster_nodes WHERE removed_at IS NULL)".into(),
                vec![at.into()],
            ),
            (
                "UPDATE cluster_nodes SET last_seen_at=$1 WHERE removed_at IS NULL".into(),
                vec![at.into()],
            ),
        ])
        .await
        .expect("member heartbeat");
}

/// Production, 2026-11-21T17:01:11Z: file 3122's claim refused `Unavailable` while
/// every persistent row it reads admitted it. A claim samples its clock, reads,
/// and only then commits; a member heartbeat stamped after that sample can
/// commit first. That heartbeat is current, not future-dated, and must admit.
#[tokio::test]
async fn sharing_source_claim_admits_a_heartbeat_committed_after_its_clock_sample() {
    let store = SqliteStore::open_in_memory().expect("Store");
    let (grant, credential) = setup(&store).await;
    let members = proof();
    let claim = intent(&store, grant, &credential, "heartbeat-in-flight").await;
    heartbeat_at(&store, now_ms().expect("clock") + 2_000).await;
    assert!(matches!(
        store
            .claim_source_media_session(&claim, &members)
            .await
            .expect("claim"),
        SourceClaimOutcome::Acquired(_)
    ));
    // A heartbeat further ahead than any admitted write can be in flight is
    // still a future-dated clock, and still refuses.
    let future = intent(&store, grant, &credential, "heartbeat-future").await;
    heartbeat_at(&store, now_ms().expect("clock") + 600_000).await;
    assert!(matches!(
        store
            .claim_source_media_session(&future, &proof())
            .await
            .expect("claim"),
        SourceClaimOutcome::Unavailable
    ));
}

/// An ingress names a refused Start's stage across the forward only to an
/// owner whose *current* heartbeat advertises it: a row left by an earlier
/// heartbeat (a node since rolled back to an older build, which refreshes its
/// node row but not this capability) is not current, and no row is not capable.
#[tokio::test]
async fn the_start_refusal_stage_capability_is_current_only_at_the_nodes_last_heartbeat() {
    use crate::store::sharing_source_sessions::SOURCE_START_REFUSAL_STAGE_CAPABILITY as STAGE;
    let store = SqliteStore::open_in_memory().expect("actual Store");
    setup(&store).await;
    // `setup` registers the current member `voter` without this capability.
    assert!(!store
        .source_start_refusal_stage_capable("voter")
        .await
        .expect("read"));
    assert!(!store
        .source_start_refusal_stage_capable("absent")
        .await
        .expect("read"));
    let seen = store
        .sharing_read(
            "SELECT json_quote(last_seen_at) AS payload FROM cluster_nodes WHERE node_id='voter'",
            vec![],
        )
        .await
        .expect("voter heartbeat")
        .first()
        .and_then(|value| value.parse::<i64>().ok())
        .expect("voter last_seen_at");
    store
        .sharing_txn(vec![(
            "INSERT INTO cluster_node_capabilities VALUES('voter',$1,$2)".into(),
            vec![STAGE.to_owned().into(), (seen - 1).into()],
        )])
        .await
        .expect("stale capability");
    assert!(!store
        .source_start_refusal_stage_capable("voter")
        .await
        .expect("read"));
    store
        .sharing_txn(vec![(
            "UPDATE cluster_node_capabilities SET last_seen_at=$2 WHERE node_id='voter' AND capability=$1".into(),
            vec![STAGE.to_owned().into(), seen.into()],
        )])
        .await
        .expect("current capability");
    assert!(store
        .source_start_refusal_stage_capable("voter")
        .await
        .expect("read"));
}

/// A real Store that commits `interleaved` once, right after a release has read
/// the job lease it is about to compare.
struct ReleaseInterleavedStore<'a> {
    store: &'a SqliteStore,
    interleaved: std::sync::Mutex<Option<Statement>>,
}

#[async_trait::async_trait]
impl super::super::sharing::Backend for ReleaseInterleavedStore<'_> {
    fn sharing_is_replicated(&self) -> bool {
        self.store.sharing_is_replicated()
    }
    async fn sharing_read(
        &self,
        sql: &str,
        values: Vec<super::super::sharing::Value>,
    ) -> Result<Vec<String>, StoreError> {
        let rows = self.store.sharing_read(sql, values).await?;
        if sql.contains("FROM job_leases WHERE resource=$1") {
            let interleaved = self.interleaved.lock().expect("one interleaving").take();
            if let Some(statement) = interleaved {
                self.store.sharing_txn(vec![statement]).await?;
            }
        }
        Ok(rows)
    }
    async fn sharing_txn(&self, statements: Vec<Statement>) -> Result<Vec<usize>, StoreError> {
        self.store.sharing_txn(statements).await
    }
    async fn sharing_revision_key_rows(&self) -> Result<Vec<String>, StoreError> {
        self.store.sharing_revision_key_rows().await
    }
    async fn sharing_file_locator_key_rows(&self) -> Result<Vec<String>, StoreError> {
        self.store.sharing_file_locator_key_rows().await
    }
    async fn sharing_purpose_archive_rows(&self) -> Result<Vec<String>, StoreError> {
        self.store.sharing_purpose_archive_rows().await
    }
}

/// An owner ending its session while its share is revoked still releases its
/// place. A lease another node took in the same window is not its to release.
#[tokio::test]
async fn sharing_source_terminal_release_survives_a_revocation_that_expires_its_lease() {
    for foreign in [false, true] {
        let store = SqliteStore::open_in_memory().expect("memory");
        let (grant, key) = setup(&store).await;
        let intent = intent(&store, grant, &key, "revoked-release").await;
        let SourceClaimOutcome::Acquired(binding) = store
            .claim_source_media_session(&intent, &proof())
            .await
            .expect("claim")
        else {
            panic!("acquired")
        };
        let assignment = store
            .assign_source_dispatch(&binding, &key, &proof())
            .await
            .expect("assign")
            .expect("owned");
        let SourceWriteAuthorityRead::Ready(authority) = store
            .prepare_source_activation_authority(&assignment, &key, &proof())
            .await
            .expect("authority")
        else {
            panic!("ready")
        };
        let now = now_ms().expect("clock");
        let route = store
            .activate_source_media_session(
                &authority,
                &crate::domain::MediaSessionActivation {
                    incarnation_id: binding.incarnation_id().to_string(),
                    session_id: Uuid::new_v4().to_string(),
                    principal: binding.principal().clone(),
                    playback_id: binding.playback_id().to_owned(),
                    recovery_epoch: String::new(),
                    expected_predecessor_incarnation_id: None,
                    fence_predecessor: true,
                    request_id: Some(binding.request_id().to_owned()),
                    request_fingerprint: binding.request_fingerprint().to_owned(),
                    owner_node_id: "voter".into(),
                    recipe_json: "{}".into(),
                    response_json: "{}".into(),
                    publication_ready_at_ms: crate::domain::MEDIA_SESSION_PUBLICATION_BLOCKED,
                    media_origin_ms: 0,
                    now_ms: now,
                    lease_expires_at_ms: now + 60000,
                    expected_desired_revision: None,
                },
            )
            .await
            .expect("activate")
            .expect("route")
            .route;
        let terminal = store
            .end_media_session_if_owner(&crate::domain::MediaSessionEnd {
                incarnation_id: route.incarnation_id.clone(),
                session_id: route.session_id.clone(),
                expected_owner_node_id: route.owner_node_id.clone(),
                expected_owner_epoch: route.owner_epoch,
                expected_lease_expires_at_ms: route.lease_expires_at_ms,
                terminal_reason: "deleted".into(),
                now_ms: now_ms().expect("clock"),
            })
            .await
            .expect("end")
            .expect("ended by its owner");
        seal_fixture_owned_empty_ingress(&store, &assignment).await;
        let interleaved: Statement = if foreign {
            (
                "UPDATE job_leases SET owner_node_id='foreign' WHERE resource='session:'||$1"
                    .into(),
                vec![binding.incarnation_id().into()],
            )
        } else {
            (
                "UPDATE sharing_exports SET state='revoked' WHERE id=$1".into(),
                vec![grant.into()],
            )
        };
        let racing = ReleaseInterleavedStore {
            store: &store,
            interleaved: std::sync::Mutex::new(Some(interleaved)),
        };
        assert_eq!(
            settle_terminal_worker(&racing, &assignment, &terminal)
                .await
                .expect("release"),
            if foreign {
                SourceReleaseOutcome::Refused
            } else {
                SourceReleaseOutcome::Released
            },
            "foreign={foreign}"
        );
        assert!(
            racing.interleaved.lock().expect("interleaving").is_none(),
            "the write landed inside the release"
        );
        assert_eq!(
            store
                .sharing_read(
                    "SELECT reservation_state AS payload FROM sharing_source_session_bindings",
                    vec![],
                )
                .await
                .expect("binding"),
            [if foreign { "held" } else { "released" }]
        );
        assert_eq!(count(&store, "job_leases").await, i64::from(foreign));
    }
}
