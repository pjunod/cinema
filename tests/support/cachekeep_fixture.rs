// Durable cache fixtures shared by the cache and daemon integrity tests.

/// The real clock. These tests are about elapsed time, so `sweep` takes
/// `now` as an argument; this is only the starting point they measure from.
fn unix_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn lease_now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

const NODE: &str = "node-a";

async fn store() -> (Arc<dyn Store>, i64) {
    seed_store(SqliteStore::open_in_memory().expect("store")).await
}

async fn seed_store(store: SqliteStore) -> (Arc<dyn Store>, i64) {
    let lib = store
        .create_library(&NewLibrary {
            name: "M".into(),
            kind: LibraryKind::Movies,
            paths: vec![],
            anime: false,
        })
        .await
        .expect("lib");
    let movie = store
        .insert_item(&NewItem {
            library_id: lib.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Heat".into(),
            year: Some(1995),
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("movie");
    let file = store
        .upsert_file(movie, "/m/Heat.mkv", 1, 1, &ProbeResult::default())
        .await
        .expect("file");
    (Arc::new(store) as Arc<dyn Store>, file)
}

fn root() -> tempfile::TempDir {
    crate::test_tempdir().expect("root")
}

async fn preparing_package(store: &Arc<dyn Store>, file: i64, recipe: &str) -> (String, i64, i64) {
    let user = store
        .create_user(&format!("user-{recipe}"), "hash", false)
        .await
        .expect("user");
    let package = NewOfflinePackage {
        audio_recipe: None,
        id: format!("package-{recipe}"),
        request_id: format!("request-{recipe}"),
        user_id: user.id,
        file_id: file,
        node_id: NODE.into(),
        source_path: "/m/Heat.mkv".into(),
        source_size: 1,
        source_mtime: 1,
        effective_rate_control: "vbr".into(),
        target_height: 720,
        output_width: Some(1280),
        output_height: Some(720),
        audio_index: None,
        audio_offset_ms: 0,
        subtitle_index: None,
        subtitle_language: None,
        subtitle_cache_identity: None,
        subtitle_mode: "none".into(),
        estimated_bytes: 10,
        reserved_bytes: 20,
        expires_at: i64::MAX,
    };
    assert!(matches!(
        store
            .create_offline_package(&package, 10, 1_000, 2_000)
            .await
            .expect("package"),
        OfflineCreateOutcome::Created(_)
    ));
    let claimed = store
        .claim_next_offline_package(NODE)
        .await
        .expect("claim package")
        .expect("queued package");
    assert_eq!(claimed.id, package.id);
    assert!(store
        .set_offline_package_recipe(&package.id, NODE, claimed.claim_generation, recipe,)
        .await
        .expect("bind recipe"));
    (package.id, user.id, claimed.claim_generation)
}
