//! The split TrueHD preparation over real files, from the first request to
//! the segments a player gets.

use super::super::{test_mount_support::seed_file_with_probe_at, TranscodeManager};
use crate::copy_analysis::{
    truehd_artifact::SplitTrueHdDemand,
    truehd_work::{soundtrack_ready, work_one},
    v3_blob_path, v3_root,
};
use plurx_core::{
    cluster::coordination::UnclusteredJobAuthority,
    segplan::{plan_copy, TrackDurations},
    store::{
        background_jobs::{JobState, SoundtrackProof},
        cluster_fragment_index_blob_sha256, cluster_fragment_index_output_identity,
        cluster_fragment_index_v3_key, encode_cluster_fragment_index_blob_v3, CopyIndexV3Artifact,
        FragmentIndexEngineProvenance, SqliteStore, Store,
    },
    testfixtures::{ffmpeg, run},
    transcode::{EncoderCaps, Pipeline},
};
use std::{path::Path, process::Command, sync::Arc, time::Duration};

const NODE: &str = "split-node";

fn tool(args: &[&str]) -> Vec<u8> {
    run(Command::new(ffmpeg())
        .args(["-v", "error", "-nostdin"])
        .args(args))
}

/// The TrueHD access units of a file, one after another.
fn access_units(path: &Path) -> Vec<u8> {
    let path = path.to_str().expect("path");
    tool(&[
        "-i", path, "-map", "0:a:0", "-c", "copy", "-f", "data", "pipe:1",
    ])
}

/// The presentation times of a file's first stream of one kind, in seconds.
fn times(path: &Path, stream: &str) -> Vec<f64> {
    let path = path.to_str().expect("path");
    let records = tool(&[
        "-copyts", "-i", path, "-map", stream, "-c", "copy", "-f", "framecrc", "pipe:1",
    ]);
    let records = String::from_utf8(records).expect("framecrc");
    let (num, den) = records
        .lines()
        .find_map(|line| line.strip_prefix("#tb 0: ")?.split_once('/'))
        .expect("time base");
    let tick = num.parse::<f64>().expect("tick") / den.parse::<f64>().expect("tick");
    records
        .lines()
        .filter(|line| !line.starts_with('#'))
        .map(|line| {
            let pts = line.split(',').nth(2).expect("pts").trim();
            pts.parse::<f64>().expect("pts") * tick
        })
        .collect()
}

/// ffmpeg's encoder writes a major sync, the only place a segment may start,
/// every 16 access units of 1/1200 s.
const SYNC_SECONDS: f64 = 16.0 / 1200.0;

