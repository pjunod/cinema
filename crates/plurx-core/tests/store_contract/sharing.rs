use super::*;
use plurx_core::{secrets::SharingSecretPurpose, sharing::*};
use uuid::Uuid;
fn hash(n: u8) -> String {
    format!("{n:02x}").repeat(32)
}
async fn library(store: &dyn Store, name: &str) -> i64 {
    store
        .create_library(&NewLibrary {
            name: name.into(),
            kind: LibraryKind::Movies,
            paths: vec![PathBuf::from("/synthetic")],
            anime: false,
        })
        .await
        .expect("synthetic sharing fixture")
        .id
}
async fn invitation(store: &dyn Store, libs: Vec<i64>, expires: i64) -> InvitationRecord {
    let i = InvitationRecord {
        id: Uuid::new_v4(),
        token_hash: hash(1),
        library_ids: libs,
        created_at_ms: 1000,
        expires_at_ms: expires,
    };
    assert_eq!(
        store
            .create_share_invitation(i.clone())
            .await
            .expect("synthetic sharing fixture"),
        MutationOutcome::Applied
    );
    i
}
fn claim(i: &InvitationRecord) -> ShareClaim {
    ShareClaim {
        invitation_id: i.id,
        invitation_hash: i.token_hash.clone(),
        claim_id: Uuid::new_v4(),
        grant_id: Uuid::new_v4(),
        recipient_server_id: Uuid::new_v4(),
        recipient_name: "Synthetic Cinema".into(),
        credential_hash: hash(2),
        now_ms: 1001,
    }
}
#[tokio::test]
async fn sharing_claim_race_replay_expiry_and_pending_authority() {
    for_each_backend(|s, b| async move {
        let l = library(s.as_ref(), "Sharing movies").await;
        let i = invitation(s.as_ref(), vec![l], 2000).await;
        let first = claim(&i);
        let mut second = first.clone();
        second.claim_id = Uuid::new_v4();
        second.grant_id = Uuid::new_v4();
        second.credential_hash = hash(3);
        let (a, c) = tokio::join!(s.claim_share(first.clone()), s.claim_share(second.clone()));
        let (winner, loser, created) = match (
            a.expect("synthetic sharing fixture"),
            c.expect("synthetic sharing fixture"),
        ) {
            (ClaimOutcome::Created(g), ClaimOutcome::Consumed) => (first, second, g),
            (ClaimOutcome::Consumed, ClaimOutcome::Created(g)) => (second, first, g),
            other => panic!("{b}: {other:?}"),
        };
        assert_eq!(
            s.authorize_share(&winner.credential_hash, None, 1002)
                .await
                .expect("synthetic sharing fixture"),
            Authorization::Pending
        );
        assert_eq!(
            s.authorize_share(&winner.credential_hash, Some(l), 1002)
                .await
                .expect("synthetic sharing fixture"),
            Authorization::Denied
        );
        let mut retry = winner.clone();
        retry.now_ms = 3000;
        assert_eq!(
            s.claim_share(retry)
                .await
                .expect("synthetic sharing fixture"),
            ClaimOutcome::Replay(created.clone()),
            "{b}"
        );
        assert_eq!(
            s.claim_share(loser)
                .await
                .expect("synthetic sharing fixture"),
            ClaimOutcome::Consumed
        );
        assert_eq!(
            s.approve_share(created.id, 1, 3000)
                .await
                .expect("synthetic sharing fixture"),
            MutationOutcome::Applied
        );
        assert!(matches!(
            s.authorize_share(&winner.credential_hash, Some(l), 3001)
                .await
                .expect("synthetic sharing fixture"),
            Authorization::Allowed(_)
        ));
        assert_eq!(
            s.authorize_share(&winner.credential_hash, Some(l + 999), 3001)
                .await
                .expect("synthetic sharing fixture"),
            Authorization::Denied
        );
    })
    .await;
}
#[tokio::test]
async fn sharing_rotation_loss_scope_and_library_deletion_preserve_authority() {
    for_each_backend(|s, b| async move {
        let l = library(s.as_ref(), "Sharing movies").await;
        let next = library(s.as_ref(), "Sharing more").await;
        let i = invitation(s.as_ref(), vec![l], 2000).await;
        let c = claim(&i);
        let g = match s
            .claim_share(c.clone())
            .await
            .expect("synthetic sharing fixture")
        {
            ClaimOutcome::Created(g) => g,
            _ => panic!("claim"),
        };
        assert_eq!(
            s.approve_share(g.id, 1, 1002)
                .await
                .expect("synthetic sharing fixture"),
            MutationOutcome::Applied
        );
        let request = Uuid::new_v4();
        let new = hash(9);
        assert_eq!(
            s.rotate_share(g.id, request, &c.credential_hash, &new, 1003)
                .await
                .expect("synthetic sharing fixture"),
            MutationOutcome::Applied
        );
        assert_eq!(
            s.rotate_share(g.id, request, &c.credential_hash, &new, 1004)
                .await
                .expect("synthetic sharing fixture"),
            MutationOutcome::Applied,
            "{b}: exact response-loss replay"
        );
        assert!(s
            .share_rotation_status(g.id, request, &c.credential_hash, 1004)
            .await
            .expect("synthetic sharing fixture"));
        assert_eq!(
            s.authorize_share(&c.credential_hash, Some(l), 1004)
                .await
                .expect("synthetic sharing fixture"),
            Authorization::Denied
        );
        assert_eq!(
            s.rotate_share(g.id, Uuid::new_v4(), &new, &hash(10), 1004)
                .await
                .expect("synthetic sharing fixture"),
            MutationOutcome::Conflict
        );
        assert_eq!(
            s.share_scope(g.id, 3, vec![l, next], 1005)
                .await
                .expect("synthetic sharing fixture"),
            MutationOutcome::Applied
        );
        let expanded = match s
            .authorize_share(&new, Some(l), 1006)
            .await
            .expect("synthetic sharing fixture")
        {
            Authorization::Allowed(g) => g,
            _ => panic!("expanded"),
        };
        assert_eq!(
            expanded.scope_generation, 1,
            "{b}: rotation/expansion must not retire playback"
        );
        assert_eq!(
            s.share_scope(g.id, 3, vec![next], 1006)
                .await
                .expect("synthetic sharing fixture"),
            MutationOutcome::Conflict
        );
        assert_eq!(
            s.share_scope(g.id, 4, vec![next], 1007)
                .await
                .expect("synthetic sharing fixture"),
            MutationOutcome::Applied
        );
        assert_eq!(
            s.authorize_share(&new, Some(l), 1008)
                .await
                .expect("synthetic sharing fixture"),
            Authorization::Denied
        );
        let mut replay = c.clone();
        replay.now_ms = 1008;
        assert!(matches!(
            s.claim_share(replay)
                .await
                .expect("post-approval invitation replay"),
            ClaimOutcome::Replay(_)
        ));
        assert_eq!(
            s.authorize_share(&new, Some(l), 1008)
                .await
                .expect("narrowed scope remains denied"),
            Authorization::Denied,
            "{b}: claim replay must not reintroduce invitation libraries after approval"
        );
        assert_eq!(
            s.authorize_share(&new, Some(-1), 1008)
                .await
                .expect("negative library rejected"),
            Authorization::Denied
        );
        assert!(
            s.delete_library(next)
                .await
                .expect("synthetic sharing fixture"),
            "{b}: authorized deletion must advance authority before removing links"
        );
        assert_eq!(
            s.authorize_share(&new, Some(next), 1009)
                .await
                .expect("synthetic sharing fixture"),
            Authorization::Denied
        );
        let current = match s
            .authorize_share(&new, None, 1009)
            .await
            .expect("synthetic sharing fixture")
        {
            Authorization::Allowed(g) => g,
            _ => panic!("state"),
        };
        assert_eq!(current.scope_generation, 3);
        assert_eq!(current.mutation_generation, 6);
        assert_eq!(
            s.share_scope(g.id, 6, vec![], 1010)
                .await
                .expect("unchanged empty scope"),
            MutationOutcome::Applied
        );
        let unchanged = match s
            .authorize_share(&new, None, 1010)
            .await
            .expect("status after unchanged scope")
        {
            Authorization::Allowed(g) => g,
            _ => panic!("unchanged active grant"),
        };
        assert_eq!(unchanged.scope_generation, current.scope_generation);
        assert_eq!(
            unchanged.catalogue_generation, current.catalogue_generation,
            "{b}: unchanged scope must not invalidate catalogue cursors"
        );
        assert_eq!(unchanged.mutation_generation, 7);
        s.revoke_share(g.id, 1010)
            .await
            .expect("synthetic sharing fixture");
        s.revoke_share(g.id, 1011)
            .await
            .expect("synthetic sharing fixture");
        assert_eq!(
            s.authorize_share(&new, None, 1012)
                .await
                .expect("synthetic sharing fixture"),
            Authorization::Denied
        );
        assert!(!s
            .share_rotation_status(g.id, request, &new, 1012)
            .await
            .expect("synthetic sharing fixture"));
    })
    .await;
}
#[tokio::test]
async fn sharing_import_assignment_cas_and_user_lifetime() {
    for_each_backend(|s, b| async move {
        let identity = s
            .sharing_identity(1000)
            .await
            .expect("synthetic sharing fixture");
        assert_eq!(
            s.sharing_identity(2000)
                .await
                .expect("synthetic sharing fixture"),
            identity
        );
        let dir = tempfile::tempdir().expect("synthetic sharing fixture");
        let key =
            plurx_core::secrets::open_credential_key(&dir.path().join("key"), &Default::default())
                .expect("synthetic sharing fixture");
        let import = Uuid::new_v4();
        let source = SharingIdentity {
            server_id: Uuid::new_v4(),
            catalogue_epoch: Uuid::new_v4(),
            created_at_ms: 1000,
        };
        let i = NewImport {
            id: import,
            source: source.clone(),
            source_name: "Synthetic source".into(),
            claim_id: Uuid::new_v4(),
            credential: key
                .seal_sharing(
                    SharingSecretPurpose::Credential,
                    identity.server_id,
                    import,
                    "synthetic-credential",
                )
                .expect("synthetic sharing fixture"),
            claim_secret: key
                .seal_sharing(
                    SharingSecretPurpose::Claim,
                    identity.server_id,
                    import,
                    "synthetic-invitation",
                )
                .expect("synthetic sharing fixture"),
            endpoints: vec![Endpoint {
                ipv4: "100.101.102.103"
                    .parse()
                    .expect("synthetic sharing fixture"),
                ipv6: None,
                ts_fqdn: "source.example.ts.net".into(),
                port: 32443,
                spki_sha256: hash(7),
            }],
            now_ms: 1000,
        };
        assert_eq!(
            s.create_share_import(i.clone())
                .await
                .expect("synthetic sharing fixture"),
            ImportOutcome::Created
        );
        let mut duplicate = i;
        duplicate.id = Uuid::new_v4();
        duplicate.claim_id = Uuid::new_v4();
        assert_eq!(
            s.create_share_import(duplicate)
                .await
                .expect("synthetic sharing fixture"),
            ImportOutcome::AlreadyImported(import)
        );
        assert_eq!(
            s.sharing_sealed_census()
                .await
                .expect("synthetic sharing fixture")
                .sealed_rows(),
            1,
            "{b}"
        );
        let user = s
            .create_user("shared-viewer", "synthetic-password-hash", false)
            .await
            .expect("synthetic sharing fixture");
        let library = SourceId::parse("9007199254740993").expect("synthetic sharing fixture");
        assert!(s
            .authorize_share_viewer(import, library.clone(), user.id)
            .await
            .expect("synthetic sharing fixture")
            .is_none());
        s.settle_share_claim(import, Uuid::new_v4(), true, 1002)
            .await
            .expect("synthetic sharing fixture");
        let rotation = ImportRotation {
            import_id: import,
            request_id: Uuid::new_v4(),
            credential: key
                .seal_sharing(
                    SharingSecretPurpose::Rotation,
                    identity.server_id,
                    import,
                    "synthetic-rotated",
                )
                .expect("seal rotation"),
            lifecycle_generation: 1,
            now_ms: 1002,
        };
        assert_eq!(
            s.begin_share_import_rotation(rotation.clone())
                .await
                .expect("begin"),
            MutationOutcome::Applied
        );
        assert_eq!(
            s.begin_share_import_rotation(rotation.clone())
                .await
                .expect("retry"),
            MutationOutcome::Applied
        );
        let mut competing = rotation.clone();
        competing.request_id = Uuid::new_v4();
        assert_eq!(
            s.begin_share_import_rotation(competing)
                .await
                .expect("competing rotation"),
            MutationOutcome::Conflict
        );
        assert_eq!(
            s.sharing_sealed_census()
                .await
                .expect("pending census")
                .sealed_rows(),
            2
        );
        assert_eq!(
            s.commit_share_import_rotation(
                import,
                rotation.request_id,
                1,
                2,
                key.seal_sharing(
                    SharingSecretPurpose::Credential,
                    identity.server_id,
                    import,
                    "synthetic-rotated"
                )
                .expect("seal confirmed credential"),
                1003
            )
            .await
            .expect("confirm"),
            MutationOutcome::Applied
        );
        assert_eq!(
            s.commit_share_import_rotation(
                import,
                rotation.request_id,
                1,
                2,
                key.seal_sharing(
                    SharingSecretPurpose::Credential,
                    identity.server_id,
                    import,
                    "synthetic-rotated"
                )
                .expect("seal confirmed credential"),
                1004
            )
            .await
            .expect("confirm retry"),
            MutationOutcome::Applied
        );
        assert_eq!(
            s.sharing_sealed_census()
                .await
                .expect("committed census")
                .sealed_rows(),
            1
        );
        let assignments = vec![Assignment {
            library_id: library.clone(),
            user_id: user.id,
        }];
        assert_eq!(
            s.assign_share_viewers(import, 1, assignments.clone(), 1003)
                .await
                .expect("synthetic sharing fixture"),
            MutationOutcome::Applied
        );
        let snapshot = s
            .sharing_import_assignments(import)
            .await
            .expect("complete assignments")
            .expect("import");
        assert_eq!(snapshot.import_id, import);
        assert_eq!(snapshot.server_id, source.server_id);
        assert_eq!(snapshot.catalogue_epoch, source.catalogue_epoch);
        assert_eq!(snapshot.lifecycle_generation, 1);
        assert_eq!(snapshot.expected_assignment_generation, 2);
        assert_eq!(snapshot.state, "active");
        assert_eq!(
            snapshot.assignments,
            vec![ImportAssignmentGroup {
                library_id: library.clone(),
                user_ids: vec![user.id]
            }]
        );
        assert!(s
            .sharing_import_assignments(Uuid::new_v4())
            .await
            .expect("missing snapshot")
            .is_none());
        let original = s
            .authorize_share_viewer(import, library.clone(), user.id)
            .await
            .expect("synthetic sharing fixture")
            .expect("synthetic sharing fixture");
        assert_eq!(
            s.assign_share_viewers(import, 1, vec![], 1004)
                .await
                .expect("synthetic sharing fixture"),
            MutationOutcome::Conflict
        );
        assert_eq!(
            s.assign_share_viewers(import, 2, vec![], 1004)
                .await
                .expect("synthetic sharing fixture"),
            MutationOutcome::Applied
        );
        assert!(s
            .authorize_share_viewer(import, library.clone(), user.id)
            .await
            .expect("synthetic sharing fixture")
            .is_none());
        let empty = s
            .sharing_import_assignments(import)
            .await
            .expect("empty snapshot")
            .expect("existing import");
        assert_eq!(empty.expected_assignment_generation, 3);
        assert!(empty.assignments.is_empty());
        s.assign_share_viewers(import, 3, assignments, 1005)
            .await
            .expect("synthetic sharing fixture");
        assert_eq!(
            s.authorize_share_viewer(import, library.clone(), user.id)
                .await
                .expect("synthetic sharing fixture"),
            Some(original)
        );
        s.delete_user(user.id)
            .await
            .expect("synthetic sharing fixture");
        assert!(s
            .authorize_share_viewer(import, library.clone(), user.id)
            .await
            .expect("synthetic sharing fixture")
            .is_none());
        let recreated = s
            .create_user("shared-viewer", "synthetic-password-hash", false)
            .await
            .expect("synthetic sharing fixture");
        assert!(s
            .authorize_share_viewer(import, library.clone(), recreated.id)
            .await
            .expect("synthetic sharing fixture")
            .is_none());
        s.disable_share_import(import, 1007)
            .await
            .expect("synthetic sharing fixture");
        assert_eq!(
            s.assign_share_viewers(
                import,
                4,
                vec![Assignment {
                    library_id: library,
                    user_id: recreated.id
                }],
                1008
            )
            .await
            .expect("synthetic sharing fixture"),
            MutationOutcome::Conflict
        );
    })
    .await;
}

