use super::ActiveCacheReaders;
use crate::artifact_integrity::{reserve_scrub_bytes, SCRUB_BYTES as MANIFEST_SCRUB_BYTES};
use crate::queue_fixture::QueueFixture;
use plurx_core::domain::{
    ItemKind, LibraryKind, NewItem, NewLibrary, NewOfflinePackage, NewPretranscodeJob,
    OfflineCreateOutcome, PretranscodeRequirements, PretranscodeWorkerCapabilities, ProbeResult,
};
use plurx_core::store::{LibraryStore, MediaStore, SqliteStore, Store};
use std::sync::Arc;

include!("../../../../tests/support/cachekeep_fixture.rs");

async fn complete_fenced_location(
    store: &Arc<dyn Store>,
    file: i64,
    job_id: &str,
    recipe: &str,
    relative: &str,
    bytes: i64,
    manifest_digest: &str,
) {
    let lease_now = lease_now_ms();
    let lease = match store
        .acquire_lease(
            &format!("cachekeep-scrub-{job_id}"),
            "scheduler",
            lease_now,
            lease_now.saturating_add(90_000),
        )
        .await
        .expect("candidate lease")
    {
        plurx_core::cluster::coordination::LeaseClaim::Acquired(lease) => lease,
        other => panic!("candidate lease held: {other:?}"),
    };
    let requirements = serde_json::to_string(&PretranscodeRequirements {
        version: PretranscodeRequirements::VERSION,
        decoder: "h264".to_owned(),
        acceptable_encoder_families: vec!["software".to_owned()],
        output_contract: "hls-mpegts-v1".to_owned(),
        tone_map: false,
        output_grade: "sdr".to_owned(),
        scratch_bytes: 1,
    })
    .expect("requirements");
    assert!(store
        .fixture_enqueue_pretranscode_job(
            &NewPretranscodeJob {
                id: job_id.to_owned(),
                dedupe_key: format!("cachekeep-scrub-{job_id}"),
                file_id: file,
                source_size: 1,
                source_mtime: 1,
                target_height: 720,
                policy_generation: "scrub-v1".to_owned(),
                requirements_json: requirements,
                reason: "recent".to_owned(),
                priority: 100,
                not_before_ms: lease_now,
                created_at_ms: lease_now,
            },
            &lease,
            &lease
                .publication_successor()
                .expect("publication successor"),
        )
        .await
        .expect("enqueue scrub fixture"));
    let capabilities = PretranscodeWorkerCapabilities {
        version: PretranscodeRequirements::VERSION,
        decoders: vec!["h264".to_owned()],
        encoder_families: vec!["software".to_owned()],
        max_target_height: 2_160,
        output_contracts: vec!["hls-mpegts-v1".to_owned()],
        tone_map: false,
        output_grades: vec!["sdr".to_owned()],
        scratch_bytes: 2,
    };
    let claimed = store
        .fixture_claim_pretranscode_job(
            NODE,
            &capabilities,
            &[],
            lease_now,
            lease_now.saturating_add(90_000),
        )
        .await
        .expect("claim scrub fixture")
        .expect("scrub fixture job");
    assert_eq!(claimed.id, job_id);
    assert!(store
        .fixture_complete_pretranscode_job(
            &claimed,
            recipe,
            1,
            relative,
            bytes,
            None,
            manifest_digest,
            lease_now.saturating_add(1),
        )
        .await
        .expect("complete scrub fixture"));
}

#[test]
fn manifest_scrub_reservations_never_exceed_the_physical_budget() {
    let mut remaining = 10;
    assert!(reserve_scrub_bytes(&mut remaining, 4));
    assert_eq!(remaining, 6);
    assert!(!reserve_scrub_bytes(&mut remaining, 7));
    assert_eq!(remaining, 6, "a refused object consumed budget");
    assert!(reserve_scrub_bytes(&mut remaining, 6));
    assert_eq!(remaining, 0);
    assert!(!reserve_scrub_bytes(&mut remaining, 1));
    assert_eq!(
        MANIFEST_SCRUB_BYTES,
        plurx_core::transcode::manifest::MAX_OBJECT_BYTES
            + plurx_core::transcode::manifest::MAX_MANIFEST_BYTES
            + 2
    );
    let mut maximum = MANIFEST_SCRUB_BYTES;
    assert!(reserve_scrub_bytes(
        &mut maximum,
        plurx_core::transcode::manifest::MAX_MANIFEST_BYTES + 1
    ));
    assert!(reserve_scrub_bytes(
        &mut maximum,
        plurx_core::transcode::manifest::MAX_OBJECT_BYTES + 1
    ));
    assert_eq!(maximum, 0, "the largest valid row must make progress");
}