/// Matroska rounds a time to a millisecond, so neighbouring TrueHD access
/// units (1/1200 s) often share one. The preparation must take them as they
/// are and serve every one at its place beside the video, and a title an older server refused over them must
/// get another try.
#[tokio::test]
async fn split_truehd_of_a_matroska_source_serves_every_access_unit() {
    let base = crate::test_tempdir().expect("fixture");
    let source = base.path().join("source.mkv");
    let source_text = source.to_str().expect("path");
    tool(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc2=size=320x180:rate=24:duration=12",
        // The soundtrack starts later than the picture, and the pictures are
        // reordered, so neither head is at zero in the served clock.
        "-itsoffset",
        "0.7",
        "-f",
        "lavfi",
        "-i",
        "sine=frequency=440:sample_rate=48000:duration=12",
        "-map",
        "0:v",
        "-map",
        "1:a",
        "-c:v",
        "libx264",
        "-preset",
        "veryfast",
        "-bf",
        "2",
        "-g",
        "48",
        "-pix_fmt",
        "yuv420p",
        "-strict",
        "-2",
        "-c:a",
        "truehd",
        "-ac",
        "6",
        source_text,
    ]);
    let expected = access_units(&source);

    let db = base.path().join("test.db");
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open(&db).expect("store"));
    let probe = plurx_core::scan::probe::probe(&source)
        .await
        .expect("probe");
    let file_id = seed_file_with_probe_at(&store, source_text, probe.clone()).await;
    let seeded = store.get_file(file_id).await.expect("file").expect("row");
    let metadata = std::fs::metadata(&source).expect("source metadata");
    store
        .upsert_file(
            seeded.item_id,
            source_text,
            metadata.len() as i64,
            crate::fragment_index_cluster::source_stamp(&metadata).mtime,
            &probe,
        )
        .await
        .expect("the source's real identity");
    let file = store.get_file(file_id).await.expect("file").expect("row");
    let version = crate::fragment_index_cluster::inspect_source(&file)
        .await
        .expect("source version");
    let manager = TranscodeManager::new(
        Arc::clone(&store),
        base.path().join("manager"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    )
    .with_cache(
        base.path().join("cache"),
        crate::ffmpeg::ffmpeg_build().await,
        NODE.into(),
    );
    let runtime = manager.runtime_cache_dir();
    std::fs::create_dir_all(runtime).expect("runtime cache");

    // The video index and plan a split start hands to the preparation.
    let crate::fragindex::IndexOutcome::Built(mut index) = crate::fragindex::build(
        &file,
        plurx_core::transcode::CopyVideoOptions::new(false, false),
        base.path(),
        Duration::from_secs(30),
    )
    .await
    else {
        panic!("the fixture must have an AVC index");
    };
    index.promotion.indexed_hdr10_metadata = true;
    let hex = |byte: &str| byte.repeat(64);
    let engine = FragmentIndexEngineProvenance {
        engine_sha256: hex("e"),
        pipeline_sha256: hex("b"),
    };
    let blob = encode_cluster_fragment_index_blob_v3(&index, &hex("a"), &hex("7"), &engine)
        .expect("index blob");
    let output = cluster_fragment_index_output_identity(&index, &hex("a"), &hex("7"))
        .expect("index identity");
    let artifact = CopyIndexV3Artifact {
        blob_sha256: cluster_fragment_index_blob_sha256(&blob),
        contract_key: cluster_fragment_index_v3_key("fixture", file_id, &hex("a"), &output)
            .expect("index key"),
        catalog_namespace: "fixture".into(),
        file_id,
        source_sha256: hex("a"),
        contract_version: output.contract_version,
        output_contract_sha256: output.keyframe_table_sha256,
        init_contract_sha256: hex("7"),
        bytes: blob.len() as i64,
        built_by_node_id: NODE.into(),
        built_at_ms: 1,
        producer_engine_sha256: engine.engine_sha256,
    };
    let path = v3_blob_path(&v3_root(runtime), &artifact.blob_sha256).expect("blob path");
    std::fs::create_dir_all(path.parent().expect("blob directory")).expect("blob directory");
    std::fs::write(path, &blob).expect("index blob");
    let duration_ms = file.duration_ms.expect("duration");
    let video = plan_copy(
        &index,
        &crate::m7_copy::shipped_policy(index.timescale),
        &TrackDurations {
            video_ms: duration_ms,
            audio_ms: duration_ms,
            audio_bits_per_second: 0,
        },
    );
    assert!(video.entries.len() > 1, "the soundtrack must be cut");
    let demand = SplitTrueHdDemand {
        source_object_version: version,
        source_index: 0,
        video_stream_index: 0,
        video: artifact,
        plan: video.clone(),
    };
    let key = demand.key().expect("demand key");
    let ask = || soundtrack_ready(store.as_ref(), runtime, NODE, &file, demand.clone(), None);
    let latest = || async {
        store
            .latest_soundtrack_job(SoundtrackProof::TrueHd, &key, NODE)
            .await
            .expect("job")
            .expect("queued")
    };

    // The first play queues it. An older server then refused it for good.
    assert!(ask().await.expect("queue").is_none());
    let refused = latest().await;
    let settle = |code: &str| {
        let changed = rusqlite::Connection::open(&db)
            .expect("open fixture")
            .execute(
                "UPDATE background_jobs SET state='failed',failure_policy='terminal',
                 last_error_code=?1,attempt_errors=?1 WHERE id=?2",
                [code, &refused.id],
            )
            .expect("settle");
        assert_eq!(changed, 1);
    };
    settle("split_truehd_source_refused");
    assert!(ask().await.expect("refused").is_none());
    assert_eq!(latest().await.id, refused.id, "a refusal stands");
    settle("split_truehd_source_invalid");
    assert!(ask().await.expect("queue again").is_none());
    assert_ne!(latest().await.id, refused.id, "a misread title is retried");

    work_one(
        Arc::clone(&store),
        Arc::new(UnclusteredJobAuthority),
        &manager,
        NODE,
    )
    .await
    .expect("worker");
    let job = latest().await;
    assert_eq!(
        (job.state, job.last_error_code.as_deref()),
        (JobState::Succeeded, None)
    );
    let (_, reader) = ask().await.expect("ready").expect("a prepared soundtrack");

    // The cuts follow the video's, and together they are the whole soundtrack.
    let plan = reader.plan_on_unshifted_video(&video).expect("split plan");
    assert_eq!(plan.entries.len(), video.entries.len());
    let first_picture = times(&source, "0:v:0")
        .into_iter()
        .fold(f64::INFINITY, f64::min);
    let sound = times(&source, "0:a:0");
    let scale = f64::from(index.timescale);
    let shown = |row: &plurx_core::segplan::IndexRow| {
        (row.dts as f64 + row.first_cto.expect("composition offset") as f64) / scale
    };
    let shift = shown(&index.rows[0]) - first_picture;
    assert!(shift > 0.04, "the fixture must reorder its pictures");
    assert!(sound[0] > 0.6, "the fixture must delay its sound");
    let near = |a: f64, b: f64| (a - b).abs() <= 0.0011;
    let mut served = reader.init().bytes.clone();
    let reader = Arc::new(reader);
    for entry in 0..plan.entries.len() as u32 {
        let segment = Arc::clone(&reader)
            .materialize(entry, 0, 64 * 1024 * 1024)
            .await
            .expect("segment");
        // Every segment starts with the first major sync at or after the
        // picture its video segment starts with.
        let alone = base.path().join("segment.mp4");
        std::fs::write(&alone, [&reader.init().bytes[..], &segment.bytes].concat())
            .expect("segment media");
        let start = times(&alone, "0:a:0")[0];
        let row = index
            .rows
            .iter()
            .find(|row| row.dts == video.entries[entry as usize].start_ticks)
            .expect("indexed cut");
        let cut = if entry == 0 {
            sound[0] + shift
        } else {
            shown(row)
        };
        assert!(
            start > cut - 0.0011 && start < cut + SYNC_SECONDS + 0.0011,
            "segment {entry} starts at {start}, its picture at {cut}"
        );
        served.extend_from_slice(&segment.bytes);
    }
    let delivered = base.path().join("served.mp4");
    std::fs::write(&delivered, served).expect("served media");
    let placed = times(&delivered, "0:a:0");
    assert_eq!(placed.len(), sound.len());
    for (at, from) in placed.iter().zip(&sound) {
        assert!(near(*at, from + shift), "{from} is served at {at}");
    }
    let actual = access_units(&delivered);
    assert!(
        actual == expected,
        "served {} bytes of {}",
        actual.len(),
        expected.len()
    );
}