#[tokio::test]
async fn sharing_expired_cancelled_and_wrong_invites_cannot_claim() {
    for_each_backend(|s, b| async move {
        let l = library(s.as_ref(), "Sharing movies").await;
        let i = invitation(s.as_ref(), vec![l], 2000).await;
        let mut c = claim(&i);
        c.now_ms = 2000;
        assert_eq!(
            s.claim_share(c.clone())
                .await
                .expect("synthetic sharing fixture"),
            ClaimOutcome::Expired,
            "{b}"
        );
        c.invitation_hash = hash(5);
        assert_eq!(
            s.claim_share(c.clone())
                .await
                .expect("synthetic sharing fixture"),
            ClaimOutcome::NotFound
        );
        s.cancel_share_invitation(i.id)
            .await
            .expect("synthetic sharing fixture");
        s.cancel_share_invitation(i.id)
            .await
            .expect("synthetic sharing fixture");
        c.invitation_hash = i.token_hash;
        c.now_ms = 1002;
        assert_eq!(
            s.claim_share(c).await.expect("synthetic sharing fixture"),
            ClaimOutcome::Cancelled
        );
    })
    .await;
}

#[cfg(feature = "hiqlite-contract-tests")]
#[tokio::test]
async fn sharing_populated_sqlite_import_preserves_sealed_credentials_and_viewer_authority() {
    use plurx_core::store::SharingStore;
    let _case = HIQLITE_CASE.lock().await;
    let cluster = ContractCluster::start().await;
    let target = open_contract_hiqlite_store(&cluster).await;
    target
        .validation_reset_contract_state()
        .await
        .expect("clean import target");
    let dir = tempfile::tempdir().expect("synthetic import source");
    let source = SqliteStore::open(&dir.path().join("plurx.db")).expect("synthetic source store");
    rusqlite::Connection::open(dir.path().join("plurx.db"))
        .expect("synthetic instance seed")
        .execute(
            "UPDATE settings SET value=?1 WHERE key='instance.id'",
            [CONTRACT_INSTANCE_ID],
        )
        .expect("same logical instance for backend migration");
    let identity = source
        .sharing_identity(1000)
        .await
        .expect("source sharing identity");
    let key =
        plurx_core::secrets::open_credential_key(&dir.path().join("key"), &Default::default())
            .expect("synthetic wrapping key");
    let import = Uuid::new_v4();
    source
        .create_share_import(NewImport {
            id: import,
            source: SharingIdentity {
                server_id: Uuid::new_v4(),
                catalogue_epoch: Uuid::new_v4(),
                created_at_ms: 1000,
            },
            source_name: "Synthetic upstream".into(),
            claim_id: Uuid::new_v4(),
            credential: key
                .seal_sharing(
                    SharingSecretPurpose::Credential,
                    identity.server_id,
                    import,
                    "synthetic-bearer",
                )
                .expect("seal credential"),
            claim_secret: key
                .seal_sharing(
                    SharingSecretPurpose::Claim,
                    identity.server_id,
                    import,
                    "synthetic-bootstrap",
                )
                .expect("seal bootstrap"),
            endpoints: vec![Endpoint {
                ipv4: "100.101.102.103"
                    .parse()
                    .expect("synthetic tailnet address"),
                ipv6: None,
                ts_fqdn: "source.example.ts.net".into(),
                port: 32443,
                spki_sha256: hash(7),
            }],
            now_ms: 1000,
        })
        .await
        .expect("persist import");
    source
        .settle_share_claim(import, Uuid::new_v4(), true, 1001)
        .await
        .expect("consume nullable bootstrap");
    let user = source
        .create_user("synthetic-import-viewer", "synthetic-password-hash", false)
        .await
        .expect("local viewer");
    let remote = SourceId::parse("9007199254740993").expect("large wire identity");
    source
        .assign_share_viewers(
            import,
            1,
            vec![Assignment {
                library_id: remote.clone(),
                user_id: user.id,
            }],
            1002,
        )
        .await
        .expect("assign viewer");
    let before = source
        .authorize_share_viewer(import, remote.clone(), user.id)
        .await
        .expect("source authority");
    let prepared = prepare_sqlite_import(dir.path()).expect("prepare sharing import");
    let report = target
        .import_sqlite_backup(
            &prepared.backup_path,
            &prepared.backup_sha256,
            prepared.schema_version,
        )
        .await
        .expect("import populated sharing rows");
    for name in [
        "sharing_identity",
        "sharing_imports",
        "sharing_viewers",
        "sharing_assignments",
    ] {
        assert_eq!(
            report
                .tables
                .iter()
                .find(|t| t.table == name)
                .expect("sharing parity digest")
                .row_count,
            1,
            "{name}"
        );
    }
    assert_eq!(
        target
            .sharing_identity(1003)
            .await
            .expect("imported identity"),
        identity
    );
    assert_eq!(
        target
            .authorize_share_viewer(import, remote, user.id)
            .await
            .expect("imported viewer authority"),
        before
    );
    let census = target
        .sharing_sealed_census()
        .await
        .expect("imported sealed credential census");
    assert_eq!(census.sealed_rows(), 1);
    // Key IDs and exact ciphertext survive parity, without rewriting credentials.
    assert_eq!(
        census,
        source.sharing_sealed_census().await.expect("source census")
    );
}