#[tokio::test]
async fn manifest_scrub_yields_to_playback_and_resumes_durably_after_restart() {
    let (store, file) = store().await;
    let root = root();
    let recipe = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let relative = format!("aa/{recipe}");
    let directory = root.path().join(&relative);
    tokio::fs::create_dir_all(&directory)
        .await
        .expect("generation");
    let mut names = vec!["index.m3u8".to_owned()];
    tokio::fs::write(directory.join("index.m3u8"), b"#EXTM3U\n#EXT-X-ENDLIST\n")
        .await
        .expect("playlist");
    for index in 0..16 {
        let name = format!("seg{index:05}.ts");
        tokio::fs::write(directory.join(&name), format!("segment-{index}"))
            .await
            .expect("segment");
        names.push(name);
    }
    let manifest =
        plurx_core::transcode::manifest::publish(&directory, "scrub-generation-1", &names)
            .await
            .expect("manifest");
    complete_fenced_location(
        &store,
        file,
        "00000000-0000-4000-8000-000000000401",
        recipe,
        &relative,
        1_000,
        &manifest.manifest_digest,
    )
    .await;
    let (package_id, user_id, claim_generation) = preparing_package(&store, file, recipe).await;
    assert!(store
        .mark_offline_package_ready(&package_id, NODE, claim_generation, recipe, 1_000, 90_000,)
        .await
        .expect("ready scrubbed package"));

    let readers = ActiveCacheReaders::default();
    let playback = readers
        .begin_playback_for_test(recipe)
        .expect("playback reader");
    let skipped = crate::artifact_integrity::fixture_verify_and_sweep(
        &store,
        root.path(),
        NODE,
        &readers,
        unix_now(),
    )
    .await;
    assert_eq!(skipped.scrub_bytes, 0, "scrub competed with playback");
    assert_eq!(
        store
            .cache_hit(recipe, NODE)
            .await
            .expect("cache hit")
            .expect("location")
            .scrub_object_index,
        0
    );
    drop(playback);

    let first = crate::artifact_integrity::fixture_verify_and_sweep(
        &store,
        root.path(),
        NODE,
        &readers,
        unix_now(),
    )
    .await;
    assert!(first.scrub_bytes <= MANIFEST_SCRUB_BYTES);
    assert_eq!(
        store
            .cache_hit(recipe, NODE)
            .await
            .expect("cache hit")
            .expect("location")
            .scrub_object_index,
        0,
    );

    // Requested-object verification is immediate; the next bounded
    // background pass also catches corruption introduced after a complete
    // small-generation rotation.
    tokio::fs::write(directory.join("seg00011.ts"), b"corrupt after restart")
        .await
        .expect("corrupt later object");
    let restarted_readers = ActiveCacheReaders::default();
    let second = crate::artifact_integrity::fixture_verify_and_sweep(
        &store,
        root.path(),
        NODE,
        &restarted_readers,
        unix_now(),
    )
    .await;
    assert_eq!(second.corrupt, 1);
    assert!(second.scrub_bytes <= MANIFEST_SCRUB_BYTES);
    assert!(store
        .cache_hit(recipe, NODE)
        .await
        .expect("invalidated lookup")
        .is_none());
    let failed_package = store
        .offline_package_for_user(&package_id, user_id)
        .await
        .expect("scrubbed package lookup")
        .expect("scrubbed package");
    assert_eq!(failed_package.state, "failed");
    assert_eq!(failed_package.phase, "integrity");
    assert_eq!(
        failed_package.error_code.as_deref(),
        Some("cache_integrity")
    );
    assert!(!directory.exists(), "corrupt generation bytes survived");
}

#[tokio::test]
async fn manifest_scrub_invalidates_unsafe_rows_without_leaving_the_cache_root() {
    let sandbox = root();
    let database = sandbox.path().join("plurx.db");
    let (store, file) = seed_store(SqliteStore::open(&database).expect("store")).await;
    let cache_root = sandbox.path().join("cache");
    let outside = sandbox.path().join("outside");
    tokio::fs::create_dir_all(&cache_root)
        .await
        .expect("cache root");
    tokio::fs::create_dir_all(&outside).await.expect("outside");
    tokio::fs::write(outside.join("media.mkv"), b"must survive")
        .await
        .expect("outside sentinel");
    let recipes = [
        "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        "cccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccccc",
    ];
    complete_fenced_location(
        &store,
        file,
        "00000000-0000-4000-8000-000000000402",
        recipes[0],
        "valid/first",
        1,
        &"b".repeat(64),
    )
    .await;
    complete_fenced_location(
        &store,
        file,
        "00000000-0000-4000-8000-000000000403",
        recipes[1],
        "valid/second",
        1,
        &"c".repeat(64),
    )
    .await;

    // Publication now rejects unsafe paths. Model an existing corrupt row
    // after a valid fenced publication, without weakening that boundary.
    let connection = rusqlite::Connection::open(&database).expect("corrupt fixture");
    let guard: String = connection
        .query_row(
            "SELECT sql FROM sqlite_master WHERE name = 'cache_publication_generation_guard'",
            [],
            |row| row.get(0),
        )
        .expect("publication guard");
    connection
        .execute_batch("DROP TRIGGER cache_publication_generation_guard")
        .expect("permit fixture corruption");
    for (recipe, unsafe_path) in [
        (recipes[0], "../outside".to_owned()),
        (recipes[1], outside.to_string_lossy().into_owned()),
    ] {
        assert_eq!(
            connection
                .execute(
                    "UPDATE transcode_cache_locations SET relative_dir = ?1,
             publication_generation = publication_generation + 1 WHERE recipe_hash = ?2",
                    rusqlite::params![unsafe_path, recipe],
                )
                .expect("inject unsafe path"),
            1
        );
    }
    connection
        .execute_batch(&guard)
        .expect("restore publication guard");
    drop(connection);

    let swept = crate::artifact_integrity::fixture_verify_and_sweep(
        &store,
        &cache_root,
        NODE,
        &ActiveCacheReaders::default(),
        unix_now(),
    )
    .await;
    assert_eq!(swept.corrupt, 2);
    assert!(outside.join("media.mkv").exists());
    for recipe in recipes {
        assert!(store
            .cache_hit(recipe, NODE)
            .await
            .expect("unsafe row lookup")
            .is_none());
    }
}
