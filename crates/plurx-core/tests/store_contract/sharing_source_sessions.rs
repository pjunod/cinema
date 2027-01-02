//! Candidate reservation and installed Source lifecycle contracts; no worker is dispatched.
use super::*;
use plurx_core::{
    cluster::membership::{
        observe_source_admission_members_for_contract, SHARING_CATALOGUE_ITEM_IDENTITY_CAPABILITY,
        SHARING_PURPOSE_KEYS_CAPABILITY, SHARING_SESSION_PRINCIPAL_CAPABILITY,
    },
    playback_principal::PlaybackPrincipal,
    secrets::CredentialKey,
    sharing::{InvitationRecord, ShareClaim, SourceId},
    sharing_catalogue_details::CatalogueRevisionKey,
    sharing_source_sessions::*,
    store::{
        analysis_coordination::SOURCE_COPY_COORDINATION_CAPABILITY,
        media_session_principal_rebuild_schema, sharing_catalogue_details::SourceDetailsRead,
        sharing_source_sessions::candidate_statements, SharingSourceDetailsStore,
        SharingSourceIngressCustodyStore, SharingSourceSessionStore, SharingStore,
    },
};
use uuid::Uuid;
async fn exec(client: &Client, sql: &str) {
    client
        .execute(sql.to_owned(), hiqlite::params!())
        .await
        .expect("replicated fixture mutation");
}
// This installed metadata fixture admits no driver or producer. Seal only its
// actual empty ledger through the public CAS; this is SQL accounting evidence.
async fn seal_owned_empty_ingress(store: &HiqliteAuthStore, assignment: &SourceDispatchAssignment) {
    let snapshot = store
        .source_ingress_custody(assignment)
        .await
        .expect("installed custody read")
        .expect("retained installed ledger");
    assert!(!snapshot.state.is_sealed());
    assert_eq!(
        snapshot.state.open().count(),
        0,
        "no transport was admitted"
    );
    assert_eq!(
        store
            .seal_source_ingress_custody(assignment)
            .await
            .expect("production custody CAS"),
        plurx_core::store::sharing_source_ingress_custody::SourceCustodyWrite::Applied
    );
    let sealed = store
        .source_ingress_custody(assignment)
        .await
        .expect("sealed read")
        .expect("same ledger");
    assert!(sealed.state.settled());
}
async fn observation(client: &Client, credential: &CredentialKey, raft_id: u64) -> SourceAuthority {
    SourceAuthority::Replicated(
        observe_source_admission_members_for_contract(client, raft_id, credential)
            .await
            .expect("actual quorum factory")
            .expect("both floors ready"),
    )
}
async fn intent_hash(
    store: &HiqliteAuthStore,
    grant: Uuid,
    credential: &CredentialKey,
    key: &CatalogueRevisionKey,
    name: &str,
    hash: String,
) -> SourceSessionIntent {
    intent_for_viewer(store, grant, credential, key, name, hash, &"c".repeat(64)).await
}
async fn intent_for_viewer(
    store: &HiqliteAuthStore,
    grant: Uuid,
    credential: &CredentialKey,
    key: &CatalogueRevisionKey,
    name: &str,
    hash: String,
    viewer: &str,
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
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("Source candidate fixture operation")
        .as_millis() as i64;
    match store
        .prepare_source_session_intent(
            SourceSessionRequest {
                principal: PlaybackPrincipal::sharing(grant, viewer)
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
async fn intent(
    store: &HiqliteAuthStore,
    grant: Uuid,
    credential: &CredentialKey,
    key: &CatalogueRevisionKey,
    name: &str,
) -> SourceSessionIntent {
    intent_hash(store, grant, credential, key, name, "b".repeat(64)).await
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sharing_source_reservations_three_voters_atomic_claim_caps_replay_and_release() {
    let _case = HIQLITE_CASE.lock().await;
    let cluster = ContractCluster::start().await;
    let store = open_contract_hiqlite_store(&cluster).await;
    let local_raft_id = 1;
    let client = Client::remote(
        cluster.addresses.clone(),
        true,
        true,
        CONTRACT_API_SECRET.to_owned(),
        false,
        None,
    )
    .await
    .expect("Source candidate fixture operation");
    assert_eq!(
        client
            .metrics_db()
            .await
            .expect("Source candidate fixture operation")
            .membership_config
            .voter_ids()
            .count(),
        3
    );
    let identity = store
        .sharing_identity(1000)
        .await
        .expect("Source candidate fixture operation");
    let library = store
        .create_library(&NewLibrary {
            name: "Source".into(),
            kind: LibraryKind::Movies,
            paths: vec![PathBuf::from("/synthetic")],
            anime: false,
        })
        .await
        .expect("Source candidate fixture operation")
        .id;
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
        .expect("Source candidate fixture operation");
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
        .expect("Source candidate fixture operation");
    store
        .approve_share(grant, 1, 1002)
        .await
        .expect("Source candidate fixture operation");
    let credential = CredentialKey::from_bytes([17; 32]);
    let envelope = CatalogueRevisionKey::generate_sealed(&credential, identity.clone())
        .expect("Source candidate fixture operation");
    let key = CatalogueRevisionKey::open(&credential, identity.clone(), &envelope)
        .expect("Source candidate fixture operation");
    let mut ddl = plurx_core::store::sharing_catalogue_source::candidate_statements();
    ddl.extend(plurx_core::store::sharing_catalogue_source::candidate_item_identity_statements());
    ddl.push(plurx_core::store::sharing_catalogue_source::CANDIDATE_REVISION_KEY_SCHEMA.into());
    ddl.extend(
        media_session_principal_rebuild_schema()
            .split("-- next statement\n")
            .map(|s| s.trim().trim_end_matches(';').to_owned()),
    );
    ddl.extend(candidate_statements());
    ddl.extend(["CREATE TABLE cluster_nodes(node_id TEXT PRIMARY KEY,raft_id INTEGER,last_seen_at INTEGER,removed_at INTEGER,role TEXT,api_address TEXT,raft_address TEXT)","CREATE TABLE cluster_node_capabilities(node_id TEXT,capability TEXT,last_seen_at INTEGER,PRIMARY KEY(node_id,capability))","CREATE TABLE cluster_node_join_staging(node_id TEXT)","CREATE TABLE cluster_node_removals(node_id TEXT)","CREATE TABLE cluster_node_removal_attempts(node_id TEXT,attempt_id TEXT)","CREATE TABLE cluster_join_tokens(token_hash TEXT,state TEXT,node_id TEXT,raft_id INTEGER)","CREATE TABLE cluster_node_promotions(node_id TEXT,started_at INTEGER)","CREATE TABLE cluster_node_heartbeat_intents(node_id TEXT,last_seen_at INTEGER)"].into_iter().map(str::to_owned));
    for result in client
        .txn(
            ddl.into_iter()
                .map(|sql| (sql, hiqlite::params!()))
                .collect::<Vec<_>>(),
        )
        .await
        .expect("Source candidate fixture operation")
    {
        result.expect("Source candidate fixture operation");
    }
    client
        .execute(
            "INSERT INTO sharing_catalogue_keys VALUES(1,$1,$2,$3)",
            hiqlite::params!(
                identity.server_id.to_string(),
                identity.catalogue_epoch.to_string(),
                envelope.as_stored()
            ),
        )
        .await
        .expect("Source candidate fixture operation");
    client.execute("INSERT INTO items(id,library_id,kind,title,sort_title,added_at,updated_at) VALUES(1,$1,'movie','Movie','movie',1000,1000)",hiqlite::params!(library)).await.expect("Source candidate fixture operation");
    exec(&client,"INSERT INTO files(id,item_id,path,size,mtime,scanned_at) VALUES(1,1,'/private/synthetic.mkv',20,1000,1000)").await;
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("Source candidate fixture operation")
        .as_millis() as i64;
    for id in 1_i64..=3 {
        client
            .execute(
                "INSERT INTO cluster_nodes VALUES($1,$2,$3,NULL,NULL,'api','raft')",
                hiqlite::params!(format!("node-{id}"), id, now),
            )
            .await
            .expect("Source candidate fixture operation");
        client
            .execute(
                "INSERT INTO cluster_node_capabilities VALUES($1,$2,$3),($1,$4,$3),($1,$5,$3),($1,$6,$3)",
                hiqlite::params!(
                    format!("node-{id}"),
                    SHARING_SESSION_PRINCIPAL_CAPABILITY,
                    now,
                    SHARING_CATALOGUE_ITEM_IDENTITY_CAPABILITY,
                    SHARING_PURPOSE_KEYS_CAPABILITY,
                    format!("sharing_purpose_master_v1:{}", credential.sharing_purpose_master_fingerprint())
                ),
            )
            .await
            .expect("Source candidate fixture operation");
    }
    for id in 1_i64..=3 {
        client
            .execute(
                "INSERT INTO cluster_node_capabilities VALUES($1,$2,$3),($1,$4,$3),($1,$5,$3)",
                hiqlite::params!(
                    format!("node-{id}"),
                    plurx_core::cluster::membership::SHARING_INGRESS_CUSTODY_CAPABILITY,
                    now,
                    "sharing_ingress_boot_v1:01a1128a-944d-4f11-9bf2-c7599d355213",
                    SOURCE_COPY_COORDINATION_CAPABILITY
                ),
            )
            .await
            .expect("routing metadata only; no physical registry proof");
    }
    // Raw hiqlite binds by placeholder first appearance, unlike sharing::ordered.
    // Keep integer timestamps observable so a misplaced boot marker cannot hide.
    let ingress_rows = client
        .query_consistent_map::<SchemaText, _>(
            "SELECT CAST(count(*) AS TEXT) AS value FROM cluster_node_capabilities AS c JOIN cluster_nodes AS n ON n.node_id=c.node_id WHERE c.node_id IN ('node-1','node-2','node-3') AND c.capability IN ($1,$2,$3) AND typeof(c.last_seen_at)='integer' AND c.last_seen_at=$4 AND c.last_seen_at=n.last_seen_at",
            hiqlite::params!(
                plurx_core::cluster::membership::SHARING_INGRESS_CUSTODY_CAPABILITY,
                "sharing_ingress_boot_v1:01a1128a-944d-4f11-9bf2-c7599d355213",
                SOURCE_COPY_COORDINATION_CAPABILITY,
                now
            ),
        )
        .await
        .expect("exact routing and Source copy capability heartbeat witness");
    assert_eq!(ingress_rows.len(), 1);
    assert_eq!(ingress_rows[0].value, "9");
    exec(&client,"INSERT INTO settings(key,value,updated_at) VALUES('sharing_enabled','true',1) ON CONFLICT(key) DO UPDATE SET value='true'").await;
    for result in client
        .txn(
            plurx_core::cluster::membership::sharing_member_admission_guard_schema()
                .into_iter()
                .map(|sql| (sql, hiqlite::params!()))
                .collect::<Vec<_>>(),
        )
        .await
        .expect("Source candidate fixture operation")
    {
        result.expect("Source candidate fixture operation");
    }
    let first = intent(&store, grant, &credential, &key, "first").await;
    let second = intent(&store, grant, &credential, &key, "second").await;
    let old = observation(&client, &credential, local_raft_id).await;
    exec(
        &client,
        "UPDATE cluster_nodes SET role='learner' WHERE node_id='node-1'",
    )
    .await;
    let transition_at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_millis() as i64;
    client
        .execute(
            "INSERT INTO cluster_node_promotions(node_id,started_at) VALUES('node-1',$1)",
            hiqlite::params!(transition_at),
        )
        .await
        .expect("guarded compatible promotion fixture");
    client.execute("INSERT INTO cluster_sharing_membership_intents(raft_id,node_id,attempt_id,operation,api_address,raft_address,claimed_at) VALUES(1,'node-1','source-generation-case','voter','api','raft',$1)",hiqlite::params!(transition_at)).await.expect("valid production-guarded membership intent");
    // The actual committed configuration already proves node 1 is a voter.
    // Resolve the guarded SQL promotion intent, then restore the visible floor.
    assert!(client
        .metrics_db()
        .await
        .expect("actual membership outcome")
        .membership_config
        .voter_ids()
        .any(|id| id == 1));
    exec(
        &client,
        "DELETE FROM cluster_sharing_membership_intents WHERE raft_id=1",
    )
    .await;
    exec(
        &client,
        "UPDATE cluster_nodes SET role='voter' WHERE node_id='node-1'",
    )
    .await;
    exec(
        &client,
        "DELETE FROM cluster_node_promotions WHERE node_id='node-1'",
    )
    .await;
    assert!(matches!(
        store
            .claim_source_media_session(&first, &old)
            .await
            .expect("completed-transition refusal"),
        SourceClaimOutcome::Unavailable
    ));
    let rows = client
        .query_consistent_map::<SchemaText, _>(
            "SELECT CAST(count(*) AS TEXT) AS value FROM sharing_source_session_bindings",
            hiqlite::params!(),
        )
        .await
        .expect("zero Source rows after stale proof");
    assert_eq!(rows[0].value, "0");
    let duplicate = intent(&store, grant, &credential, &key, "first").await;
    let proof = observation(&client, &credential, local_raft_id).await;
    let (a, b) = tokio::join!(
        store.claim_source_media_session(&first, &proof),
        store.claim_source_media_session(&duplicate, &proof)
    );
    let binding = match (a.expect("first proposal"), b.expect("duplicate proposal")) {
        (SourceClaimOutcome::Acquired(acquired), SourceClaimOutcome::InFlight(retry))
        | (SourceClaimOutcome::InFlight(retry), SourceClaimOutcome::Acquired(acquired)) => {
            assert_eq!(
                acquired.incarnation_id(),
                retry.incarnation_id(),
                "racing exact requests share the original binding"
            );
            acquired
        }
        (first, duplicate) => {
            let outcome = |value: &SourceClaimOutcome| match value {
                SourceClaimOutcome::Acquired(_) => "Acquired".to_owned(),
                SourceClaimOutcome::InFlight(_) => "InFlight".to_owned(),
                SourceClaimOutcome::Resolved { .. } => "Resolved".to_owned(),
                SourceClaimOutcome::Retired(_) => "Retired".to_owned(),
                SourceClaimOutcome::Conflict => "Conflict".to_owned(),
                SourceClaimOutcome::Unavailable => "Unavailable".to_owned(),
                SourceClaimOutcome::RetargetUnassigned => "RetargetUnassigned".to_owned(),
                SourceClaimOutcome::Capacity(capacity) => format!("Capacity({capacity:?})"),
            };
            panic!(
                "one acquire and one exact in-flight replay; first={}, duplicate={}",
                outcome(&first),
                outcome(&duplicate)
            );
        }
    };
    assert!(matches!(
        store
            .claim_source_media_session(
                &second,
                &observation(&client, &credential, local_raft_id).await
            )
            .await
            .expect("second distinct request"),
        SourceClaimOutcome::Acquired(_)
    ));
    // Two distinct viewers on the first grant and each additional grant.
    let third = intent_for_viewer(
        &store,
        grant,
        &credential,
        &key,
        "third",
        "b".repeat(64),
        &"a".repeat(64),
    )
    .await;
    assert!(matches!(
        store
            .claim_source_media_session(
                &third,
                &observation(&client, &credential, local_raft_id).await
            )
            .await
            .expect("Source candidate fixture operation"),
        SourceClaimOutcome::Capacity(SourceCapacity::PendingStarts)
    ));
    let retry = intent(&store, grant, &credential, &key, "first").await;
    match store
        .claim_source_media_session(
            &retry,
            &observation(&client, &credential, local_raft_id).await,
        )
        .await
        .expect("Source candidate fixture operation")
    {
        SourceClaimOutcome::InFlight(b) => assert_eq!(b.incarnation_id(), binding.incarnation_id()),
        _ => panic!("replay precedes full cap"),
    };
    let rows = client
        .query_consistent_map::<SchemaText, _>(
            "SELECT CAST(count(*) AS TEXT) AS value FROM sharing_source_session_bindings",
            hiqlite::params!(),
        )
        .await
        .expect("Source candidate fixture operation");
    assert_eq!(rows[0].value, "2", "lost proposal leaves no binding");
    client.execute("INSERT INTO cache_consumer_pins(storage_id,recipe_hash,generation_id,consumer_kind,consumer_id,consumer_epoch,expires_at_ms) VALUES('foreign','foreign','foreign','media_session',$1,1,1)",hiqlite::params!(binding.incarnation_id().to_string())).await.expect("Source candidate fixture operation");
    assert_eq!(
        store
            .release_source_never_dispatched(&binding)
            .await
            .expect("Source candidate fixture operation"),
        SourceReleaseOutcome::Refused,
        "even expired pin cannot prove no resource"
    );
    exec(
        &client,
        "DELETE FROM cache_consumer_pins WHERE storage_id='foreign'",
    )
    .await;
    let before = observation(&client, &credential, local_raft_id).await;
    exec(
        &client,
        "UPDATE settings SET value='false' WHERE key='sharing_enabled'",
    )
    .await;
    assert!(matches!(
        store
            .claim_source_media_session(&third, &before)
            .await
            .expect("Source candidate fixture operation"),
        SourceClaimOutcome::Unavailable
    ));
    assert_eq!(
        store
            .release_source_never_dispatched(&binding)
            .await
            .expect("Source candidate fixture operation"),
        SourceReleaseOutcome::Released
    );
    assert_eq!(
        store
            .release_source_never_dispatched(&binding)
            .await
            .expect("Source candidate fixture operation"),
        SourceReleaseOutcome::ExactReplay
    );
    exec(
        &client,
        "UPDATE settings SET value='true' WHERE key='sharing_enabled'",
    )
    .await;
    assert!(matches!(
        store
            .claim_source_media_session(
                &retry,
                &observation(&client, &credential, local_raft_id).await
            )
            .await
            .expect("Source candidate fixture operation"),
        SourceClaimOutcome::Retired(_)
    ));
    // Days of history and maintenance: far more released bindings than the
    // old lifetime bound of 4,096, and no request row for the released one.
    exec(&client,"WITH RECURSIVE n(x) AS(VALUES(1) UNION ALL SELECT x+1 FROM n WHERE x<5000) INSERT INTO sharing_source_session_bindings(incarnation_id,owner_key,share_grant_id,share_viewer_key,request_id,request_fingerprint,playback_id,source_server_id,catalogue_epoch,library_id,item_id,file_id,file_revision,reservation_state,start_resolved_at_ms,dispatch_generation,created_at_ms,released_at_ms,release_fingerprint) SELECT printf('00000000-0000-4000-a000-%012x',x),owner_key,share_grant_id,share_viewer_key,'history-'||x,request_fingerprint,'history-'||x,source_server_id,catalogue_epoch,library_id,item_id,file_id,file_revision,'released',2,1,1,2,request_fingerprint FROM n,(SELECT * FROM sharing_source_session_bindings WHERE reservation_state='released' LIMIT 1)").await;
    let request_states = || async {
        client
            .query_consistent_map::<SchemaText, _>(
                "SELECT CAST(count(*) AS TEXT)||'/'||CAST(coalesce(sum(b.reservation_state='held'),0) AS TEXT) AS value FROM media_session_requests r JOIN sharing_source_session_bindings b ON b.incarnation_id=r.incarnation_id",
                hiqlite::params!(),
            )
            .await
            .expect("retained requests")[0]
            .value
            .clone()
    };
    assert_eq!(request_states().await, "2/1");
    // What a day of maintenance leaves. This candidate layout is not the
    // installed one; the installed lifecycle below runs maintenance itself.
    exec(
        &client,
        "DELETE FROM media_session_requests WHERE state='failed'",
    )
    .await;
    assert_eq!(request_states().await, "1/1");
    assert!(matches!(
        store
            .claim_source_media_session(
                &retry,
                &observation(&client, &credential, local_raft_id).await
            )
            .await
            .expect("late Start after its request row was deleted"),
        SourceClaimOutcome::Retired(_)
    ));
    let route = store
        .lookup_source_ingress_route(
            &"b".repeat(64),
            &"c".repeat(64),
            binding.request_id(),
            binding.source_server_id(),
            binding.catalogue_epoch(),
            binding.library_id().as_str(),
            binding.item_id().as_str(),
            binding.file_id().as_str(),
            binding.file_revision().as_str(),
        )
        .await
        .expect("late End route")
        .expect("the binding answers");
    assert!(route.released);
    assert_eq!(route.incarnation_id, binding.incarnation_id());
    let fence = UnadmittedSourceRequest {
        credential_hash: "b".repeat(64),
        viewer_key: "c".repeat(64),
        request_id: "never-arrived".into(),
        request_fingerprint: "d".repeat(64),
        playback_id: "p-never-arrived".into(),
        source_server_id: binding.source_server_id(),
        catalogue_epoch: binding.catalogue_epoch(),
        library_id: binding.library_id().clone(),
        item_id: binding.item_id().clone(),
        file_id: binding.file_id().clone(),
        file_revision: binding.file_revision().clone(),
    };
    assert!(store
        .fence_unadmitted_source_request(&fence)
        .await
        .expect("fence past the old bound")
        .is_some());
    let fenced = intent(&store, grant, &credential, &key, "never-arrived").await;
    assert!(matches!(
        store
            .claim_source_media_session(
                &fenced,
                &observation(&client, &credential, local_raft_id).await
            )
            .await
            .expect("late Start of a fenced request"),
        SourceClaimOutcome::Retired(_)
    ));
    exec(
        &client,
        "UPDATE files SET path='/private/replaced.mkv' WHERE id=1",
    )
    .await;
    assert!(matches!(
        store
            .claim_source_media_session(
                &third,
                &observation(&client, &credential, local_raft_id).await
            )
            .await
            .expect("Source candidate fixture operation"),
        SourceClaimOutcome::Unavailable
    ));
    exec(
        &client,
        "UPDATE files SET path='/private/synthetic.mkv' WHERE id=1",
    )
    .await;
    let SourceClaimOutcome::Acquired(_third_binding) = store
        .claim_source_media_session(
            &third,
            &observation(&client, &credential, local_raft_id).await,
        )
        .await
        .expect("third actual claim")
    else {
        panic!("acquired third")
    };
    for index in 1..=4 {
        let other = Uuid::new_v4();
        let invitation = Uuid::new_v4();
        let hash = format!("{:064x}", index + 100);
        client.execute("INSERT INTO sharing_invitations SELECT $1,$2,library_ids_json,created_at_ms,expires_at_ms,'consumed',NULL,NULL FROM sharing_invitations LIMIT 1",hiqlite::params!(invitation.to_string(),format!("{index:064x}"))).await.expect("Source candidate fixture operation");
        client.execute("INSERT INTO sharing_exports SELECT $1,$2,recipient_server_id,recipient_name,$3,scope_generation,credential_generation,catalogue_generation,mutation_generation,state,pending_expires_at_ms,created_at_ms,updated_at_ms FROM sharing_exports WHERE id=$4",hiqlite::params!(other.to_string(),invitation.to_string(),hash.clone(),grant.to_string())).await.expect("Source candidate fixture operation");
        client.execute("INSERT INTO sharing_export_libraries SELECT $1,library_id FROM sharing_export_libraries WHERE grant_id=$2",hiqlite::params!(other.to_string(),grant.to_string())).await.expect("Source candidate fixture operation");
        if index < 4 {
            let x = intent_hash(
                &store,
                other,
                &credential,
                &key,
                &format!("g-{index}-a"),
                hash.clone(),
            )
            .await;
            let y = intent_for_viewer(
                &store,
                other,
                &credential,
                &key,
                &format!("g-{index}-b"),
                hash,
                &"a".repeat(64),
            )
            .await;
            let proof = observation(&client, &credential, local_raft_id).await;
            let (x, y) = tokio::join!(
                store.claim_source_media_session(&x, &proof),
                store.claim_source_media_session(&y, &proof)
            );
            assert!(matches!(
                x.expect("Source candidate fixture operation"),
                SourceClaimOutcome::Acquired(_)
            ));
            assert!(matches!(
                y.expect("Source candidate fixture operation"),
                SourceClaimOutcome::Acquired(_)
            ));
        } else {
            let ninth = intent_hash(&store, other, &credential, &key, "ninth", hash).await;
            assert!(matches!(
                store
                    .claim_source_media_session(
                        &ninth,
                        &observation(&client, &credential, local_raft_id).await
                    )
                    .await
                    .expect("Source candidate fixture operation"),
                SourceClaimOutcome::Capacity(SourceCapacity::SourceSlots)
            ));
        }
    }
    let rows=client.query_consistent_map::<SchemaText,_>("SELECT CAST(count(*) AS TEXT) AS value FROM sharing_source_session_bindings WHERE reservation_state='held'",hiqlite::params!()).await.expect("Source candidate fixture operation");
    assert_eq!(rows[0].value, "8");
    let marker = client
        .query_consistent_map::<SchemaText, _>(
            "SELECT CAST(schema_version AS TEXT) AS value FROM cluster_meta WHERE singleton=1",
            hiqlite::params!(),
        )
        .await
        .expect("candidate marker retained");
    assert_eq!(marker[0].value, AUTH_SCHEMA_BASELINE_VERSION.to_string());
    let routes = client
        .query_consistent_map::<SchemaText, _>(
            "SELECT CAST(count(*) AS TEXT) AS value FROM media_sessions",
            hiqlite::params!(),
        )
        .await
        .expect("candidate never activates an ordinary session");
    assert_eq!(routes[0].value, "0");
}

#[test]
fn sharing_source_installed_three_voters_activation_publication_and_terminal_release() {
    startup_observer::run_full_hiqlite_fixture(
        "sharing_source_installed_three_voters_activation_publication_and_terminal_release",
        || async {
            let _case = HIQLITE_CASE.lock().await;
            source_contract::with_cluster(|cluster| Box::pin(installed_source_lifecycle(cluster)))
                .await;
        },
    );
}

async fn installed_source_lifecycle(cluster: &source_contract::SourceContractCluster) {
    let store = cluster.open_store().await;
    let client = cluster.client();
    cluster.install_source().await;
    let boot = Uuid::parse_str("01a1128a-944d-4f11-9bf2-c7599d355213")
        .expect("metadata-only fixture boot");
    cluster.publish_metadata_ingress_boot(boot).await;
    let (owner_node_id, local_raft_id, credential) = cluster.selected_member(0).await;
    let (_, other_raft_id, _) = cluster.selected_member(1).await;
    let marker = client
        .query_consistent_map::<SchemaText, _>(
            "SELECT CAST(schema_version AS TEXT) AS value FROM cluster_meta WHERE singleton=1",
            hiqlite::params!(),
        )
        .await
        .expect("actual installed marker");
    assert_eq!(marker[0].value, AUTH_SCHEMA_VERSION.to_string());
    let identity = store
        .sharing_identity(1000)
        .await
        .expect("Source candidate fixture operation");
    let library = store
        .create_library(&NewLibrary {
            name: "Source".into(),
            kind: LibraryKind::Movies,
            paths: vec![PathBuf::from("/synthetic")],
            anime: false,
        })
        .await
        .expect("Source candidate fixture operation")
        .id;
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
        .expect("Source candidate fixture operation");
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
        .expect("Source candidate fixture operation");
    store
        .approve_share(grant, 1, 1002)
        .await
        .expect("Source candidate fixture operation");
    let envelope = store
        .source_catalogue_revision_key(identity.server_id, identity.catalogue_epoch)
        .await
        .expect("read installer-owned revision key")
        .expect("installer published key");
    let key = CatalogueRevisionKey::open(&credential, identity, &envelope)
        .expect("open actual selected purpose material");
    client.execute("INSERT INTO items(id,library_id,kind,title,sort_title,added_at,updated_at) VALUES(1,$1,'movie','Movie','movie',1000,1000)",hiqlite::params!(library)).await.expect("Source candidate fixture operation");
    exec(&client,"INSERT INTO files(id,item_id,path,size,mtime,scanned_at) VALUES(1,1,'/private/synthetic.mkv',20,1000,1000)").await;
    // Reconstruct only the held runtime state through actual public admission.
    // Candidate races, stale membership and capacity refusal remain above.
    let second = intent(&store, grant, &credential, &key, "second").await;
    let third = intent(&store, grant, &credential, &key, "third").await;
    let mut bindings = Vec::new();
    for request in [&second, &third] {
        let SourceClaimOutcome::Acquired(binding) = store
            .claim_source_media_session(
                request,
                &observation(&client, &credential, local_raft_id).await,
            )
            .await
            .expect("installed admission")
        else {
            panic!("installed actual claim");
        };
        bindings.push(binding);
    }
    let third_binding = bindings.pop().expect("third held runtime binding");
    for index in 1..=3 {
        let other = Uuid::new_v4();
        let invitation = Uuid::new_v4();
        let hash = format!("{:064x}", index + 100);
        client.execute("INSERT INTO sharing_invitations SELECT $1,$2,library_ids_json,created_at_ms,expires_at_ms,'consumed',NULL,NULL FROM sharing_invitations LIMIT 1",hiqlite::params!(invitation.to_string(),format!("{index:064x}"))).await.expect("Source candidate fixture operation");
        client.execute("INSERT INTO sharing_exports SELECT $1,$2,recipient_server_id,recipient_name,$3,scope_generation,credential_generation,catalogue_generation,mutation_generation,state,pending_expires_at_ms,created_at_ms,updated_at_ms FROM sharing_exports WHERE id=$4",hiqlite::params!(other.to_string(),invitation.to_string(),hash.clone(),grant.to_string())).await.expect("Source candidate fixture operation");
        client.execute("INSERT INTO sharing_export_libraries SELECT $1,library_id FROM sharing_export_libraries WHERE grant_id=$2",hiqlite::params!(other.to_string(),grant.to_string())).await.expect("Source candidate fixture operation");
        {
            let x = intent_hash(
                &store,
                other,
                &credential,
                &key,
                &format!("g-{index}-a"),
                hash.clone(),
            )
            .await;
            let y = intent_hash(
                &store,
                other,
                &credential,
                &key,
                &format!("g-{index}-b"),
                hash,
            )
            .await;
            let proof = observation(&client, &credential, local_raft_id).await;
            let (x, y) = tokio::join!(
                store.claim_source_media_session(&x, &proof),
                store.claim_source_media_session(&y, &proof)
            );
            assert!(matches!(
                x.expect("Source candidate fixture operation"),
                SourceClaimOutcome::Acquired(_)
            ));
            assert!(matches!(
                y.expect("Source candidate fixture operation"),
                SourceClaimOutcome::Acquired(_)
            ));
        }
    }
    let second_binding = match store
        .claim_source_media_session(
            &second,
            &observation(&client, &credential, local_raft_id).await,
        )
        .await
        .expect("Source candidate fixture operation")
    {
        SourceClaimOutcome::InFlight(binding) => binding,
        _ => panic!("exact replay precedes full Source cap"),
    };
    // Assignment consumes no additional Source slot and uses the current
    // stored credential after a benign rotation, rather than the old token.
    client
        .execute(
            "UPDATE sharing_exports SET token_hash=$1 WHERE id=$2",
            hiqlite::params!("f".repeat(64), grant.to_string()),
        )
        .await
        .expect("rotate current fixture credential");
    let local = observation(&client, &credential, local_raft_id).await;
    let (first_assignment, retry_assignment) = tokio::join!(
        store.assign_source_dispatch(&second_binding, &credential, &local),
        store.assign_source_dispatch(&second_binding, &credential, &local)
    );
    for assignment in [first_assignment, retry_assignment] {
        let assignment = assignment
            .expect("atomic assignment")
            .expect("same actual local worker");
        assert_eq!(assignment.owner_node_id(), owner_node_id);
        assert_eq!(assignment.dispatch_generation(), 1);
        assert_eq!(
            assignment.binding().incarnation_id(),
            second_binding.incarnation_id()
        );
    }
    let other_worker =
        observe_source_admission_members_for_contract(&client, other_raft_id, &credential)
            .await
            .expect("second worker full floor")
            .expect("second actual voter");
    assert!(store
        .assign_source_dispatch(
            &second_binding,
            &credential,
            &SourceAuthority::Replicated(other_worker),
        )
        .await
        .expect("foreign worker refusal")
        .is_none());
    assert_eq!(
        store
            .release_source_never_dispatched(&second_binding)
            .await
            .expect("assigned release refusal"),
        SourceReleaseOutcome::Refused
    );
    let rows=client.query_consistent_map::<SchemaText,_>("SELECT CAST(count(*) AS TEXT) AS value FROM sharing_source_session_bindings WHERE reservation_state='held'",hiqlite::params!()).await.expect("capacity retained after assignment");
    assert_eq!(rows[0].value, "8");
    let assignment = store
        .assign_source_dispatch(
            &second_binding,
            &credential,
            &observation(&client, &credential, local_raft_id).await,
        )
        .await
        .expect("activation assignment")
        .expect("same owned worker");
    let SourceWriteAuthorityRead::Ready(authority) = store
        .prepare_source_activation_authority(
            &assignment,
            &credential,
            &observation(&client, &credential, local_raft_id).await,
        )
        .await
        .expect("fresh activation witness")
    else {
        panic!("current activation authority")
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_millis() as i64;
    let mut activation = MediaSessionActivation {
        incarnation_id: second_binding.incarnation_id().to_string(),
        session_id: Uuid::new_v4().to_string(),
        principal: second_binding.principal().clone(),
        playback_id: "p-second".into(),
        recovery_epoch: String::new(),
        expected_predecessor_incarnation_id: None,
        fence_predecessor: true,
        request_id: Some("second".into()),
        request_fingerprint: "d".repeat(64),
        owner_node_id: owner_node_id.clone(),
        recipe_json: "{}".into(),
        response_json: "{}".into(),
        publication_ready_at_ms: MEDIA_SESSION_PUBLICATION_BLOCKED,
        media_origin_ms: 0,
        now_ms: now,
        lease_expires_at_ms: now + 60000,
        expected_desired_revision: None,
    };
    let foreign_lease = format!("session:{}", second_binding.incarnation_id());
    client.execute("INSERT INTO job_leases(resource,owner_node_id,fence,revision,expires_at_ms,updated_at_ms) VALUES($1,'foreign-worker',1,1,$2,$3)",hiqlite::params!(foreign_lease.clone(),now+90000,now)).await.expect("foreign retained lease");
    client.execute("INSERT INTO cache_consumer_pins(storage_id,recipe_hash,generation_id,consumer_kind,consumer_id,consumer_epoch,expires_at_ms) VALUES('foreign','foreign','foreign','media_session',$1,1,1)",hiqlite::params!(second_binding.incarnation_id().to_string())).await.expect("foreign retained pin");
    assert!(store
        .activate_source_media_session(&authority, &activation)
        .await
        .expect("foreign resources refuse activation")
        .is_none());
    assert!(matches!(
        store
            .prepare_source_activation_authority(
                &assignment,
                &credential,
                &observation(&client, &credential, local_raft_id).await
            )
            .await
            .expect("foreign actor lineage refuses mint"),
        SourceWriteAuthorityRead::Unavailable
    ));
    let rows = client
        .query_consistent_map::<SchemaText, _>(
            "SELECT CAST(expires_at_ms AS TEXT) AS value FROM job_leases WHERE resource=$1",
            hiqlite::params!(foreign_lease.clone()),
        )
        .await
        .expect("foreign lease preserved");
    assert_eq!(rows[0].value, (now + 90000).to_string());
    let rows = client
        .query_consistent_map::<SchemaText, _>(
            "SELECT CAST(count(*) AS TEXT) AS value FROM cache_consumer_pins WHERE consumer_id=$1",
            hiqlite::params!(second_binding.incarnation_id().to_string()),
        )
        .await
        .expect("foreign pin preserved");
    assert_eq!(rows[0].value, "1");
    client
        .execute(
            "DELETE FROM job_leases WHERE resource=$1",
            hiqlite::params!(foreign_lease),
        )
        .await
        .expect("remove only injected fixture lease");
    client
        .execute(
            "DELETE FROM cache_consumer_pins WHERE consumer_id=$1",
            hiqlite::params!(second_binding.incarnation_id().to_string()),
        )
        .await
        .expect("remove only injected fixture pin");
    let (reached, release) =
        HiqliteAuthStore::validation_pause_next_activation_after_pointer_read();
    let refused = {
        let pending = store.activate_source_media_session(&authority, &activation);
        tokio::pin!(pending);
        tokio::select! {
            result = &mut pending => panic!("activation completed before race: {}",result.is_ok()),
            result = reached => result.expect("actual pointer read pause"),
        }
        exec(
            &client,
            "UPDATE settings SET value='false' WHERE key='sharing_enabled'",
        )
        .await;
        release.send(()).expect("release activation race");
        pending.await.expect("typed authority refusal")
    };
    assert!(refused.is_none());
    for table in ["media_sessions", "media_playback_pointers", "job_leases"] {
        let rows = client
            .query_consistent_map::<SchemaText, _>(
                format!("SELECT CAST(count(*) AS TEXT) AS value FROM {table}"),
                hiqlite::params!(),
            )
            .await
            .expect("rollback resource census");
        assert_eq!(rows[0].value, "0", "no authority extension in {table}");
    }
    exec(
        &client,
        "UPDATE settings SET value='true' WHERE key='sharing_enabled'",
    )
    .await;
    let SourceWriteAuthorityRead::Ready(authority) = store
        .prepare_source_activation_authority(
            &assignment,
            &credential,
            &observation(&client, &credential, local_raft_id).await,
        )
        .await
        .expect("fresh retry authority")
    else {
        panic!("retry authority")
    };
    activation.now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_millis() as i64;
    activation.lease_expires_at_ms = activation.now_ms + 60000;
    let mut foreign = activation.clone();
    foreign.principal =
        PlaybackPrincipal::sharing(grant, &"e".repeat(64)).expect("different viewer");
    assert!(store
        .activate_source_media_session(&authority, &foreign)
        .await
        .expect("foreign proof refusal")
        .is_none());
    // A leader stall loses the answer of a committed activation: the caller
    // must see an exact commit-unknown, never a generic database error.
    HiqliteAuthStore::validation_lose_source_activation_answer("second");
    let unknown = store
        .activate_source_media_session(&authority, &activation)
        .await
        .expect_err("committed activation answered with the consensus timeout");
    assert!(
        unknown.is_commit_unknown(),
        "an ambiguous activation must stay recognisably commit-unknown: {unknown}"
    );
    // The owner resolves it by replaying the exact identity under authority
    // re-derived from a current observation, with its own new time and lease:
    // the replay reads back the route the lost answer committed.
    let SourceWriteAuthorityRead::Ready(authority) = store
        .prepare_source_activation_authority(
            &assignment,
            &credential,
            &observation(&client, &credential, local_raft_id).await,
        )
        .await
        .expect("re-derived activation authority")
    else {
        panic!("current authority after a commit-unknown activation")
    };
    let committed_lease = activation.lease_expires_at_ms;
    let mut replayed = activation.clone();
    replayed.now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_millis() as i64;
    replayed.lease_expires_at_ms = replayed.now_ms + 60000;
    let route = store
        .activate_source_media_session(&authority, &replayed)
        .await
        .expect("guarded exact replay after a commit-unknown activation")
        .expect("the committed first Source start")
        .route;
    assert_eq!(
        route.lease_expires_at_ms, committed_lease,
        "the replay reads back the committed route; it writes no second activation"
    );
    for table in ["media_sessions", "media_playback_pointers"] {
        let rows = client
            .query_consistent_map::<SchemaText, _>(
                format!("SELECT CAST(count(*) AS TEXT) AS value FROM {table}"),
                hiqlite::params!(),
            )
            .await
            .expect("activation census");
        assert_eq!(rows[0].value, "1", "one committed activation in {table}");
    }
    assert_eq!(route.principal, activation.principal);
    assert_eq!(route.session_id, activation.session_id);
    assert_eq!(route.owner_node_id, owner_node_id);
    assert_eq!(
        route.publication_ready_at_ms,
        MEDIA_SESSION_PUBLICATION_BLOCKED
    );
    let replay = store
        .activate_source_media_session(&authority, &activation)
        .await
        .expect("exact activation replay")
        .expect("same retained route");
    assert_eq!(replay.route.session_id, route.session_id);
    let rows=client.query_consistent_map::<SchemaText,_>("SELECT CAST(count(*) AS TEXT) AS value FROM sharing_source_session_bindings WHERE reservation_state='held'",hiqlite::params!()).await.expect("physical obligations retained");
    assert_eq!(rows[0].value, "8");
    assert!(matches!(
        store
            .prepare_source_owned_route_authority(
                &assignment,
                &credential,
                &observation(&client, &credential, local_raft_id).await
            )
            .await
            .expect("unresolved owned refusal"),
        SourceOwnedRouteAuthorityRead::Unavailable(
            plurx_core::sharing_source_sessions::SourceRouteUnavailable::NotPublished
        )
    ));
    // Actual coupled Store publication; this installed SQL receipt does not
    // allocate a producer or qualify physical readiness.
    let SourcePublicationAuthorityRead::Ready(publication) = store
        .prepare_source_publication_authority(
            &assignment,
            &credential,
            &observation(&client, &credential, local_raft_id).await,
        )
        .await
        .expect("actual voter publication permission")
    else {
        panic!("pending permission")
    };
    exec(
        &client,
        "UPDATE settings SET value='false' WHERE key='sharing_enabled'",
    )
    .await;
    assert!(store
        .complete_source_media_session_publication(&publication)
        .await
        .expect("same-write off refusal")
        .is_none());
    exec(
        &client,
        "UPDATE settings SET value='true' WHERE key='sharing_enabled'",
    )
    .await;
    exec(&client,"CREATE TRIGGER source_publication_ignore BEFORE UPDATE OF start_resolved_at_ms ON sharing_source_session_bindings BEGIN SELECT RAISE(IGNORE); END").await;
    assert!(store
        .complete_source_media_session_publication(&publication)
        .await
        .expect("postcondition rollback")
        .is_none());
    assert_eq!(
        store
            .media_session_route_by_incarnation(&activation.incarnation_id)
            .await
            .expect("rollback route")
            .expect("route")
            .publication_ready_at_ms,
        MEDIA_SESSION_PUBLICATION_BLOCKED
    );
    exec(&client, "DROP TRIGGER source_publication_ignore").await;
    let published = store
        .complete_source_media_session_publication(&publication)
        .await
        .expect("coupled publication")
        .expect("published route");
    assert_eq!(published.publication_ready_at_ms, 0);
    assert_eq!(published.session_id, activation.session_id);
    assert!(matches!(
        store
            .claim_source_media_session(
                &second,
                &observation(&client, &credential, local_raft_id).await
            )
            .await
            .expect("old rotated peer credential refuses"),
        SourceClaimOutcome::Unavailable
    ));
    let current_replay =
        intent_hash(&store, grant, &credential, &key, "second", "f".repeat(64)).await;
    assert!(
        matches!(store.claim_source_media_session(&current_replay,&observation(&client, &credential, local_raft_id).await).await.expect("ready-zero replay before full Source cap"),SourceClaimOutcome::Resolved{binding,..} if binding.same_identity(&second_binding))
    );
    let SourcePublicationAuthorityRead::Ready(publication_replay) = store
        .prepare_source_publication_authority(
            &assignment,
            &credential,
            &observation(&client, &credential, local_raft_id).await,
        )
        .await
        .expect("exact publication permission")
    else {
        panic!("published permission")
    };
    assert_eq!(
        store
            .complete_source_media_session_publication(&publication_replay)
            .await
            .expect("exact published replay")
            .expect("same route")
            .session_id,
        published.session_id
    );
    let SourceOwnedRouteAuthorityRead::Ready(owned) = store
        .prepare_source_owned_route_authority(
            &assignment,
            &credential,
            &observation(&client, &credential, local_raft_id).await,
        )
        .await
        .expect("actual voter owned witness")
    else {
        panic!("resolved owned witness")
    };
    let renewal = MediaSessionRenewal {
        incarnation_id: activation.incarnation_id.clone(),
        owner_epoch: 1,
        produced_playable_through_ms: 1000,
        fetched_through_ms: 500,
        media_sequence: 1,
    };
    let at = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_millis() as i64;
    let expiry = route.lease_expires_at_ms + 60000;
    assert!(store
        .renew_media_sessions(&owner_node_id, std::slice::from_ref(&renewal), at, expiry)
        .await
        .expect("ordinary Shared refuses")
        .is_empty());
    exec(
        &client,
        "UPDATE settings SET value='false' WHERE key='sharing_enabled'",
    )
    .await;
    assert!(store
        .renew_source_media_session(&owned, &renewal, at, expiry)
        .await
        .expect("same-write off race")
        .is_none());
    assert_eq!(
        store
            .media_session_route_by_incarnation(&activation.incarnation_id)
            .await
            .expect("route")
            .expect("retained")
            .lease_expires_at_ms,
        route.lease_expires_at_ms
    );
    exec(
        &client,
        "UPDATE settings SET value='true' WHERE key='sharing_enabled'",
    )
    .await;
    let renewed = store
        .renew_source_media_session(&owned, &renewal, at, expiry)
        .await
        .expect("actual voter guarded renewal")
        .expect("same route");
    assert_eq!(renewed.lease_expires_at_ms, expiry);
    assert_eq!(renewed.produced_playable_through_ms, 1000);
    assert!(store
        .renew_source_media_session(&owned, &renewal, at, expiry + 60000)
        .await
        .expect("stale revision refused")
        .is_none());
    assert!(matches!(
        store
            .prepare_source_owned_route_authority(
                &assignment,
                &credential,
                &observation(&client, &credential, local_raft_id).await
            )
            .await
            .expect("refreshed owned witness"),
        SourceOwnedRouteAuthorityRead::Ready(_)
    ));
    let rows=client.query_consistent_map::<SchemaText,_>("SELECT CAST(count(*) AS TEXT) AS value FROM sharing_source_session_bindings WHERE reservation_state='held'",hiqlite::params!()).await.expect("renewal retains physical obligations");
    assert_eq!(rows[0].value, "8");
    assert_eq!(
        store
            .settle_source_assigned_without_activation(&assignment)
            .await
            .expect("live route cannot settle"),
        SourceReleaseOutcome::Refused
    );
    let no_spawn = store
        .assign_source_dispatch(
            &third_binding,
            &credential,
            &observation(&client, &credential, local_raft_id).await,
        )
        .await
        .expect("actual assigned no-spawn worker")
        .expect("assigned");
    exec(
        &client,
        "UPDATE settings SET value='false' WHERE key='sharing_enabled'",
    )
    .await;
    assert_eq!(
        store
            .settle_source_assigned_without_activation(&no_spawn)
            .await
            .expect("unsealed custody refuses"),
        SourceReleaseOutcome::Refused
    );
    seal_owned_empty_ingress(&store, &no_spawn).await;
    exec(&client,"CREATE TRIGGER source_no_spawn_ignore BEFORE UPDATE OF state ON media_session_requests WHEN NEW.state='failed' BEGIN SELECT RAISE(IGNORE); END").await;
    assert_eq!(
        store
            .settle_source_assigned_without_activation(&no_spawn)
            .await
            .expect("rollback missing request settlement"),
        SourceReleaseOutcome::Refused
    );
    exec(&client, "DROP TRIGGER source_no_spawn_ignore").await;
    assert_eq!(
        store
            .settle_source_assigned_without_activation(&no_spawn)
            .await
            .expect("owned SQL no-spawn accounting"),
        SourceReleaseOutcome::Released
    );
    assert_eq!(
        store
            .settle_source_assigned_without_activation(&no_spawn)
            .await
            .expect("exact no-spawn replay"),
        SourceReleaseOutcome::ExactReplay
    );
    let rows=client.query_consistent_map::<SchemaText,_>("SELECT CAST(count(*) AS TEXT) AS value FROM sharing_source_session_bindings WHERE reservation_state='held'",hiqlite::params!()).await.expect("only settled obligation released");
    assert_eq!(rows[0].value, "7");
    seal_owned_empty_ingress(&store, &assignment).await;
    assert_eq!(
        store
            .settle_source_terminal_worker(&assignment, &renewed)
            .await
            .expect("active worker SQL cannot settle"),
        SourceReleaseOutcome::Refused
    );
    let terminal = store
        .end_media_session_if_owner(&plurx_core::domain::MediaSessionEnd {
            incarnation_id: renewed.incarnation_id.clone(),
            session_id: renewed.session_id.clone(),
            expected_owner_node_id: renewed.owner_node_id.clone(),
            expected_owner_epoch: renewed.owner_epoch,
            expected_lease_expires_at_ms: renewed.lease_expires_at_ms,
            terminal_reason: "deleted".into(),
            now_ms: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock")
                .as_millis() as i64,
        })
        .await
        .expect("exact existing lifecycle End")
        .expect("retained ended route");
    client
        .execute(
            "UPDATE sharing_exports SET state='revoked' WHERE id=$1",
            hiqlite::params!(grant.to_string()),
        )
        .await
        .expect("revoked cleanup");
    client.execute("INSERT INTO cache_consumer_pins(storage_id,recipe_hash,generation_id,consumer_kind,consumer_id,consumer_epoch,expires_at_ms) VALUES('terminal-foreign','foreign','foreign','media_session',$1,2,0)",hiqlite::params!(terminal.incarnation_id.clone())).await.expect("foreign terminal pin");
    assert_eq!(
        store
            .settle_source_terminal_worker(&assignment, &terminal)
            .await
            .expect("foreign pin preserved"),
        SourceReleaseOutcome::Refused
    );
    exec(
        &client,
        "DELETE FROM cache_consumer_pins WHERE storage_id='terminal-foreign'",
    )
    .await;
    exec(&client,"CREATE TRIGGER source_terminal_ignore BEFORE UPDATE OF updated_at_ms ON media_session_requests BEGIN SELECT RAISE(IGNORE); END").await;
    assert_eq!(
        store
            .settle_source_terminal_worker(&assignment, &terminal)
            .await
            .expect("terminal accounting rollback"),
        SourceReleaseOutcome::Refused
    );
    let rows = client
        .query_consistent_map::<SchemaText, _>(
            "SELECT CAST(count(*) AS TEXT) AS value FROM job_leases WHERE resource='session:'||$1",
            hiqlite::params!(terminal.incarnation_id.clone()),
        )
        .await
        .expect("lease removal rolled back");
    assert_eq!(rows[0].value, "1");
    exec(&client, "DROP TRIGGER source_terminal_ignore").await;
    assert_eq!(
        store
            .settle_source_terminal_worker(&assignment, &terminal)
            .await
            .expect("owned SQL terminal accounting"),
        SourceReleaseOutcome::Released
    );
    assert_eq!(
        store
            .settle_source_terminal_worker(&assignment, &terminal)
            .await
            .expect("exact terminal accounting replay"),
        SourceReleaseOutcome::ExactReplay
    );
    let rows=client.query_consistent_map::<SchemaText,_>("SELECT CAST(count(*) AS TEXT) AS value FROM sharing_source_session_bindings WHERE reservation_state='held'",hiqlite::params!()).await.expect("other grants retained");
    assert_eq!(rows[0].value, "6");
    let replacement = Uuid::new_v4();
    cluster.publish_metadata_ingress_boot(replacement).await;
    let proof = observation(&client, &credential, local_raft_id).await;
    let incarnation = assignment.binding().incarnation_id();
    let replay = store
        .superseded_source_incarnations(
            &owner_node_id,
            replacement,
            Some(incarnation),
            None,
            &proof,
            1,
        )
        .await
        .expect("exact released incarnation after real replicated boot change");
    let [found] = replay.as_slice() else {
        panic!("superseded receipt appears only for exact owner")
    };
    assert_eq!(found.dead_boot(), boot);
    assert_eq!(
        found.assignment().custody_identity(),
        assignment.custody_identity()
    );
    assert!(found.credential_matches(&"f".repeat(64)));
    assert!(found.released());
    assert!(store
        .superseded_source_incarnations(&owner_node_id, boot, Some(incarnation), None, &proof, 1)
        .await
        .expect("unpublished current boot")
        .is_empty());
    assert!(store
        .superseded_source_incarnations(&owner_node_id, replacement, None, None, &proof, 64)
        .await
        .expect("maintenance scans only held dispatches")
        .iter()
        .all(|row| row.assignment().binding().incarnation_id() != incarnation));
    // Days pass. Maintenance deletes the rows of released bindings only: a
    // held one still needs its request to release. The binding keeps
    // answering for a released request that has none.
    let retained = || async {
        client
            .query_consistent_map::<SchemaText, _>(
                "SELECT (SELECT count(*) FROM media_session_requests r JOIN sharing_source_session_bindings b ON b.incarnation_id=r.incarnation_id WHERE b.reservation_state='held')||'/'||(SELECT count(*) FROM media_session_requests r JOIN sharing_source_session_bindings b ON b.incarnation_id=r.incarnation_id WHERE b.reservation_state='released') AS value",
                hiqlite::params!(),
            )
            .await
            .expect("retained requests")[0]
            .value
            .clone()
    };
    let before = retained().await;
    assert!(
        before.starts_with("6/") && !before.ends_with("/0"),
        "{before}"
    );
    let days_later = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_millis() as i64
        + 3 * 24 * 60 * 60 * 1000;
    store
        .maintain_media_sessions(days_later)
        .await
        .expect("replicated maintenance");
    assert_eq!(retained().await, "6/0");
    let binding = no_spawn.binding();
    let route = store
        .lookup_source_ingress_route(
            &"f".repeat(64),
            &"c".repeat(64),
            binding.request_id(),
            binding.source_server_id(),
            binding.catalogue_epoch(),
            binding.library_id().as_str(),
            binding.item_id().as_str(),
            binding.file_id().as_str(),
            binding.file_revision().as_str(),
        )
        .await
        .expect("late End route")
        .expect("the binding answers");
    assert!(route.released);
    assert_eq!(route.incarnation_id, binding.incarnation_id());
    assert_eq!(route.owner_identity, no_spawn.custody_identity());
}