#[tokio::test]
async fn sharing_endpoint_cas_and_re_pair_preserve_private_viewer_identity() {
    for_each_backend(|s, backend| async move {
        let local = s.sharing_identity(1000).await.expect("local identity");
        let lib = library(s.as_ref(), "Sharing status fixture").await;
        let invite = invitation(s.as_ref(), vec![lib], 2000).await;
        let claim = claim(&invite);
        let grant = match s.claim_share(claim.clone()).await.expect("claim") {
            ClaimOutcome::Created(grant) => grant,
            other => panic!("{backend}: {other:?}"),
        };
        let exports = s.sharing_exports(None).await.expect("bounded export page");
        assert_eq!(exports.len(), 1, "{backend}");
        assert_eq!(exports[0].grant.id, grant.id);
        assert_eq!(
            exports[0].library_ids,
            vec![SourceId::parse(&lib.to_string()).expect("library wire ID")]
        );
        assert_eq!(
            exports[0].pairing_code,
            pairing_code(
                local.server_id,
                claim.recipient_server_id,
                invite.id,
                claim.claim_id,
                &claim.credential_hash
            )
        );
        assert!(s
            .sharing_exports(Some(grant.id))
            .await
            .expect("keyset continuation")
            .is_empty());
        let status = s
            .sharing_grant_status(&claim.credential_hash)
            .await
            .expect("own grant status")
            .expect("pending status");
        assert_eq!(status.grant.id, grant.id);
        assert!(s
            .sharing_grant_status(&hash(9))
            .await
            .expect("wrong credential")
            .is_none());
        assert!(!serde_json::to_string(&status)
            .expect("public grant DTO")
            .contains(&claim.credential_hash));
        let endpoint = Endpoint {
            ipv4: "100.101.102.103".parse().expect("synthetic address"),
            ipv6: None,
            ts_fqdn: "source.example.ts.net".into(),
            port: 32443,
            spki_sha256: hash(7),
        };
        assert_eq!(
            s.set_sharing_endpoint_manifest(0, vec![endpoint.clone()])
                .await
                .expect("first approval"),
            MutationOutcome::Applied
        );
        assert_eq!(
            s.set_sharing_endpoint_manifest(0, vec![endpoint.clone()])
                .await
                .expect("stale initial approval"),
            MutationOutcome::Conflict
        );
        assert_eq!(
            s.set_sharing_endpoint_manifest(1, vec![endpoint.clone()])
                .await
                .expect("next approval"),
            MutationOutcome::Applied
        );
        assert_eq!(
            s.sharing_endpoint_manifest()
                .await
                .expect("approved manifest")
                .expect("manifest")
                .revision,
            2
        );
        let mut invalid_endpoint = endpoint.clone();
        invalid_endpoint.ipv4 = "192.168.1.1".parse().expect("untrusted LAN address");
        assert!(s
            .set_sharing_endpoint_manifest(2, vec![invalid_endpoint])
            .await
            .is_err());
        let key = plurx_core::secrets::CredentialKey::generate();
        let source = SharingIdentity {
            server_id: Uuid::new_v4(),
            catalogue_epoch: Uuid::new_v4(),
            created_at_ms: 1000,
        };
        let id = Uuid::new_v4();
        let import = NewImport {
            id,
            source: source.clone(),
            source_name: "Synthetic source".into(),
            claim_id: Uuid::new_v4(),
            credential: key
                .seal_sharing(
                    SharingSecretPurpose::Credential,
                    local.server_id,
                    id,
                    "synthetic credential",
                )
                .expect("seal credential"),
            claim_secret: key
                .seal_sharing(
                    SharingSecretPurpose::Claim,
                    local.server_id,
                    id,
                    "synthetic invitation",
                )
                .expect("seal claim"),
            endpoints: vec![endpoint.clone()],
            now_ms: 1000,
        };
        assert_eq!(
            s.create_share_import(import.clone()).await.expect("import"),
            ImportOutcome::Created
        );
        let stored = s
            .sharing_import(id)
            .await
            .expect("read import")
            .expect("stored import");
        assert_eq!(
            key.open_sharing(
                SharingSecretPurpose::Credential,
                local.server_id,
                id,
                &stored.credential
            )
            .expect("open credential")
            .expose(),
            "synthetic credential"
        );
        assert!(stored.claim.is_some());
        assert_eq!(s.sharing_imports().await.expect("status list").len(), 1);
        assert_eq!(
            s.set_sharing_import_endpoints(id, 1, vec![endpoint.clone()], Some(2), 1001)
                .await
                .expect("new manifest"),
            MutationOutcome::Applied
        );
        assert_eq!(
            s.set_sharing_import_endpoints(id, 2, vec![endpoint.clone()], Some(1), 1001)
                .await
                .expect("old source revision"),
            MutationOutcome::Conflict
        );
        assert_eq!(
            s.set_sharing_import_endpoints(id, 2, vec![endpoint.clone()], None, 1001)
                .await
                .expect("admin address edit"),
            MutationOutcome::Applied
        );
        assert_eq!(
            s.set_sharing_import_endpoints(id, 2, vec![endpoint.clone()], Some(3), 1001)
                .await
                .expect("stale local CAS"),
            MutationOutcome::Conflict
        );
        assert_eq!(
            s.set_sharing_import_endpoints(id, 3, vec![endpoint], Some(3), 1001)
                .await
                .expect("fresh local and source generations"),
            MutationOutcome::Applied
        );
        let updated = s
            .sharing_import(id)
            .await
            .expect("updated import")
            .expect("import");
        assert_eq!(updated.summary.endpoint_generation, 4);
        assert_eq!(updated.summary.observed_endpoint_revision, Some(3));
        s.settle_share_claim(id, Uuid::new_v4(), true, 1002)
            .await
            .expect("activate");
        let user = s
            .create_user("sharing-status-viewer", "synthetic password hash", false)
            .await
            .expect("viewer");
        let remote_library = SourceId::parse("9007199254740993").expect("large source ID");
        s.assign_share_viewers(
            id,
            1,
            vec![Assignment {
                library_id: remote_library.clone(),
                user_id: user.id,
            }],
            1002,
        )
        .await
        .expect("assign");
        let original_viewer = s
            .authorize_share_viewer(id, remote_library.clone(), user.id)
            .await
            .expect("viewer authority")
            .expect("pseudonym");
        s.disable_share_import(id, 1003).await.expect("disable");
        let mut replacement = import;
        replacement.claim_id = Uuid::new_v4();
        replacement.now_ms = 1004;
        let mut other_source = replacement.clone();
        other_source.source.catalogue_epoch = Uuid::new_v4();
        assert_eq!(
            s.re_pair_share_import(other_source, 2)
                .await
                .expect("identity substitution"),
            MutationOutcome::Conflict
        );
        let (one, two) = tokio::join!(
            s.re_pair_share_import(replacement.clone(), 2),
            s.re_pair_share_import(replacement, 2)
        );
        let outcomes = [one.expect("first retry"), two.expect("second retry")];
        assert_eq!(
            outcomes
                .iter()
                .filter(|o| **o == MutationOutcome::Applied)
                .count(),
            1
        );
        assert_eq!(
            outcomes
                .iter()
                .filter(|o| **o == MutationOutcome::Conflict)
                .count(),
            1
        );
        let pending = s
            .sharing_import(id)
            .await
            .expect("new lifecycle")
            .expect("retained import");
        assert_eq!(pending.summary.lifecycle_generation, 3);
        assert_eq!(pending.summary.state, "claiming");
        assert!(pending.summary.remote_grant_id.is_none());
        // Delete clears viewers (one advance) and re-pair advances it again.
        assert_eq!(pending.summary.assignment_generation, 4);
        assert!(s
            .authorize_share_viewer(id, remote_library.clone(), user.id)
            .await
            .expect("claiming cannot deliver")
            .is_none());
        let grant = Uuid::new_v4();
        assert_eq!(
            s.settle_current_share_claim(id, Uuid::new_v4(), 3, grant, true, 1005)
                .await
                .expect("old claim response"),
            MutationOutcome::Conflict
        );
        assert_eq!(
            s.settle_current_share_claim(id, pending.summary.claim_id, 1, grant, true, 1005)
                .await
                .expect("old lifecycle response"),
            MutationOutcome::Conflict
        );
        assert_eq!(
            s.fail_current_share_claim(id, pending.summary.claim_id, 1, 1005)
                .await
                .expect("old lifecycle failure"),
            MutationOutcome::Conflict
        );
        let confirmed = key
            .seal_sharing(
                SharingSecretPurpose::Credential,
                local.server_id,
                id,
                "credential with confirmed immutable pending expiry",
            )
            .expect("seal confirmed receipt");
        let receipt = ImportClaimReceipt {
            import_id: id,
            claim_id: pending.summary.claim_id,
            lifecycle_generation: 3,
            grant_id: grant,
            active: true,
            credential: confirmed.clone(),
            now_ms: 1005,
        };
        let mut stale = receipt.clone();
        stale.lifecycle_generation = 1;
        assert_eq!(
            s.settle_share_import_response(stale)
                .await
                .expect("stale receipt"),
            MutationOutcome::Conflict
        );
        let unchanged = s
            .sharing_import(id)
            .await
            .expect("unchanged import")
            .expect("import");
        assert_eq!(
            unchanged.credential.to_persist().expect("ciphertext"),
            pending
                .credential
                .to_persist()
                .expect("original ciphertext")
        );
        assert_eq!(
            s.settle_share_import_response(receipt.clone())
                .await
                .expect("activate repaired import"),
            MutationOutcome::Applied
        );
        assert_eq!(
            s.assign_share_viewers(id, 2, vec![], 1006)
                .await
                .expect("pre-repair stale matrix"),
            MutationOutcome::Conflict
        );
        let repaired = s
            .sharing_import_assignments(id)
            .await
            .expect("repaired matrix")
            .expect("import");
        // The import was deleted before this re-pair: its viewers went with
        // it, so the re-paired share starts with nobody assigned.
        assert_eq!(repaired.expected_assignment_generation, 4);
        assert_eq!(repaired.lifecycle_generation, 3);
        assert!(repaired.assignments.is_empty());
        let settled = s
            .sharing_import(id)
            .await
            .expect("confirmed import")
            .expect("import");
        assert_eq!(
            settled.credential.to_persist().expect("ciphertext"),
            confirmed.to_persist().expect("confirmed ciphertext")
        );
        let mut delayed = receipt;
        delayed.active = false;
        assert_eq!(
            s.settle_share_import_response(delayed)
                .await
                .expect("late pending response"),
            MutationOutcome::Conflict
        );
        assert_eq!(
            s.sharing_import(id)
                .await
                .expect("active import")
                .expect("import")
                .summary
                .state,
            "active"
        );
        // Assigned again after the re-pair, the user keeps their private
        // viewer identity: it belongs to the user, not to the deleted share.
        assert_eq!(
            s.assign_share_viewers(
                id,
                4,
                vec![Assignment {
                    library_id: remote_library.clone(),
                    user_id: user.id
                }],
                1007
            )
            .await
            .expect("assign after re-pair"),
            MutationOutcome::Applied
        );
        assert_eq!(
            s.authorize_share_viewer(id, remote_library, user.id)
                .await
                .expect("retained viewer identity")
                .as_deref(),
            Some(original_viewer.as_str())
        );
        assert!(s
            .sharing_import(id)
            .await
            .expect("settled import")
            .expect("import")
            .claim
            .is_none());
    })
    .await;
}

#[tokio::test]
async fn sharing_capacity_refusals_preserve_existing_authority_and_reopen_expired_slots() {
    for_each_backend(|store, backend| async move {
        let lib = library(store.as_ref(), "Capacity fixture").await;
        let mut invitations = Vec::new();
        for n in 0..32 {
            let record = InvitationRecord {
                id: Uuid::new_v4(),
                token_hash: hash(n),
                library_ids: vec![lib],
                created_at_ms: 1000,
                expires_at_ms: 2000,
            };
            assert_eq!(
                store
                    .create_share_invitation(record.clone())
                    .await
                    .expect("fill invitation slots"),
                MutationOutcome::Applied,
                "{backend}"
            );
            invitations.push(record);
        }
        let overflow = InvitationRecord {
            id: Uuid::new_v4(),
            token_hash: hash(40),
            library_ids: vec![lib],
            created_at_ms: 1001,
            expires_at_ms: 3000,
        };
        assert_eq!(
            store
                .create_share_invitation(overflow.clone())
                .await
                .expect("bounded invitations"),
            MutationOutcome::Capacity,
            "{backend}"
        );
        assert_eq!(
            store
                .create_share_invitation(invitations[0].clone())
                .await
                .expect("duplicate remains conflict"),
            MutationOutcome::Conflict
        );
        store
            .cancel_share_invitation(invitations[0].id)
            .await
            .expect("cancel releases slot");
        assert_eq!(
            store
                .create_share_invitation(overflow)
                .await
                .expect("reuse canceled slot"),
            MutationOutcome::Applied
        );
        let after_expiry = InvitationRecord {
            id: Uuid::new_v4(),
            token_hash: hash(41),
            library_ids: vec![lib],
            created_at_ms: 2000,
            expires_at_ms: 3000,
        };
        assert_eq!(
            store
                .create_share_invitation(after_expiry)
                .await
                .expect("expired invitations release slots"),
            MutationOutcome::Applied
        );
        let local = store.sharing_identity(1000).await.expect("local identity");
        let directory = tempfile::tempdir().expect("disposable key directory");
        let key = plurx_core::secrets::open_credential_key(
            &directory.path().join("key"),
            &Default::default(),
        )
        .expect("fixture key");
        let make_import = || {
            let id = Uuid::new_v4();
            NewImport {
                id,
                source: SharingIdentity {
                    server_id: Uuid::new_v4(),
                    catalogue_epoch: Uuid::new_v4(),
                    created_at_ms: 1000,
                },
                source_name: "Capacity source".into(),
                claim_id: Uuid::new_v4(),
                credential: key
                    .seal_sharing(
                        SharingSecretPurpose::Credential,
                        local.server_id,
                        id,
                        "fixture credential",
                    )
                    .expect("seal credential"),
                claim_secret: key
                    .seal_sharing(
                        SharingSecretPurpose::Claim,
                        local.server_id,
                        id,
                        "fixture invitation",
                    )
                    .expect("seal invitation"),
                endpoints: vec![Endpoint {
                    ipv4: "100.101.102.103".parse().expect("fixture address"),
                    ipv6: None,
                    ts_fqdn: "source.example.ts.net".into(),
                    port: 32443,
                    spki_sha256: hash(7),
                }],
                now_ms: 1000,
            }
        };
        let first = make_import();
        assert_eq!(
            store
                .create_share_import(first.clone())
                .await
                .expect("first import"),
            ImportOutcome::Created
        );
        for _ in 1..32 {
            assert_eq!(
                store
                    .create_share_import(make_import())
                    .await
                    .expect("fill import slots"),
                ImportOutcome::Created
            );
        }
        assert_eq!(
            store
                .create_share_import(make_import())
                .await
                .expect("bounded imports"),
            ImportOutcome::Capacity,
            "{backend}"
        );
        let mut duplicate = first.clone();
        duplicate.id = Uuid::new_v4();
        duplicate.claim_id = Uuid::new_v4();
        assert_eq!(
            store
                .create_share_import(duplicate)
                .await
                .expect("duplicate at capacity"),
            ImportOutcome::AlreadyImported(first.id)
        );
        assert_eq!(
            store
                .sharing_imports()
                .await
                .expect("retained authority")
                .len(),
            32
        );
    })
    .await;
}

#[tokio::test]
async fn sharing_local_name_cas_preserves_authority_and_survives_re_pair() {
    for_each_backend(|s, backend| async move {
        let local = s.sharing_identity(1000).await.expect("identity");
        let id = Uuid::new_v4();
        let key = plurx_core::secrets::CredentialKey::generate();
        let mut import = NewImport {
            id,
            source: SharingIdentity {
                server_id: Uuid::new_v4(),
                catalogue_epoch: Uuid::new_v4(),
                created_at_ms: 1000,
            },
            source_name: "Remote Cinema".into(),
            claim_id: Uuid::new_v4(),
            credential: key
                .seal_sharing(
                    SharingSecretPurpose::Credential,
                    local.server_id,
                    id,
                    "credential",
                )
                .expect("credential"),
            claim_secret: key
                .seal_sharing(
                    SharingSecretPurpose::Claim,
                    local.server_id,
                    id,
                    "invitation",
                )
                .expect("claim"),
            endpoints: vec![Endpoint {
                ipv4: "100.101.102.103".parse().expect("address"),
                ipv6: None,
                ts_fqdn: "source.fixture.ts.net".into(),
                port: 32443,
                spki_sha256: hash(7),
            }],
            now_ms: 1000,
        };
        assert_eq!(
            s.create_share_import(import.clone()).await.expect("create"),
            ImportOutcome::Created
        );
        let before = s.sharing_import(id).await.expect("before").expect("import");
        assert_eq!(
            s.rename_share_import(id, "Remote Cinema", "Family films", 1001)
                .await
                .expect("rename"),
            MutationOutcome::Applied,
            "{backend}"
        );
        let after = s.sharing_import(id).await.expect("after").expect("import");
        let mut expected = serde_json::to_value(&before.summary).expect("summary");
        expected["source_name"] = "Family films".into();
        assert_eq!(
            serde_json::to_value(&after.summary).expect("summary"),
            expected,
            "display names cannot fence sessions or assignments"
        );
        assert_eq!(
            before.credential.to_persist().expect("credential"),
            after.credential.to_persist().expect("credential")
        );
        assert_eq!(
            before.claim.expect("claim").to_persist().expect("claim"),
            after.claim.expect("claim").to_persist().expect("claim")
        );
        assert_eq!(
            s.rename_share_import(id, "Remote Cinema", "Stale rename", 1002)
                .await
                .expect("stale"),
            MutationOutcome::Conflict
        );
        assert_eq!(
            s.rename_share_import(Uuid::new_v4(), "Remote Cinema", "Missing", 1002)
                .await
                .expect("missing"),
            MutationOutcome::NotFound
        );
        for name in [
            "".to_owned(),
            " ".to_owned(),
            " spaced ".to_owned(),
            "x\ncontrol".to_owned(),
            "😀".repeat(33),
        ] {
            assert!(
                s.rename_share_import(id, "Family films", &name, 1002)
                    .await
                    .is_err(),
                "{backend}: {name:?}"
            );
        }
        import.source_name = "Changed remote name".into();
        import.claim_id = Uuid::new_v4();
        import.now_ms = 1003;
        assert_eq!(
            s.re_pair_share_import(import, 1).await.expect("re-pair"),
            MutationOutcome::Applied
        );
        assert_eq!(
            s.sharing_import(id)
                .await
                .expect("retained")
                .expect("import")
                .summary
                .source_name,
            "Family films"
        );
    })
    .await;
}

#[tokio::test]
async fn sharing_network_retains_only_open_invites_and_live_grants() {
    for_each_backend(|s, b| async move {
        let l = library(s.as_ref(), "Network lifecycle movies").await;
        let expired = invitation(s.as_ref(), vec![l], 2000).await;
        assert!(
            s.sharing_network_retained(expired.id, 1001)
                .await
                .expect("open invitation"),
            "{b}"
        );
        assert!(
            !s.sharing_network_retained(expired.id, 2000)
                .await
                .expect("expired invitation"),
            "{b}"
        );
        s.cancel_share_invitation(expired.id)
            .await
            .expect("cancel invitation");
        assert!(
            !s.sharing_network_retained(expired.id, 1001)
                .await
                .expect("cancelled invitation"),
            "{b}"
        );
        let active = InvitationRecord {
            id: Uuid::new_v4(),
            token_hash: hash(3),
            library_ids: vec![l],
            created_at_ms: 1000,
            expires_at_ms: 3000,
        };
        assert_eq!(
            s.create_share_invitation(active.clone())
                .await
                .expect("distinct invitation"),
            MutationOutcome::Applied
        );
        let c = claim(&active);
        let grant = match s.claim_share(c).await.expect("claim invitation") {
            ClaimOutcome::Created(g) => g,
            _ => panic!("new claim"),
        };
        assert!(
            s.sharing_network_retained(active.id, 1002)
                .await
                .expect("pending grant"),
            "{b}"
        );
        assert_eq!(
            s.approve_share(grant.id, 1, 1002).await.expect("approve"),
            MutationOutcome::Applied
        );
        s.cancel_share_invitation(active.id)
            .await
            .expect("cancel consumed invite");
        assert!(
            s.sharing_network_retained(active.id, 4000)
                .await
                .expect("active grant outlives invite"),
            "{b}"
        );
        s.revoke_share(grant.id, 4001).await.expect("revoke grant");
        assert!(
            !s.sharing_network_retained(active.id, 4002)
                .await
                .expect("revoked grant"),
            "{b}"
        );
    })
    .await;
}

fn synthetic_import(local: Uuid, key: &plurx_core::secrets::CredentialKey) -> NewImport {
    let id = Uuid::new_v4();
    NewImport {
        id,
        source: SharingIdentity {
            server_id: Uuid::new_v4(),
            catalogue_epoch: Uuid::new_v4(),
            created_at_ms: 1000,
        },
        source_name: "Remote Cinema".into(),
        claim_id: Uuid::new_v4(),
        credential: key
            .seal_sharing(SharingSecretPurpose::Credential, local, id, "credential")
            .expect("credential"),
        claim_secret: key
            .seal_sharing(SharingSecretPurpose::Claim, local, id, "invitation")
            .expect("claim"),
        endpoints: vec![Endpoint {
            ipv4: "100.101.102.103".parse().expect("address"),
            ipv6: None,
            ts_fqdn: "source.fixture.ts.net".into(),
            port: 32443,
            spki_sha256: hash(7),
        }],
        now_ms: 1000,
    }
}

#[tokio::test]
async fn sharing_ended_shares_leave_every_list_and_keep_their_hidden_record() {
    for_each_backend(|s, b| async move {
        let local = s.sharing_identity(1000).await.expect("identity");
        let lib = library(s.as_ref(), "Ended share fixture").await;
        // Open invitations list public facts only, until used.
        let invite = invitation(s.as_ref(), vec![lib], 9_000_000).await;
        let open = s.sharing_open_invitations(1001).await.expect("open list");
        assert_eq!(open.len(), 1, "{b}");
        assert_eq!(open[0].id, invite.id);
        assert_eq!(
            open[0].library_ids,
            vec![SourceId::parse(&lib.to_string()).expect("id")]
        );
        assert!(s
            .sharing_open_invitations(9_000_000)
            .await
            .expect("expired")
            .is_empty());
        let claim = claim(&invite);
        let grant = match s.claim_share(claim.clone()).await.expect("claim") {
            ClaimOutcome::Created(grant) => grant,
            other => panic!("{b}: {other:?}"),
        };
        assert!(
            s.sharing_open_invitations(1002)
                .await
                .expect("used")
                .is_empty(),
            "{b}"
        );
        // Export rename: CAS on the current label, advances the mutation generation.
        let before = s.sharing_exports(None).await.expect("exports")[0].clone();
        assert_eq!(
            s.rename_share_export(grant.id, "Synthetic Cinema", "Riley", 1003)
                .await
                .expect("rename"),
            MutationOutcome::Applied
        );
        let renamed = s.sharing_exports(None).await.expect("exports")[0].clone();
        assert_eq!(renamed.recipient_name, "Riley");
        assert_eq!(
            renamed.grant.mutation_generation,
            before.grant.mutation_generation + 1
        );
        assert_eq!(
            s.rename_share_export(grant.id, "Synthetic Cinema", "Stale", 1004)
                .await
                .expect("stale"),
            MutationOutcome::Conflict
        );
        assert!(s
            .rename_share_export(grant.id, "Riley", " ", 1004)
            .await
            .is_err());
        // The recipient ends it: a notice, not a row, and the credential is refused.
        assert_eq!(
            s.end_share_by_recipient(&claim.credential_hash, 1005)
                .await
                .expect("end"),
            RecipientEndOutcome::Ended
        );
        assert_eq!(
            s.end_share_by_recipient(&claim.credential_hash, 1006)
                .await
                .expect("again"),
            RecipientEndOutcome::AlreadyEnded,
            "{b}: idempotent"
        );
        assert_eq!(
            s.end_share_by_recipient(&hash(9), 1006)
                .await
                .expect("unknown"),
            RecipientEndOutcome::NotFound
        );
        assert!(
            s.sharing_exports(None).await.expect("exports").is_empty(),
            "{b}"
        );
        let ended = s.sharing_recipient_ended_exports().await.expect("notices");
        assert_eq!(ended.len(), 1);
        assert_eq!(ended[0].grant.state, GrantState::Disabled);
        assert!(ended[0].grant.mutation_generation > renamed.grant.mutation_generation);
        assert_eq!(
            s.authorize_share(&claim.credential_hash, None, 1007)
                .await
                .expect("refused"),
            Authorization::Denied
        );
        assert_eq!(
            s.rename_share_export(grant.id, "Riley", "Too late", 1007)
                .await
                .expect("ended"),
            MutationOutcome::NotFound
        );
        // Dismissing the notice is the ordinary revoke; the hidden record stays.
        s.revoke_share(grant.id, 1008).await.expect("dismiss");
        assert!(s
            .sharing_recipient_ended_exports()
            .await
            .expect("notices")
            .is_empty());
        assert!(
            s.sharing_grant_status(&claim.credential_hash)
                .await
                .expect("record")
                .is_some(),
            "{b}"
        );
        assert!(!s
            .sharing_network_retained(invite.id, 1009)
            .await
            .expect("retained"));

        // Imports: delete hides the row, clears viewers and keeps the end outbox.
        let key = plurx_core::secrets::CredentialKey::generate();
        let import = synthetic_import(local.server_id, &key);
        let id = import.id;
        assert_eq!(
            s.create_share_import(import.clone()).await.expect("create"),
            ImportOutcome::Created
        );
        let remote = Uuid::new_v4();
        s.settle_share_claim(id, remote, true, 1010)
            .await
            .expect("active");
        let user = s
            .create_user("ended-viewer", "synthetic-password-hash", false)
            .await
            .expect("user");
        let library_id = SourceId::parse("7").expect("id");
        assert_eq!(
            s.assign_share_viewers(
                id,
                1,
                vec![Assignment {
                    library_id: library_id.clone(),
                    user_id: user.id
                }],
                1011
            )
            .await
            .expect("assign"),
            MutationOutcome::Applied
        );
        // A rotation in flight when the share is deleted keeps its credential:
        // the Source may already hold it, so the end outbox offers it too.
        let lifecycle = s
            .sharing_import(id)
            .await
            .expect("r")
            .expect("i")
            .summary
            .lifecycle_generation;
        assert_eq!(
            s.begin_share_import_rotation(ImportRotation {
                import_id: id,
                request_id: Uuid::new_v4(),
                credential: key
                    .seal_sharing(
                        SharingSecretPurpose::Rotation,
                        local.server_id,
                        id,
                        "replacement"
                    )
                    .expect("seal rotation"),
                lifecycle_generation: lifecycle,
                now_ms: 1011,
            })
            .await
            .expect("begin rotation"),
            MutationOutcome::Applied,
            "{b}"
        );
        assert!(
            s.sharing_import_end_rotation(id)
                .await
                .expect("live")
                .is_none(),
            "{b}: only a deleted import offers it"
        );
        s.disable_share_import(id, 1012).await.expect("delete");
        assert!(
            s.sharing_import_end_rotation(id)
                .await
                .expect("kept")
                .is_some(),
            "{b}: the pending credential survives the delete"
        );
        let hidden = s.sharing_import(id).await.expect("record").expect("kept");
        assert_eq!(hidden.summary.state, "disabled", "{b}");
        assert_eq!(
            hidden.summary.remote_grant_id,
            Some(remote),
            "{b}: end not delivered yet"
        );
        let snapshot = s
            .sharing_import_assignments(id)
            .await
            .expect("snapshot")
            .expect("import");
        assert!(
            snapshot.assignments.is_empty(),
            "{b}: viewers go with the share"
        );
        assert!(s
            .authorize_share_viewer(id, library_id.clone(), user.id)
            .await
            .expect("viewer")
            .is_none());
        s.settle_share_import_end(id, Uuid::new_v4())
            .await
            .expect("other grant");
        assert_eq!(
            s.sharing_import(id)
                .await
                .expect("r")
                .expect("i")
                .summary
                .remote_grant_id,
            Some(remote)
        );
        s.settle_share_import_end(id, remote)
            .await
            .expect("delivered");
        assert!(
            s.sharing_import_end_rotation(id)
                .await
                .expect("settled")
                .is_none(),
            "{b}: settling forgets it"
        );
        assert_eq!(
            s.sharing_import(id)
                .await
                .expect("r")
                .expect("i")
                .summary
                .remote_grant_id,
            None
        );
        // Re-accepting from the same Source finds the hidden row to pair into.
        assert_eq!(
            s.create_share_import(import.clone()).await.expect("again"),
            ImportOutcome::AlreadyImported(id)
        );
        let lifecycle = s
            .sharing_import(id)
            .await
            .expect("r")
            .expect("i")
            .summary
            .lifecycle_generation;
        let mut fresh = import.clone();
        fresh.claim_id = Uuid::new_v4();
        assert_eq!(
            s.re_pair_share_import(fresh, lifecycle)
                .await
                .expect("re-pair"),
            MutationOutcome::Applied
        );
        let remote = Uuid::new_v4();
        s.settle_share_claim(id, remote, true, 1013)
            .await
            .expect("active again");
        // The Source ends it: only the lifecycle CAS winner applies.
        let active = s.sharing_import(id).await.expect("r").expect("i").summary;
        assert_eq!(active.state, "active");
        assert_eq!(
            s.end_share_import_by_source(id, active.lifecycle_generation, 1014)
                .await
                .expect("end"),
            MutationOutcome::Applied
        );
        assert_eq!(
            s.end_share_import_by_source(id, active.lifecycle_generation, 1015)
                .await
                .expect("lost race"),
            MutationOutcome::Conflict,
            "{b}"
        );
        let ended = s.sharing_import(id).await.expect("r").expect("i").summary;
        assert_eq!(ended.state, "revoked");
        // Dismissing that notice needs no message to the Source.
        s.disable_share_import(id, 1016).await.expect("dismiss");
        let dismissed = s.sharing_import(id).await.expect("r").expect("i").summary;
        assert_eq!(
            (dismissed.state.as_str(), dismissed.remote_grant_id),
            ("disabled", None),
            "{b}"
        );
        // Hidden rows sort after live ones and do not use live capacity.
        let other = synthetic_import(local.server_id, &key);
        assert_eq!(
            s.create_share_import(other.clone()).await.expect("create"),
            ImportOutcome::Created
        );
        let listed = s.sharing_imports().await.expect("list");
        assert_eq!(listed[0].id, other.id, "{b}: live rows first");
    })
    .await;
}

#[tokio::test]
async fn shared_limits_are_inherited_and_fenced_on_both_backends() {
    use plurx_core::{
        sharing_limits::SharedPlaybackLimits as Limits, store::sharing::LimitsDefaults,
    };
    for_each_backend(|s, backend| async move {
        let local = s.sharing_identity(1000).await.expect("identity");
        let id = Uuid::new_v4();
        let key = plurx_core::secrets::CredentialKey::generate();
        let import = NewImport {
            id,
            source: SharingIdentity {
                server_id: Uuid::new_v4(),
                catalogue_epoch: Uuid::new_v4(),
                created_at_ms: 1000,
            },
            source_name: "Remote Cinema".into(),
            claim_id: Uuid::new_v4(),
            credential: key
                .seal_sharing(
                    SharingSecretPurpose::Credential,
                    local.server_id,
                    id,
                    "credential",
                )
                .expect("credential"),
            claim_secret: key
                .seal_sharing(
                    SharingSecretPurpose::Claim,
                    local.server_id,
                    id,
                    "invitation",
                )
                .expect("claim"),
            endpoints: vec![Endpoint {
                ipv4: "100.101.102.103".parse().expect("address"),
                ipv6: None,
                ts_fqdn: "source.fixture.ts.net".into(),
                port: 32443,
                spki_sha256: hash(7),
            }],
            now_ms: 1000,
        };
        assert_eq!(
            s.create_share_import(import.clone()).await.expect("create"),
            ImportOutcome::Created
        );

        let movie = library(s.as_ref(), "Limits films").await;
        let invite = invitation(s.as_ref(), vec![movie], 2000).await;
        let request = claim(&invite);
        let grant = request.grant_id;
        assert!(matches!(
            s.claim_share(request).await.expect("claim"),
            ClaimOutcome::Created(_)
        ));
        assert_eq!(
            s.sharing_limits_defaults().await.expect("defaults"),
            LimitsDefaults::default(),
            "{backend}"
        );
        let defaults = LimitsDefaults {
            source_default: Limits {
                max_height: Some(1080),
                max_streams: Some(2),
                ..Limits::default()
            },
            receiver_default: Limits {
                max_bitrate_kbps: Some(40000),
                ..Limits::default()
            },
        };
        s.save_sharing_limits_defaults(defaults)
            .await
            .expect("defaults");
        assert_eq!(
            s.sharing_limits_defaults().await.expect("defaults"),
            defaults
        );
        let source = s
            .share_export_limits(grant)
            .await
            .expect("read")
            .expect("grant");
        assert_eq!(source.effective, defaults.source_default);
        let high = Limits {
            max_height: Some(2160),
            ..Limits::default()
        };
        let gen = source.generation;
        assert_eq!(
            s.save_share_export_limits(grant, gen, Some(high))
                .await
                .expect("override"),
            MutationOutcome::Applied
        );
        assert_eq!(
            s.save_share_export_limits(grant, gen, None)
                .await
                .expect("stale"),
            MutationOutcome::Conflict
        );
        let source = s
            .share_export_limits(grant)
            .await
            .expect("read")
            .expect("grant");
        assert_eq!(source.effective.max_streams, Some(2));
        assert_eq!(source.effective.max_height, Some(2160));
        assert_eq!(
            s.save_share_export_limits(grant, gen + 1, None)
                .await
                .expect("clear"),
            MutationOutcome::Applied
        );
        assert_eq!(
            s.share_export_limits(grant)
                .await
                .expect("read")
                .expect("grant")
                .effective,
            defaults.source_default
        );

        let remote = Uuid::new_v4();
        s.settle_share_claim(id, remote, true, 1002)
            .await
            .expect("active");
        let before = s
            .sharing_import(id)
            .await
            .expect("read")
            .expect("import")
            .summary;
        let receiver = s
            .share_import_limits(id)
            .await
            .expect("read")
            .expect("import");
        assert_eq!(receiver.local.effective, defaults.receiver_default);
        assert_eq!(receiver.source_limits, None);
        let revision = receiver.local.generation;
        assert!(s
            .save_share_import_limits(id, revision, Some(defaults.source_default))
            .await
            .is_err());
        assert_eq!(
            s.save_share_import_limits(id, revision, Some(high))
                .await
                .expect("override"),
            MutationOutcome::Applied
        );
        assert_eq!(
            s.save_share_import_limits(id, revision, None)
                .await
                .expect("stale"),
            MutationOutcome::Conflict
        );
        s.observe_source_limits(id, import.claim_id, remote, Some(source.effective))
            .await
            .expect("authenticated grant");
        s.observe_source_limits(id, Uuid::new_v4(), remote, None)
            .await
            .expect("stale claim");
        let receiver = s
            .share_import_limits(id)
            .await
            .expect("read")
            .expect("import");
        assert_eq!(receiver.source_limits, Some(source.effective));
        assert_eq!(receiver.local.effective.max_height, Some(2160));
        assert_eq!(receiver.local.effective.max_bitrate_kbps, Some(40000));
        assert_eq!(
            s.save_share_import_limits(id, revision + 1, None)
                .await
                .expect("clear"),
            MutationOutcome::Applied
        );
        let receiver = s
            .share_import_limits(id)
            .await
            .expect("read")
            .expect("import");
        assert_eq!(receiver.local.generation, revision + 2);
        assert_eq!(receiver.local.limits, None);
        assert_eq!(receiver.local.effective, defaults.receiver_default);
        let after = s
            .sharing_import(id)
            .await
            .expect("read")
            .expect("import")
            .summary;
        assert_eq!(before.lifecycle_generation, after.lifecycle_generation);
        assert_eq!(before.assignment_generation, after.assignment_generation);
    })
    .await;
}
