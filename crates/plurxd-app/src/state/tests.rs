use super::*;
use plurx_core::domain::{
    DolbyVisionFacts, ItemEdit, ItemKind, NewItem, NewLibrary, PlaybackEventQuery, ProbeResult,
};

#[test]
fn subtitle_source_job_argv_has_no_index_pipe_and_ends_in_null_sentinel() {
    let temp = tempfile::tempdir().expect("stage root");
    let source = temp.path().join("movie.mkv");
    std::fs::write(&source, b"source").expect("source");
    let stamp =
        crate::fragment_index_cluster::source_stamp(&std::fs::metadata(&source).expect("metadata"));
    let plan = crate::subtitle_ride_along::RideAlongPlan::standalone_for_test(
        temp.path(),
        7,
        stamp,
        vec![0],
    )
    .expect("plan");
    let argv = subtitle_source_argv("/dev/fd/3", &[], &plan);
    assert!(argv.iter().all(|arg| arg != "pipe:1"));
    assert!(argv.last().is_some_and(|arg| arg.ends_with("[f=null]-")));
    assert!(argv.windows(2).any(|pair| pair == ["-i", "/dev/fd/3"]));
}

#[test]
fn subtitle_source_full_extracted_coverage_is_a_no_op_before_spawning() {
    use crate::subtitle_ride_along::{ProbedKind, ProbedTrack};
    use plurx_core::store::SubtitleSourcePublication;

    let tracks = [
        ProbedTrack::new_for_test(0, ProbedKind::Text, 1),
        ProbedTrack::new_for_test(1, ProbedKind::Pgs, 2),
    ];
    let mut row = SubtitleSourcePublication {
        file_id: 7,
        source_size: 10,
        source_mtime: 1,
        source_attestation: "a".repeat(64),
        node_id: "peer".to_owned(),
        ordinal: 0,
        kind: "text".to_owned(),
        format: "webvtt".to_owned(),
        verdict: "kept".to_owned(),
        attempts: 1,
        origin: "hydrated".to_owned(),
        sha256: "b".repeat(64),
        bytes: 5,
        published_at_ms: 1,
    };
    assert!(!subtitle_source_covered(&tracks, &[row.clone()]));
    row.origin = "extracted".to_owned();
    let text_row = row.clone();
    row.ordinal = 1;
    row.kind = "pgs".to_owned();
    row.format = "sup".to_owned();
    row.verdict = "transient".to_owned();
    row.attempts = i64::from(crate::subtitle_source::TRANSIENT_ATTEMPTS) - 1;
    assert!(!subtitle_source_covered(
        &tracks,
        &[text_row.clone(), row.clone()]
    ));
    row.attempts += 1;
    assert!(subtitle_source_covered(&tracks, &[text_row, row]));
}

#[test]
fn luminance_backfill_reads_stream_facts_without_opening_media() {
    let recovered = stored_luminance(
        r#"{"streams":[{"codec_type":"video","color_transfer":"smpte2084","side_data_list":[{"side_data_type":"Content light level metadata","max_content":4000,"max_average":1000},{"side_data_type":"Mastering display metadata","max_luminance":"40000000/10000"}]}]}"#,
    );
    assert_eq!(recovered.max_cll, Some(4000));
    assert_eq!(recovered.max_fall, Some(1000));
    assert_eq!(recovered.mastering_max_luminance, Some(4000));
    assert_eq!(recovered.luminance_source.as_deref(), Some("stream"));
    assert_eq!(stored_luminance("not json").luminance_source, None);
}

/// A file-backed catalogue with one library root and one movie item, for
/// driving the first-frame luminance backfill with a stubbed frame read.
struct LuminanceFixture {
    _dir: tempfile::TempDir,
    root: PathBuf,
    database: PathBuf,
    store: Arc<SqliteStore>,
    item: i64,
    jobs: Arc<JobManager>,
}

impl LuminanceFixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir().expect("fixture");
        let root = dir.path().join("library");
        std::fs::create_dir(&root).expect("library root");
        let database = dir.path().join("catalogue.sqlite");
        let store = Arc::new(SqliteStore::open(&database).expect("store"));
        let library = store
            .create_library(&NewLibrary {
                name: "HDR".to_owned(),
                kind: LibraryKind::Movies,
                paths: vec![root.clone()],
                anime: false,
            })
            .await
            .expect("library");
        let item = store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: "Fixture".to_owned(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item");
        let artwork = dir.path().join("artwork");
        std::fs::create_dir(&artwork).expect("artwork");
        let store_handle: Arc<dyn Store> = store.clone();
        let jobs = Arc::new(JobManager::new(store_handle, artwork));
        Self {
            _dir: dir,
            root,
            database,
            store,
            item,
            jobs,
        }
    }

    async fn document_walk_done(&self) {
        self.store
            .put_setting(keys::JOB_LUMINANCE_BACKFILL_DONE, "1")
            .await
            .expect("document walk done");
    }

    /// Seed one catalogued file whose on-disk identity matches its row.
    async fn row(
        &self,
        name: &str,
        hdr: Option<&str>,
        luminance_source: Option<&str>,
        transfer: &str,
    ) -> (i64, PathBuf) {
        let path = self.root.join(name);
        std::fs::write(&path, path.to_string_lossy().as_bytes()).expect("media stand-in");
        let (size, mtime) = scan::file_stat(&path).await.expect("stat");
        let id = self
                .store
                .upsert_file(
                    self.item,
                    path.to_str().expect("utf8 path"),
                    size,
                    mtime,
                    &ProbeResult {
                        hdr: hdr.map(str::to_owned),
                        luminance_source: luminance_source.map(str::to_owned),
                        raw_json: Some(format!(
                            r#"{{"streams":[{{"codec_type":"video","color_transfer":"{transfer}"}}],"path":"{}"}}"#,
                            path.display()
                        )),
                        ..Default::default()
                    },
                )
                .await
                .expect("file");
        (id, path)
    }

    async fn run<F, Fut>(&self, read_frame: F)
    where
        F: Fn(PathBuf) -> Fut,
        Fut: std::future::Future<
            Output = Result<
                Option<plurx_core::scan::probe::FrameLuminance>,
                plurx_core::error::ProbeError,
            >,
        >,
    {
        self.jobs
            .backfill_frame_luminance_with(read_frame, || std::future::ready(true))
            .await;
    }

    async fn run_with_self_check<F, Fut>(&self, read_frame: F, self_check: bool)
    where
        F: Fn(PathBuf) -> Fut,
        Fut: std::future::Future<
            Output = Result<
                Option<plurx_core::scan::probe::FrameLuminance>,
                plurx_core::error::ProbeError,
            >,
        >,
    {
        self.jobs
            .backfill_frame_luminance_with(read_frame, || std::future::ready(self_check))
            .await;
    }

    async fn cursor(&self) -> Option<String> {
        let key = self
            .jobs
            .local_job_key(keys::JOB_LUMINANCE_FRAME_BACKFILL_CURSOR);
        self.store.get_setting(&key).await.expect("cursor")
    }

    async fn done(&self) -> bool {
        self.store
            .get_setting(keys::JOB_LUMINANCE_FRAME_BACKFILL_DONE)
            .await
            .expect("stamp")
            .is_some()
    }

    async fn file(&self, id: i64) -> MediaFile {
        self.store.get_file(id).await.expect("read").expect("row")
    }

    /// Seed one SDR-catalogued file whose stored stream document carries
    /// the given colour signalling.
    async fn stream_row(
        &self,
        name: &str,
        codec: &str,
        bit_depth: i64,
        transfer: Option<&str>,
        primaries: Option<&str>,
    ) -> (i64, PathBuf) {
        let path = self.root.join(name);
        std::fs::write(&path, path.to_string_lossy().as_bytes()).expect("media stand-in");
        let (size, mtime) = scan::file_stat(&path).await.expect("stat");
        let mut stream = serde_json::json!({
            "codec_type": "video",
            "codec_name": codec,
            "pix_fmt": if bit_depth >= 10 { "yuv420p10le" } else { "yuv420p" },
        });
        if let Some(transfer) = transfer {
            stream["color_transfer"] = serde_json::json!(transfer);
        }
        if let Some(primaries) = primaries {
            stream["color_primaries"] = serde_json::json!(primaries);
        }
        let document = serde_json::json!({"streams": [stream], "path": path.display().to_string()});
        let id = self
            .store
            .upsert_file(
                self.item,
                path.to_str().expect("utf8 path"),
                size,
                mtime,
                &ProbeResult {
                    video_codec: Some(codec.to_owned()),
                    bit_depth: Some(bit_depth),
                    raw_json: Some(document.to_string()),
                    ..Default::default()
                },
            )
            .await
            .expect("file");
        (id, path)
    }

    async fn run_unsignalled<F, Fut>(&self, digest: &str, read_frame: F)
    where
        F: Fn(PathBuf) -> Fut,
        Fut: std::future::Future<Output = Result<serde_json::Value, plurx_core::error::ProbeError>>,
    {
        self.jobs
            .backfill_unsignalled_transfer_with(digest, read_frame, || std::future::ready(true))
            .await;
    }

    async fn run_unsignalled_with_self_check<F, Fut>(
        &self,
        digest: &str,
        read_frame: F,
        self_check: bool,
    ) where
        F: Fn(PathBuf) -> Fut,
        Fut: std::future::Future<Output = Result<serde_json::Value, plurx_core::error::ProbeError>>,
    {
        self.jobs
            .backfill_unsignalled_transfer_with(digest, read_frame, || {
                std::future::ready(self_check)
            })
            .await;
    }

    async fn unsignalled_cursor(&self) -> Option<String> {
        let key = self
            .jobs
            .local_job_key(keys::JOB_UNSIGNALLED_TRANSFER_BACKFILL_CURSOR);
        self.store.get_setting(&key).await.expect("cursor")
    }

    async fn unsignalled_done(&self) -> Option<String> {
        self.store
            .get_setting(keys::JOB_UNSIGNALLED_TRANSFER_BACKFILL_DONE)
            .await
            .expect("stamp")
    }

    /// A row catalogued as the stream read classified it: `hdr` and
    /// `hdr_format` from the same rules, for a signalled PQ or HLG stream.
    async fn signalled_hdr_row(&self, name: &str, codec: &str, transfer: &str) -> (i64, PathBuf) {
        let path = self.root.join(name);
        std::fs::write(&path, path.to_string_lossy().as_bytes()).expect("media stand-in");
        let (size, mtime) = scan::file_stat(&path).await.expect("stat");
        let document = serde_json::json!({"streams": [{
            "codec_type": "video", "codec_name": codec, "pix_fmt": "yuv420p10le",
            "color_transfer": transfer, "color_primaries": "bt2020"
        }], "path": path.display().to_string()});
        let classified = plurx_core::scan::probe::parse_probe_json(&document);
        let id = self
            .store
            .upsert_file(
                self.item,
                path.to_str().expect("utf8 path"),
                size,
                mtime,
                &ProbeResult {
                    video_codec: Some(codec.to_owned()),
                    bit_depth: Some(10),
                    hdr: classified.hdr,
                    hdr_format: classified.hdr_format,
                    raw_json: Some(document.to_string()),
                    ..Default::default()
                },
            )
            .await
            .expect("file");
        (id, path)
    }

    async fn run_hdr10plus<F, Fut>(&self, digest: &str, read_frame: F)
    where
        F: Fn(PathBuf) -> Fut,
        Fut: std::future::Future<Output = Result<serde_json::Value, plurx_core::error::ProbeError>>,
    {
        self.jobs
            .backfill_hdr10plus_frames_with(digest, read_frame, || std::future::ready(true))
            .await;
    }

    async fn hdr10plus_cursor(&self) -> Option<String> {
        let key = self
            .jobs
            .local_job_key(keys::JOB_HDR10PLUS_FRAME_BACKFILL_CURSOR);
        self.store.get_setting(&key).await.expect("cursor")
    }

    async fn hdr10plus_done(&self) -> Option<String> {
        self.store
            .get_setting(keys::JOB_HDR10PLUS_FRAME_BACKFILL_DONE)
            .await
            .expect("stamp")
    }
}

impl LuminanceFixture {
    /// A row catalogued from a record-less stream read, as a pre-v3 scan
    /// stored it: the stream's own HDR verdict and no packet-sample graft.
    async fn record_less_row(&self, name: &str, stream: serde_json::Value) -> (i64, PathBuf) {
        let path = self.root.join(name);
        std::fs::write(&path, path.to_string_lossy().as_bytes()).expect("media stand-in");
        let (size, mtime) = scan::file_stat(&path).await.expect("stat");
        let mut video = serde_json::json!({
            "index": 0, "codec_type": "video", "codec_name": "hevc",
            "pix_fmt": "yuv420p10le", "color_range": "tv",
            "color_transfer": "smpte2084", "color_primaries": "bt2020"
        });
        for (key, value) in stream.as_object().expect("stream fields") {
            video[key] = value.clone();
        }
        let document = serde_json::json!({"streams": [video], "path": path.display().to_string()});
        let mut classified = plurx_core::scan::probe::parse_probe_json(&document);
        classified.raw_json = Some(document.to_string());
        let id = self
            .store
            .upsert_file(
                self.item,
                path.to_str().expect("utf8 path"),
                size,
                mtime,
                &classified,
            )
            .await
            .expect("file");
        (id, path)
    }

    async fn run_dv_sample<F, Fut>(&self, digest: &str, read_graft: F)
    where
        F: Fn(PathBuf, String) -> Fut,
        Fut: std::future::Future<
            Output = Result<
                Option<plurx_core::scan::probe::PacketSampleRead>,
                plurx_core::error::ProbeError,
            >,
        >,
    {
        self.jobs
            .backfill_dv_packet_sample_with(digest, read_graft, || std::future::ready(true))
            .await;
    }

    async fn dv_sample_cursor(&self) -> Option<String> {
        let key = self
            .jobs
            .local_job_key(keys::JOB_DV_PACKET_SAMPLE_BACKFILL_CURSOR);
        self.store.get_setting(&key).await.expect("cursor")
    }

    async fn dv_sample_done(&self) -> Option<String> {
        self.store
            .get_setting(keys::JOB_DV_PACKET_SAMPLE_BACKFILL_DONE)
            .await
            .expect("stamp")
    }

    fn title_demand(&self, id: i64) -> i64 {
        rusqlite::Connection::open(&self.database)
            .expect("connection")
            .query_row(
                "SELECT COUNT(*) FROM dv_title_jobs_demand WHERE file_id = ?1",
                [id],
                |row| row.get(0),
            )
            .expect("title demand")
    }
}

/// What the reads saw: a first frame with no HDR10+ and, maybe, a graft.
fn sample_read(
    graft: Option<serde_json::Value>,
) -> Option<plurx_core::scan::probe::PacketSampleRead> {
    Some(plurx_core::scan::probe::PacketSampleRead {
        frame: serde_json::json!({"frames": [{"color_transfer": "smpte2084"}]}),
        graft,
    })
}

/// A verified Profile 8 packet sample of stream 0, as `verify` grafts it.
fn profile8_graft(base_transfer: &str) -> serde_json::Value {
    serde_json::json!({
        "origin": "source_packet_sample", "stream_index": 0,
        "sampled_profile": 8, "packets": 16, "base_transfer": base_transfer
    })
}

/// E-5738724726: record-less Dolby Vision titles catalogued before leaf probe
/// v3 stay plain HDR10, HDR10+ or HLG, so this walk gives each the scanner's
/// packet sample once per pipeline digest. A promoted row is never read
/// again, it gets the title demand a rescan would give it, and a graft
/// another pass writes meanwhile neither fences the promotion nor is lost.
#[tokio::test]
async fn dv_packet_sample_backfill_promotes_record_less_rows_once_per_pipeline_digest() {
    let fixture = LuminanceFixture::new().await;
    let (dv_id, dv) = fixture
        .record_less_row("in-band.mkv", serde_json::json!({}))
        .await;
    let (plain_id, plain) = fixture
        .record_less_row("plain.mkv", serde_json::json!({}))
        .await;
    let (hlg_id, hlg) = fixture
        .record_less_row(
            "hlg.mkv",
            serde_json::json!({"color_transfer": "arib-std-b67"}),
        )
        .await;
    // Relabelled HDR10+ by the HDR10+ walk; a scan's sample still wins.
    let (plus_id, plus) = fixture
        .record_less_row("plus.mkv", serde_json::json!({}))
        .await;
    rusqlite::Connection::open(&fixture.database)
        .expect("connection")
        .execute(
            "UPDATE files SET hdr_format = 'HDR10+' WHERE id = ?1",
            [plus_id],
        )
        .expect("HDR10+ label");
    // Not candidates: a record already decides it, AV1, 8-bit SDR HEVC.
    let (recorded_id, _) = fixture
        .record_less_row(
            "recorded.mkv",
            serde_json::json!({"side_data_list": [{
                "side_data_type": "DOVI configuration record",
                "dv_profile": 8, "dv_level": 6, "rpu_present_flag": 1,
                "el_present_flag": 0, "dv_bl_signal_compatibility_id": 1
            }]}),
        )
        .await;
    let (av1_id, _) = fixture
        .record_less_row("pq.mp4", serde_json::json!({"codec_name": "av1"}))
        .await;
    let (sdr_id, _) = fixture
        .record_less_row(
            "sdr.mkv",
            serde_json::json!({"pix_fmt": "yuv420p", "color_transfer": "bt709",
                               "color_primaries": "bt709"}),
        )
        .await;
    let untouched = [
        fixture.file(recorded_id).await,
        fixture.file(av1_id).await,
        fixture.file(sdr_id).await,
    ];
    assert_eq!(fixture.file(dv_id).await.hdr.as_deref(), Some("hdr10"));
    assert_eq!(fixture.title_demand(dv_id), 0);

    let reads = Arc::new(std::sync::Mutex::new(Vec::<PathBuf>::new()));
    let read_graft = {
        let reads = Arc::clone(&reads);
        let (dv, hlg, plus) = (dv.clone(), hlg.clone(), plus.clone());
        let database = fixture.database.clone();
        move |path: PathBuf, _probe_json: String| {
            reads.lock().expect("reads").push(path.clone());
            if path == dv {
                // Another pass grafts the document between the page read and
                // the write.
                rusqlite::Connection::open(&database)
                    .expect("connection")
                    .execute(
                        "UPDATE files SET probe_json = json_set(probe_json, \
                         '$.plurx_content_encoding', json('{\"witness\":1}')) WHERE path = ?1",
                        [path.to_str().expect("utf8 path")],
                    )
                    .expect("concurrent graft");
            }
            let answer = if path == dv || path == plus {
                Ok(sample_read(Some(profile8_graft("smpte2084"))))
            } else if path == hlg {
                // Verified, but a base this route cannot carry: no promotion.
                Ok(sample_read(Some(profile8_graft("bt709"))))
            } else {
                Ok(sample_read(None))
            };
            async move { answer }
        }
    };

    fixture.run_dv_sample("digest-one", &read_graft).await;
    assert_eq!(
        *reads.lock().expect("reads"),
        vec![dv.clone(), plain.clone(), hlg.clone(), plus.clone()],
        "only record-less HEVC rows a scan would frame-read are read, in id order"
    );
    let label = "Dolby Vision · Profile 8 (HDR10-compatible)";
    let promoted = fixture.file(dv_id).await;
    assert_eq!(promoted.hdr.as_deref(), Some("dolby_vision"));
    assert_eq!(promoted.hdr_format.as_deref(), Some(label));
    assert_eq!(promoted.dolby_vision.profile, Some(8));
    assert_eq!(promoted.dolby_vision.rpu_present, Some(true));
    assert_eq!(promoted.dolby_vision.bl_compat_id, None);
    assert!(promoted.dolby_vision.in_band_only);
    assert_eq!(fixture.title_demand(dv_id), 1, "a rescan's title demand");
    let document: serde_json::Value = serde_json::from_str(
        &fixture
            .store
            .get_file_probe_json(dv_id)
            .await
            .expect("probe")
            .expect("probe"),
    )
    .expect("document");
    assert_eq!(
        document["plurx_content_encoding"]["witness"], 1,
        "the graft written meanwhile survives the promotion"
    );
    assert_eq!(
        fixture.file(plus_id).await.hdr_format.as_deref(),
        Some(label),
        "the sample replaces an HDR10+ label, as in a scan"
    );
    for id in [plain_id, hlg_id] {
        let row = fixture.file(id).await;
        assert_ne!(row.hdr.as_deref(), Some("dolby_vision"));
        assert!(!row.dolby_vision.in_band_only);
        assert_eq!(fixture.title_demand(id), 0);
    }
    for row in &untouched {
        let now = fixture.file(row.id).await;
        assert_eq!(
            (now.hdr, now.hdr_format),
            (row.hdr.clone(), row.hdr_format.clone())
        );
    }
    assert_eq!(
        fixture.dv_sample_cursor().await,
        Some(format!("digest-one:{plus_id}"))
    );
    assert_eq!(fixture.dv_sample_done().await, None);

    // The next tick finds an empty page and stamps the digest complete.
    fixture.run_dv_sample("digest-one", &read_graft).await;
    assert_eq!(
        fixture.dv_sample_done().await.as_deref(),
        Some("digest-one")
    );
    fixture.run_dv_sample("digest-one", &read_graft).await;
    assert_eq!(
        reads.lock().expect("reads").len(),
        4,
        "a completed digest never reads again"
    );

    // Another digest walks again, but never the promoted rows.
    let promoted = serde_json::to_value(fixture.file(dv_id).await).expect("row");
    reads.lock().expect("reads").clear();
    fixture.run_dv_sample("digest-two", &read_graft).await;
    assert_eq!(*reads.lock().expect("reads"), vec![plain, hlg]);
    assert_eq!(
        serde_json::to_value(fixture.file(dv_id).await).expect("row"),
        promoted,
        "the promoted row is never written again"
    );
}

/// A tick reads at most `DV_PACKET_SAMPLE_READS_PER_TICK` rows, and a read
/// this node could not finish holds the cursor so the next tick resumes there.
#[tokio::test]
async fn dv_packet_sample_backfill_is_bounded_per_tick_and_resumes() {
    let fixture = LuminanceFixture::new().await;
    let mut rows = Vec::new();
    for index in 0..(DV_PACKET_SAMPLE_READS_PER_TICK + 4) {
        rows.push(
            fixture
                .record_less_row(&format!("title-{index:02}.mkv"), serde_json::json!({}))
                .await,
        );
    }
    let reads = Arc::new(std::sync::Mutex::new(Vec::<PathBuf>::new()));
    let interrupted = rows[DV_PACKET_SAMPLE_READS_PER_TICK + 1].1.clone();
    let interrupt = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let read_graft = {
        let (reads, interrupt) = (Arc::clone(&reads), Arc::clone(&interrupt));
        move |path: PathBuf, _probe_json: String| {
            reads.lock().expect("reads").push(path.clone());
            let answer = if path == interrupted && interrupt.swap(false, Ordering::Relaxed) {
                Err(plurx_core::error::ProbeError::Transient {
                    path: path.display().to_string(),
                    reason: "timed out".to_owned(),
                })
            } else {
                Ok(sample_read(None))
            };
            async move { answer }
        }
    };
    let paths = |range: std::ops::Range<usize>| {
        rows[range]
            .iter()
            .map(|(_, path)| path.clone())
            .collect::<Vec<_>>()
    };

    fixture.run_dv_sample("digest", &read_graft).await;
    assert_eq!(
        *reads.lock().expect("reads"),
        paths(0..DV_PACKET_SAMPLE_READS_PER_TICK)
    );
    let bound = rows[DV_PACKET_SAMPLE_READS_PER_TICK - 1].0;
    assert_eq!(
        fixture.dv_sample_cursor().await,
        Some(format!("digest:{bound}"))
    );

    // The second tick reads one row, then a transient failure stops it with
    // the cursor before the unfinished row.
    reads.lock().expect("reads").clear();
    fixture.run_dv_sample("digest", &read_graft).await;
    let start = DV_PACKET_SAMPLE_READS_PER_TICK;
    assert_eq!(*reads.lock().expect("reads"), paths(start..start + 2));
    assert_eq!(
        fixture.dv_sample_cursor().await,
        Some(format!("digest:{}", rows[start].0))
    );

    // The third resumes at the unfinished row and finishes the page.
    reads.lock().expect("reads").clear();
    fixture.run_dv_sample("digest", &read_graft).await;
    assert_eq!(*reads.lock().expect("reads"), paths(start + 1..rows.len()));
    fixture.run_dv_sample("digest", &read_graft).await;
    assert_eq!(fixture.dv_sample_done().await.as_deref(), Some("digest"));
}

fn hdr10plus_frame() -> serde_json::Value {
    serde_json::json!({"frames": [{
        "color_transfer": "smpte2084", "color_primaries": "bt2020",
        "side_data_list": [
            {"side_data_type": "Content light level metadata", "max_content": 0, "max_average": 0},
            {"side_data_type": "HDR Dynamic Metadata SMPTE2094-40 (HDR10+)"}
        ]
    }]})
}

/// E-3EDECE2CA6: HDR10+ titles catalogued before the scanner asked their
/// frames are labelled "HDR10" and never rescanned, so this walk relabels
/// them, once per pipeline digest, and leaves every other row alone.
#[tokio::test]
async fn hdr10plus_backfill_relabels_plain_hdr10_rows_once_per_pipeline_digest() {
    let fixture = LuminanceFixture::new().await;
    let (plus_id, plus) = fixture
        .signalled_hdr_row("plus.mkv", "hevc", "smpte2084")
        .await;
    let (plain_id, plain) = fixture
        .signalled_hdr_row("plain.mkv", "hevc", "smpte2084")
        .await;
    let (av1_id, av1) = fixture
        .signalled_hdr_row("plus.mp4", "av1", "smpte2084")
        .await;
    // Not candidates: HLG, and PQ H.264.
    let (hlg_id, _) = fixture
        .signalled_hdr_row("hlg.mkv", "hevc", "arib-std-b67")
        .await;
    let (h264_id, _) = fixture
        .signalled_hdr_row("pq264.mkv", "h264", "smpte2084")
        .await;
    assert_eq!(
        fixture.file(plus_id).await.hdr_format.as_deref(),
        Some("HDR10")
    );

    let reads = Arc::new(std::sync::Mutex::new(Vec::<PathBuf>::new()));
    let read_frame = {
        let reads = Arc::clone(&reads);
        let (plus, av1) = (plus.clone(), av1.clone());
        move |path: PathBuf| {
            reads.lock().expect("reads").push(path.clone());
            let answer = if path == plus || path == av1 {
                Ok(hdr10plus_frame())
            } else {
                Ok(frame_with_transfer("smpte2084"))
            };
            async move { answer }
        }
    };

    fixture.run_hdr10plus("digest-one", &read_frame).await;
    assert_eq!(
        *reads.lock().expect("reads"),
        vec![plus.clone(), plain.clone(), av1.clone()],
        "only plain-HDR10 HEVC and AV1 rows are read, in id order"
    );
    for (id, label) in [
        (plus_id, "HDR10+"),
        (av1_id, "HDR10+"),
        (plain_id, "HDR10"),
        (hlg_id, "HLG"),
        (h264_id, "HDR10"),
    ] {
        let row = fixture.file(id).await;
        assert_eq!(row.hdr_format.as_deref(), Some(label), "row {id}");
    }
    assert_eq!(fixture.file(plus_id).await.hdr.as_deref(), Some("hdr10"));
    assert_eq!(
        fixture.hdr10plus_cursor().await,
        Some(format!("digest-one:{av1_id}"))
    );
    assert_eq!(fixture.hdr10plus_done().await, None);

    fixture.run_hdr10plus("digest-one", &read_frame).await;
    assert_eq!(
        fixture.hdr10plus_done().await.as_deref(),
        Some("digest-one")
    );
    fixture.run_hdr10plus("digest-one", &read_frame).await;
    assert_eq!(
        reads.lock().expect("reads").len(),
        3,
        "a completed digest never reads again"
    );

    // Another digest walks again and reads only the rows still plain HDR10.
    reads.lock().expect("reads").clear();
    fixture.run_hdr10plus("digest-two", &read_frame).await;
    assert_eq!(*reads.lock().expect("reads"), vec![plain.clone()]);
}

impl LuminanceFixture {
    /// A Dolby Vision row as the stream read catalogues it: the Dolby Vision
    /// label, with the configuration record's profile and compatibility.
    async fn dolby_vision_row(&self, name: &str, profile: i64, compat: i64) -> (i64, PathBuf) {
        let path = self.root.join(name);
        std::fs::write(&path, path.to_string_lossy().as_bytes()).expect("media stand-in");
        self.dolby_vision_file(path, profile, compat).await
    }

    /// [`Self::dolby_vision_row`] for a file that is already on disk.
    async fn dolby_vision_file(&self, path: PathBuf, profile: i64, compat: i64) -> (i64, PathBuf) {
        let (size, mtime) = scan::file_stat(&path).await.expect("stat");
        let id = self
            .store
            .upsert_file(
                self.item,
                path.to_str().expect("utf8 path"),
                size,
                mtime,
                &ProbeResult {
                    video_codec: Some("hevc".to_owned()),
                    bit_depth: Some(10),
                    hdr: Some("dolby_vision".to_owned()),
                    hdr_format: Some(format!("Dolby Vision · Profile {profile}")),
                    dolby_vision: plurx_core::domain::DolbyVisionFacts {
                        profile: Some(profile),
                        bl_compat_id: Some(compat),
                        rpu_present: Some(true),
                        ..Default::default()
                    },
                    raw_json: Some("{}".to_owned()),
                    ..Default::default()
                },
            )
            .await
            .expect("file");
        (id, path)
    }
}

/// A Dolby Vision hybrid's own HDR10+ is invisible to the scan's label, so
/// this walk records it per file identity: once per file, positive and
/// negative, and again after the file is replaced. Generation waits for it.
#[tokio::test]
async fn authored_hdr10plus_walk_records_each_dolby_vision_title_once() {
    use plurx_core::transcode::hdr10plus_scan::HDR10PLUS_GENERATION_VERSION as VERSION;
    let fixture = LuminanceFixture::new().await;
    let (hybrid_id, hybrid) = fixture.dolby_vision_row("hybrid.mkv", 8, 1).await;
    let (plain_id, plain) = fixture.dolby_vision_row("p7.mkv", 7, 6).await;
    let (unreadable_id, unreadable) = fixture.dolby_vision_row("broken.mkv", 8, 1).await;
    // ffprobe exits cleanly without a frame: no answer, never "no HDR10+".
    let (empty_id, empty) = fixture.dolby_vision_row("empty.mkv", 7, 6).await;
    // Profile 5 has no HDR10 base: never read.
    let (p5_id, _) = fixture.dolby_vision_row("p5.mkv", 5, 0).await;
    let generation_ids = || async {
        fixture
            .store
            .hdr10plus_generation_candidates(0, VERSION, 16)
            .await
            .expect("generation candidates")
            .into_iter()
            .map(|row| row.id)
            .collect::<Vec<_>>()
    };
    assert!(
        generation_ids().await.is_empty(),
        "no title is scanned for generation before it is checked"
    );

    let reads = Arc::new(std::sync::Mutex::new(Vec::<PathBuf>::new()));
    let read_frame = {
        let reads = Arc::clone(&reads);
        let (hybrid, unreadable, empty) = (hybrid.clone(), unreadable.clone(), empty.clone());
        move |path: PathBuf| {
            reads.lock().expect("reads").push(path.clone());
            let answer = if path == hybrid {
                Ok(hdr10plus_frame())
            } else if path == empty {
                Ok(serde_json::json!({"frames": []}))
            } else if path == unreadable {
                Err(plurx_core::error::ProbeError::Parse("no frame".to_owned()))
            } else {
                Ok(frame_with_transfer("smpte2084"))
            };
            async move { answer }
        }
    };
    fixture
        .jobs
        .observe_hdr10plus_authored_with(&read_frame)
        .await;
    assert_eq!(
        *reads.lock().expect("reads"),
        vec![
            hybrid.clone(),
            plain.clone(),
            unreadable.clone(),
            empty.clone()
        ],
        "Dolby Vision titles with an HDR10 base, in id order"
    );
    let hybrid_row = fixture.file(hybrid_id).await;
    assert_eq!(hybrid_row.hdr10plus_authored, Some(true));
    assert!(plurx_core::playback::is_hdr10plus(&hybrid_row));
    assert_eq!(
        hybrid_row.hdr_format.as_deref(),
        Some("Dolby Vision · Profile 8"),
        "the label stays the Dolby Vision one"
    );
    let plain_row = fixture.file(plain_id).await;
    assert_eq!(plain_row.hdr10plus_authored, Some(false));
    assert!(!plurx_core::playback::is_hdr10plus(&plain_row));
    assert_eq!(fixture.file(unreadable_id).await.hdr10plus_authored, None);
    assert_eq!(fixture.file(empty_id).await.hdr10plus_authored, None);
    assert_eq!(fixture.file(p5_id).await.hdr10plus_authored, None);
    assert_eq!(
        generation_ids().await,
        vec![plain_id],
        "only a title checked and found without HDR10+ of its own is generated for"
    );

    // Observed titles are not read again; the unanswered ones are held back.
    reads.lock().expect("reads").clear();
    fixture
        .jobs
        .observe_hdr10plus_authored_with(&read_frame)
        .await;
    assert!(reads.lock().expect("reads").is_empty());

    // A replaced file is checked again.
    std::fs::write(
        &plain,
        b"a different, longer stand-in for the replaced file",
    )
    .expect("replace");
    let (size, mtime) = scan::file_stat(&plain).await.expect("stat");
    let mut probe = ProbeResult {
        video_codec: Some("hevc".to_owned()),
        hdr: Some("dolby_vision".to_owned()),
        hdr_format: Some("Dolby Vision · Profile 7".to_owned()),
        raw_json: Some("{}".to_owned()),
        ..Default::default()
    };
    probe.dolby_vision.profile = Some(7);
    probe.dolby_vision.bl_compat_id = Some(6);
    fixture
        .store
        .upsert_file(
            fixture.item,
            plain.to_str().expect("utf8"),
            size,
            mtime,
            &probe,
        )
        .await
        .expect("rescan");
    assert_eq!(
        fixture.file(plain_id).await.hdr10plus_authored,
        None,
        "stale"
    );
    assert!(generation_ids().await.is_empty());
    fixture
        .jobs
        .observe_hdr10plus_authored_with(&read_frame)
        .await;
    assert_eq!(*reads.lock().expect("reads"), vec![plain.clone()]);
    assert_eq!(fixture.file(plain_id).await.hdr10plus_authored, Some(false));
}

/// Two catalogues in one process number their titles alike. What one of them
/// could not read must not hold back the other's title.
#[tokio::test]
async fn authored_hdr10plus_walk_keeps_its_held_titles_to_its_own_catalogue() {
    let modified = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    let mut versions = Vec::new();
    for _ in 0..2 {
        let fixture = LuminanceFixture::new().await;
        let path = fixture.root.join("same.mkv");
        // The same identity in both: id, size and modification time.
        std::fs::write(&path, b"same bytes").expect("media stand-in");
        std::fs::File::options()
            .write(true)
            .open(&path)
            .and_then(|file| file.set_modified(modified))
            .expect("modification time");
        let (id, _) = fixture.dolby_vision_file(path, 8, 1).await;
        let file = fixture.file(id).await;
        versions.push((file.id, file.size, file.mtime));

        let reads = std::sync::atomic::AtomicUsize::new(0);
        fixture
            .jobs
            .observe_hdr10plus_authored_with(|_| {
                reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                async { Err(plurx_core::error::ProbeError::Parse("no frame".to_owned())) }
            })
            .await;
        assert_eq!(reads.into_inner(), 1, "each catalogue reads its own title");
    }
    assert_eq!(versions[0], versions[1]);
}

fn frame_with_transfer(transfer: &str) -> serde_json::Value {
    serde_json::json!({"frames": [{
        "color_transfer": transfer,
        "color_primaries": "bt2020",
        "side_data_list": [{
            "side_data_type": "Content light level metadata",
            "max_content": 1000, "max_average": 400
        }]
    }]})
}

/// Lab F4, 2026-10-11: titles catalogued SDR before the scanner asked the
/// first frame are never rescanned, so they need this walk to become HDR.
#[tokio::test]
async fn unsignalled_transfer_backfill_recatalogues_hdr_rows_once_per_pipeline_digest() {
    let fixture = LuminanceFixture::new().await;
    let (pq_id, pq) = fixture
        .stream_row("pq.mkv", "hevc", 10, Some("unknown"), None)
        .await;
    let (sdr_id, sdr) = fixture
        .stream_row("sdr10.mkv", "hevc", 10, Some("unknown"), None)
        .await;
    let (hlg_id, hlg) = fixture
        .stream_row("hlg.mkv", "hevc", 10, None, Some("bt2020"))
        .await;
    // Listed by the store's coarse filter (10-bit), skipped by the
    // scanner's eligibility: the stream signals its transfer.
    let (signalled_id, _) = fixture
        .stream_row("signalled.mkv", "hevc", 10, Some("bt709"), None)
        .await;
    // Not a candidate at all: 8-bit H.264.
    let (h264_id, _) = fixture
        .stream_row("h264.mkv", "h264", 8, Some("unknown"), None)
        .await;
    let (refused_id, refused) = fixture
        .stream_row("refused.mkv", "av1", 10, Some("unspecified"), None)
        .await;

    let reads = Arc::new(std::sync::Mutex::new(Vec::<PathBuf>::new()));
    let read_frame = {
        let reads = Arc::clone(&reads);
        let (pq, hlg, refused) = (pq.clone(), hlg.clone(), refused.clone());
        move |path: PathBuf| {
            reads.lock().expect("reads").push(path.clone());
            let answer = if path == pq {
                Ok(frame_with_transfer("smpte2084"))
            } else if path == hlg {
                Ok(frame_with_transfer("arib-std-b67"))
            } else if path == refused {
                Err(refusal(&path))
            } else {
                Ok(frame_with_transfer("bt709"))
            };
            async move { answer }
        }
    };

    fixture.run_unsignalled("digest-one", &read_frame).await;
    assert_eq!(
        *reads.lock().expect("reads"),
        vec![pq.clone(), sdr.clone(), hlg.clone(), refused.clone()],
        "only the rows a fresh scan would frame-read, in id order"
    );
    let recatalogued = fixture.file(pq_id).await;
    assert_eq!(
        (
            recatalogued.hdr.as_deref(),
            recatalogued.hdr_format.as_deref(),
            recatalogued.max_cll,
            recatalogued.max_fall,
            recatalogued.luminance_source.as_deref()
        ),
        (
            Some("hdr10"),
            Some("HDR10"),
            Some(1000),
            Some(400),
            Some("frame")
        )
    );
    let hlg_row = fixture.file(hlg_id).await;
    assert_eq!(
        (hlg_row.hdr.as_deref(), hlg_row.hdr_format.as_deref()),
        (Some("hlg"), Some("HLG"))
    );
    for id in [sdr_id, signalled_id, h264_id, refused_id] {
        let row = fixture.file(id).await;
        assert_eq!(row.hdr, None, "row {id} stays SDR");
        assert_eq!(row.luminance_source, None, "row {id} stays SDR");
    }
    assert_eq!(
        fixture.unsignalled_cursor().await,
        Some(format!("digest-one:{refused_id}")),
        "a frame that says SDR, an ineligible row and one refusal beside \
             successful reads all advance the cursor"
    );
    assert_eq!(fixture.unsignalled_done().await, None);

    // The next tick finds nothing after the cursor and stamps the digest;
    // a walk completed for this digest never reads again.
    fixture.run_unsignalled("digest-one", &read_frame).await;
    assert_eq!(
        fixture.unsignalled_done().await.as_deref(),
        Some("digest-one")
    );
    fixture.run_unsignalled("digest-one", &read_frame).await;
    assert_eq!(reads.lock().expect("reads").len(), 4);

    // Another pipeline digest — a new classification version or another
    // FFprobe build — walks again from the start, and reads only the rows
    // that are still SDR.
    reads.lock().expect("reads").clear();
    fixture.run_unsignalled("digest-two", &read_frame).await;
    assert_eq!(
        *reads.lock().expect("reads"),
        vec![sdr.clone(), refused.clone()]
    );
    assert_eq!(
        fixture.unsignalled_cursor().await,
        Some(format!("digest-two:{refused_id}"))
    );
}

#[tokio::test]
async fn unsignalled_transfer_backfill_holds_its_cursor_when_this_node_cannot_read() {
    use plurx_core::error::ProbeError;
    let fixture = LuminanceFixture::new().await;
    fixture
        .stream_row("first.mkv", "hevc", 10, Some("unknown"), None)
        .await;
    fixture
        .stream_row("second.mkv", "hevc", 10, Some("unknown"), None)
        .await;
    let spawn =
        |_path: PathBuf| async { Err(ProbeError::Spawn("No such file or directory".to_owned())) };
    fixture.run_unsignalled("digest", spawn).await;
    assert_eq!(
        fixture.unsignalled_cursor().await,
        None,
        "Spawn stops the page"
    );
    let transient = |path: PathBuf| async move {
        Err(ProbeError::Transient {
            path: path.display().to_string(),
            reason: "ffprobe exceeded 30 s".to_owned(),
        })
    };
    fixture.run_unsignalled("digest", transient).await;
    assert_eq!(
        fixture.unsignalled_cursor().await,
        None,
        "Transient stops the page"
    );
    let refuse_all = |path: PathBuf| async move { Err(refusal(&path)) };
    fixture
        .run_unsignalled_with_self_check("digest", refuse_all, false)
        .await;
    assert_eq!(
        fixture.unsignalled_cursor().await,
        None,
        "an all-refused page holds while ffprobe fails its self-check"
    );
    // An unmounted share holds the cursor without a read.
    let parked = fixture.root.with_extension("parked");
    std::fs::rename(&fixture.root, &parked).expect("unmount");
    std::fs::create_dir(&fixture.root).expect("empty mountpoint");
    let reads = Arc::new(std::sync::Mutex::new(Vec::<PathBuf>::new()));
    let recorded = {
        let reads = Arc::clone(&reads);
        move |path: PathBuf| {
            reads.lock().expect("reads").push(path);
            async { Ok(frame_with_transfer("smpte2084")) }
        }
    };
    fixture.run_unsignalled("digest", &recorded).await;
    assert!(
        reads.lock().expect("reads").is_empty(),
        "nothing is read while the root is away"
    );
    assert_eq!(fixture.unsignalled_cursor().await, None);
    assert_eq!(fixture.unsignalled_done().await, None);
}

/// Review finding on the frame walks: a page whose only reads were
/// refusals of corrupt files reset the cursor every tick, so two corrupt
/// files at the end of a library were re-read every 60 s and the walk
/// never stamped done. With ffprobe passing its self-check the refusals
/// are verdicts on those files and the walk completes.
#[tokio::test]
async fn frame_luminance_backfill_completes_past_a_page_of_corrupt_files() {
    let fixture = LuminanceFixture::new().await;
    fixture.document_walk_done().await;
    let (_, sdr) = fixture.row("sdr.mkv", None, None, "bt709").await;
    let (_, first) = fixture
        .row("corrupt-a.mkv", Some("hdr10"), Some("none"), "smpte2084")
        .await;
    let (second_id, second) = fixture
        .row("corrupt-b.mkv", Some("hdr10"), Some("none"), "smpte2084")
        .await;
    let reads = Arc::new(std::sync::Mutex::new(Vec::<PathBuf>::new()));
    let refuse_all = {
        let reads = Arc::clone(&reads);
        move |path: PathBuf| {
            reads.lock().expect("reads").push(path.clone());
            let answer = Err(refusal(&path));
            async move { answer }
        }
    };
    fixture.run(&refuse_all).await;
    assert_eq!(fixture.cursor().await, Some(second_id.to_string()));
    fixture.run(&refuse_all).await;
    assert!(fixture.done().await, "the walk completes");
    fixture.run(&refuse_all).await;
    assert_eq!(
        *reads.lock().expect("reads"),
        vec![first, second],
        "each corrupt file is read once, never again"
    );
    assert!(!reads.lock().expect("reads").contains(&sdr));
}

#[tokio::test]
async fn unsignalled_transfer_backfill_completes_past_a_page_of_corrupt_files() {
    let fixture = LuminanceFixture::new().await;
    let (ineligible_id, _) = fixture
        .stream_row("signalled.mkv", "hevc", 10, Some("bt709"), None)
        .await;
    let (_, first) = fixture
        .stream_row("corrupt-a.mkv", "hevc", 10, Some("unknown"), None)
        .await;
    let (second_id, second) = fixture
        .stream_row("corrupt-b.mkv", "hevc", 10, Some("unknown"), None)
        .await;
    let reads = Arc::new(std::sync::Mutex::new(Vec::<PathBuf>::new()));
    let refuse_all = {
        let reads = Arc::clone(&reads);
        move |path: PathBuf| {
            reads.lock().expect("reads").push(path.clone());
            let answer = Err(refusal(&path));
            async move { answer }
        }
    };
    // A node-wide refusal holds at the row before the first refused
    // read, keeping the ineligible row's advance.
    fixture
        .run_unsignalled_with_self_check("digest", &refuse_all, false)
        .await;
    assert_eq!(
        fixture.unsignalled_cursor().await,
        Some(format!("digest:{ineligible_id}"))
    );
    assert_eq!(fixture.unsignalled_done().await, None);
    // Once ffprobe passes its self-check the refusals are verdicts.
    reads.lock().expect("reads").clear();
    fixture.run_unsignalled("digest", &refuse_all).await;
    assert_eq!(
        fixture.unsignalled_cursor().await,
        Some(format!("digest:{second_id}"))
    );
    fixture.run_unsignalled("digest", &refuse_all).await;
    assert_eq!(fixture.unsignalled_done().await.as_deref(), Some("digest"));
    fixture.run_unsignalled("digest", &refuse_all).await;
    assert_eq!(*reads.lock().expect("reads"), vec![first, second]);
}

fn frame(max_cll: i64) -> plurx_core::scan::probe::FrameLuminance {
    plurx_core::scan::probe::FrameLuminance {
        max_cll: Some(max_cll),
        max_fall: Some(612),
        mastering_max_luminance: Some(4000),
    }
}

fn refusal(path: &Path) -> plurx_core::error::ProbeError {
    plurx_core::error::ProbeError::Failed {
        path: path.display().to_string(),
        code: Some(1),
        reason: "Invalid data found when processing input".to_owned(),
    }
}

#[tokio::test]
async fn frame_luminance_backfill_reads_none_rows_once_and_stamps_done() {
    let fixture = LuminanceFixture::new().await;
    let (sei_id, sei) = fixture
        .row("sei.mkv", Some("hdr10"), Some("none"), "smpte2084")
        .await;
    let (bare_id, bare) = fixture
        .row("bare.mkv", Some("hlg"), Some("none"), "arib-std-b67")
        .await;
    let (broken_id, broken) = fixture
        .row("broken.mkv", Some("hdr10"), Some("none"), "smpte2084")
        .await;
    // The stored-document walk stamps every unclassified HDR row `none`,
    // including Dolby Vision whose base layer is neither PQ nor HLG; the
    // scanner never frame-reads such a stream, so this walk does not.
    let (dv_id, _) = fixture
        .row("dv.mkv", Some("dolby_vision"), Some("none"), "bt709")
        .await;
    let (stream_id, _) = fixture
        .row("stream.mkv", Some("hdr10"), Some("stream"), "smpte2084")
        .await;
    let (sdr_id, _) = fixture.row("sdr.mkv", None, None, "bt709").await;

    let reads = Arc::new(std::sync::Mutex::new(Vec::<PathBuf>::new()));
    let read_frame = {
        let reads = Arc::clone(&reads);
        let (sei, broken) = (sei.clone(), broken.clone());
        move |path: PathBuf| {
            reads.lock().expect("reads").push(path.clone());
            let answer = if path == sei {
                Ok(Some(frame(2008)))
            } else if path == broken {
                Err(refusal(&path))
            } else {
                Ok(None)
            };
            async move { answer }
        }
    };

    // Nothing runs until the stored-document walk has finished: rows it
    // has not yet classified would otherwise fall behind this cursor.
    fixture.run(&read_frame).await;
    assert!(reads.lock().expect("reads").is_empty());
    fixture.document_walk_done().await;

    fixture.run(&read_frame).await;
    assert_eq!(
        *reads.lock().expect("reads"),
        vec![sei.clone(), bare.clone(), broken.clone()],
        "only PQ/HLG rows the document left none are read, in id order"
    );
    let read = fixture.file(sei_id).await;
    assert_eq!(
        (
            read.max_cll,
            read.max_fall,
            read.mastering_max_luminance,
            read.luminance_source.as_deref()
        ),
        (Some(2008), Some(612), Some(4000), Some("frame"))
    );
    for id in [bare_id, broken_id, dv_id] {
        let row = fixture.file(id).await;
        assert_eq!(row.luminance_source.as_deref(), Some("none"));
        assert_eq!(row.max_cll, None);
    }
    assert_eq!(
        fixture.file(stream_id).await.luminance_source.as_deref(),
        Some("stream")
    );
    assert_eq!(fixture.file(sdr_id).await.luminance_source, None);
    assert_eq!(
        fixture.cursor().await,
        Some(dv_id.to_string()),
        "a frame with nothing, a refusal beside successful reads and an \
             ineligible row all advance the cursor"
    );
    assert!(!fixture.done().await);

    // The next tick finds nothing after the cursor and stamps the walk
    // done; a stamped walk never reads again.
    fixture.run(&read_frame).await;
    assert!(fixture.done().await);
    let key = fixture
        .jobs
        .local_job_key(keys::JOB_LUMINANCE_FRAME_BACKFILL_CURSOR);
    fixture.store.put_setting(&key, "0").await.expect("rewind");
    fixture.run(&read_frame).await;
    assert_eq!(reads.lock().expect("reads").len(), 3);
}

#[tokio::test]
async fn frame_luminance_backfill_skips_stale_rows_but_waits_for_an_unavailable_root() {
    let fixture = LuminanceFixture::new().await;
    fixture.document_walk_done().await;
    let (changed_id, changed) = fixture
        .row("changed.mkv", Some("hdr10"), Some("none"), "smpte2084")
        .await;
    let (gone_id, gone) = fixture
        .row("gone.mkv", Some("hdr10"), Some("none"), "smpte2084")
        .await;
    let (dangling_id, dangling) = fixture
        .row("dangling.mkv", Some("hdr10"), Some("none"), "smpte2084")
        .await;
    let (kept_id, kept) = fixture
        .row("kept.mkv", Some("hdr10"), Some("none"), "smpte2084")
        .await;
    std::fs::write(&changed, b"a different, longer body than the catalogue saw")
        .expect("change on disk");
    std::fs::remove_file(&gone).expect("delete");
    std::fs::remove_file(&dangling).expect("replace with a link");
    // A dangling link where the platform has them; elsewhere the row is
    // simply another deleted file, with the same expected outcome.
    #[cfg(unix)]
    std::os::unix::fs::symlink(fixture.root.join("missing-target.mkv"), &dangling)
        .expect("dangling link");

    let reads = Arc::new(std::sync::Mutex::new(Vec::<PathBuf>::new()));
    let read_frame = {
        let reads = Arc::clone(&reads);
        move |path: PathBuf| {
            reads.lock().expect("reads").push(path);
            async { Ok(None) }
        }
    };

    // Unmounted share: the root is an empty directory (a mountpoint with
    // nothing on it). Nothing is read, nothing is skipped, the cursor
    // does not move.
    let parked = fixture.root.with_extension("parked");
    std::fs::rename(&fixture.root, &parked).expect("unmount");
    std::fs::create_dir(&fixture.root).expect("empty mountpoint");
    fixture.run(&read_frame).await;
    assert_eq!(
        fixture.cursor().await,
        None,
        "an empty mountpoint holds the cursor"
    );
    // Missing root entirely: the same.
    std::fs::remove_dir(&fixture.root).expect("remove mountpoint");
    fixture.run(&read_frame).await;
    assert_eq!(
        fixture.cursor().await,
        None,
        "a missing root holds the cursor"
    );
    assert!(reads.lock().expect("reads").is_empty());

    // Root back: a changed file is the rescan's, a deleted file and a
    // dangling link are stale rows the next scan reconciles; all three
    // advance without a read, and the intact file is read.
    std::fs::rename(&parked, &fixture.root).expect("remount");
    fixture.run(&read_frame).await;
    assert_eq!(*reads.lock().expect("reads"), vec![kept.clone()]);
    assert_eq!(fixture.cursor().await, Some(kept_id.to_string()));
    for id in [changed_id, gone_id, dangling_id, kept_id] {
        assert_eq!(
            fixture.file(id).await.luminance_source.as_deref(),
            Some("none")
        );
    }
    fixture.run(&read_frame).await;
    assert!(fixture.done().await);
}

#[tokio::test]
async fn frame_luminance_backfill_does_not_advance_when_the_reader_cannot_read() {
    use plurx_core::error::ProbeError;
    let fixture = LuminanceFixture::new().await;
    fixture.document_walk_done().await;
    let (first_id, _) = fixture
        .row("first.mkv", Some("hdr10"), Some("none"), "smpte2084")
        .await;
    let (second_id, _) = fixture
        .row("second.mkv", Some("hdr10"), Some("none"), "smpte2084")
        .await;

    // ffprobe could not run (missing, not executable, exit 126/127) and
    // ffprobe did not finish (timeout, signal) are not verdicts on a file.
    let spawn =
        |_path: PathBuf| async { Err(ProbeError::Spawn("No such file or directory".to_owned())) };
    fixture.run(spawn).await;
    assert_eq!(fixture.cursor().await, None, "Spawn stops the page");
    let transient = |path: PathBuf| async move {
        Err(ProbeError::Transient {
            path: path.display().to_string(),
            reason: "ffprobe exceeded 30 s".to_owned(),
        })
    };
    fixture.run(transient).await;
    assert_eq!(fixture.cursor().await, None, "Transient stops the page");

    // Every read in a page refused, with more than one attempted, is a
    // statement about the reader, not about those files.
    let refuse_all = |path: PathBuf| async move { Err(refusal(&path)) };
    fixture.run_with_self_check(refuse_all, false).await;
    assert_eq!(
        fixture.cursor().await,
        None,
        "an all-refused page holds while ffprobe fails its self-check"
    );
    assert!(!fixture.done().await);

    // One refusal beside a successful read is a statement about one file.
    let first = fixture.file(first_id).await.path;
    let refuse_first = move |path: PathBuf| {
        let answer = if path == first {
            Err(refusal(&path))
        } else {
            Ok(None)
        };
        async move { answer }
    };
    fixture.run(&refuse_first).await;
    assert_eq!(fixture.cursor().await, Some(second_id.to_string()));
    fixture.run(&refuse_first).await;
    assert!(fixture.done().await);
}

#[tokio::test]
async fn frame_luminance_backfill_stops_on_a_store_error_and_survives_a_fenced_write() {
    let fixture = LuminanceFixture::new().await;
    fixture.document_walk_done().await;
    let (raced_id, raced) = fixture
        .row("raced.mkv", Some("hdr10"), Some("none"), "smpte2084")
        .await;
    let (refused_id, _) = fixture
        .row("refused.mkv", Some("hdr10"), Some("none"), "smpte2084")
        .await;
    // A store write that fails stops the page where it is.
    rusqlite::Connection::open(&fixture.database)
        .expect("trigger connection")
        .execute_batch(
            "CREATE TRIGGER refuse_frame BEFORE UPDATE OF luminance_source ON files
                   WHEN NEW.luminance_source = 'frame'
                 BEGIN SELECT RAISE(ABORT, 'refused by the fixture'); END;",
        )
        .expect("refusing trigger");

    // The first row is rescanned between the listing and the write (its
    // probe document changes), so its write matches no row: fenced, not
    // an error, and the trigger never fires for it.
    let read_frame = {
        let store = Arc::clone(&fixture.store);
        let item = fixture.item;
        let raced = raced.clone();
        move |path: PathBuf| {
            let store = Arc::clone(&store);
            let raced = raced.clone();
            async move {
                if path == raced {
                    let (size, mtime) = scan::file_stat(&path).await.expect("stat");
                    store
                            .upsert_file(
                                item,
                                path.to_str().expect("utf8"),
                                size,
                                mtime,
                                &ProbeResult {
                                    hdr: Some("hdr10".to_owned()),
                                    luminance_source: Some("none".to_owned()),
                                    raw_json: Some(
                                        r#"{"streams":[{"codec_type":"video","color_transfer":"smpte2084"}],"rescanned":true}"#
                                            .to_owned(),
                                    ),
                                    ..Default::default()
                                },
                            )
                            .await
                            .expect("concurrent rescan");
                }
                Ok(Some(frame(1000)))
            }
        }
    };
    fixture.run(&read_frame).await;
    let raced_row = fixture.file(raced_id).await;
    assert_eq!(raced_row.luminance_source.as_deref(), Some("none"));
    assert_eq!(raced_row.max_cll, None, "the fenced write changed nothing");
    assert_eq!(
        fixture.file(refused_id).await.luminance_source.as_deref(),
        Some("none")
    );
    assert_eq!(
        fixture.cursor().await,
        Some(raced_id.to_string()),
        "the fenced row advances; the failed write holds the cursor before it"
    );

    rusqlite::Connection::open(&fixture.database)
        .expect("trigger connection")
        .execute_batch("DROP TRIGGER refuse_frame;")
        .expect("drop trigger");
    fixture.run(&read_frame).await;
    let refused_row = fixture.file(refused_id).await;
    assert_eq!(refused_row.luminance_source.as_deref(), Some("frame"));
    assert_eq!(refused_row.max_cll, Some(1000));
    assert_eq!(fixture.cursor().await, Some(refused_id.to_string()));
}

#[tokio::test]
async fn playback_preparation_is_durable_exact_and_independent_of_discovery() {
    use plurx_core::store::{ClusterFragmentIndexStore as _, UserStore as _};
    use plurx_core::transcode::CopyVideoOptions;
    let store = SqliteStore::open_in_memory().expect("store");
    store
        .put_setting(
            &plurx_core::store::background_jobs::job_pause_key(Some("analysis")),
            "true",
        )
        .await
        .expect("pause analysis discovery");
    let library = store
        .create_library(&NewLibrary {
            name: "Movies".to_owned(),
            kind: LibraryKind::Movies,
            paths: Vec::new(),
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "First play".to_owned(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    // Deliberately absent: enqueueing must not hash or open the media.
    let id = store
        .upsert_file(
            item,
            "/absent/first-play.mkv",
            100,
            1,
            &ProbeResult {
                video_codec: Some("hevc".to_owned()),
                hdr: Some("dolby_vision".to_owned()),
                ..Default::default()
            },
        )
        .await
        .expect("file");
    let file = store.get_file(id).await.expect("read").expect("file");
    let strip = CopyVideoOptions::new(true, false);
    let convert = strip.with_dolby_vision_conversion(true);
    for principal in [
        plurx_core::playback_principal::PlaybackPrincipal::sharing(
            uuid::Uuid::new_v4(),
            &"a".repeat(64),
        )
        .expect("shared demand"),
        plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 0 },
        plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: -1 },
    ] {
        let viewer = PlaybackViewerDemand {
            principal,
            playback_id: "refused-demand".to_owned(),
        };
        assert!(enqueue_copy_preparation_for_object_with_viewer(
            &store,
            "node-a",
            &file,
            convert,
            None,
            Some(&viewer)
        )
        .await
        .is_err());
        assert!(store
            .analysis_requests(10)
            .await
            .expect("no anonymous queue write")
            .is_empty());
    }
    let first = enqueue_copy_preparation(&store, "node-a", &file, convert)
        .await
        .expect("first request");
    let retry = enqueue_copy_preparation(&store, "node-a", &file, convert)
        .await
        .expect("joined request");
    let other = enqueue_copy_preparation(&store, "node-a", &file, strip)
        .await
        .expect("different recipe");
    let bound =
        enqueue_copy_preparation_for_object(&store, "node-a", &file, convert, Some("object-a"))
            .await
            .expect("bound request");
    let repeated =
        enqueue_copy_preparation_for_object(&store, "node-a", &file, convert, Some("object-a"))
            .await
            .expect("joined bound request");
    let moved =
        enqueue_copy_preparation_for_object(&store, "node-a", &file, convert, Some("object-b"))
            .await
            .expect("new object request");
    assert_eq!(bound.request_id, repeated.request_id);
    assert_ne!(
        bound.request_id, moved.request_id,
        "same catalog size/mtime cannot hide an object change"
    );
    assert_eq!(first.request_id, retry.request_id);
    assert_ne!(first.request_id, other.request_id);
    assert_eq!(first.state, "queued");
    assert_eq!(
        first.video_identity,
        crate::fragindex::identity_for(&file, convert).argv_fingerprint
    );
    assert_eq!(first.target_node_id, "node-a");
    assert_eq!(first.priority, "normal");
    assert!(!first.force_rebuild);
    let viewer = store
        .create_user("first-play-viewer", "hash", false)
        .await
        .expect("viewer");
    let joined = enqueue_copy_preparation_for_object_with_viewer(
        &store,
        "node-a",
        &file,
        convert,
        None,
        Some(&PlaybackViewerDemand {
            principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                user_id: viewer.id,
            },
            playback_id: "first-play".into(),
        }),
    )
    .await
    .expect("viewer joins exact preparation");
    assert_eq!(joined.request_id, first.request_id);
    let promoted = store
        .analysis_request(&first.request_id)
        .await
        .expect("read viewer demand")
        .expect("request");
    assert_eq!(promoted.priority, "foreground");
    assert_eq!(promoted.trigger, "playback");
    assert_eq!(promoted.requested_generation, first.requested_generation);
    assert_eq!(
        store.analysis_requests(10).await.expect("requests").len(),
        4
    );
    assert_eq!(
        store
            .get_setting(&plurx_core::store::background_jobs::job_pause_key(Some(
                "analysis"
            )))
            .await
            .expect("setting")
            .as_deref(),
        Some("true")
    );
}

/// Attest the FFmpeg engine, then pause the clock for a wake-path test.
///
/// The analysis worker attests the engine before its first claim: `ffmpeg
/// -version`, `ldd`, and a hash of every object the engine loads. Those are
/// child processes, and tokio's paused clock runs on while the runtime waits
/// for one, so under `start_paused` the two virtual seconds these tests allow
/// were spent on the engine's real size, not on the wake path: with the CI
/// image's Jellyfin FFmpeg 8 the bound expired before the first claim. The
/// engine identity is per process and a daemon holds it long before a viewer
/// asks, so the tests establish it first. What follows is Store work on
/// blocking tasks, which holds the paused clock still; the bound is then a
/// comparison of virtual time against the worker's polling delay alone.
async fn pause_clock_with_engine_attested() {
    plurx_core::testfixtures::require_ffmpeg();
    crate::ffmpeg::fragment_index_engine_digest().await;
    assert!(
        crate::ffmpeg::fragment_index_engine_is_current().await,
        "the fixture FFmpeg engine attests before the clock is paused"
    );
    tokio::time::pause();
}

#[tokio::test]
async fn playback_preparation_wakes_busy_analysis_for_any_live_request_waiter() {
    pause_clock_with_engine_attested().await;
    use plurx_core::store::{
        BackgroundJobStore as _, ClusterFragmentIndexStore as _, UserStore as _,
    };
    use plurx_core::transcode::CopyVideoOptions;

    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let library = store
        .create_library(&NewLibrary {
            name: "Movies".to_owned(),
            kind: LibraryKind::Movies,
            paths: Vec::new(),
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Viewer demand".to_owned(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let id = store
        .upsert_file(
            item,
            "/absent/viewer-demand.mkv",
            100,
            1,
            &ProbeResult {
                video_codec: Some("h264".to_owned()),
                ..Default::default()
            },
        )
        .await
        .expect("file");
    let file = store.get_file(id).await.expect("read file").expect("file");
    let artwork = tempfile::tempdir().expect("artwork");
    let transcode_dir = crate::test_tempdir().expect("transcode");
    let jobs = manager(store.clone(), artwork.path());
    let transcode = Arc::new(TranscodeManager::new(
        store.clone(),
        transcode_dir.path().join("work"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    let _playback = transcode.test_mark_live_waiting();
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let consumer = tokio::spawn(
        Arc::clone(&jobs).background_work_loop_with_ready(Arc::clone(&transcode), Some(ready_tx)),
    );
    // Measure the wake path from a subscribed worker.
    ready_rx.await.expect("analysis worker subscribed");
    let request = enqueue_copy_preparation(
        store.as_ref(),
        "test-node",
        &file,
        CopyVideoOptions::new(false, false),
    )
    .await
    .expect("enqueue");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(
        store
            .analysis_request(&request.request_id)
            .await
            .expect("read")
            .expect("row")
            .attempts,
        0,
        "busy playback must leave maintenance unclaimed"
    );
    let user = store
        .create_user("busy-source-viewer", "hash", false)
        .await
        .expect("viewer");
    enqueue_copy_preparation_for_object_with_viewer(
        store.as_ref(),
        "test-node",
        &file,
        CopyVideoOptions::new(false, false),
        None,
        Some(&PlaybackViewerDemand {
            principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                user_id: user.id,
            },
            playback_id: "busy-source-playback".into(),
        }),
    )
    .await
    .expect("join requesting viewer");
    // The node-local half of the rule; the Store half (the claim's own
    // capacity decision) needs a claimed row, which the worker takes below.
    assert!(
        jobs.analysis_source_local_rule(&transcode, &request).await,
        "any live request waiter permits the source read on a busy node"
    );
    assert!(
        !jobs
            .analysis_source_may_continue(&transcode, Some(&request))
            .await,
        "queued viewer demand wakes the worker but does not grant source ownership"
    );
    assert!(
        !jobs.analysis_source_may_continue(&transcode, None).await,
        "ordinary maintenance still yields"
    );
    let admitted = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let current = store
                .analysis_request(&request.request_id)
                .await
                .expect("request read")
                .expect("request kept");
            if current.fence > 0 {
                break current;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    consumer.abort();
    let _ = consumer.await;
    assert!(
        admitted.is_ok(),
        "a busy worker must admit a source read with any live request waiter: {:?}",
        store.analysis_request(&request.request_id).await
    );
    let interest = plurx_core::store::AnalysisViewerInterest {
        analysis_request_id: request.request_id.clone(),
        requested_generation: request.requested_generation.clone(),
        pipeline_version: request.pipeline_version.clone(),
        video_identity: request.video_identity.clone(),
        target_node_id: request.target_node_id.clone(),
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
            user_id: user.id,
        },
        playback_id: "busy-source-playback".into(),
        now_ms: clock_ms(),
    };
    store
        .cancel_waiter(plurx_core::store::background_jobs::CancelWaiter {
            scope: "playback-analysis".into(),
            request_id: interest.consumer_id(),
            now_ms: clock_ms(),
        })
        .await
        .expect("retire viewer");
    let lost = tokio_util::sync::CancellationToken::new();
    tokio::time::timeout(
        Duration::from_secs(1),
        jobs.wait_for_cluster_fragment_index_stop(
            &transcode,
            Some(&request),
            &lost,
            &AnalysisAttestationBudget::default(),
        ),
    )
    .await
    .expect("departed viewer stops source attestation");
    assert!(!lost.is_cancelled(), "viewer departure is not claim loss");
}

#[tokio::test]
async fn playback_preparation_wakes_idle_analysis_within_two_seconds() {
    pause_clock_with_engine_attested().await;
    use plurx_core::store::ClusterFragmentIndexStore as _;
    use plurx_core::transcode::CopyVideoOptions;

    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let library = store
        .create_library(&NewLibrary {
            name: "Movies".to_owned(),
            kind: LibraryKind::Movies,
            paths: Vec::new(),
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Viewer demand".to_owned(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let id = store
        .upsert_file(
            item,
            "/absent/viewer-demand.mkv",
            100,
            1,
            &ProbeResult {
                video_codec: Some("h264".to_owned()),
                ..Default::default()
            },
        )
        .await
        .expect("file");
    let file = store.get_file(id).await.expect("read file").expect("file");
    let artwork = tempfile::tempdir().expect("artwork");
    let transcode_dir = crate::test_tempdir().expect("transcode");
    let jobs = manager(store.clone(), artwork.path());
    let transcode = Arc::new(TranscodeManager::new(
        store.clone(),
        transcode_dir.path().join("work"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
    let consumer =
        tokio::spawn(Arc::clone(&jobs).background_work_loop_with_ready(transcode, Some(ready_tx)));
    // Measure the wake path from an idle subscribed worker. `ready` fires as
    // the worker subscribes, before its first pass, and a request enqueued
    // during that pass is claimed by it with no wake at all. With the clock
    // paused this sleep returns only once every task is parked, so the first
    // pass is over and the worker is inside its polling delay (five seconds
    // or more) when the request arrives: only the wake can admit it within
    // two.
    ready_rx.await.expect("analysis worker subscribed");
    tokio::time::sleep(Duration::from_millis(100)).await;
    let request = enqueue_copy_preparation(
        store.as_ref(),
        "test-node",
        &file,
        CopyVideoOptions::new(false, false),
    )
    .await
    .expect("enqueue");
    let admitted = tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            let current = store
                .analysis_request(&request.request_id)
                .await
                .expect("request read")
                .expect("request kept");
            if current.attempts > 0 {
                break current;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await;
    consumer.abort();
    let _ = consumer.await;
    assert!(
        admitted.is_ok(),
        "an idle worker must admit the exact playback request before the ordinary polling delay"
    );
}

fn lease_heartbeat(
    renew_every_ms: u64,
    metrics: &Arc<AnalysisRuntimeMetrics>,
    stop: &tokio_util::sync::CancellationToken,
    lost: &tokio_util::sync::CancellationToken,
) -> LeaseHeartbeat {
    LeaseHeartbeat {
        queue: "fragment-index",
        row: "cache-key:node-a".to_owned(),
        fence: 7,
        attempts: 1,
        known_expiry_ms: clock_ms() + 60_000,
        lease_ms: 60_000,
        renew_every: Duration::from_millis(renew_every_ms),
        metrics: metrics.clone(),
        stop: stop.clone(),
        lost: lost.clone(),
    }
}

/// A store error is not a lost lease.
///
/// `STORE_TIMEOUT` is three seconds against a sixty-second lease. Treating
/// the first timeout as a loss throws away a build this node still holds
/// the right to finish — and, when the error is permanent rather than
/// transient, abandons every job the queue ever claims.
#[tokio::test(start_paused = true)]
async fn a_renewal_error_is_retried_rather_than_treated_as_a_lost_lease() {
    let attempts = Arc::new(AtomicU64::new(0));
    let metrics = Arc::new(AnalysisRuntimeMetrics::default());
    let stop = tokio_util::sync::CancellationToken::new();
    let lost = tokio_util::sync::CancellationToken::new();
    let counter = Arc::clone(&attempts);
    let renew = move |_now: i64, _expires: i64| {
        let counter = Arc::clone(&counter);
        async move {
            let attempt = counter.fetch_add(1, Ordering::SeqCst);
            if attempt < 2 {
                Err(StoreError::Database("store timeout".to_owned()))
            } else {
                Ok(true)
            }
        }
    };
    let heartbeat = tokio::spawn(lease_heartbeat(15_000, &metrics, &stop, &lost).run(renew));
    // Three ticks inside one sixty-second lease: two errors at 15 s and
    // 30 s, and the renewal that succeeds at 45 s.
    tokio::time::sleep(Duration::from_millis(50_000)).await;
    assert!(
        !lost.is_cancelled(),
        "two store errors inside one lease must not abandon the claim"
    );
    assert!(attempts.load(Ordering::SeqCst) >= 3);
    assert_eq!(metrics.lease_count(LeaseEvent::RenewFailed), 2);
    assert!(metrics.lease_count(LeaseEvent::Renewed) >= 1);
    assert_eq!(metrics.lease_count(LeaseEvent::Expired), 0);
    stop.cancel();
    heartbeat.await.expect("heartbeat retires");
}

/// The first tick belongs to the claim that just happened.
///
/// `tokio::time::interval` completes its first tick immediately. With a
/// renewal that always fails, the old loop cancelled `lost` microseconds
/// after the claim — before the worker had read the catalog row — and the
/// worker then returned without writing anything at all.
#[tokio::test(start_paused = true)]
async fn the_immediate_first_tick_does_not_renew() {
    let attempts = Arc::new(AtomicU64::new(0));
    let counter = Arc::clone(&attempts);
    let stop = tokio_util::sync::CancellationToken::new();
    let lost = tokio_util::sync::CancellationToken::new();
    let metrics = Arc::new(AnalysisRuntimeMetrics::default());
    let heartbeat = tokio::spawn(lease_heartbeat(20_000, &metrics, &stop, &lost).run(
        move |_now, _expires| {
            let counter = Arc::clone(&counter);
            async move {
                counter.fetch_add(1, Ordering::SeqCst);
                Ok(false)
            }
        },
    ));
    tokio::time::sleep(Duration::from_millis(1_000)).await;
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        0,
        "the heartbeat must not renew before its first interval elapses"
    );
    assert!(!lost.is_cancelled());
    tokio::time::sleep(Duration::from_millis(25_000)).await;
    assert!(lost.is_cancelled(), "a row that is no longer ours is lost");
    heartbeat.await.expect("heartbeat retires");
    stop.cancel();
}

/// A renewal that never succeeds self-fences when the lease runs out — and
/// not one tick before.
#[tokio::test(start_paused = true)]
async fn a_permanently_failing_renewal_self_fences_at_the_deadline() {
    let metrics = Arc::new(AnalysisRuntimeMetrics::default());
    let stop = tokio_util::sync::CancellationToken::new();
    let lost = tokio_util::sync::CancellationToken::new();
    let heartbeat = tokio::spawn(
        lease_heartbeat(20_000, &metrics, &stop, &lost)
            .run(|_now, _expires| async { Err(StoreError::Database("refused".to_owned())) }),
    );
    tokio::time::sleep(Duration::from_millis(55_000)).await;
    assert!(
        !lost.is_cancelled(),
        "the lease is still held while renewals are merely failing"
    );
    tokio::time::sleep(Duration::from_millis(10_000)).await;
    assert!(
        lost.is_cancelled(),
        "the lease must self-fence once it has actually expired"
    );
    assert_eq!(metrics.lease_count(LeaseEvent::Expired), 1);
    assert_eq!(metrics.lease_count(LeaseEvent::Lost), 0);
    heartbeat.await.expect("heartbeat retires");
    stop.cancel();
}

/// Retirement must not be reported as a loss.
#[tokio::test(start_paused = true)]
async fn stopping_the_heartbeat_is_not_a_lost_lease() {
    let metrics = Arc::new(AnalysisRuntimeMetrics::default());
    let stop = tokio_util::sync::CancellationToken::new();
    let lost = tokio_util::sync::CancellationToken::new();
    let heartbeat = tokio::spawn(
        lease_heartbeat(20_000, &metrics, &stop, &lost).run(|_now, _expires| async { Ok(true) }),
    );
    tokio::time::sleep(Duration::from_millis(45_000)).await;
    stop.cancel();
    heartbeat.await.expect("heartbeat retires");
    assert!(!lost.is_cancelled());
    assert_eq!(metrics.lease_count(LeaseEvent::Lost), 0);
    assert_eq!(metrics.lease_count(LeaseEvent::Expired), 0);
    assert_eq!(metrics.lease_count(LeaseEvent::Renewed), 2);
}

/// Retirement is not a lost lease.
///
/// The worker settles the row and *then* the heartbeat's interrupted
/// renewal resolves `Ok(false)`, because the row is no longer `running`.
/// Reporting that as a loss is how the signal this milestone exists to
/// create becomes noise nobody reads.
#[tokio::test(start_paused = true)]
async fn a_renewal_that_loses_to_retirement_is_not_reported_as_a_loss() {
    let metrics = Arc::new(AnalysisRuntimeMetrics::default());
    let stop = tokio_util::sync::CancellationToken::new();
    let lost = tokio_util::sync::CancellationToken::new();
    let settling = stop.clone();
    let heartbeat = tokio::spawn(lease_heartbeat(20_000, &metrics, &stop, &lost).run(
        move |_now, _expires| {
            let settling = settling.clone();
            async move {
                // The outcome write lands while this renewal is in flight.
                settling.cancel();
                Ok(false)
            }
        },
    ));
    tokio::time::sleep(Duration::from_millis(25_000)).await;
    heartbeat.await.expect("heartbeat retires");
    assert!(
        !lost.is_cancelled(),
        "a row settled by this worker is not a lease it lost"
    );
    assert_eq!(metrics.lease_count(LeaseEvent::Lost), 0);
}

fn outcome_job() -> plurx_core::store::ClusterFragmentIndexJob {
    plurx_core::store::ClusterFragmentIndexJob {
        cache_key: "cache-key".to_owned(),
        file_id: 42,
        source_size: 10_000,
        source_mtime: 1,
        source_sha256: "a".repeat(64),
        pipeline_sha256: "b".repeat(64),
        priority: "normal".to_owned(),
        trigger: "background".to_owned(),
        target_node_id: "node-a".to_owned(),
        state: "running".to_owned(),
        owner_node_id: "node-a".to_owned(),
        fence: 7,
        lease_expires_ms: 1_000,
        attempts: 3,
        not_before_ms: 0,
        created_at_ms: 0,
        updated_at_ms: 0,
        last_error_code: String::new(),
        attempt_errors: String::new(),
        index_retry_deadline_ms: 0,
        index_diagnostic_json: String::new(),
    }
}

/// An outcome write that matched no row, or that the store refused, is
/// counted rather than discarded. Eighteen call sites used to write
/// `let _ = …`, so a queue failing every job it claimed said nothing.
#[test]
fn an_outcome_write_that_does_not_land_is_counted() {
    let metrics = AnalysisRuntimeMetrics::default();
    let job = outcome_job();
    assert!(record_analysis_outcome(
        &metrics,
        &job,
        "fail",
        "source_unavailable",
        Ok(true)
    ));
    assert_eq!(metrics.lease_count(LeaseEvent::OutcomeWriteLost), 0);

    assert!(!record_analysis_outcome(
        &metrics,
        &job,
        "fail",
        "source_unavailable",
        Ok(false)
    ));
    assert!(!record_analysis_outcome(
        &metrics,
        &job,
        "complete",
        "",
        Err(StoreError::Database("refused".to_owned()))
    ));
    assert_eq!(metrics.lease_count(LeaseEvent::OutcomeWriteLost), 2);
}

#[test]
fn the_lease_metric_family_names_every_event() {
    let metrics = AnalysisRuntimeMetrics::default();
    metrics.lease_event(LeaseEvent::Renewed);
    metrics.lease_event(LeaseEvent::OutcomeWriteLost);
    let rendered = metrics.prometheus("node-a");
    for event in LEASE_EVENTS {
        assert!(
            rendered.contains(&format!("plurx_analysis_lease_total{{event=\"{event}\"}}")),
            "the {event} series must be rendered even at zero"
        );
    }
    assert!(rendered.contains("plurx_analysis_lease_total{event=\"renewed\"} 1"));
    assert!(rendered.contains("plurx_analysis_lease_total{event=\"outcome_write_lost\"} 1"));
    assert!(rendered.contains("plurx_analysis_lease_total{event=\"lost\"} 0"));
}

#[test]
fn playback_contention_timeouts_do_not_exhaust_analysis_attempts() {
    let budget = AnalysisAttestationBudget::default();
    assert_eq!(
        budget.deadline_failure(false),
        AnalysisResolutionError::Retry {
            code: "source_attestation_timeout",
            charge_attempt: true,
        }
    );
    budget.observe_busy(true);
    budget.observe_busy(false);
    for _ in 0..10 {
        assert_eq!(
            budget.deadline_failure(false),
            AnalysisResolutionError::Retry {
                code: "source_attestation_timeout",
                charge_attempt: false,
            },
            "contention remains uncharged even after the viewer stops"
        );
    }
    assert_eq!(
        AnalysisAttestationBudget::default().deadline_failure(true),
        AnalysisResolutionError::Retry {
            code: "source_attestation_timeout",
            charge_attempt: false,
        },
        "a newly busy node at the deadline also stays uncharged"
    );
}

#[test]
fn a_timed_out_attestation_is_reported_as_a_timeout_not_a_refusal() {
    // The queue row's `last_error_code` is what an operator reads, and
    // these two send them to different places: a refusal is the source
    // changing, a timeout is a mount that stopped answering a 64 MiB read.
    assert_eq!(
        attestation_failure_code(&Err(AttestationFailure::TimedOut)),
        "source_attestation_timeout"
    );
    assert_eq!(
        attestation_failure_code(&Err(AttestationFailure::Refused(
            "source no longer matches the scanner's size/mtime identity".to_owned()
        ))),
        "source_attestation_failed"
    );

    // The helper is only worth anything if the call site uses it. Pin
    // that the cluster path passes the helper's result to
    // `fail_cluster_fragment_index` rather than a literal, and that both
    // arms of the failure exist to be distinguished.
    let source = include_str!("../job_manager.rs");
    let handler = source
        .split_once("let attestation = tokio::select! {")
        .expect("the cluster-job attestation")
        .1
        .split_once("record_fragment_index_source")
        .expect("the end of the attestation block")
        .0;
    assert!(
        handler.contains("Some(Err(AttestationFailure::TimedOut))"),
        "the timeout arm must carry its own failure value"
    );
    assert!(
        handler.contains("let code = attestation_failure_code(&outcome);"),
        "the failure code must come from the helper this test covers"
    );
    assert!(
        !handler.contains("\"source_attestation_failed\""),
        "a literal code at the call site would make the helper decorative"
    );
}

/// A request whose build has already ended ends as the build did. A code of
/// its own (`job_terminal`) would count the one failure under a second cause
/// and lose a verdict about the file, which is not a failure at all.
#[test]
fn a_request_for_an_ended_build_ends_with_the_builds_own_code() {
    for code in ["unsupported", "source_video_short", "index_source_io"] {
        assert_eq!(ended_build_code(code), code);
    }
    // Only a build that recorded no usable code leaves the request its own.
    assert_eq!(ended_build_code(""), "job_terminal");
    assert_eq!(ended_build_code("Not A Code"), "job_terminal");
    assert_eq!(ended_build_code(&"x".repeat(65)), "job_terminal");

    // The resolver hands that code on, and the claim loop settles with it.
    let source = include_str!("../job_manager.rs");
    let refused = source
        .split_once("if matches!(existing.state.as_str(), \"failed\" | \"cancelled\") {")
        .expect("the refusal for an ended build")
        .1
        .split_once("code: \"queue_full_or_busy\"")
        .expect("the end of the refusal")
        .0;
    let flat = refused.split_whitespace().collect::<String>();
    assert!(
        flat.contains(
            "AnalysisResolutionError::BuildEnded(ended_build_code(&existing.last_error_code"
        ),
        "the request must end with its build's code: {refused}"
    );
    assert!(
        !refused.contains("\"job_terminal\""),
        "a literal code at the call site would make the helper decorative"
    );
    let settled = source
        .split_once("terminal @ (AnalysisResolutionError::Terminal(_)")
        .expect("the terminal arm of the claim loop")
        .1
        .split_once("fail_analysis_request(")
        .expect("the settlement")
        .0;
    assert!(
        settled.contains("AnalysisResolutionError::BuildEnded(code) => code.as_str()"),
        "the claim loop must settle with the build's code: {settled}"
    );
}

#[test]
fn a_non_forced_generation_carries_the_attestation_regime() {
    // `enqueue_analysis_request` refuses a generation that already exists
    // in any state, so a library stranded on terminal rows can only be
    // re-requested by moving this fingerprint. Pin the token literally:
    // renaming it re-requests every file on the fleet, which is a
    // decision and not a refactor.
    assert_eq!(
        ANALYSIS_ATTESTATION_GENERATION,
        "source-attestation/sampled-v1"
    );
    let without = plurx_core::segplan::argv_fingerprint(&[
        "analysis-request".to_owned(),
        "41".to_owned(),
        "10000".to_owned(),
        "1700000000".to_owned(),
        "fragment_index".to_owned(),
        "pipeline-v3".to_owned(),
    ]);
    let with = plurx_core::segplan::argv_fingerprint(&[
        "analysis-request".to_owned(),
        "41".to_owned(),
        "10000".to_owned(),
        "1700000000".to_owned(),
        "fragment_index".to_owned(),
        "pipeline-v3".to_owned(),
        ANALYSIS_ATTESTATION_GENERATION.to_owned(),
    ]);
    assert_ne!(
        without, with,
        "the regime has to change the generation or nothing is reopened"
    );
    // And it is still deterministic, so a restart does not re-request the
    // library a second time.
    assert_eq!(
        with,
        plurx_core::segplan::argv_fingerprint(&[
            "analysis-request".to_owned(),
            "41".to_owned(),
            "10000".to_owned(),
            "1700000000".to_owned(),
            "fragment_index".to_owned(),
            "pipeline-v3".to_owned(),
            ANALYSIS_ATTESTATION_GENERATION.to_owned(),
        ])
    );
}

#[test]
fn transient_fragment_source_reads_are_retryable_not_stale() {
    assert!(matches!(
        classify_fragment_source_read(
            Err(StoreError::Database("temporary authority read".to_owned())),
            10,
            20,
        ),
        Err(FragmentSourceReadFailure::Transient)
    ));
    assert!(matches!(
        classify_fragment_source_read(Ok(None), 10, 20),
        Err(FragmentSourceReadFailure::Stale)
    ));
}
use plurx_core::store::{
    ClusterFragmentIndexStore, DvConversionMode, DvConversionStore, LibraryStore, MediaStore,
    PlaybackTelemetryStore, SettingsStore, SqliteStore,
};
use plurx_core::transcode::{EncoderCaps, Pipeline};
use serde_json::json;
use std::sync::atomic::AtomicUsize;

#[test]
fn re_pairing_provider_art_waits_for_its_replacement_cover() {
    assert!(
        curator_pairing_can_advance(None, false, "edition:new", false),
        "an initial optional or failed cover may retain embedded EPUB art"
    );
    assert!(
        curator_pairing_can_advance(Some("edition:old"), false, "edition:new", false),
        "EPUB-backed Curator facts may advance without provider art"
    );
    assert!(
        !curator_pairing_can_advance(Some("edition:old"), true, "edition:new", false),
        "fetch failure or publication-slot contention must retain the coherent old pair"
    );
    assert!(curator_pairing_can_advance(
        Some("edition:old"),
        true,
        "edition:new",
        true
    ));
    assert!(
        curator_pairing_can_advance(Some("edition:same"), true, "edition:same", false),
        "refreshing facts for the same edition may retain its provider cover"
    );
}

async fn drain_library(jobs: &Arc<JobManager>, library_id: i64) {
    let scratch = crate::test_tempdir().expect("library worker scratch");
    let transcode = TranscodeManager::new(
        Arc::clone(&jobs.store),
        scratch.path().to_path_buf(),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    assert!(
        jobs.work_library_queue(&transcode, Some(library_id)).await,
        "durable worker claimed library"
    );
}

async fn completed_scan(
    jobs: &Arc<JobManager>,
    request: ScanRequest,
) -> Result<Option<TargetedScan>, TargetError> {
    let result = jobs.request_scan(request.clone()).await?;
    if result.is_some() {
        return Ok(result);
    }
    drain_library(jobs, request.library_id).await;
    jobs.request_scan(request).await
}

fn manager(store: Arc<dyn Store>, artwork: &std::path::Path) -> Arc<JobManager> {
    Arc::new(JobManager::new(store, artwork.to_path_buf()))
}

#[tokio::test]
async fn subtitle_jobs_share_capacity_and_source_identity_in_either_builder_order() {
    for jobs_first in [true, false] {
        let root = crate::test_tempdir().expect("work directory");
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
        let jobs = manager(Arc::clone(&store), root.path());
        let transcode = TranscodeManager::new(
            store,
            root.path().join("work"),
            EncoderCaps::default(),
            Pipeline::Cpu,
        );
        let boot_id = uuid::Uuid::new_v4();
        let transcode = if jobs_first {
            transcode
                .with_subtitle_jobs(jobs.clone())
                .with_source_identity("node-a".into(), boot_id)
        } else {
            transcode
                .with_source_identity("node-a".into(), boot_id)
                .with_subtitle_jobs(jobs.clone())
        };
        assert!(jobs
            .subtitle_admissions
            .lock()
            .expect("subtitle admissions")
            .shares_pool(&transcode.admissions()));
        let identity = jobs.source_identity.read().expect("source identity");
        let identity = identity.as_ref().expect("configured source identity");
        assert_eq!(identity.parts_for_test(), ("node-a", boot_id));
    }
}

#[tokio::test]
async fn cluster_discovery_queues_a_census_after_a_historical_ready_request() {
    use plurx_core::transcode::hevc_census::{Census, Verdict, REVISION};

    let dir = crate::test_tempdir().expect("work directory");
    let database = dir.path().join("catalogue.sqlite");
    let store = Arc::new(SqliteStore::open(&database).expect("store"));
    let library = store
        .create_library(&NewLibrary {
            name: "Movies".to_owned(),
            kind: LibraryKind::Movies,
            paths: vec![dir.path().to_path_buf()],
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Historical HEVC".to_owned(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let file_id = store
        .upsert_file(
            item,
            dir.path().join("historical.mkv").to_str().expect("path"),
            100,
            1,
            &ProbeResult {
                video_codec: Some("hevc".to_owned()),
                raw_json: Some(
                    r#"{"streams":[{"codec_type":"video","codec_name":"hevc"}]}"#.to_owned(),
                ),
                ..Default::default()
            },
        )
        .await
        .expect("file");
    let file = store.get_file(file_id).await.expect("read").expect("file");
    let jobs = manager(store.clone(), dir.path());
    let transcode = Arc::new(TranscodeManager::new(
        store.clone(),
        dir.path().join("work"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    let convert = transcode.dv_convert_enabled().await;
    let identities = fragment_index_video_identity_options(
        store.as_ref(),
        &file,
        transcode.dv_strippable(),
        convert,
    )
    .await
    .expect("historical identities");
    let old_identity = &identities[0].1;
    let (old, joined) = jobs
        .request_file_analysis_for_identity(
            file_id,
            false,
            "fragment_index",
            "background",
            old_identity,
        )
        .await
        .expect("historical request");
    assert!(!joined);
    rusqlite::Connection::open(&database)
        .expect("historical connection")
        .execute(
            "UPDATE analysis_requests SET state = 'ready' WHERE request_id = ?1",
            [&old.request_id],
        )
        .expect("historical ready row");
    // An older reader could not conclude this film and spent every attempt.
    let spent = Census {
        revision: REVISION,
        verdict: Verdict::Inconclusive,
        size: file.size,
        mtime: file.mtime,
        samples: 0,
        differing: 0,
        index_attempts: plurx_core::transcode::hevc_census::INDEX_ATTEMPTS,
        reader: plurx_core::transcode::hevc_census::READER - 1,
    };
    assert!(store
        .merge_file_probe_hevc_parameter_sets(file_id, file.size, file.mtime, &spent.to_json())
        .await
        .expect("persist the older reader's record"));
    let (older, joined) = jobs
        .request_file_analysis_for_identity(
            file_id,
            false,
            "fragment_index",
            "background",
            "hevc-census/v2",
        )
        .await
        .expect("older census request");
    assert!(!joined);
    rusqlite::Connection::open(&database)
        .expect("older census connection")
        .execute(
            "UPDATE analysis_requests SET state = 'failed' WHERE request_id = ?1",
            [&older.request_id],
        )
        .expect("older census failed");

    let permit = tokio_util::sync::CancellationToken::new();
    for _ in 0..2 {
        jobs.discover_cluster_fragment_indexes_with_permit(Arc::clone(&transcode), &permit)
            .await;
    }
    let rows = store.analysis_requests(10).await.expect("requests");
    assert_eq!(rows.len(), 3);
    assert!(rows
        .iter()
        .any(|row| row.request_id == old.request_id && row.state == "ready"));
    let census = rows
        .iter()
        .find(|row| row.state == "queued")
        .expect("census request");
    assert_eq!(census.video_identity, hevc_census_analysis_identity());
    assert_ne!(census.requested_generation, old.requested_generation);
    assert!(!census.force_rebuild);

    let verdict = Census {
        revision: REVISION,
        verdict: Verdict::Varying,
        size: file.size,
        mtime: file.mtime,
        samples: 7,
        differing: 1,
        index_attempts: 0,
        reader: 0,
    };
    assert!(store
        .merge_file_probe_hevc_parameter_sets(file_id, file.size, file.mtime, &verdict.to_json())
        .await
        .expect("persist the census"));
    jobs.discover_cluster_fragment_indexes_with_permit(transcode, &permit)
        .await;
    let rows = store
        .analysis_requests(10)
        .await
        .expect("canonical discovery");
    assert_eq!(rows.len(), 4);
    let known = [&old.request_id, &older.request_id, &census.request_id];
    let canonical = rows
        .iter()
        .find(|row| !known.contains(&&row.request_id))
        .expect("canonical request after the census");
    assert_eq!(canonical.state, "queued");
    assert_ne!(&canonical.video_identity, old_identity);
    assert_eq!(
        canonical.requested_generation,
        analysis_request_generation(
            &file,
            "fragment_index",
            &old.pipeline_version,
            &canonical.video_identity,
            false,
        )
    );
}

/// Fresh-file priority lives in the replicated store, not in the scanning
/// node's memory: a discovery pass on a manager that never saw the scan
/// still queues a re-published file ahead of a backlog the cursor would walk
/// first, and settles it once queued.
#[tokio::test]
async fn cluster_discovery_puts_a_published_file_ahead_of_its_backlog() {
    let dir = crate::test_tempdir().expect("work directory");
    let store = Arc::new(SqliteStore::open(&dir.path().join("catalogue.sqlite")).expect("store"));
    let library = store
        .create_library(&NewLibrary {
            name: "Movies".to_owned(),
            kind: LibraryKind::Movies,
            paths: vec![dir.path().to_path_buf()],
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Backlog".to_owned(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let publish = |name: &'static str, size: i64| {
        let store = Arc::clone(&store);
        let path = dir.path().join(name);
        async move {
            store
                .upsert_file(
                    item,
                    path.to_str().expect("path"),
                    size,
                    1,
                    &ProbeResult {
                        video_codec: Some("h264".to_owned()),
                        raw_json: Some(
                            r#"{"streams":[{"codec_type":"video","codec_name":"h264"}]}"#
                                .to_owned(),
                        ),
                        ..Default::default()
                    },
                )
                .await
                .expect("file")
        }
    };
    let mut files = Vec::new();
    for name in ["a.mkv", "b.mkv", "c.mkv", "d.mkv", "e.mkv", "f.mkv"] {
        files.push(publish(name, 100).await);
    }
    // Examined long ago: nothing is fresh, and the cursor sits on the last
    // file, so the backlog walks a, b, c, d, e and reaches f last.
    for row in store.fragment_index_fresh(64).await.expect("fresh") {
        assert!(store
            .settle_fragment_index_fresh(row)
            .await
            .expect("settle"));
    }
    let last = *files.last().expect("files");
    // The scan republishes f. Nothing tells any JobManager.
    assert_eq!(publish("f.mkv", 200).await, last);

    let jobs = manager(store.clone(), dir.path());
    store
        .put_setting(
            &jobs.local_job_key(keys::JOB_VOD_INDEX_CURSOR),
            &last.to_string(),
        )
        .await
        .expect("cursor");
    let transcode = Arc::new(TranscodeManager::new(
        store.clone(),
        dir.path().join("work"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    let permit = tokio_util::sync::CancellationToken::new();
    jobs.discover_cluster_fragment_indexes_with_permit(transcode, &permit)
        .await;

    let queued: HashSet<i64> = store
        .analysis_requests(64)
        .await
        .expect("requests")
        .into_iter()
        .map(|row| row.file_id)
        .collect();
    let expected: HashSet<i64> = [last, files[0], files[1], files[2]].into_iter().collect();
    assert_eq!(
        queued, expected,
        "the published file first, then the backlog, four files a pass"
    );
    assert!(
        store
            .fragment_index_fresh(64)
            .await
            .expect("fresh")
            .is_empty(),
        "settled once its work is queued"
    );
    assert_eq!(
        jobs.job_stamp(&jobs.local_job_key(keys::JOB_VOD_INDEX_CURSOR))
            .await,
        Some(files[2]),
        "only backlog entries move the cursor"
    );
}

/// Co-resolve (shared-read §5.5): once one identity's request has
/// attested the source, every other identity of the file is on the queue
/// beside it — keyed as its own request would key it, at background
/// priority, for the same target — and a second resolution adds nothing.
#[tokio::test]
async fn resolving_one_identity_queues_every_sibling_beside_it() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = tempfile::tempdir().expect("artwork");
    let jobs = manager(store.clone(), artwork.path());
    let library = store
        .create_library(&NewLibrary {
            name: "co-resolve".to_owned(),
            kind: LibraryKind::Movies,
            paths: vec![artwork.path().to_owned()],
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "co-resolve".to_owned(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let probe = ProbeResult {
        video_codec: Some("hevc".to_owned()),
        duration_ms: Some(1_000),
        hdr: Some("dolby_vision".to_owned()),
        dolby_vision: DolbyVisionFacts {
            profile: Some(7),
            level: Some(6),
            bl_compat_id: Some(6),
            el_present: Some(true),
            rpu_present: Some(true),
            in_band_only: false,
        },
        ..Default::default()
    };
    let id = store
        .upsert_file(
            item,
            &artwork.path().join("film.mkv").to_string_lossy(),
            4_096,
            100,
            &probe,
        )
        .await
        .expect("file");
    let file = store.get_file(id).await.expect("read").expect("file");
    let options = fragment_index_video_identity_options(store.as_ref(), &file, true, true)
        .await
        .expect("identities");
    assert_eq!(options.len(), 3, "strip, preserve, convert");
    let source_sha256 = "ab".repeat(32);
    let engine = "cd".repeat(32);
    let key = |video| {
        cluster_fragment_index_key(
            file.id,
            file.size,
            file.mtime,
            &source_sha256,
            &crate::fragment_index_cluster::pipeline_digest(&file, &engine, video),
        )
        .expect("key")
    };
    for _ in 0..2 {
        jobs.co_resolve_sibling_identities(
            &crate::fragment_index_cluster::pipeline_digest(&file, &engine, options[0].0),
            "node-a",
            &file,
            "node-a",
            &engine,
            true,
            true,
            "object-v1",
            &source_sha256,
            1_000,
        )
        .await;
    }
    assert!(
        store
            .cluster_fragment_index_job(&key(options[0].0), "node-a")
            .await
            .expect("read")
            .is_none(),
        "the requested identity is its own request's to submit"
    );
    for (video, _) in &options[1..] {
        let job = store
            .cluster_fragment_index_job(&key(*video), "node-a")
            .await
            .expect("read")
            .expect("a sibling is on the queue");
        assert_eq!(job.state, "queued");
        assert_eq!(
            (job.priority.as_str(), job.trigger.as_str()),
            ("normal", "background")
        );
        assert_eq!(job.source_sha256, source_sha256);
    }
}

async fn seed_subtitle_backfill(store: &SqliteStore, media: &Path, count: usize) -> Vec<i64> {
    let library = store
        .create_library(&NewLibrary {
            name: "Subtitle backfill".to_owned(),
            kind: LibraryKind::Movies,
            paths: vec![media.to_owned()],
            anime: false,
        })
        .await
        .expect("library");
    let mut ids = Vec::new();
    for n in 0..count {
        let item = store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: format!("Subtitle movie {n}"),
                year: Some(2026),
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item");
        let source = media.join(format!("movie-{n}.mkv"));
        std::fs::write(&source, b"source").expect("source");
        let id = store
            .upsert_file(
                item,
                source.to_str().expect("path"),
                6,
                1,
                &ProbeResult {
                    container: Some("mkv".to_owned()),
                    subtitle_streams: vec![plurx_core::domain::SubtitleStream {
                        index: 0,
                        codec: "subrip".to_owned(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            )
            .await
            .expect("file");
        ids.push(id);
    }
    ids
}

async fn enable_subtitle_backfill(store: &SqliteStore) {
    for key in [keys::SUBTITLE_CLUSTER_SOURCES, keys::SUBTITLE_BACKFILL] {
        store.put_setting(key, "1").await.expect("setting");
    }
}

/// How long the busy-workers test's background holder waits to see foreground
/// pressure before calling it a hang. It is not the admission queue's budget:
/// the holder starts watching before the foreground request is even written,
/// so on a loaded runner the Store writes ahead of the claim alone can outlast
/// `admission::QUEUE_WAIT`. The production budget still applies where it
/// belongs, to the foreground waiter once it registers.
const BUSY_WORKERS_TEST_HANG_GUARD: Duration = Duration::from_secs(60);

#[tokio::test]
async fn busy_workers_allow_one_foreground_self_claim_and_one_subtitle_producer() {
    use crate::subtitle_ride_along::testing::{fixture, Sub};

    let fixture = fixture(7, &[Sub::Srt]);
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = tempfile::tempdir().expect("artwork");
    let work = tempfile::tempdir().expect("work");
    let library = store
        .create_library(&NewLibrary {
            name: "Foreground subtitles".to_owned(),
            kind: LibraryKind::Movies,
            paths: vec![fixture.dir.path().to_owned()],
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Cold subtitle".to_owned(),
            year: Some(2026),
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let file_id = store
        .upsert_file(
            item,
            fixture.source.to_str().expect("source path"),
            fixture.file.size,
            fixture.file.mtime,
            &ProbeResult {
                container: Some("mkv".to_owned()),
                subtitle_streams: vec![plurx_core::domain::SubtitleStream {
                    index: 0,
                    codec: "subrip".to_owned(),
                    ..Default::default()
                }],
                ..Default::default()
            },
        )
        .await
        .expect("catalog file");
    for key in [keys::SUBTITLE_CLUSTER_SOURCES] {
        store.put_setting(key, "1").await.expect("setting");
    }
    let jobs = manager(store.clone(), artwork.path());
    let transcode = Arc::new(TranscodeManager::new(
        store.clone(),
        work.path().join("work"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    store
        .put_setting(keys::SW_POOL_THREADS, "2")
        .await
        .expect("bounded CPU pool");
    jobs.share_subtitle_admissions(transcode.admissions());
    let background = transcode
        .admit_fragment(1)
        .await
        .expect("real background CPU permit");
    assert!(transcode.fragment_worker_idle(&background));
    let background_manager = Arc::clone(&transcode);
    let yielding = tokio::spawn(async move {
        tokio::time::timeout(BUSY_WORKERS_TEST_HANG_GUARD, async {
            while background_manager.fragment_worker_idle(&background) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("background observes registered foreground pressure");
        drop(background);
    });
    let (request, _) = jobs
        .request_file_analysis(file_id, false, "subtitle_source", "playback")
        .await
        .expect("one durable foreground request");
    assert_eq!(request.priority, "foreground");
    let (first, second) = tokio::join!(
        jobs.self_claim_subtitle_source(&request.request_id, work.path()),
        jobs.self_claim_subtitle_source(&request.request_id, work.path())
    );
    yielding.await.expect("cooperative background yield");
    assert!(
        !transcode.admissions().live_is_waiting(),
        "successful admission releases waiter before extracting"
    );
    assert_eq!((first as u8) + (second as u8), 1, "one owner runs");
    let rows = store.analysis_requests(20).await.expect("requests");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].state, "ready");
    let publications = store
        .list_subtitle_source_publications(file_id, fixture.file.size, fixture.file.mtime)
        .await
        .expect("publications");
    assert!(publications
        .iter()
        .any(|row| { row.origin == "extracted" && row.ordinal == 0 && row.format == "webvtt" }));
    let directory =
        crate::subtitle_source::file_dir(&crate::subtitle_source::store_root(work.path()), file_id);
    assert!(directory
        .join(crate::subtitle_source::MANIFEST_NAME)
        .is_file());
    let finished = jobs
        .finished_analysis_rows
        .lock()
        .expect("finished progress");
    let progress = finished
        .iter()
        .find(|row| row.job_id == request.request_id)
        .expect("subtitle progress");
    assert_eq!((progress.text_tracks, progress.pgs_tracks), (1, 0));
}

#[tokio::test]
async fn unready_learner_cannot_claim_a_foreground_subtitle_source_request() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let media = tempfile::tempdir().expect("media");
    let artwork = tempfile::tempdir().expect("artwork");
    let work = tempfile::tempdir().expect("work");
    let file_id = seed_subtitle_backfill(store.as_ref(), media.path(), 1).await[0];
    for key in [keys::SUBTITLE_CLUSTER_SOURCES] {
        store.put_setting(key, "1").await.expect("setting");
    }
    let jobs = Arc::new(JobManager::new_with_scan_prune_percent(
        store.clone(),
        artwork.path().to_owned(),
        plurx_core::config::DEFAULT_SCAN_PRUNE_PERCENT,
        "learner".to_owned(),
        MovableJobAuthority::learner(),
    ));
    let (request, _) = jobs
        .request_file_analysis(file_id, false, "subtitle_source", "playback")
        .await
        .expect("request");
    assert!(
        !jobs
            .self_claim_subtitle_source(&request.request_id, work.path())
            .await
    );
    let rows = store.analysis_requests(10).await.expect("requests");
    assert_eq!(rows[0].state, "queued");
}

#[tokio::test]
async fn full_subtitle_coverage_settles_ready_without_spawning_a_pass() {
    use crate::subtitle_ride_along::testing::{fixture, Sub};
    use plurx_core::store::SubtitleSourcePublication;

    let fixture = fixture(10, &[Sub::Srt]);
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file = catalogued_fixture(&store, &fixture).await;
    let artwork = tempfile::tempdir().expect("artwork");
    let work = tempfile::tempdir().expect("work");
    let attestation =
        crate::fragment_index_cluster::attest_source("test-node", &file, None, &|_| {})
            .await
            .expect("sampled source digest")
            .observation
            .source_sha256;
    for key in [keys::SUBTITLE_CLUSTER_SOURCES] {
        store.put_setting(key, "1").await.expect("setting");
    }
    store
        .upsert_subtitle_source_publication(&SubtitleSourcePublication {
            file_id: file.id,
            source_size: file.size,
            source_mtime: file.mtime,
            source_attestation: attestation,
            node_id: "peer".to_owned(),
            ordinal: 0,
            kind: "text".to_owned(),
            format: "webvtt".to_owned(),
            verdict: "empty".to_owned(),
            attempts: 1,
            origin: "extracted".to_owned(),
            sha256: String::new(),
            bytes: 0,
            published_at_ms: clock_ms(),
        })
        .await
        .expect("coverage");
    let jobs = manager(store.clone(), artwork.path());
    let (request, _) = jobs
        .request_file_analysis(file.id, false, "subtitle_source", "playback")
        .await
        .expect("request");
    assert!(
        jobs.self_claim_subtitle_source(&request.request_id, work.path())
            .await
    );
    assert_eq!(
        store.analysis_requests(10).await.expect("requests")[0].state,
        "ready"
    );
    assert!(
        !crate::subtitle_source::store_root(work.path()).exists(),
        "the no-op never opens a stage or ffmpeg child"
    );
}

#[tokio::test]
async fn remove_original_complete_publisher_and_request_third_ordinal_recovers_through_repair() {
    let _ = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_test_writer()
        .try_init();
    use crate::subtitle_ride_along::testing::{fixture, Sub};
    use plurx_core::store::BackgroundJobStore as _;

    let fixture = fixture(9, &[Sub::Srt, Sub::Srt, Sub::Srt]);
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file = catalogued_fixture(&store, &fixture).await;
    let artwork = tempfile::tempdir().expect("artwork");
    let work = tempfile::tempdir().expect("work");
    for key in [keys::SUBTITLE_CLUSTER_SOURCES] {
        store.put_setting(key, "1").await.expect("setting");
    }
    let jobs = manager(store.clone(), artwork.path());
    let (initial, _) = jobs
        .request_file_analysis(file.id, false, "subtitle_source", "playback")
        .await
        .expect("initial request");
    assert!(
        jobs.self_claim_subtitle_source(&initial.request_id, work.path())
            .await
    );
    let stamp = SubtitleSourceStamp {
        file_id: file.id,
        source_size: file.size,
        source_mtime: file.mtime,
        pipeline_version: crate::subtitle_source::subtitle_source_pipeline_version().await,
    };
    let before = store
        .list_subtitle_source_publications(file.id, file.size, file.mtime)
        .await
        .expect("original publications");
    assert!(before
        .iter()
        .any(|row| row.ordinal == 2 && row.origin == "extracted"));
    store
        .delete_subtitle_source_publications(file.id, jobs.coordinator.node_id())
        .await
        .expect("publisher removed");
    let dir =
        crate::subtitle_source::file_dir(&crate::subtitle_source::store_root(work.path()), file.id);
    std::fs::remove_dir_all(dir).expect("publisher files removed");
    assert!(store
        .retire_subtitle_source_ready(&stamp, clock_ms())
        .await
        .expect("retire lost publication"));
    let (repair, _) = jobs
        .request_file_analysis(file.id, false, "subtitle_source", "playback")
        .await
        .expect("repair request for missing third ordinal");
    assert_ne!(repair.request_id, initial.request_id);
    assert!(
        jobs.self_claim_subtitle_source(&repair.request_id, work.path())
            .await,
        "repair request: {:?}; jobs: {:?}",
        store.analysis_request(&repair.request_id).await,
        store
            .list_jobs(plurx_core::store::background_jobs::JobQuery {
                node_id: None,
                state: None,
                kind: None,
                after_id: None,
                limit: 10,
            })
            .await
    );
    let after = store
        .list_subtitle_source_publications(file.id, file.size, file.mtime)
        .await
        .expect("repaired publications");
    assert!(after
        .iter()
        .any(|row| row.ordinal == 2 && row.origin == "extracted"));
}

#[tokio::test]
async fn normal_subtitle_job_yields_uncharged_to_playback_but_foreground_is_not_preempted() {
    use crate::subtitle_ride_along::testing::{fixture, Sub};

    let fixture = fixture(8, &[Sub::Pgs]);
    let source = std::fs::File::open(&fixture.source).expect("source");
    let stamp = crate::fragment_index_cluster::source_stamp(&source.metadata().expect("metadata"));
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let work = tempfile::tempdir().expect("work");
    let transcode = TranscodeManager::new(
        store,
        work.path().join("work"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    let _busy = transcode.test_mark_live_waiting();
    let lost = CancellationToken::new();
    for _ in 0..3 {
        let plan = crate::subtitle_ride_along::RideAlongPlan::standalone_for_test(
            work.path(),
            8,
            stamp,
            vec![0],
        )
        .expect("normal plan");
        assert!(matches!(
            run_subtitle_source_pass(
                plan,
                &source,
                &[],
                true,
                work.path(),
                &lost,
                Some(&transcode),
                &|| {},
            )
            .await,
            Err(AnalysisResolutionError::Retry {
                code: "foreground_preempted",
                charge_attempt: false,
            })
        ));
    }
    let plan = crate::subtitle_ride_along::RideAlongPlan::standalone_for_test(
        work.path(),
        8,
        stamp,
        vec![0],
    )
    .expect("foreground plan");
    assert!(
        run_subtitle_source_pass(plan, &source, &[], true, work.path(), &lost, None, &|| {})
            .await
            .is_ok()
    );
}

#[tokio::test]
async fn subtitle_backfill_enqueues_nothing_when_worker_is_busy() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let media = tempfile::tempdir().expect("media");
    let artwork = tempfile::tempdir().expect("artwork");
    let work = tempfile::tempdir().expect("work");
    seed_subtitle_backfill(store.as_ref(), media.path(), 1).await;
    enable_subtitle_backfill(store.as_ref()).await;
    let jobs = manager(store.clone(), artwork.path());
    let transcode = Arc::new(TranscodeManager::new(
        store.clone(),
        work.path().join("work"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    let _busy = transcode.test_mark_live_waiting();
    jobs.discover_subtitle_sources(transcode).await;
    assert!(store
        .analysis_requests(20)
        .await
        .expect("requests")
        .is_empty());
}

#[tokio::test]
async fn subtitle_backfill_lease_is_exclusive_and_pass_enqueues_at_most_eight() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let media = tempfile::tempdir().expect("media");
    let artwork = tempfile::tempdir().expect("artwork");
    let work = tempfile::tempdir().expect("work");
    let ids = seed_subtitle_backfill(store.as_ref(), media.path(), 10).await;
    enable_subtitle_backfill(store.as_ref()).await;
    let first = Arc::new(JobManager::new_with_scan_prune_percent(
        store.clone(),
        artwork.path().to_owned(),
        plurx_core::config::DEFAULT_SCAN_PRUNE_PERCENT,
        "first".to_owned(),
        Arc::new(plurx_core::cluster::coordination::UnclusteredJobAuthority),
    ));
    let second = Arc::new(JobManager::new_with_scan_prune_percent(
        store.clone(),
        artwork.path().to_owned(),
        plurx_core::config::DEFAULT_SCAN_PRUNE_PERCENT,
        "second".to_owned(),
        Arc::new(plurx_core::cluster::coordination::UnclusteredJobAuthority),
    ));
    let transcode = Arc::new(TranscodeManager::new(
        store.clone(),
        work.path().join("work"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    let lease = first
        .acquire_job("media:subtitle-source:backfill".to_owned())
        .await
        .expect("lease")
        .expect("first holder");
    second
        .discover_subtitle_sources(Arc::clone(&transcode))
        .await;
    assert!(store
        .analysis_requests(20)
        .await
        .expect("requests")
        .is_empty());
    lease.release().await.expect("release");
    second.discover_subtitle_sources(transcode).await;
    let requests = store.analysis_requests(20).await.expect("requests");
    assert_eq!(requests.len(), 8, "one pass admits at most eight sources");
    let newest: std::collections::HashSet<_> = ids.into_iter().rev().take(8).collect();
    assert!(requests
        .iter()
        .all(|request| newest.contains(&request.file_id)));
    assert!(requests.iter().all(|request| {
        request.component == "subtitle_source"
            && request.priority == "normal"
            && request.trigger == "background"
            && !request.force_rebuild
            && request.target_node_id.is_empty()
    }));
}

#[test]
fn analysis_backoff_is_stable_exponential_jitter_with_a_cap() {
    let policy = AnalysisRetryPolicy::from_settings(&BTreeMap::new());
    assert_eq!(
        policy.lease_ms,
        plurx_core::store::DEFAULT_ANALYSIS_LEASE_SECS * 1_000
    );
    let first = policy.backoff_ms("request-a", 1);
    assert_eq!(first, policy.backoff_ms("request-a", 1));
    assert!((3_750..=6_250).contains(&first));
    let later = policy.backoff_ms("request-a", 6);
    assert!(later >= first);
    assert!(later <= policy.backoff_max_ms);
    assert_eq!(
        policy.backoff_ms("request-a", 60),
        policy.backoff_max_ms,
        "a large attempt cannot overflow or exceed the configured ceiling"
    );
}

#[test]
fn durable_progress_attachment_cannot_relabel_a_replacement_execution() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = crate::test_tempdir().expect("artwork");
    let jobs = manager(store, artwork.path());
    let old =
        jobs.start_analysis_progress(("cache", "node"), 1, "fragment_index", "verifying", 100, 0);
    let current = jobs.start_analysis_progress(
        ("cache", "node"),
        1,
        "fragment_index",
        "fragment_index",
        100,
        0,
    );
    let token = plurx_core::store::background_jobs::JobToken {
        job_id: uuid::Uuid::new_v4().to_string(),
        node_id: "node".into(),
        boot_id: uuid::Uuid::new_v4().to_string(),
        claim_id: uuid::Uuid::new_v4().to_string(),
        fence: 2,
        revision: 1,
        lease_expires_ms: clock_ms() + 30_000,
    };
    old.attach_attempt(&token);
    assert!(jobs.analysis_progress_snapshot()[0]
        .durable_job_id
        .is_none());
    current.attach_attempt(&token);
    drop(old);
    let row = &jobs.analysis_progress_snapshot()[0];
    assert_eq!(row.durable_job_id.as_deref(), Some(token.job_id.as_str()));
    assert_eq!(row.durable_fence, Some(2));
    drop(current);
    assert!(jobs.analysis_progress_snapshot().is_empty());
}

#[test]
fn analysis_progress_registry_is_bounded_and_removes_completed_work() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = crate::test_tempdir().expect("artwork");
    let jobs = manager(store, artwork.path());
    let mut guards = Vec::new();
    for index in 0..(MAX_ANALYSIS_PROGRESS + 8) {
        guards.push(jobs.start_analysis_progress(
            (&format!("job-{index:03}"), ""),
            index as i64,
            "fragment_index",
            "probing",
            1_000,
            2_000,
        ));
    }
    assert_eq!(
        jobs.analysis_progress_snapshot().len(),
        MAX_ANALYSIS_PROGRESS
    );
    let newest = format!("job-{:03}", MAX_ANALYSIS_PROGRESS + 7);
    jobs.update_analysis_progress(&newest, "", "fragment_index", 500, 1_000, 12);
    let row = jobs
        .analysis_progress_snapshot()
        .into_iter()
        .find(|row| row.job_id == newest)
        .expect("newest progress retained");
    assert_eq!(row.stage, "fragment_index");
    assert_eq!(row.fragments_indexed, 12);
    drop(guards);
    assert!(jobs.analysis_progress_snapshot().is_empty());
    assert!(jobs
        .analysis_metrics
        .current_by_stage
        .iter()
        .all(|value| value.load(Ordering::Relaxed) == 0));

    let old = jobs.start_analysis_progress(("same-job", ""), 1, "skip_markers", "probing", 1, 1);
    let current =
        jobs.start_analysis_progress(("same-job", ""), 1, "skip_markers", "persisting", 1, 1);
    drop(old);
    assert_eq!(jobs.analysis_progress_snapshot()[0].stage, "persisting");
    drop(current);
    assert!(jobs.analysis_progress_snapshot().is_empty());
    assert!(jobs
        .analysis_metrics
        .current_by_stage
        .iter()
        .all(|value| value.load(Ordering::Relaxed) == 0));

    let generic =
        jobs.start_analysis_progress(("shared-cache", ""), 1, "fragment_index", "verifying", 1, 1);
    let targeted = jobs.start_analysis_progress(
        ("shared-cache", "node-a"),
        1,
        "fragment_index",
        "fragment_index",
        1,
        1,
    );
    let snapshot = jobs.analysis_progress_snapshot();
    assert_eq!(snapshot.len(), 2);
    assert!(snapshot.iter().any(|row| row.stage == "verifying"));
    assert!(snapshot.iter().any(|row| row.stage == "fragment_index"));
    drop(generic);
    assert_eq!(jobs.analysis_progress_snapshot().len(), 1);
    assert_eq!(jobs.analysis_progress_snapshot()[0].stage, "fragment_index");
    drop(targeted);
    assert!(jobs.analysis_progress_snapshot().is_empty());
    assert!(jobs
        .analysis_metrics
        .current_by_stage
        .iter()
        .all(|value| value.load(Ordering::Relaxed) == 0));
}

/// LAB2 C-02: with TMDB unreachable the scan finished with zero problems,
/// because the failures lived only in the in-memory enrichment report and
/// the status a finished library shows is read back from the durable work
/// row. The outage is now one line in the scan's own problems, and the
/// titles stay queued for the next scan.
#[tokio::test]
async fn a_scan_with_tmdb_unreachable_reports_it_once_in_its_problems() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let media = crate::test_tempdir().expect("media");
    let artwork = crate::test_tempdir().expect("artwork");
    for n in 1..=3 {
        std::fs::write(
            media.path().join(format!("Blocked Title {n} (200{n}).mkv")),
            b"video",
        )
        .expect("movie file");
    }
    let library = store
        .create_library(&NewLibrary {
            name: "Blocked".into(),
            kind: LibraryKind::Movies,
            paths: vec![media.path().to_path_buf()],
            anime: false,
        })
        .await
        .expect("library");
    store
        .put_setting(keys::TMDB_API_KEY, "c02-fixture-key")
        .await
        .expect("key");
    // Nothing listens on port 1: every connect is refused.
    let jobs = manager_with_tmdb(store.clone(), artwork.path(), "http://127.0.0.1:1");

    assert!(jobs.trigger_scan(library.id).await, "scan admitted");
    drain_library(&jobs, library.id).await;
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        while jobs
            .all_statuses()
            .await
            .get(&library.id)
            .is_none_or(|status| status.running)
        {
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("scan finished");

    let status = jobs
        .all_statuses()
        .await
        .remove(&library.id)
        .expect("scan status");
    let report = status.last_scan.expect("durable scan report");
    assert_eq!(report.added, 3, "{report:?}");
    let outage: Vec<&String> = report
        .problems
        .iter()
        .filter(|line| line.contains("TMDB could not be reached"))
        .collect();
    assert_eq!(outage.len(), 1, "{:?}", report.problems);
    assert!(outage[0].contains("3 titles stay queued"), "{}", outage[0]);
    assert!(!outage[0].contains("c02-fixture-key"), "{}", outage[0]);
    assert!(report.errors >= 1);
    assert_eq!(
        store
            .items_needing_metadata(Some(library.id), false, None)
            .await
            .expect("retry candidates")
            .len(),
        3,
        "every title is left for the next scan"
    );
}

fn manager_with_tmdb(
    store: Arc<dyn Store>,
    artwork: &std::path::Path,
    base: &str,
) -> Arc<JobManager> {
    let mut manager = JobManager::new(store, artwork.to_path_buf());
    manager.tmdb_base = Some((base.to_owned(), base.to_owned()));
    Arc::new(manager)
}

async fn serve(app: axum::Router) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    format!("http://{addr}")
}

#[tokio::test]
async fn three_cluster_ticks_run_one_provider_pass() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("cluster tick store"));
    let artwork = crate::test_tempdir().expect("artwork");
    let transcode_dir = crate::test_tempdir().expect("transcode");
    seeded_episode_backlog(&store, 1).await;
    let hits = Arc::new(AtomicUsize::new(0));
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let base = serve(blocking_season_tmdb(
        Arc::clone(&hits),
        Arc::clone(&entered),
        Arc::clone(&release),
    ))
    .await;
    let manager = |node: &str| {
        let store: Arc<dyn Store> = store.clone();
        let mut manager = JobManager::new_with_scan_prune_percent(
            store,
            artwork.path().to_path_buf(),
            plurx_core::config::DEFAULT_SCAN_PRUNE_PERCENT,
            node.to_owned(),
            Arc::new(plurx_core::cluster::coordination::UnclusteredJobAuthority),
        );
        manager.tmdb_base = Some((base.clone(), base.clone()));
        Arc::new(manager)
    };
    let a = manager("tick-a");
    let b = manager("tick-b");
    let c = manager("tick-c");
    let transcode_store: Arc<dyn Store> = store.clone();
    let transcode = Arc::new(TranscodeManager::new(
        transcode_store,
        transcode_dir.path().join("work"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    let (a_tick, b_tick, c_tick) = tokio::join!(
        a.run_due_jobs(&transcode),
        b.run_due_jobs(&transcode),
        c.run_due_jobs(&transcode),
    );
    a_tick.expect("tick a");
    b_tick.expect("tick b");
    c_tick.expect("tick c");
    tokio::time::timeout(PROVIDER_LIVENESS, entered.notified())
        .await
        .expect("winning provider pass started");
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(
        hits.load(Ordering::SeqCst),
        1,
        "three real scheduler ticks must dispatch one provider pass"
    );
    release.notify_waiters();
    tokio::time::timeout(PROVIDER_LIVENESS, async {
        while a.retrying_artwork.load(Ordering::Relaxed)
            || b.retrying_artwork.load(Ordering::Relaxed)
            || c.retrying_artwork.load(Ordering::Relaxed)
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("provider owner released its lease");
}

#[tokio::test]
async fn aborted_job_owner_stops_heartbeat_and_allows_ttl_takeover() {
    let store: Arc<dyn Store> =
        Arc::new(SqliteStore::open_in_memory().expect("aborted owner store"));
    let first =
        StoreCoordinator::new(Arc::clone(&store), "aborted-owner").expect("first coordinator");
    let successor =
        StoreCoordinator::new(Arc::clone(&store), "successor").expect("successor coordinator");
    let lease = match first
        .acquire("test:aborted-owner", std::time::Duration::from_secs(1))
        .await
        .expect("first acquire")
    {
        LeaseClaim::Acquired(lease) => lease,
        held => panic!("first owner must acquire, got {held:?}"),
    };
    let active = ActiveJobLease::start_with_policy(
        first,
        lease,
        std::time::Duration::from_secs(1),
        std::time::Duration::from_millis(50),
    )
    .expect("valid test lease policy");
    let owner = tokio::spawn(async move {
        let active = active;
        std::future::pending::<()>().await;
        drop(active);
    });
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    owner.abort();
    assert!(owner
        .await
        .expect_err("owner task was aborted")
        .is_cancelled());

    tokio::time::sleep(std::time::Duration::from_millis(1_150)).await;
    assert!(matches!(
        successor
            .acquire("test:aborted-owner", std::time::Duration::from_secs(1))
            .await
            .expect("takeover acquire"),
        LeaseClaim::Acquired(_)
    ));
}

/// Provider work runs in the lease owner's task, while renewal runs in the
/// independent task owned by `ActiveJobLease`. A provider future that does
/// not wake therefore cannot silently let another node take the scan.
#[tokio::test]
async fn a_hung_provider_does_not_stop_scan_lease_renewal() {
    let store: Arc<dyn Store> =
        Arc::new(SqliteStore::open_in_memory().expect("hung provider store"));
    let first = StoreCoordinator::new(Arc::clone(&store), "provider-owner").expect("coordinator");
    let successor =
        StoreCoordinator::new(Arc::clone(&store), "provider-successor").expect("successor");
    let lease = match first
        .acquire("scan:library:1", Duration::from_secs(1))
        .await
        .expect("first acquire")
    {
        LeaseClaim::Acquired(lease) => lease,
        held => panic!("first owner must acquire, got {held:?}"),
    };
    let active = ActiveJobLease::start_with_policy(
        first,
        lease,
        Duration::from_secs(1),
        Duration::from_millis(100),
    )
    .expect("valid test lease policy");

    tokio::time::sleep(Duration::from_millis(1_150)).await;
    assert!(matches!(
        successor
            .acquire("scan:library:1", Duration::from_secs(1))
            .await
            .expect("successor acquire"),
        LeaseClaim::Held { .. }
    ));

    active.release().await.expect("release renewed lease");
}

#[tokio::test]
async fn empty_pretranscode_queue_rate_limits_local_cache_maintenance() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("empty queue store"));
    store
        .put_setting(keys::CACHE_MAX_GB, "50")
        .await
        .expect("enable cache");
    let artwork = crate::test_tempdir().expect("artwork");
    let cache = crate::test_tempdir().expect("cache");
    let cache_root = cache.path().join("transcode");
    let recipe = "dddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddddd";
    let orphan = cache_root
        .join("dd")
        .join(format!("{recipe}-j00000000-0000-4000-8000-000000000303-f1"));
    tokio::fs::create_dir_all(&orphan)
        .await
        .expect("queue-shaped orphan");
    tokio::fs::write(orphan.join("index.m3u8"), b"unbound")
        .await
        .expect("orphan bytes");

    let shared: Arc<dyn Store> = store;
    let jobs = manager(Arc::clone(&shared), artwork.path());
    let transcode = Arc::new(
        TranscodeManager::new(
            shared,
            cache.path().join("work"),
            EncoderCaps::default(),
            Pipeline::Cpu,
        )
        .with_decoders(vec!["h264".to_owned()])
        .with_cache(cache_root, "test-ffmpeg".to_owned(), "test-node".to_owned()),
    );

    Arc::clone(&jobs)
        .work_pretranscode_queue(transcode, crate::background_jobs::PreparationLanes::ALL)
        .await;
    assert!(
        !orphan.exists(),
        "a producer-enabled node did not maintain its local cache on an empty queue"
    );
}

// ---- A4: the background lanes' idle looks --------------------------

/// Settings reads `jobs`' applied view answered, and how many it sent to the
/// authority.
fn lane_view_reads(jobs: &JobManager) -> (u64, u64) {
    use plurx_core::store::{AppliedTable, ViewSource};
    let observation = jobs.applied.observation();
    (
        observation.view_total(AppliedTable::Settings, ViewSource::View),
        observation.view_total(AppliedTable::Settings, ViewSource::Authority),
    )
}

/// A4: every pass of the background lanes looks at their switches and
/// tunables. They read them through the node's applied settings view (a
/// replica answers it locally under its serving proof; a standalone view
/// counts a `view` read, a direct Store read counts nothing), and a switch
/// that is on still opens its lane. The output drain, which cancels rows,
/// keeps reading the Store.
#[tokio::test]
async fn background_lanes_look_at_their_settings_through_the_applied_view() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = crate::test_tempdir().expect("artwork");
    let jobs = manager(Arc::clone(&store) as Arc<dyn Store>, artwork.path());
    let look = |jobs: Arc<JobManager>| async move {
        let (lanes, read) = read_preparation_lanes(&jobs.applied).await;
        assert!(read, "a readable view is a read switch");
        (
            lanes,
            lane_subtitle_source_queue_enabled(&jobs.applied).await,
            lane_analysis_retry_policy(&jobs.applied).await,
        )
    };

    // Idle: nothing configured, every lane closed, nothing from authority.
    let (lanes, subtitles, policy) = look(Arc::clone(&jobs)).await;
    assert!(lanes.is_empty() && !subtitles);
    assert_eq!(policy, jobs.analysis_retry_policy().await);
    assert_eq!(
        lane_view_reads(&jobs),
        (3, 0),
        "three looks, all from the view"
    );

    // Work present: each switch on opens its lane, still from the view.
    for (key, value) in [
        (keys::JOB_CACHE_PRODUCE_MINS, "5"),
        (keys::VOD_OUTPUT_PREPARATION, "copy"),
        (keys::SUBTITLE_CLUSTER_SOURCES, "1"),
    ] {
        store.put_setting(key, value).await.expect("setting");
    }
    let (lanes, subtitles, _) = look(Arc::clone(&jobs)).await;
    assert!(lanes.speculative, "the discovery schedule opens its lane");
    assert_eq!(lanes.output, crate::vodserve::OutputPreparation::Copy);
    assert!(subtitles);
    assert_eq!(lane_view_reads(&jobs), (6, 0));

    // The drain's switch is the Store's: no view read.
    assert_eq!(
        jobs.output_preparation_for_drain().await,
        Some(crate::vodserve::OutputPreparation::Copy)
    );
    assert_eq!(lane_view_reads(&jobs), (6, 0));
}

// ---- D2 (main-merge defects 2026-10-04): preparation lanes ----------

async fn d2_lanes(settings: &[(&str, &str)]) -> crate::background_jobs::PreparationLanes {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    for (key, value) in settings {
        store.put_setting(key, value).await.expect("setting");
    }
    let artwork = crate::test_tempdir().expect("artwork");
    let jobs = manager(store, artwork.path());
    let lanes = jobs.preparation_lanes().await;
    jobs.executable_lanes(lanes).await
}

#[tokio::test]
async fn output_preparation_runs_with_schedule_off_when_enabled() {
    use plurx_core::store::background_jobs::JobKind;
    let lanes = d2_lanes(&[(keys::VOD_OUTPUT_PREPARATION, "copy")]).await;
    assert!(!lanes.speculative, "discovery stays at its default, never");
    assert_eq!(
        lanes.kinds(),
        vec![JobKind::CopyOutputPrepare],
        "viewer-demand preparation has an executor with the schedule off"
    );
    let both = d2_lanes(&[(keys::VOD_OUTPUT_PREPARATION, "copy_and_encoded")]).await;
    assert_eq!(
        both.kinds(),
        vec![JobKind::CopyOutputPrepare, JobKind::EncodedOutputPrepare]
    );
}

#[tokio::test]
async fn viewer_demand_kinds_never_claim_transcode_prepare_with_schedule_off() {
    use plurx_core::store::background_jobs::JobKind;
    let lanes = d2_lanes(&[(keys::VOD_OUTPUT_PREPARATION, "copy_and_encoded")]).await;
    assert!(
        !lanes.kinds().contains(&JobKind::TranscodePrepare),
        "opening the output lanes must not open the speculative one"
    );
    let claim = include_str!("../../../plurxd-admission/src/background_jobs.rs");
    let transcode_branch = claim
        .split("let JobPayload::TranscodePrepare {")
        .nth(1)
        .expect("the speculative branch");
    assert!(
        transcode_branch.contains("if !kinds.contains(&JobKind::TranscodePrepare)"),
        "the claim filter refuses speculative rows when their lane is closed"
    );
}

#[tokio::test]
async fn output_preparation_off_neither_enqueues_nor_claims() {
    use plurx_core::store::background_jobs::JobKind;
    let lanes = d2_lanes(&[(keys::JOB_CACHE_PRODUCE_MINS, "60")]).await;
    assert!(lanes.speculative, "the schedule is on");
    assert_eq!(
        lanes.kinds(),
        vec![JobKind::TranscodePrepare],
        "with the switch absent, no output kind is claimed even with the schedule on"
    );
    let off = crate::vodserve::OutputPreparation::parse(None);
    assert_eq!(off, crate::vodserve::OutputPreparation::Off);
    assert!(
        !off.admits(false) && !off.admits(true),
        "and a VOD start enqueues nothing"
    );
    let copy = crate::vodserve::OutputPreparation::parse(Some("copy"));
    assert!(copy.admits(false) && !copy.admits(true));
    assert_eq!(
        crate::vodserve::OutputPreparation::parse(Some("bogus")),
        off
    );
}

#[tokio::test]
async fn copy_and_encoded_preparation_publish_producing_now() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = crate::test_tempdir().expect("artwork");
    let jobs = manager(store, artwork.path());
    let source = artwork.path().join("Heat.mkv");
    std::fs::write(&source, b"heat").expect("source");
    let file = crate::subtitle_ride_along::synthetic_media_file(&source, 1_000).expect("file");
    jobs.publish_preparation(&file, None, "recent_demand", 0)
        .await;
    let now = jobs.producing_now().await.expect("published");
    let title = source.display().to_string();
    assert_eq!(
        (now.title.as_str(), now.reason.as_str(), now.index),
        (title.as_str(), "recent_demand", 1)
    );
    // Both branches publish, so the banner and its Stop cover them.
    let source = include_str!("../job_manager.rs");
    // Formatting may split the call from its await; both production paths
    // must still publish through this owner.
    let call = concat!(
        "self.publish_preparation(",
        "&file, item.as_ref(), &reason, index)"
    );
    assert_eq!(source.matches(call).count(), 2);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn cachekeep_sweep_runs_only_with_the_schedule_on() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("empty queue store"));
    store
        .put_setting(keys::CACHE_MAX_GB, "50")
        .await
        .expect("enable cache");
    let artwork = crate::test_tempdir().expect("artwork");
    let cache = crate::test_tempdir().expect("cache");
    let cache_root = cache.path().join("transcode");
    let recipe = "eeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeeee";
    let orphan = cache_root
        .join("ee")
        .join(format!("{recipe}-j00000000-0000-4000-8000-000000000304-f1"));
    tokio::fs::create_dir_all(&orphan).await.expect("orphan");
    tokio::fs::write(orphan.join("index.m3u8"), b"unbound")
        .await
        .expect("orphan bytes");
    let shared: Arc<dyn Store> = store;
    let jobs = manager(Arc::clone(&shared), artwork.path());
    let transcode = Arc::new(
        TranscodeManager::new(
            shared,
            cache.path().join("work"),
            EncoderCaps::default(),
            Pipeline::Cpu,
        )
        .with_decoders(vec!["h264".to_owned()])
        .with_cache(cache_root, "test-ffmpeg".to_owned(), "test-node".to_owned()),
    );
    tokio::spawn(async move {
        Arc::clone(&jobs)
            .work_pretranscode_queue(
                Arc::clone(&transcode),
                crate::background_jobs::PreparationLanes {
                    speculative: false,
                    output: crate::vodserve::OutputPreparation::CopyAndEncoded,
                },
            )
            .await;
        assert!(
            orphan.exists(),
            "output preparation alone does not sweep the pre-transcode cache"
        );
        jobs.work_pretranscode_queue(transcode, crate::background_jobs::PreparationLanes::ALL)
            .await;
        assert!(!orphan.exists(), "the speculative lane maintains its cache");
    })
    .await
    .expect("preparation pass on a Tokio worker");
}

fn targeted_show_tmdb(
    show_hits: Arc<AtomicUsize>,
    season_one_hits: Arc<AtomicUsize>,
    season_one_poster: Option<&'static str>,
) -> axum::Router {
    use axum::routing::get;
    use axum::Json;

    axum::Router::new()
        .route(
            "/tv/42",
            get(move || {
                let hits = Arc::clone(&show_hits);
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    Json(json!({
                        "id": 42,
                        "name": "Severance",
                        "first_air_date": "2022-02-18",
                        "poster_path": "/show.jpg",
                        "backdrop_path": "/backdrop.jpg"
                    }))
                }
            }),
        )
        .route(
            "/tv/42/season/1",
            get(move || {
                let hits = Arc::clone(&season_one_hits);
                async move {
                    hits.fetch_add(1, Ordering::SeqCst);
                    Json(json!({
                        "poster_path": season_one_poster,
                        "episodes": [{
                            "episode_number": 1,
                            "name": "Good News About Hell",
                            "still_path": "/episode-1.jpg"
                        }]
                    }))
                }
            }),
        )
        .route(
            "/tv/42/season/2",
            get(|| async {
                Json(json!({
                    "poster_path": "/season-2.jpg",
                    "episodes": [{
                        "episode_number": 1,
                        "name": "Hello, Ms. Cobel",
                        "still_path": "/episode-2.jpg"
                    }]
                }))
            }),
        )
        // Image paths are served by the same base in this test.
        .fallback(get(|| async { vec![0_u8, 1, 2, 3] }))
}

fn empty_season_tmdb(season_hits: Arc<AtomicUsize>) -> axum::Router {
    use axum::routing::get;
    use axum::Json;

    axum::Router::new().route(
        "/tv/42/season/1",
        get(move || {
            let hits = Arc::clone(&season_hits);
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                Json(json!({
                    "poster_path": "/season-1.jpg",
                    "episodes": []
                }))
            }
        }),
    )
}

/// How long the blocking-provider tests wait for something that must
/// happen. Each wait is either liveness (the pass reached the provider,
/// the owner let go) or proves the other side was not held by a provider
/// that never answers until the test releases it, so a longer bound
/// proves the same thing. Two seconds failed on loaded CI runners, where
/// the whole suite took 900 s, while the same tests pass locally in 0.3 s.
const PROVIDER_LIVENESS: std::time::Duration = std::time::Duration::from_secs(30);

fn blocking_season_tmdb(
    season_hits: Arc<AtomicUsize>,
    entered: Arc<tokio::sync::Notify>,
    release: Arc<tokio::sync::Notify>,
) -> axum::Router {
    use axum::routing::get;
    use axum::Json;

    axum::Router::new().route(
        "/tv/42/season/1",
        get(move || {
            let hits = Arc::clone(&season_hits);
            let entered = Arc::clone(&entered);
            let release = Arc::clone(&release);
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                entered.notify_one();
                release.notified().await;
                Json(json!({
                    "poster_path": "/season-1.jpg",
                    "episodes": []
                }))
            }
        }),
    )
}

async fn seeded_enriched_show(store: &SqliteStore) -> (i64, i64, i64) {
    let lib = store
        .create_library(&NewLibrary {
            name: "TV".into(),
            kind: LibraryKind::Shows,
            paths: vec![],
            anime: false,
        })
        .await
        .expect("lib");
    store
        .put_setting(keys::TMDB_API_KEY, "test-key")
        .await
        .expect("key");
    let show = store
        .insert_item(&NewItem {
            library_id: lib.id,
            kind: ItemKind::Show,
            parent_id: None,
            title: "Severance".into(),
            year: Some(2022),
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("show");
    let season = store
        .insert_item(&NewItem {
            library_id: lib.id,
            kind: ItemKind::Season,
            parent_id: Some(show),
            title: "Season 1".into(),
            year: None,
            season_number: Some(1),
            episode_number: None,
        })
        .await
        .expect("season");
    store
        .apply_metadata(
            show,
            &MetadataPatch {
                tmdb_id: Some(42),
                poster_path: Some("existing-show.jpg".into()),
                backdrop_path: Some("existing-backdrop.jpg".into()),
                enriched: true,
                artwork: Some(ArtworkAttempt::Stored),
                ..Default::default()
            },
        )
        .await
        .expect("enrich show");
    (lib.id, show, season)
}

async fn seeded_episode_backlog(store: &SqliteStore, count: usize) -> Vec<i64> {
    let (library_id, _, season) = seeded_enriched_show(store).await;
    store
        .apply_metadata(
            season,
            &MetadataPatch {
                poster_path: Some("existing-season.jpg".into()),
                artwork: Some(ArtworkAttempt::Stored),
                ..Default::default()
            },
        )
        .await
        .expect("healthy season");
    let mut episodes = Vec::with_capacity(count);
    for number in 1..=count {
        episodes.push(
            store
                .insert_item(&NewItem {
                    library_id,
                    kind: ItemKind::Episode,
                    parent_id: Some(season),
                    title: format!("Episode {number}"),
                    year: None,
                    season_number: Some(1),
                    episode_number: Some(number as i32),
                })
                .await
                .expect("episode"),
        );
    }
    episodes
}

fn scan_request_fixture(id: impl Into<String>, library_id: i64) -> ScanRequest {
    ScanRequest {
        id: id.into(),
        library_id,
        path: PathBuf::from("/missing/target"),
        ids: None,
        book: None,
        correlation_id: Some("correlation".into()),
        source: Some("test".into()),
    }
}

#[tokio::test]
async fn job_lifecycle_helpers_publish_progress_and_clear_every_guard() {
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = crate::test_tempdir().expect("artwork");
    let jobs = manager(Arc::clone(&store), artwork.path());

    assert!(
        !jobs.stop_producing(),
        "an idle producer has nothing to stop"
    );
    jobs.producing.store(true, Ordering::Relaxed);
    jobs.set_producing(Some(ProducingNow {
        title: "Heat".into(),
        reason: crate::produce::REASON_RECENT.to_owned(),
        index: 1,
        total: 2,
    }))
    .await;
    assert!(jobs.stop_producing());
    assert_eq!(jobs.producing_now().await.expect("activity").title, "Heat");
    drop(ProducingGuard(Arc::clone(&jobs)));
    assert!(!jobs.producing.load(Ordering::Relaxed));
    assert!(!jobs.stop_producing.load(Ordering::Relaxed));
    assert!(jobs.producing_now().await.is_none());

    jobs.backfilling_genres.store(true, Ordering::Relaxed);
    drop(GenreBackfillGuard(Arc::clone(&jobs)));
    assert!(!jobs.backfilling_genres.load(Ordering::Relaxed));
    jobs.retrying_artwork.store(true, Ordering::Relaxed);
    drop(ArtworkRetryGuard(Arc::clone(&jobs)));
    assert!(!jobs.retrying_artwork.load(Ordering::Relaxed));

    let progress = Arc::new(ScanProgress::default());
    progress.found.store(5, Ordering::Relaxed);
    progress.processed.store(3, Ordering::Relaxed);
    progress.changed.store(2, Ordering::Relaxed);
    jobs.statuses.lock().await.insert(
        7,
        ScanStatus {
            running: true,
            ..Default::default()
        },
    );
    jobs.live.lock().await.insert(7, Arc::clone(&progress));
    let status = jobs.all_statuses().await.remove(&7).expect("live status");
    let snapshot = status.progress.expect("sampled progress");
    assert_eq!(
        (snapshot.found, snapshot.processed, snapshot.changed),
        (5, 3, 2)
    );

    jobs.finish(7, ScanStatus::default()).await;
    let finished = jobs
        .all_statuses()
        .await
        .remove(&7)
        .expect("finished status");
    assert!(!finished.running);
    assert!(finished.finished_at.is_some());
    assert!(finished.progress.is_none());
    let failed = error_status("disk unavailable");
    assert_eq!(failed.error.as_deref(), Some("disk unavailable"));
    assert!(failed.finished_at.is_some());
}

#[tokio::test]
async fn job_settings_are_bounded_and_stamps_round_trip() {
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = crate::test_tempdir().expect("artwork");
    let jobs = manager(Arc::clone(&store), artwork.path());

    assert_eq!(jobs.job_interval("missing").await, 0);
    assert_eq!(jobs.job_interval_or("missing", 17).await, 17);
    store
        .put_setting("job.test", " -3 ")
        .await
        .expect("negative");
    assert_eq!(jobs.job_interval("job.test").await, 0);
    store
        .put_setting("job.test", " 42 ")
        .await
        .expect("interval");
    assert_eq!(jobs.job_interval("job.test").await, 42);
    assert_eq!(jobs.job_stamp("job.test").await, Some(42));
    store
        .put_setting("job.test", "invalid")
        .await
        .expect("invalid");
    assert_eq!(jobs.job_stamp("job.test").await, None);

    let lease = jobs
        .acquire_job("test:stamp".to_owned())
        .await
        .expect("stamp lease")
        .expect("stamp owner");
    let publisher = lease.publisher(store.as_ref());
    jobs.stamp("job.stamped", &publisher).await;
    drop(publisher);
    let _ = lease.release().await;
    let stamped = jobs.job_stamp("job.stamped").await.expect("stamp");
    assert!((now() - stamped).abs() <= 1);
}

/// A job authority whose answer can be moved while the manager holding it
/// keeps running, which is the whole point: committed membership moves
/// under a live daemon and the gate has to follow it without a restart.
struct MovableJobAuthority(std::sync::atomic::AtomicBool);

impl MovableJobAuthority {
    fn learner() -> Arc<Self> {
        Arc::new(Self(std::sync::atomic::AtomicBool::new(false)))
    }

    fn promote(&self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

#[plurx_core::cluster::coordination::cluster_job_async_trait]
impl ClusterJobAuthority for MovableJobAuthority {
    async fn may_run_cluster_jobs(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// Every cluster-wide singleton resource, named individually.
///
/// Spelled out rather than derived, so adding a sixth job without deciding
/// whether a node with no vote may run it fails here.
const CLUSTER_SINGLETON_RESOURCES: &[&str] = &[
    "backup:cluster",
    "provider:artwork",
    "provider:genres",
    "provider:title-logos",
    "scan:library:1",
    "repair:probe",
    "candidate:pretranscode",
    "watched:outbox",
    "metadata-classification",
];

/// Leases that are singletons but not *cluster* singletons, named so this
/// enumeration is honest about what it does and does not cover.
///
/// `shared-cache-gc:{storage_id}` is taken directly on the store by
/// `shared_cache::gc_once_inner` rather than through `acquire_cluster_job`,
/// and that is deliberate: it is a per-shared-volume singleton owned by
/// whichever node has the volume mounted. Its work is the same work
/// whoever runs it, it is fenced against a concurrent successor, and it
/// has to keep happening on a node with no vote — a learner that mounts
/// the volume is exactly as responsible for it as a voter is.
///
/// Listing it here rather than leaving the gap unstated is the point: an
/// enumeration that silently omits a resource cannot fail.
const SHARED_STORAGE_SINGLETON_RESOURCES: &[&str] = &["shared-cache-gc:{storage_id}"];

/// A node with no vote acquires none of the cluster's singleton leases —
/// and the store it is talking to is perfectly writable, so the refusal is
/// the gate rather than an incidental failure.
#[tokio::test]
async fn a_node_without_a_vote_acquires_no_cluster_job() {
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = tempfile::tempdir().expect("artwork");
    let authority = MovableJobAuthority::learner();
    let jobs = Arc::new(JobManager::new_with_scan_prune_percent(
        Arc::clone(&store),
        artwork.path().to_path_buf(),
        plurx_core::config::DEFAULT_SCAN_PRUNE_PERCENT,
        "learner-node".to_owned(),
        authority.clone(),
    ));

    assert!(!jobs.may_run_cluster_jobs().await);
    for resource in CLUSTER_SINGLETON_RESOURCES {
        let claimed = jobs
            .acquire_job((*resource).to_owned())
            .await
            .expect("lease acquisition must not error");
        assert!(
            claimed.is_none(),
            "a node with no vote acquired the {resource} lease"
        );
    }

    // Nothing took the leases, so the store still hands every one of them
    // to a node that is allowed to ask.
    let voter = Arc::new(JobManager::new_with_scan_prune_percent(
        Arc::clone(&store),
        artwork.path().to_path_buf(),
        plurx_core::config::DEFAULT_SCAN_PRUNE_PERCENT,
        "voter-node".to_owned(),
        Arc::new(plurx_core::cluster::coordination::UnclusteredJobAuthority),
    ));
    for resource in CLUSTER_SINGLETON_RESOURCES {
        let claimed = voter
            .acquire_job((*resource).to_owned())
            .await
            .expect("lease acquisition")
            .unwrap_or_else(|| panic!("an eligible node must acquire {resource}"));
        let _ = claimed.release().await;
    }
}

/// The lease that bypasses the membership gate is named, not denied.
///
/// `acquire_cluster_job` claimed to be "the only gate the whole
/// singleton-job surface passes through". It was not: the shared-cache GC
/// takes `shared-cache-gc:{storage_id}` directly on the store. Nothing is
/// corrupted by that — the GC is fenced and is a per-shared-volume
/// singleton any mounting node may own, including a learner — but while
/// the claim stood, the enumeration beside it could not fail, because a
/// resource nobody had listed could not be missing.
#[test]
fn the_lease_that_bypasses_the_membership_gate_is_named_rather_than_denied() {
    // Built at runtime so this test's own source does not count as a call
    // site of what it is looking for.
    let needle = format!(".{}(", "acquire_lease");

    let gate = include_str!("../../../plurxd-base/src/job_lease.rs");
    assert!(
        !gate.contains("the only gate the whole singleton-job surface passes through"),
        "the false claim must not come back"
    );
    for resource in SHARED_STORAGE_SINGLETON_RESOURCES {
        assert!(
            gate.contains(resource),
            "the gate's contract must name the exception {resource}"
        );
    }

    // And the exception is exactly one call site, still outside the gate.
    let shared_cache = include_str!("../../../plurxd-media-core/src/shared_cache.rs");
    assert_eq!(
        shared_cache.matches(needle.as_str()).count(),
        SHARED_STORAGE_SINGLETON_RESOURCES.len(),
        "a second direct lease means the enumeration above is stale again"
    );
    assert!(shared_cache.contains("shared-cache-gc:"));
    assert!(
        !shared_cache.contains("acquire_cluster_job"),
        "routing it through the gate is a fine choice, but then it is no longer an exception \
             and both enumerations have to say so"
    );
}

/// The scheduler tick itself is gated, not only the leases it dispatches.
///
/// Defence in depth, and it was untested: deleting the gate left every
/// plurxd test green, because the individual leases refuse a learner
/// anyway. The tick still matters — it is what keeps a node with no vote
/// from doing the scheduler's reads and writing its log lines every minute
/// — and the answer has to move the moment committed membership does,
/// without a restart.
#[tokio::test]
async fn a_node_without_a_vote_dispatches_no_scheduler_tick() {
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = tempfile::tempdir().expect("artwork");
    let work = tempfile::tempdir().expect("transcode work");
    let authority = MovableJobAuthority::learner();
    let jobs = Arc::new(JobManager::new_with_scan_prune_percent(
        Arc::clone(&store),
        artwork.path().to_path_buf(),
        plurx_core::config::DEFAULT_SCAN_PRUNE_PERCENT,
        "learner-node".to_owned(),
        authority.clone(),
    ));
    let transcode = Arc::new(TranscodeManager::new(
        Arc::clone(&store),
        work.path().join("work"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));

    let revision = store
        .save_storage_domains(vec![], None, clock_ms())
        .await
        .expect("save desired storage domains")
        .expect("valid empty mappings");
    assert!(
        !jobs.schedule_tick(&transcode).await,
        "a node with no vote must not dispatch a scheduler tick"
    );

    let pending = store
        .storage_domain_state(clock_ms())
        .await
        .expect("pending state");
    assert_eq!(pending.pending.as_ref().expect("saved").state, "pending");
    authority.promote();
    assert!(
        jobs.schedule_tick(&transcode).await,
        "and the same manager, never restarted, dispatches once it has a vote"
    );
    let domains = store
        .storage_domain_state(clock_ms())
        .await
        .expect("applied state");
    let applied = domains.pending.expect("saved revision");
    assert_eq!(applied.revision, revision);
    assert_eq!(
        applied.state, "applied",
        "only the promoted scheduler applies it"
    );
}

/// A node with free pools for a direct pass of the disk-conversion worker.
fn dv_disk_capacity(jobs: &JobManager) -> Arc<TranscodeManager> {
    Arc::new(TranscodeManager::new(
        Arc::clone(&jobs.store),
        std::env::temp_dir().join("plurx-dv-disk-queue-unused"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ))
}

/// Finishing a publication starts no tool, and until it is done the file may be
/// missing from the library. A viewer on the node must not hold it back.
#[tokio::test]
async fn a_viewer_does_not_hold_back_an_unfinished_dv_publication() {
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let media = crate::test_tempdir().expect("media");
    let artwork = crate::test_tempdir().expect("artwork");
    let library = store
        .create_library(&NewLibrary {
            name: "Movies".into(),
            kind: LibraryKind::Movies,
            paths: vec![media.path().to_path_buf()],
            anime: false,
        })
        .await
        .expect("library");
    assert!(store
        .set_library_dv_conversion_mode(library.id, DvConversionMode::Manual)
        .await
        .expect("enable manual conversion"));
    let mut files = Vec::new();
    for title in ["queued", "verified"] {
        let item = store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: title.into(),
                year: Some(2026),
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item");
        let source = media.path().join(format!("{title}.mkv"));
        tokio::fs::write(&source, vec![b'7'; 80_000])
            .await
            .expect("source");
        let modified = std::fs::metadata(&source)
            .and_then(|metadata| metadata.modified())
            .expect("source modified time")
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after epoch")
            .as_secs() as i64;
        let file_id = store
            .upsert_file(
                item,
                source.to_str().expect("utf8 source"),
                80_000,
                modified,
                &ProbeResult {
                    container: Some("mkv".to_owned()),
                    dolby_vision: DolbyVisionFacts {
                        profile: Some(7),
                        bl_compat_id: Some(6),
                        el_present: Some(true),
                        rpu_present: Some(true),
                        ..Default::default()
                    },
                    raw_json: Some("{}".to_owned()),
                    ..Default::default()
                },
            )
            .await
            .expect("P7 file");
        assert!(matches!(
            store.queue_dv_conversion(file_id, 1).await.expect("queue"),
            QueueDvConversionOutcome::Queued(_)
        ));
        files.push(file_id);
    }
    let [queued, verified] = files[..] else {
        unreachable!("two files")
    };
    assert!(store
        .mark_dv_conversion_running(verified, 80_000)
        .await
        .expect("running"));
    assert!(store
        .mark_dv_conversion_verified(verified, Some("fel"), 60_000)
        .await
        .expect("verified"));
    let file = store
        .get_file(verified)
        .await
        .expect("read file")
        .expect("stored file");
    crate::dv_disk::prepare_test_published_recovery_guard(&file)
        .await
        .expect("owned guarded scratch");
    let jobs = Arc::new(
        JobManager::new(Arc::clone(&store), artwork.path().to_path_buf())
            .with_dv_disk_capabilities(crate::dv_disk::DvDiskCapabilities {
                available: true,
                ..Default::default()
            }),
    );
    let capacity = dv_disk_capacity(&jobs);
    let _viewer = capacity.test_mark_live_waiting();

    Arc::clone(&jobs).work_dv_disk_queue(capacity).await;

    assert!(
        store
            .dv_recovery_guard(verified)
            .await
            .expect("read guard")
            .is_some(),
        "recovery of the publication began"
    );
    assert_eq!(
        store
            .dv_conversion(queued)
            .await
            .expect("read queued row")
            .expect("queued row")
            .state,
        DvConversionState::Queued,
    );
}

#[path = "dv_lost_tests.rs"]
mod dv_lost;

/// A `verified` row and the files `build_and_verify` leaves beside its film.
struct VerifiedDvConversion {
    store: Arc<dyn Store>,
    jobs: Arc<JobManager>,
    library: i64,
    file: MediaFile,
    bytes: i64,
    original: Vec<u8>,
    replacement: Vec<u8>,
    media: tempfile::TempDir,
    _artwork: tempfile::TempDir,
}

impl VerifiedDvConversion {
    async fn new(keep_original: bool) -> Self {
        let (original, replacement) = crate::dv_disk::test_dv_media();
        Self::with_replacement(keep_original, original, replacement).await
    }

    async fn with_replacement(
        keep_original: bool,
        original: Vec<u8>,
        replacement: Vec<u8>,
    ) -> Self {
        let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
        let media = crate::test_tempdir().expect("media");
        let artwork = crate::test_tempdir().expect("artwork");
        let library = store
            .create_library(&NewLibrary {
                name: "Movies".into(),
                kind: LibraryKind::Movies,
                paths: vec![media.path().to_path_buf()],
                anime: false,
            })
            .await
            .expect("library")
            .id;
        assert!(store
            .set_library_dv_conversion_mode(library, DvConversionMode::Manual)
            .await
            .expect("enable manual conversion"));
        store
            .put_setting(
                keys::LIBRARY_DV_DISK_KEEP_ORIGINAL,
                if keep_original { "true" } else { "false" },
            )
            .await
            .expect("retention setting");
        let source = media.path().join("movie.mkv");
        std::fs::write(&source, &original).expect("source");
        let modified = std::fs::metadata(&source)
            .and_then(|metadata| metadata.modified())
            .expect("source modified time")
            .duration_since(std::time::UNIX_EPOCH)
            .expect("after epoch")
            .as_secs() as i64;
        let file_id = store
            .upsert_file(
                Self::item(store.as_ref(), library, "Converted").await,
                source.to_str().expect("utf8 source"),
                original.len() as i64,
                modified,
                &ProbeResult {
                    container: Some("mkv".to_owned()),
                    dolby_vision: DolbyVisionFacts {
                        profile: Some(7),
                        bl_compat_id: Some(6),
                        el_present: Some(true),
                        rpu_present: Some(true),
                        ..Default::default()
                    },
                    raw_json: Some("{}".to_owned()),
                    ..Default::default()
                },
            )
            .await
            .expect("P7 file");
        assert!(matches!(
            store.queue_dv_conversion(file_id, 1).await.expect("queue"),
            QueueDvConversionOutcome::Queued(_)
        ));
        assert!(store
            .mark_dv_conversion_running(file_id, original.len() as i64)
            .await
            .expect("running"));
        let file = store
            .get_file(file_id)
            .await
            .expect("read file")
            .expect("stored file");
        let bytes =
            crate::dv_disk::prepare_test_verified_replacement(&file, &replacement, keep_original)
                .await
                .expect("verified replacement");
        assert!(store
            .mark_dv_conversion_verified(file_id, Some("mel"), bytes)
            .await
            .expect("verified"));
        let jobs = Arc::new(
            JobManager::new(Arc::clone(&store), artwork.path().to_path_buf())
                .with_dv_disk_capabilities(crate::dv_disk::DvDiskCapabilities {
                    available: true,
                    ..Default::default()
                }),
        );
        Self {
            store,
            jobs,
            library,
            file,
            bytes,
            original,
            replacement,
            media,
            _artwork: artwork,
        }
    }

    async fn item(store: &dyn Store, library: i64, title: &str) -> i64 {
        store
            .insert_item(&NewItem {
                library_id: library,
                kind: ItemKind::Movie,
                parent_id: None,
                title: title.into(),
                year: Some(2026),
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("item")
    }

    async fn publish(&self) -> crate::dv_disk::PublishedReplacement {
        match crate::dv_disk::publish_verified(
            dv_disk_capacity(&self.jobs).as_ref(),
            &self.file,
            self.jobs.coordinator.node_id(),
            &CancellationToken::new(),
            self.bytes,
        )
        .await
        .expect("published")
        {
            crate::dv_disk::PublicationOutcome::Published(published) => *published,
            crate::dv_disk::PublicationOutcome::SafelyRolledBack { reason } => {
                panic!("rolled back: {reason}")
            }
        }
    }

    /// As the worker does, until it dies.
    async fn publish_until(&self, loss: &CancellationToken) {
        let _ = crate::dv_disk::publish_verified(
            dv_disk_capacity(&self.jobs).as_ref(),
            &self.file,
            self.jobs.coordinator.node_id(),
            loss,
            self.bytes,
        )
        .await;
    }

    /// One look at every row, and the tick that starts again at the first.
    async fn pass(&self) {
        self.tick().await;
        self.tick().await;
    }

    async fn tick(&self) {
        Arc::clone(&self.jobs)
            .work_dv_disk_queue(dv_disk_capacity(&self.jobs))
            .await;
    }

    fn scratch(&self) -> PathBuf {
        self.media
            .path()
            .join(format!(".movie.mkv.plurx-dv-{}", self.file.id))
    }

    fn change_manifest(
        &self,
        change: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>),
    ) {
        let path = self.scratch().join(".plurx-dv-owner.json");
        let mut manifest: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).expect("manifest")).expect("JSON");
        change(manifest.as_object_mut().expect("object"));
        std::fs::write(&path, manifest.to_string()).expect("changed manifest");
    }

    async fn row(&self) -> plurx_core::store::DvConversion {
        self.store
            .dv_conversion(self.file.id)
            .await
            .expect("read row")
            .expect("row")
    }

    /// Another process, which remembers nothing.
    fn restart(&mut self) {
        self.jobs = Arc::new(
            JobManager::new(Arc::clone(&self.store), self._artwork.path().to_path_buf())
                .with_dv_disk_capabilities(crate::dv_disk::DvDiskCapabilities {
                    available: true,
                    ..Default::default()
                }),
        );
    }

    /// A refused filesystem is asked again after an hour, and a held row's rest
    /// is over.
    fn an_hour_passes(&self) {
        self.jobs.dv_disk_visits.a_day_passes();
        self.jobs.dv_disk_refusing.lock().expect("refusing").clear();
    }

    async fn state_of(&self, file_id: i64) -> (DvConversionState, Option<String>) {
        let row = self.store.dv_conversion(file_id).await.expect("read row");
        let row = row.expect("row");
        (row.state, row.error)
    }

    /// Back to a queued row, with whatever is in the scratch.
    async fn requeue(&self) {
        assert!(self
            .store
            .mark_dv_conversion_failed(self.file.id, "ended", 3)
            .await
            .expect("failed"));
        assert!(matches!(
            self.store
                .queue_dv_conversion(self.file.id, 4)
                .await
                .expect("queue"),
            QueueDvConversionOutcome::Queued(_)
        ));
    }

    async fn missing_film_in_another_library(&self) -> (i64, tempfile::TempDir) {
        let media = crate::test_tempdir().expect("media");
        let library = self
            .store
            .create_library(&NewLibrary {
                name: "Others".into(),
                kind: LibraryKind::Movies,
                paths: vec![media.path().to_path_buf()],
                anime: false,
            })
            .await
            .expect("library")
            .id;
        assert!(self
            .store
            .set_library_dv_conversion_mode(library, DvConversionMode::Manual)
            .await
            .expect("mode"));
        (self.missing_film(library, media.path()).await, media)
    }

    /// A queued film whose file is gone: its row fails once it is looked at.
    async fn missing_film(&self, library: i64, folder: &std::path::Path) -> i64 {
        self.missing_film_at(library, &folder.join("other.mkv"))
            .await
    }

    async fn missing_film_at(&self, library: i64, path: &std::path::Path) -> i64 {
        let file = self
            .store
            .upsert_file(
                Self::item(self.store.as_ref(), library, "Other").await,
                path.to_str().expect("path"),
                9,
                9,
                &ProbeResult {
                    container: Some("mkv".to_owned()),
                    dolby_vision: self.file.dolby_vision,
                    raw_json: Some("{}".to_owned()),
                    ..Default::default()
                },
            )
            .await
            .expect("file");
        assert!(matches!(
            self.store
                .queue_dv_conversion(file, 5)
                .await
                .expect("queue"),
            QueueDvConversionOutcome::Queued(_)
        ));
        file
    }

    async fn mode(&self, mode: DvConversionMode) {
        assert!(self
            .store
            .set_library_dv_conversion_mode(self.library, mode)
            .await
            .expect("conversion mode"));
    }

    /// The recovery-guard intent an earlier pass recorded.
    async fn record_intent(&self) {
        let intent = crate::dv_disk::recovery_guard_intent(&self.file)
            .await
            .expect("manifest")
            .expect("intent");
        assert!(self
            .store
            .begin_dv_recovery_guard(self.file.id, &intent.guard_id, &intent.recovery_path, 2)
            .await
            .expect("intent"));
    }

    /// The row ended without touching the film, and a retry starts afresh.
    async fn assert_ended(&self, reason: &str, film: &[u8]) {
        let row = self.row().await;
        assert_eq!(row.state, DvConversionState::Failed);
        assert!(
            row.error
                .as_deref()
                .is_some_and(|error| error.contains(reason)),
            "{:?}",
            row.error
        );
        assert_eq!(std::fs::read(&self.file.path).expect("film"), film);
        assert!(!self.scratch().exists(), "the scratch is freed");
        assert_eq!(
            self.store
                .dv_recovery_guard_summary()
                .await
                .expect("guards")
                .orphaned,
            0
        );
        assert!(matches!(
            self.store
                .queue_dv_conversion(self.file.id, 9)
                .await
                .expect("retry"),
            QueueDvConversionOutcome::Queued(_)
        ));
    }

    async fn assert_committed(&self, keep_original: bool) {
        let retained = self.media.path().join("movie.mkv.p7.orig");
        let scratch = self
            .media
            .path()
            .join(format!(".movie.mkv.plurx-dv-{}", self.file.id));
        let row = self
            .store
            .dv_conversion(self.file.id)
            .await
            .expect("read row")
            .expect("row");
        assert_eq!(row.state, DvConversionState::Committed);
        assert_eq!(row.bytes_after, Some(self.replacement.len() as i64));
        assert!(row
            .error
            .is_none_or(|error| error == DV_ORIGINAL_KEPT_ANYWAY));
        assert_eq!(
            std::fs::read(&self.file.path).expect("film"),
            self.replacement
        );
        if keep_original {
            assert_eq!(row.original_path.as_deref(), retained.to_str());
            assert!(row.recovery_guard.is_none());
            assert_eq!(std::fs::read(&retained).expect("original"), self.original);
            assert!(!scratch.exists(), "scratch is removed after the commit");
        } else {
            assert_eq!(row.original_path, None);
            let guard = row.recovery_guard.expect("guard");
            assert_eq!(guard.state, DvRecoveryGuardState::Active);
            assert!(std::path::Path::new(&guard.recovery_path).exists());
            assert!(!retained.exists());
            assert!(!scratch.join("source.p7.original").exists());
        }

        // The catalogue describes the new file, so a scan leaves it alone.
        let current = self
            .store
            .get_file(self.file.id)
            .await
            .expect("read file")
            .expect("file row");
        let metadata = std::fs::metadata(&self.file.path).expect("film metadata");
        assert_eq!(current.dolby_vision.profile, Some(8));
        assert_eq!(current.dolby_vision.el_present, Some(false));
        assert_eq!(current.size, metadata.len() as i64);
        assert_eq!(
            current.mtime,
            metadata
                .modified()
                .expect("modified")
                .duration_since(std::time::UNIX_EPOCH)
                .expect("after epoch")
                .as_secs() as i64
        );
    }
}

/// From a verified row whose film is still untouched to its committed row.
#[tokio::test]
async fn the_worker_publishes_and_commits_a_verified_dv_conversion() {
    for keep_original in [true, false] {
        let conversion = VerifiedDvConversion::new(keep_original).await;
        conversion.tick().await;
        conversion.assert_committed(keep_original).await;
    }
}

/// The catalogue is updated before the ledger, so a stop between them leaves a
/// `verified` row on a file that is no longer an eligible Profile 7 source.
#[tokio::test]
async fn the_worker_commits_a_dv_conversion_stopped_after_its_catalogue_update() {
    for keep_original in [true, false] {
        let conversion = VerifiedDvConversion::new(keep_original).await;
        let published = conversion.publish().await;
        conversion
            .store
            .upsert_file(
                conversion.file.item_id,
                conversion.file.path.to_str().expect("path"),
                published.size,
                published.mtime,
                &published.probe,
            )
            .await
            .expect("catalogue update");
        conversion.tick().await;
        conversion.assert_committed(keep_original).await;
    }
}

/// The worker reads the row before a conversion that can take hours.
#[tokio::test]
async fn a_dv_publication_keeps_a_file_where_the_catalogue_moved_it() {
    let conversion = VerifiedDvConversion::new(true).await;
    let published = conversion.publish().await;
    let store = conversion.store.as_ref();
    let moved = VerifiedDvConversion::item(store, conversion.library, "Repaired").await;
    store
        .upsert_file(
            moved,
            conversion.file.path.to_str().expect("path"),
            conversion.file.size,
            conversion.file.mtime,
            &ProbeResult::default(),
        )
        .await
        .expect("move to another item");

    conversion
        .jobs
        .finish_dv_publication(
            &PublicationStore::unfenced(store),
            &conversion.file,
            published,
            &CancellationToken::new(),
        )
        .await
        .expect("finished");

    conversion.assert_committed(true).await;
    let current = store
        .get_file(conversion.file.id)
        .await
        .expect("read file")
        .expect("file row");
    assert_eq!(current.item_id, moved);
}

#[tokio::test]
async fn a_dv_conversion_waits_while_its_library_is_off() {
    let conversion = VerifiedDvConversion::new(false).await;
    conversion.mode(DvConversionMode::Off).await;
    for _ in 0..2 {
        conversion.tick().await;
        let row = conversion.row().await;
        assert_eq!(row.state, DvConversionState::Verified);
        assert!(row.error.as_deref().is_some_and(|e| e.contains("Off")));
        assert_eq!(
            std::fs::read(&conversion.file.path).expect("film"),
            conversion.original
        );
        assert!(conversion.scratch().join("replacement.mkv").exists());
    }
    conversion.mode(DvConversionMode::Manual).await;
    conversion.tick().await;
    conversion.assert_committed(false).await;
}

/// A stop after the film was staged leaves none at its path. It goes back,
/// and what the settings say now is applied as if nothing had moved.
#[tokio::test]
async fn an_interrupted_dv_staging_is_undone_and_decided_again() {
    let conversion = VerifiedDvConversion::new(false).await;
    conversion.record_intent().await;
    std::fs::rename(
        &conversion.file.path,
        conversion.scratch().join("source.p7.original"),
    )
    .expect("staged");
    conversion.mode(DvConversionMode::Off).await;
    conversion.pass().await;
    let row = conversion.row().await;
    assert_eq!(row.state, DvConversionState::Verified);
    assert!(row.error.as_deref().is_some_and(|e| e.contains("Off")));
    assert_eq!(
        std::fs::read(&conversion.file.path).expect("film"),
        conversion.original
    );
    conversion.mode(DvConversionMode::Manual).await;
    conversion
        .store
        .put_setting(keys::LIBRARY_DV_DISK_KEEP_ORIGINAL, "true")
        .await
        .expect("keep from now on");
    conversion.pass().await;
    conversion.assert_committed(true).await;
}

/// The staging can have caught a film that had just been replaced, or its fit
/// can be superseded before the next pass.
#[tokio::test]
async fn an_interrupted_dv_staging_does_not_hide_a_changed_film_or_fit() {
    for changed_film in [true, false] {
        let conversion = VerifiedDvConversion::new(false).await;
        conversion.record_intent().await;
        std::fs::remove_file(&conversion.file.path).expect("moved");
        let mut film = conversion.original.clone();
        if changed_film {
            film.push(0);
        } else {
            conversion.change_manifest(|manifest| {
                manifest.insert(
                    "fit".to_owned(),
                    serde_json::json!({
                        "curve_digest": "a".repeat(64),
                        "helper_identity": "b".repeat(64),
                    }),
                );
            });
        }
        let staged = conversion.scratch().join("source.p7.original");
        std::fs::write(&staged, &film).expect("staged");
        std::fs::File::options()
            .write(true)
            .open(&staged)
            .and_then(|staged| {
                staged.set_modified(
                    std::time::UNIX_EPOCH
                        + Duration::from_secs(conversion.file.mtime.unsigned_abs()),
                )
            })
            .expect("modified time");
        conversion.tick().await;
        let reason = if changed_film {
            "the film changed"
        } else {
            "F+ fit"
        };
        conversion.assert_ended(reason, &film).await;
    }
}

/// Once the replacement is the film, Off must not leave it half done, and the
/// recorded choice stands.
#[tokio::test]
async fn a_published_dv_conversion_finishes_while_its_library_is_off() {
    let conversion = VerifiedDvConversion::new(false).await;
    conversion.record_intent().await;
    conversion.publish().await;
    conversion.mode(DvConversionMode::Off).await;
    conversion
        .store
        .put_setting(keys::LIBRARY_DV_DISK_KEEP_ORIGINAL, "true")
        .await
        .expect("keep from now on");
    conversion.tick().await;
    conversion.assert_committed(false).await;
}

/// Linux NFS is expected to refuse exclusive renames. Nothing moves there, and
/// a pass reads neither film: the fixture bound them as another node, so one
/// that did would hash them and rewrite the manifest with its own binding.
#[cfg(unix)]
#[tokio::test]
async fn a_dv_conversion_waits_where_exclusive_renames_are_refused() {
    use std::os::unix::fs::MetadataExt;
    let conversion = VerifiedDvConversion::new(false).await;
    conversion.record_intent().await;
    let manifest = conversion.scratch().join(".plurx-dv-owner.json");
    let state = || {
        let changed = |path: &std::path::Path| {
            let metadata = std::fs::metadata(path).expect("file");
            (metadata.ino(), metadata.ctime(), metadata.ctime_nsec())
        };
        (
            changed(&conversion.file.path),
            changed(&conversion.scratch().join("replacement.mkv")),
            changed(&manifest),
            std::fs::read_dir(conversion.scratch())
                .expect("scratch")
                .count(),
        )
    };
    let before = state();
    let refused = crate::dv_disk::RefusedExclusiveRenames::below(conversion.media.path());
    for _ in 0..2 {
        conversion.pass().await;
        let row = conversion.row().await;
        assert_eq!(row.state, DvConversionState::Verified);
        assert_eq!(row.error.as_deref(), Some(DV_HELD_WITHOUT_EXCLUSIVE_RENAME));
        assert_eq!(state(), before, "nothing moved or was bound again");
    }
    drop(refused);
    conversion.an_hour_passes();
    conversion.pass().await;
    conversion.assert_committed(false).await;
}

/// One node can reach a library locally and another over NFS. The second must
/// not undo, or read through, what the first has begun and can finish.
#[cfg(unix)]
#[tokio::test]
async fn a_node_without_exclusive_renames_leaves_a_begun_dv_publication_alone() {
    for (keep_original, published) in [(true, true), (false, true), (false, false)] {
        let conversion = VerifiedDvConversion::new(keep_original).await;
        if !keep_original {
            conversion.record_intent().await;
        }
        let scratch = conversion.scratch();
        if published {
            conversion.publish().await;
        } else {
            std::fs::rename(&conversion.file.path, scratch.join("source.p7.original"))
                .expect("staged");
        }
        let manifest = || std::fs::read(scratch.join(".plurx-dv-owner.json")).expect("manifest");
        let before = manifest();
        let refused = crate::dv_disk::RefusedExclusiveRenames::below(conversion.media.path());
        conversion.pass().await;
        conversion.pass().await;
        assert_eq!(manifest(), before, "no rollback and no new binding");
        let row = conversion.row().await;
        assert_eq!(row.state, DvConversionState::Verified);
        let error = row.error.expect("reason");
        assert!(error.contains("another node"), "{error}");
        assert!(error.contains("The original is at"), "{error}");
        drop(refused);
        conversion.an_hour_passes();
        conversion.pass().await;
        conversion.assert_committed(keep_original).await;
    }
}

/// A conversion takes hours and the space of a film, so one that could not be
/// published is not begun. It waits without taking the turn of another film.
#[cfg(unix)]
#[tokio::test]
async fn a_dv_conversion_is_not_started_where_it_could_not_be_published() {
    use std::os::unix::fs::MetadataExt;
    let conversion = VerifiedDvConversion::new(true).await;
    conversion.requeue().await;
    std::fs::remove_dir_all(conversion.scratch()).expect("no scratch yet");
    let folder = conversion.media.path();
    let elsewhere = conversion.missing_film_in_another_library().await;
    let _mount = crate::dv_disk::SeparateFilesystem::at(elsewhere.1.path());
    let film = || {
        let metadata = std::fs::metadata(&conversion.file.path).expect("film");
        (metadata.ino(), metadata.ctime(), metadata.ctime_nsec())
    };
    let only_the_film = || {
        let names: Vec<_> = std::fs::read_dir(folder)
            .expect("folder")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        assert_eq!(names, ["movie.mkv"], "no file is left");
    };
    let before = film();
    let refused = crate::dv_disk::RefusedExclusiveRenames::below(folder);
    // One slot and one tick: the refused film, which comes first, uses neither.
    conversion.tick().await;
    assert_eq!(
        conversion.state_of(elsewhere.0).await.0,
        DvConversionState::Failed,
        "the other library's film was looked at"
    );
    for _ in 0..2 {
        assert_eq!(
            conversion.state_of(conversion.file.id).await,
            (
                DvConversionState::Queued,
                Some(DV_NOT_STARTED_WITHOUT_EXCLUSIVE_RENAME.to_owned())
            )
        );
        assert_eq!(film(), before, "the film was not touched");
        only_the_film();
        conversion.pass().await;
    }

    drop(refused);
    conversion.an_hour_passes();
    conversion.pass().await;
    assert_eq!(
        conversion.state_of(conversion.file.id).await,
        (DvConversionState::Queued, None),
        "it is worked on again, and waits only for its title scan"
    );
    assert_eq!(film(), before);
    only_the_film();
    std::fs::remove_file(&conversion.file.path).expect("film removed");
    conversion.pass().await;
    assert_eq!(conversion.row().await.state, DvConversionState::Failed);
}

/// Whatever else stops the check says nothing about the filesystem.
#[cfg(unix)]
#[tokio::test]
async fn a_failed_check_for_exclusive_renames_is_not_a_refusal() {
    let conversion = VerifiedDvConversion::new(true).await;
    conversion.requeue().await;
    std::fs::remove_dir_all(conversion.scratch()).expect("no scratch yet");
    let taken = conversion
        .media
        .path()
        .join(format!(".movie.mkv.plurx-dv-{}.probe", conversion.file.id));
    std::fs::create_dir(&taken).expect("name taken");
    conversion.pass().await;
    let (state, error) = conversion.state_of(conversion.file.id).await;
    assert_eq!(state, DvConversionState::Queued);
    let error = error.expect("reason");
    assert!(error.starts_with("Not started: checking"), "{error}");
    assert!(!error.contains("refuses"), "{error}");
    std::fs::remove_dir(&taken).expect("name free");
    conversion.pass().await;
    assert_eq!(conversion.row().await.error, None);
}

/// Removing a working directory needs the refused rename too.
#[cfg(unix)]
#[tokio::test]
async fn an_ended_dv_conversion_leaves_nothing_large_where_it_cannot_be_removed() {
    let conversion = VerifiedDvConversion::new(true).await;
    conversion.requeue().await;
    std::fs::write(conversion.scratch().join("BL_RPU.hevc"), b"large").expect("intermediate");
    let refused = crate::dv_disk::RefusedExclusiveRenames::below(conversion.media.path());
    conversion.pass().await;
    let left: Vec<_> = std::fs::read_dir(conversion.scratch())
        .expect("scratch")
        .map(|entry| entry.expect("entry"))
        .filter(|entry| entry.metadata().expect("entry").is_file())
        .map(|entry| entry.file_name())
        .collect();
    assert_eq!(left, [".plurx-dv-owner.json"]);
    assert_eq!(
        std::fs::read(&conversion.file.path).expect("film"),
        conversion.original
    );
    drop(refused);
}

/// The empty file can pass where the film-sized one does not. The film is
/// back in the same pass, and is not moved again until the replacement itself
/// has made that move.
#[cfg(unix)]
#[tokio::test]
async fn a_film_whose_replacement_is_refused_is_back_at_once_and_stays() {
    use std::os::unix::fs::MetadataExt;
    for keep_original in [true, false] {
        let mut conversion = VerifiedDvConversion::new(keep_original).await;
        let scratch = conversion.scratch();
        let path = conversion.file.path.clone();
        let film = || {
            let metadata = std::fs::metadata(&path).expect("the film is at its path");
            (metadata.ino(), metadata.ctime(), metadata.ctime_nsec())
        };
        let refuse = || {
            crate::dv_disk::RefusedExclusiveRenames::between(
                path.parent().expect("folder"),
                Some("replacement.mkv"),
                None,
            )
        };
        let refused = refuse();
        conversion.tick().await;
        let back = film();
        assert_eq!(std::fs::read(&path).expect("film"), conversion.original);
        let row = conversion.row().await;
        assert_eq!(row.state, DvConversionState::Verified);
        let error = row.error.expect("reason");
        assert!(error.contains("the film was put back"), "{error}");
        assert!(!scratch.join("source.p7.original").exists());
        assert!(scratch.join("replacement.mkv").exists());

        // Neither at once, although it would work, nor after a restart.
        drop(refused);
        conversion.jobs = Arc::new(
            JobManager::new(
                Arc::clone(&conversion.store),
                conversion._artwork.path().into(),
            )
            .with_dv_disk_capabilities(crate::dv_disk::DvDiskCapabilities {
                available: true,
                ..Default::default()
            }),
        );
        conversion.pass().await;
        assert_eq!(film(), back, "the film was not moved again");

        // Later the replacement is tried alone, and is still refused.
        let an_hour_ago = || {
            conversion.change_manifest(|manifest| {
                let at = &mut manifest["publication_refused"]["at_ms"];
                *at = (at.as_i64().expect("time") - 3_600_000).into();
            });
            conversion.an_hour_passes();
        };
        an_hour_ago();
        let refused = refuse();
        conversion.pass().await;
        assert_eq!(film(), back, "only the replacement was tried");
        assert_eq!(
            conversion.row().await.error.as_deref(),
            Some(error.as_str())
        );
        drop(refused);
        conversion.pass().await;
        assert_eq!(film(), back, "the refused trial starts another hour");
        an_hour_ago();
        conversion.pass().await;
        conversion.assert_committed(keep_original).await;
    }
}

/// The replacement is out of the scratch while its move is tried.
#[tokio::test]
async fn a_dv_replacement_stopped_on_trial_is_brought_back() {
    let conversion = VerifiedDvConversion::new(true).await;
    let trial = conversion.media.path().join(format!(
        ".movie.mkv.plurx-dv-{}.rehearsal",
        conversion.file.id
    ));
    std::fs::rename(conversion.scratch().join("replacement.mkv"), &trial).expect("on trial");
    conversion.pass().await;
    conversion.assert_committed(true).await;
    assert!(!trial.exists());
}

/// A film that cannot be put back stays staged, and every pass tries again.
#[cfg(unix)]
#[tokio::test]
async fn a_staged_film_that_cannot_be_returned_is_kept_and_tried_again() {
    let conversion = VerifiedDvConversion::new(false).await;
    let staged = conversion.scratch().join("source.p7.original");
    let refused = crate::dv_disk::RefusedExclusiveRenames::between(
        conversion.media.path(),
        None,
        Some("movie.mkv"),
    );
    for _ in 0..3 {
        conversion.pass().await;
        assert_eq!(std::fs::read(&staged).expect("staged"), conversion.original);
        let manifest = std::fs::read(conversion.scratch().join(".plurx-dv-owner.json"));
        let manifest: serde_json::Value =
            serde_json::from_slice(&manifest.expect("manifest")).expect("JSON");
        assert_eq!(manifest["staged"], true, "recorded");
        let row = conversion.row().await;
        assert_eq!(row.state, DvConversionState::Verified);
        let error = row.error.expect("reason");
        assert!(error.contains("source.p7.original"), "{error}");
    }
    drop(refused);
    conversion.pass().await;
    assert_eq!(
        std::fs::read(&conversion.file.path).expect("film"),
        conversion.original
    );
    assert!(!staged.exists());
}

/// The refusal is remembered for the filesystem, so that waiting rows neither
/// write to a library folder nor take a lease. A mount below it is its own.
#[cfg(unix)]
#[tokio::test]
async fn a_refusing_filesystem_is_left_alone_for_an_hour() {
    let conversion = VerifiedDvConversion::new(true).await;
    conversion.requeue().await;
    std::fs::remove_dir_all(conversion.scratch()).expect("no scratch yet");
    let folder = conversion.media.path();
    let lease = || async {
        let resource = format!("media:dv-disk-convert:file:{}", conversion.file.id);
        let now = clock_ms();
        match conversion
            .store
            .acquire_lease(&resource, "observer", now, now + 1)
            .await
            .expect("lease")
        {
            plurx_core::cluster::coordination::LeaseClaim::Acquired(lease) => lease.fence,
            held => panic!("the lease is free: {held:?}"),
        }
    };
    let refused = crate::dv_disk::RefusedExclusiveRenames::below(folder);
    conversion.pass().await;
    let changed = || {
        let folder = std::fs::metadata(folder).expect("folder");
        folder.modified().expect("modified")
    };
    let (folder_before, lease_before) = (changed(), lease().await);
    for _ in 0..3 {
        conversion.pass().await;
    }
    assert_eq!(changed(), folder_before, "no file was made");
    assert_eq!(lease().await, lease_before + 1, "no lease was taken");

    // Refused on the outer filesystem, not asked yet on the nested one.
    drop(refused);
    let nested = folder.join("nested");
    std::fs::create_dir(&nested).expect("mount point");
    let _mount = crate::dv_disk::SeparateFilesystem::at(&nested);
    let film = conversion.missing_film(conversion.library, &nested).await;
    conversion.pass().await;
    assert_eq!(conversion.state_of(film).await.0, DvConversionState::Failed);
    assert_eq!(
        conversion.row().await.error.as_deref(),
        Some(DV_NOT_STARTED_WITHOUT_EXCLUSIVE_RENAME)
    );
    conversion.an_hour_passes();
    conversion.pass().await;
    assert_eq!(conversion.row().await.error, None);
}

/// Without its replacement there is nothing to publish, but the film belongs
/// at its path. A stop after that is ended by the next pass.
#[tokio::test]
async fn a_staged_film_whose_replacement_disappeared_goes_back() {
    for (keep_original, staged) in [(true, true), (false, true), (true, false)] {
        let conversion = VerifiedDvConversion::new(keep_original).await;
        if !keep_original {
            conversion.record_intent().await;
        }
        std::fs::remove_file(conversion.scratch().join("replacement.mkv")).expect("gone");
        if staged {
            let original = conversion.scratch().join("source.p7.original");
            std::fs::rename(&conversion.file.path, original).expect("staged");
        }
        conversion.tick().await;
        conversion
            .assert_ended("replacement disappeared", &conversion.original)
            .await;
    }
}

/// What a scratch seems to hold is not enough to delete it.
#[cfg(unix)]
#[tokio::test]
async fn a_scratch_that_may_hold_the_original_is_not_deleted() {
    for (case, refusing) in [
        ("film missing", false),
        ("film missing", true),
        ("staged", false),
        ("staged", true),
        ("discard_pending", false),
        ("rollback_reason", false),
    ] {
        let conversion = VerifiedDvConversion::new(true).await;
        match case {
            "film missing" => std::fs::remove_file(&conversion.file.path).expect("missing"),
            "rollback_reason" => conversion.change_manifest(|manifest| {
                manifest[case] = "not finished".into();
            }),
            _ => conversion.change_manifest(|manifest| {
                manifest[case] = true.into();
            }),
        }
        let _refused = refusing
            .then(|| crate::dv_disk::RefusedExclusiveRenames::below(conversion.media.path()));
        crate::dv_disk::cleanup_after_failure(&conversion.file, &CancellationToken::new()).await;
        crate::dv_disk::cleanup_after_commit(&conversion.file, &CancellationToken::new())
            .await
            .expect_err("kept");
        crate::dv_disk::drop_large_files(&conversion.file, &CancellationToken::new())
            .await
            .expect_err("kept");
        assert!(
            conversion.scratch().join("replacement.mkv").exists(),
            "{case}, {refusing}"
        );
    }
}

/// The record is written before the film moves, so a stop between the two
/// must not keep the scratch of an ended conversion for ever.
#[tokio::test]
async fn a_recorded_dv_staging_that_never_happened_is_forgotten() {
    let conversion = VerifiedDvConversion::new(true).await;
    conversion.change_manifest(|manifest| {
        manifest["staged"] = true.into();
        manifest["fit"] = serde_json::json!({
            "curve_digest": "a".repeat(64),
            "helper_identity": "b".repeat(64),
        });
    });
    conversion.tick().await;
    conversion
        .assert_ended("F+ fit", &conversion.original)
        .await;
}

/// Over Linux NFS a film is moved by links, and its original is never deleted,
/// whatever was chosen. A stop anywhere is made good by the next pass.
#[cfg(unix)]
#[tokio::test]
async fn a_dv_conversion_is_published_by_links_and_keeps_its_original() {
    for stop in [None, Some(1), Some(4), Some(9), Some(12)] {
        let conversion = VerifiedDvConversion::new(false).await;
        let folder = conversion.media.path();
        let links = crate::dv_disk::LinkingFilesystem::below(folder);
        let _refused = crate::dv_disk::RefusedExclusiveRenames::below(folder);
        if let Some(steps) = stop {
            links.stop_after(steps, &CancellationToken::new());
            conversion.tick().await;
            assert!(links.take_over(), "{stop:?}");
            assert_eq!(conversion.row().await.state, DvConversionState::Verified);
            // A worker that died would not have noted a refusal, and the rest
            // of an hour that follows one.
            conversion.change_manifest(|manifest| {
                manifest.remove("publication_refused");
            });
        }
        conversion.pass().await;
        if stop == Some(12) {
            // An original that cannot be retained means a rollback.
            conversion
                .assert_ended("the test stopped", &conversion.original)
                .await;
            continue;
        }
        assert_eq!(
            conversion.row().await.error.as_deref(),
            Some(DV_ORIGINAL_KEPT_ANYWAY),
            "the setting says not to keep it"
        );
        conversion.assert_committed(true).await;
    }
}

/// On NFS a look at a folder writes in it. So the looks at a conversion that
/// is over must end, and a restart or another row must bring back just one.
#[cfg(unix)]
#[tokio::test]
async fn a_dv_conversion_that_is_over_leaves_its_folder_alone() {
    let mut conversion = VerifiedDvConversion::new(true).await;
    let folder = conversion.media.path().canonicalize().expect("folder");
    let links = crate::dv_disk::LinkingFilesystem::below(&folder);
    let _refused = crate::dv_disk::RefusedExclusiveRenames::below(&folder);
    conversion.tick().await;
    conversion.assert_committed(true).await;
    links.renewals();
    conversion.tick().await;
    assert_eq!(
        links.renewals(),
        std::slice::from_ref(&folder),
        "one listing proves it"
    );
    let written = std::fs::metadata(&folder).expect("folder").modified();
    for _ in 0..5 {
        conversion.pass().await;
        conversion.an_hour_passes();
    }
    assert_eq!(links.renewals(), Vec::<PathBuf>::new());
    let now = std::fs::metadata(&folder).expect("folder").modified();
    assert_eq!(written.expect("time"), now.expect("time"));

    // A restored working directory is found by the next process.
    std::fs::create_dir(conversion.scratch()).expect("restored");
    conversion.pass().await;
    assert_eq!(links.renewals(), Vec::<PathBuf>::new());
    conversion.restart();
    for _ in 0..12 {
        conversion.tick().await;
    }
    let looks = links.renewals().len();
    assert_eq!(looks, 3, "three looks of one listing, then a rest");
    conversion.an_hour_passes();
    conversion.pass().await;
    assert_eq!(links.renewals().len(), 1, "one more look");
    std::fs::remove_dir(conversion.scratch()).expect("removed by hand");
    conversion.an_hour_passes();
    conversion.pass().await;
    assert_eq!(links.renewals(), std::slice::from_ref(&folder));
    conversion.an_hour_passes();
    conversion.pass().await;
    assert_eq!(links.renewals(), Vec::<PathBuf>::new());
}

/// What this node renews in each of the next ticks: in the library, and in the
/// working directory.
#[cfg(unix)]
async fn dv_renewals_per_tick(
    conversion: &VerifiedDvConversion,
    links: &crate::dv_disk::LinkingFilesystem,
) -> Vec<(usize, usize)> {
    let folder = conversion.media.path().canonicalize().expect("folder");
    links.renewals();
    let mut ticks = Vec::new();
    for _ in 0..12 {
        conversion.tick().await;
        let renewed = links.renewals();
        let library = renewed.iter().filter(|renewed| **renewed == folder).count();
        ticks.push((library, renewed.len() - library));
    }
    ticks
}

/// Somebody put a file of their own in the working directory, so it cannot be
/// removed. The looks at it are bounded, and rest.
#[cfg(unix)]
#[tokio::test]
async fn a_dv_cleanup_that_cannot_end_lets_its_folder_rest() {
    let conversion = VerifiedDvConversion::new(true).await;
    let folder = conversion.media.path();
    let links = crate::dv_disk::LinkingFilesystem::below(folder);
    let _refused = crate::dv_disk::RefusedExclusiveRenames::below(folder);
    let foreign = conversion.scratch().join("notes.txt");
    std::fs::write(&foreign, "mine").expect("foreign file");
    conversion.tick().await;
    assert_eq!(conversion.row().await.state, DvConversionState::Committed);
    let ticks = dv_renewals_per_tick(&conversion, &links).await;
    assert!(foreign.exists());
    for (library, scratch) in &ticks[..3] {
        assert!((1..=5).contains(library) && *scratch <= 5, "{ticks:?}");
    }
    assert_eq!(ticks[3..], [(0, 0); 9], "{ticks:?}");
}

/// The guard of a removed row keeps the only original, and is never done.
#[cfg(unix)]
#[tokio::test]
async fn a_dv_guard_that_cannot_be_retired_lets_its_folder_rest() {
    let conversion = VerifiedDvConversion::new(false).await;
    conversion.record_intent().await;
    conversion.publish().await;
    assert!(conversion
        .store
        .delete_library(conversion.library)
        .await
        .expect("library removed"));
    let links = crate::dv_disk::LinkingFilesystem::below(conversion.media.path());
    let ticks = dv_renewals_per_tick(&conversion, &links).await;
    assert!(ticks[0].0 + ticks[0].1 > 0, "{ticks:?}");
    for (library, scratch) in &ticks[..3] {
        assert!(*library <= 5 && *scratch <= 10, "{ticks:?}");
    }
    assert_eq!(ticks[3..], [(0, 0); 9], "{ticks:?}");
    assert!(conversion.scratch().join("source.p7.original").exists());
}

/// A held conversion with its film in place rests, until its row or its film
/// changes.
#[cfg(unix)]
#[tokio::test]
async fn a_dv_conversion_that_cannot_go_on_lets_its_folder_rest() {
    let conversion = VerifiedDvConversion::new(true).await;
    let folder = conversion.media.path();
    let links = crate::dv_disk::LinkingFilesystem::below(folder);
    let _refused = crate::dv_disk::RefusedExclusiveRenames::below(folder);
    conversion.change_manifest(|manifest| {
        let refusal = serde_json::json!({"reason": "not yet", "at_ms": clock_ms()});
        manifest.insert("publication_refused".into(), refusal);
    });
    let ticks = dv_renewals_per_tick(&conversion, &links).await;
    assert_eq!(conversion.row().await.error.as_deref(), Some("not yet"));
    assert!(
        ticks.iter().all(|tick| tick.0 <= 1 && tick.1 <= 6),
        "{ticks:?}"
    );
    assert!(ticks[..2].iter().any(|tick| *tick != (0, 0)), "{ticks:?}");
    assert_eq!(ticks[8..], [(0, 0); 4], "{ticks:?}");

    // A setting that the row depends on ends the rest.
    conversion
        .store
        .put_setting(keys::LIBRARY_DV_DISK_KEEP_ORIGINAL, "false")
        .await
        .expect("retention setting");
    let ticks = dv_renewals_per_tick(&conversion, &links).await;
    assert!(ticks[..2].iter().any(|tick| *tick != (0, 0)), "{ticks:?}");
    assert_eq!(ticks[8..], [(0, 0); 4], "{ticks:?}");

    // Another node moves the film aside, and dies.
    let staged = conversion.scratch().join("source.p7.original");
    std::fs::rename(&conversion.file.path, &staged).expect("moved by another node");
    conversion.pass().await;
    assert_eq!(
        std::fs::read(&conversion.file.path).expect("back at once"),
        conversion.original
    );
}

/// Another file at the path is seen at once, before any scan has told the
/// catalogue.
#[cfg(unix)]
#[tokio::test]
async fn a_changed_dv_film_ends_the_rest_of_its_conversion() {
    let conversion = VerifiedDvConversion::new(true).await;
    let folder = conversion.media.path();
    let links = crate::dv_disk::LinkingFilesystem::below(folder);
    let _refused = crate::dv_disk::RefusedExclusiveRenames::below(folder);
    conversion.change_manifest(|manifest| {
        let refusal = serde_json::json!({"reason": "not yet", "at_ms": clock_ms()});
        manifest.insert("publication_refused".into(), refusal);
    });
    let ticks = dv_renewals_per_tick(&conversion, &links).await;
    assert_eq!(ticks[8..], [(0, 0); 4], "{ticks:?}");
    let other = folder.join("other.mkv");
    std::fs::write(&other, "another film").expect("other film");
    std::fs::rename(&other, &conversion.file.path).expect("replaced");
    let ticks = dv_renewals_per_tick(&conversion, &links).await;
    assert!(ticks[..2].iter().any(|tick| *tick != (0, 0)), "{ticks:?}");
}

/// A film that is not at its path is tried in every pass, however often that
/// failed, and is back in the first one that can.
#[cfg(unix)]
#[tokio::test]
async fn a_dv_film_that_is_away_never_waits_for_a_rest() {
    let conversion = VerifiedDvConversion::new(true).await;
    let folder = conversion.media.path();
    let links = crate::dv_disk::LinkingFilesystem::below(folder);
    let _refused = crate::dv_disk::RefusedExclusiveRenames::below(folder);
    links.refuse_link(&conversion.file.path);
    conversion.pass().await;
    assert!(!conversion.file.path.exists());
    links.renewals();
    for pass in 0..12 {
        conversion.pass().await;
        assert!(!links.renewals().is_empty(), "pass {pass}");
        assert!(!conversion.file.path.exists());
    }
    links.forget();
    conversion.pass().await;
    assert!(conversion.file.path.exists());
}

/// The same with the converted film at the path and the original elsewhere.
#[cfg(unix)]
#[tokio::test]
async fn a_dv_original_that_is_away_never_waits_for_a_rest() {
    let conversion = VerifiedDvConversion::new(true).await;
    let folder = conversion.media.path();
    let links = crate::dv_disk::LinkingFilesystem::below(folder);
    let _refused = crate::dv_disk::RefusedExclusiveRenames::below(folder);
    conversion.publish().await;
    let unlisted = conversion.scratch().join(".plurx-move.unreadable");
    std::fs::write(&unlisted, "no record").expect("broken record");
    for pass in 0..12 {
        conversion.pass().await;
        assert_eq!(conversion.row().await.state, DvConversionState::Verified);
        assert!(!links.renewals().is_empty(), "pass {pass}");
    }
    let error = conversion.row().await.error.expect("reason");
    assert!(error.contains("The original is at"), "{error}");
    std::fs::remove_file(&unlisted).expect("repaired");
    conversion.pass().await;
    conversion.assert_committed(true).await;
}

/// Nor does one whose working directory cannot be read: the original may be in
/// there, whatever film is at the path.
#[cfg(unix)]
#[tokio::test]
async fn a_dv_conversion_that_cannot_be_asked_never_waits_for_a_rest() {
    use std::os::unix::fs::PermissionsExt;

    let conversion = VerifiedDvConversion::new(true).await;
    conversion.publish().await;
    let scratch = conversion.scratch();
    let allow = |mode| {
        std::fs::set_permissions(&scratch, std::fs::Permissions::from_mode(mode)).expect("mode");
    };
    allow(0);
    if std::fs::read_dir(&scratch).is_ok() {
        // The superuser reads it all the same.
        allow(0o700);
        return;
    }
    for _ in 0..12 {
        conversion.pass().await;
    }
    allow(0o700);
    let row = conversion.row().await;
    assert_eq!(row.state, DvConversionState::Verified);
    assert!(conversion.file.path.exists());
    let error = row.error.expect("reason");
    assert!(!error.contains("The original"), "{error}");
    conversion.pass().await;
    conversion.assert_committed(true).await;
}

/// A committed film that a node took by mistake must not wait either.
#[cfg(unix)]
#[tokio::test]
async fn a_committed_dv_film_that_is_away_never_waits_for_a_rest() {
    let conversion = VerifiedDvConversion::new(true).await;
    let folder = conversion.media.path();
    let links = crate::dv_disk::LinkingFilesystem::below(folder);
    let _refused = crate::dv_disk::RefusedExclusiveRenames::below(folder);
    std::fs::write(conversion.scratch().join("notes.txt"), "mine").expect("foreign file");
    conversion.tick().await;
    assert_eq!(conversion.row().await.state, DvConversionState::Committed);
    let ticks = dv_renewals_per_tick(&conversion, &links).await;
    assert_eq!(ticks[3..], [(0, 0); 9], "{ticks:?}");
    let taken = conversion.scratch().join("taken.mkv");
    std::fs::rename(&conversion.file.path, &taken).expect("taken");
    for tick in dv_renewals_per_tick(&conversion, &links).await {
        assert_ne!(tick, (0, 0));
    }
    std::fs::rename(&taken, &conversion.file.path).expect("back");
    let ticks = dv_renewals_per_tick(&conversion, &links).await;
    assert_eq!(ticks[3..], [(0, 0); 9], "{ticks:?}");
    // Without a working directory there is nothing to put back.
    std::fs::remove_dir_all(conversion.scratch()).expect("removed by hand");
    std::fs::remove_file(&conversion.file.path).expect("deleted by the user");
    let ticks = dv_renewals_per_tick(&conversion, &links).await;
    assert_eq!(ticks[3..], [(0, 0); 9], "{ticks:?}");
}

/// What is remembered of a row goes with it.
#[cfg(unix)]
#[tokio::test]
async fn a_dv_row_that_is_gone_is_not_remembered() {
    for case in ["committed", "held", "waiting"] {
        let conversion = VerifiedDvConversion::new(true).await;
        match case {
            "held" => conversion.change_manifest(|manifest| {
                let refusal = serde_json::json!({"reason": "not yet", "at_ms": clock_ms()});
                manifest.insert("publication_refused".into(), refusal);
            }),
            "waiting" => conversion.requeue().await,
            _ => {}
        }
        conversion.pass().await;
        conversion.pass().await;
        let remembered = || {
            let waiting = conversion.jobs.dv_disk_moving.lock().expect("waiting");
            conversion.jobs.dv_disk_visits.count() + waiting.len()
        };
        assert_eq!(remembered(), 1, "{case}");
        assert!(conversion
            .store
            .delete_library(conversion.library)
            .await
            .expect("library removed"));
        conversion.pass().await;
        assert_eq!(remembered(), 0, "{case}");
    }
}

/// The user deleted the film while it was converted, and its entry is gone.
#[tokio::test]
async fn a_removed_dv_film_that_was_cleaned_up_is_no_trouble() {
    let conversion = VerifiedDvConversion::new(true).await;
    std::fs::remove_file(&conversion.file.path).expect("deleted");
    std::fs::remove_dir_all(conversion.scratch()).expect("cleaned up");
    let loss = CancellationToken::new();
    let cleaned = crate::dv_disk::cleanup_after_commit(&conversion.file, &loss).await;
    assert!(cleaned.is_err());
    assert_eq!(removed_dv_film_trouble(cleaned), None);
    std::fs::create_dir(conversion.scratch()).expect("not ours");
    let cleaned = crate::dv_disk::cleanup_after_commit(&conversion.file, &loss).await;
    let trouble = removed_dv_film_trouble(cleaned).expect("told");
    assert!(trouble.contains("unowned"), "{trouble}");
}

/// A film can wait for its F+ fit for ever. Its folder is asked once how films
/// move there, and again when the conversion starts.
#[cfg(unix)]
#[tokio::test]
async fn a_dv_film_that_waits_for_its_fit_leaves_its_folder_alone() {
    let conversion = VerifiedDvConversion::new(true).await;
    conversion.requeue().await;
    conversion.tick().await;
    let written = || {
        let folder = std::fs::metadata(conversion.media.path()).expect("folder");
        folder.modified().expect("time")
    };
    let before = written();
    for _ in 0..4 {
        conversion.pass().await;
    }
    assert_eq!(conversion.row().await.state, DvConversionState::Queued);
    assert_eq!(written(), before);
}

/// A rollback stopped while its kept original had two names, and then a user
/// put another film at the path. The move is finished before the row ends.
#[cfg(unix)]
#[tokio::test]
async fn a_dv_rollback_that_ends_first_finishes_its_interrupted_move() {
    let conversion = VerifiedDvConversion::new(true).await;
    let folder = conversion.media.path().to_path_buf();
    let links = crate::dv_disk::LinkingFilesystem::below(&folder);
    let _refused = crate::dv_disk::RefusedExclusiveRenames::below(&folder);
    let published = conversion.publish().await;
    assert!(published.original_path.is_some());
    let retained = folder.join("movie.mkv.p7.orig");
    let staged = conversion.scratch().join("source.p7.original");
    let inode = std::os::unix::fs::MetadataExt::ino(&std::fs::metadata(&retained).expect("kept"));
    std::fs::hard_link(&retained, &staged).expect("its new name");
    let record = serde_json::json!({
        "from_scratch": false, "from": "movie.mkv.p7.orig",
        "to_scratch": true, "to": "source.p7.original", "inode": inode,
    });
    let record_path = conversion.scratch().join(".plurx-move.test");
    std::fs::write(&record_path, record.to_string()).expect("record");
    conversion.change_manifest(|manifest| {
        let source = manifest["source"].clone();
        manifest.insert("rollback_reason".into(), "its check failed".into());
        manifest.insert("rollback_restore".into(), source);
    });
    std::fs::remove_file(&conversion.file.path).expect("removed");
    std::fs::write(&conversion.file.path, b"another film").expect("another film");
    conversion.pass().await;
    let row = conversion.row().await;
    assert_eq!(row.state, DvConversionState::Failed, "{:?}", row.error);
    let error = row.error.expect("reason");
    assert!(error.contains(staged.to_str().expect("path")), "{error}");
    assert!(!record_path.exists() && !retained.exists());
    assert_eq!(
        std::fs::read(&staged).expect("original"),
        conversion.original
    );
    assert_eq!(
        std::fs::read(&conversion.file.path).expect("film"),
        b"another film"
    );
    drop(links);
}

/// The film was put back and its row is held when the user deletes it. It
/// stays deleted, and the row says where the original still is.
#[cfg(unix)]
#[tokio::test]
async fn a_film_deleted_while_its_dv_row_is_held_stays_deleted() {
    let conversion = VerifiedDvConversion::new(true).await;
    let folder = conversion.media.path();
    let links = crate::dv_disk::LinkingFilesystem::below(folder);
    let _refused = crate::dv_disk::RefusedExclusiveRenames::below(folder);
    links.stop_after(5, &CancellationToken::new());
    conversion.tick().await;
    assert!(links.take_over());
    conversion.change_manifest(|manifest| {
        manifest.insert(
            "publication_refused".into(),
            serde_json::json!({"reason": "not yet", "at_ms": clock_ms()}),
        );
    });
    conversion.pass().await;
    let row = conversion.row().await;
    assert_eq!(row.state, DvConversionState::Verified);
    assert_eq!(row.error.as_deref(), Some("not yet"));
    assert_eq!(
        std::fs::read(&conversion.file.path).expect("put back"),
        conversion.original
    );

    std::fs::remove_file(&conversion.file.path).expect("deleted by the user");
    conversion.change_manifest(|manifest| {
        manifest.remove("publication_refused");
    });
    for _ in 0..3 {
        conversion.pass().await;
        assert!(!conversion.file.path.exists());
    }
    let error = conversion.row().await.error.expect("reason");
    let (_, original) = error
        .split_once("The original is at ")
        .unwrap_or_else(|| panic!("{error}"));
    assert_eq!(
        std::fs::read(original).expect("original"),
        conversion.original
    );
}

/// Another node, with exclusive renames, is about to delete the original.
#[cfg(unix)]
#[tokio::test]
async fn a_node_that_moves_by_links_leaves_a_begun_deletion_alone() {
    let conversion = VerifiedDvConversion::new(false).await;
    conversion.record_intent().await;
    conversion.publish().await;
    let folder = conversion.media.path();
    let links = crate::dv_disk::LinkingFilesystem::below(folder);
    let refused = crate::dv_disk::RefusedExclusiveRenames::below(folder);
    conversion.pass().await;
    let row = conversion.row().await;
    assert_eq!(row.state, DvConversionState::Verified);
    assert!(
        row.error
            .as_deref()
            .is_some_and(|error| error.starts_with(DV_HELD_DISCARD_BEGUN)),
        "{:?}",
        row.error
    );
    assert_eq!(
        std::fs::read(conversion.scratch().join("source.p7.original")).expect("original"),
        conversion.original
    );
    drop((links, refused));
    conversion.pass().await;
    conversion.assert_committed(false).await;
}

/// Removing a library removes its rows whatever their state, so the guard can
/// be an orphan while the scratch holds the only original.
#[cfg(unix)]
#[tokio::test]
async fn a_library_removed_during_a_dv_publication_loses_no_original() {
    for case in ["staged", "published", "rolling back"] {
        let conversion = VerifiedDvConversion::new(false).await;
        conversion.record_intent().await;
        conversion.publish().await;
        let scratch = conversion.scratch();
        let guard = scratch.join("replacement.p81.public-proof");
        assert!(guard.exists(), "{case}");
        if case == "staged" {
            std::fs::rename(&conversion.file.path, scratch.join("replacement.mkv"))
                .expect("not published yet");
        }
        if case == "rolling back" {
            std::fs::rename(&conversion.file.path, scratch.join("failed-published.mkv"))
                .expect("taken away");
            conversion.change_manifest(|manifest| {
                manifest["rollback_restore"] = manifest["source"].clone();
                manifest["rollback_reason"] = "its check failed".into();
            });
        }
        assert!(conversion
            .store
            .delete_library(conversion.library)
            .await
            .expect("library removed"));
        let guards = conversion.store.dv_recovery_guard_summary().await;
        assert_eq!(guards.expect("guards").orphaned, 1, "{case}");
        conversion.pass().await;
        conversion.pass().await;
        // Back at its path if that is empty, and else still in the scratch.
        let is_published = case == "published";
        let original = if is_published {
            scratch.join("source.p7.original")
        } else {
            conversion.file.path.clone()
        };
        assert_eq!(
            std::fs::read(original).expect("original"),
            conversion.original,
            "{case}"
        );
        assert_eq!(guard.exists(), is_published, "{case}");
        let guards = conversion.store.dv_recovery_guard_summary().await;
        assert_eq!(
            guards.expect("guards").orphaned,
            i64::from(is_published),
            "{case}"
        );
    }
}

/// Somebody else's film at the path ends a rollback that can never happen. One
/// that cannot be read does not.
#[cfg(unix)]
#[tokio::test]
async fn a_dv_rollback_ends_when_the_film_was_replaced() {
    for (guarded, staged) in [(false, false), (false, true), (true, false), (true, true)] {
        let conversion = VerifiedDvConversion::new(!guarded).await;
        if guarded {
            conversion.record_intent().await;
        }
        let scratch = conversion.scratch();
        let original = scratch.join("source.p7.original");
        let retained = conversion.media.path().join("movie.mkv.p7.orig");
        std::fs::write(&retained, b"kept by the user").expect("retained");
        if staged {
            std::fs::rename(&conversion.file.path, &original).expect("staged");
        } else {
            std::fs::remove_file(&conversion.file.path).expect("removed");
        }
        conversion.change_manifest(|manifest| {
            manifest["rollback_restore"] = manifest["source"].clone();
            manifest["rollback_reason"] = "its check failed".into();
            manifest["staged"] = staged.into();
        });
        std::os::unix::fs::symlink("nowhere", &conversion.file.path).expect("unreadable film");
        conversion.pass().await;
        assert_eq!(conversion.row().await.state, DvConversionState::Verified);

        std::fs::remove_file(&conversion.file.path).expect("link removed");
        std::fs::write(&conversion.file.path, b"the user's new film").expect("new film");
        conversion.pass().await;
        let row = conversion.row().await;
        assert_eq!(row.state, DvConversionState::Failed);
        let error = row.error.expect("reason");
        assert!(error.contains("The film was replaced since"), "{error}");
        assert_eq!(error.contains("source.p7.original"), staged, "{error}");
        assert_eq!(
            std::fs::read(&conversion.file.path).expect("film"),
            b"the user's new film"
        );
        assert_eq!(
            std::fs::read(&retained).expect("retained"),
            b"kept by the user"
        );
        assert_eq!(
            scratch.join("replacement.mkv").exists(),
            staged,
            "nothing is deleted beside an original"
        );
        conversion.pass().await;
        if staged {
            assert_eq!(std::fs::read(&original).expect("kept"), conversion.original);
        } else {
            assert!(!scratch.exists());
        }
    }
}

/// The catalogue describes the replacement before the original is deleted, so
/// a rollback after that has to describe the original again.
#[tokio::test]
async fn a_late_dv_rollback_describes_the_original_again() {
    for keep_original in [true, false] {
        let (film, _) = crate::dv_disk::test_dv_media();
        // Still Profile 7, so a check of the published film fails.
        let mut replacement = film.clone();
        *replacement.last_mut().expect("byte") ^= 1;
        replacement.push(0);
        let conversion =
            VerifiedDvConversion::with_replacement(keep_original, film, replacement).await;
        if !keep_original {
            conversion.record_intent().await;
        }
        let original = std::fs::metadata(&conversion.file.path).expect("original");
        let scratch = conversion.scratch();
        let moved = if keep_original {
            conversion.media.path().join("movie.mkv.p7.orig")
        } else {
            scratch.join("source.p7.discard-pending")
        };
        std::fs::rename(&conversion.file.path, &moved).expect("original moved on");
        std::fs::rename(scratch.join("replacement.mkv"), &conversion.file.path).expect("published");
        conversion
            .store
            .upsert_file(
                conversion.file.item_id,
                conversion.file.path.to_str().expect("path"),
                conversion.bytes,
                conversion.file.mtime + 1,
                &ProbeResult {
                    container: Some("mkv".to_owned()),
                    dolby_vision: DolbyVisionFacts {
                        profile: Some(8),
                        el_present: Some(false),
                        ..Default::default()
                    },
                    ..Default::default()
                },
            )
            .await
            .expect("catalogue update");
        let described = || async {
            conversion
                .store
                .get_file(conversion.file.id)
                .await
                .expect("read file")
                .expect("file row")
        };

        // The files are restored, and the worker stops before the catalogue.
        let stopped = CancellationToken::new();
        let capacity = dv_disk_capacity(&conversion.jobs);
        let outcome = crate::dv_disk::recover_published(
            capacity.as_ref(),
            &conversion.file,
            conversion.jobs.coordinator.node_id(),
            conversion.bytes,
            &stopped,
        )
        .await
        .expect("rolled back");
        assert!(matches!(
            outcome,
            crate::dv_disk::PublicationOutcome::SafelyRolledBack { .. }
        ));
        stopped.cancel();
        conversion
            .jobs
            .finish_dv_safe_rollback(
                capacity.as_ref(),
                &PublicationStore::unfenced(conversion.store.as_ref()),
                &conversion.file,
                &stopped,
                "stopped",
            )
            .await
            .expect_err("stopped");
        assert_eq!(described().await.dolby_vision.profile, Some(8));
        assert_eq!(
            conversion.row().await.state,
            DvConversionState::Verified,
            "the row stays until the catalogue is right"
        );

        conversion.tick().await;
        let row = described().await;
        assert_eq!(row.dolby_vision.profile, Some(7));
        assert_eq!(row.size, original.len() as i64);
        assert_eq!(row.mtime, conversion.file.mtime);
        crate::fragment_index_cluster::inspect_source(&row)
            .await
            .expect("playback accepts the restored film");
        assert_eq!(conversion.row().await.state, DvConversionState::Failed);
        assert_eq!(
            std::fs::read(&conversion.file.path).expect("film"),
            conversion.original
        );
    }
}

#[tokio::test]
async fn a_dv_conversion_keeps_its_original_when_either_choice_or_its_age_says_so() {
    #[derive(Debug, PartialEq)]
    enum Case {
        SavedChoice,
        CurrentSetting,
        OlderBuild,
        StoppedBetweenManifestAndLedger,
    }
    use Case::*;
    for case in [
        SavedChoice,
        CurrentSetting,
        OlderBuild,
        StoppedBetweenManifestAndLedger,
    ] {
        let conversion = VerifiedDvConversion::new(case == SavedChoice).await;
        let setting = match case {
            SavedChoice => "false",
            CurrentSetting => "true",
            OlderBuild | StoppedBetweenManifestAndLedger => "false",
        };
        conversion
            .store
            .put_setting(keys::LIBRARY_DV_DISK_KEEP_ORIGINAL, setting)
            .await
            .expect("setting");
        if case != SavedChoice {
            conversion.record_intent().await;
            // An earlier pass also got as far as the guard itself.
            std::fs::hard_link(
                conversion.scratch().join("replacement.mkv"),
                conversion.scratch().join("replacement.p81.public-proof"),
            )
            .expect("guard");
        }
        match case {
            OlderBuild => {
                conversion.change_manifest(|manifest| {
                    manifest.remove("publication_checked").expect("marker");
                    manifest.remove("fit").expect("fit");
                });
            }
            StoppedBetweenManifestAndLedger => {
                crate::dv_disk::keep_verified_original(&conversion.file, &CancellationToken::new())
                    .await
                    .expect("manifest rewritten");
                assert!(conversion.row().await.recovery_guard.is_some());
            }
            SavedChoice | CurrentSetting => {}
        }
        conversion.tick().await;
        conversion.assert_committed(true).await;
        assert_eq!(
            conversion
                .store
                .dv_recovery_guard_summary()
                .await
                .expect("guards")
                .orphaned,
            0,
            "{case:?}"
        );
    }
}

#[tokio::test]
async fn a_dv_conversion_whose_fit_was_superseded_ends_before_publication() {
    let conversion = VerifiedDvConversion::new(false).await;
    conversion.record_intent().await;
    // The film has no current fit, so this one is not it.
    conversion.change_manifest(|manifest| {
        manifest.insert(
            "fit".to_owned(),
            serde_json::json!({
                "curve_digest": "a".repeat(64),
                "helper_identity": "b".repeat(64),
            }),
        );
    });
    conversion.tick().await;
    conversion
        .assert_ended("F+ fit", &conversion.original)
        .await;
}

#[tokio::test]
async fn a_dv_conversion_of_a_changed_film_ends() {
    for rescanned in [true, false] {
        let conversion = VerifiedDvConversion::new(false).await;
        conversion.record_intent().await;
        let mut film = conversion.original.clone();
        if rescanned {
            // The same size, and a row that describes it.
            *film.last_mut().expect("byte") ^= 1;
        } else {
            film.push(0);
        }
        let modified = std::fs::metadata(&conversion.file.path)
            .and_then(|metadata| metadata.modified())
            .expect("modified");
        std::fs::write(&conversion.file.path, &film).expect("changed film");
        std::fs::File::options()
            .write(true)
            .open(&conversion.file.path)
            .and_then(|film| film.set_modified(modified))
            .expect("modified time");
        conversion.tick().await;
        conversion.assert_ended("the film changed", &film).await;
    }
}

/// The row says where the film is when nothing can finish or undo it.
#[tokio::test]
async fn a_held_dv_conversion_says_where_its_original_is() {
    let conversion = VerifiedDvConversion::new(false).await;
    conversion.publish().await;
    // The published film is damaged and its original's deletion has begun.
    std::fs::write(&conversion.file.path, b"damaged").expect("damaged");
    let held = conversion
        .scratch()
        .join(".plurx-delete-source.p7.discard-pending");
    std::fs::rename(conversion.scratch().join("source.p7.original"), &held).expect("deleting");
    conversion.tick().await;
    let row = conversion.row().await;
    assert_eq!(row.state, DvConversionState::Verified);
    let error = row.error.expect("reason");
    assert!(error.contains(held.to_str().expect("path")), "{error}");
    assert_eq!(std::fs::read(&held).expect("original"), conversion.original);
}

#[tokio::test]
async fn a_film_removed_during_its_dv_publication_ends_cleanly() {
    for keep_original in [true, false] {
        let conversion = VerifiedDvConversion::new(keep_original).await;
        if !keep_original {
            conversion.record_intent().await;
        }
        let published = conversion.publish().await;
        conversion
            .store
            .delete_files(&[conversion.file.id])
            .await
            .expect("removed");
        conversion
            .jobs
            .finish_dv_publication(
                &PublicationStore::unfenced(conversion.store.as_ref()),
                &conversion.file,
                published,
                &CancellationToken::new(),
            )
            .await
            .expect("ended");
        // The guard's own cleanup frees the rest.
        conversion.tick().await;
        conversion.tick().await;
        assert_eq!(
            std::fs::read(&conversion.file.path).expect("film"),
            conversion.replacement
        );
        assert!(!conversion.scratch().exists());
        let retained = conversion.media.path().join("movie.mkv.p7.orig");
        assert_eq!(retained.exists(), keep_original);
        assert!(conversion
            .store
            .dv_conversion(conversion.file.id)
            .await
            .expect("read row")
            .is_none());
    }
}

/// An older manifest does not name its fit, but its age tells.
#[test]
fn a_verified_dv_replacement_is_matched_to_the_fit_it_was_made_under() {
    use plurx_core::store::dv_refit_jobs::{RefitCurveTable, RefitTitle, RefitVerdict};
    let current = |created_at_ms, superseded_at_ms, digest: &str| RefitCurveTable {
        title: RefitTitle {
            file_id: 1,
            source_size: 1,
            source_mtime: 1,
            video_index: 0,
            probe_revision: 1,
            helper_identity: "helper".into(),
            fit_version: plurx_core::transcode::dv_refit::FIT_VERSION.into(),
            curve_digest: digest.into(),
            verdict: RefitVerdict::Fitted,
            reason: None,
            gain: None,
            scene_count: 0,
            frames: 0,
        },
        superseded_at_ms,
        created_at_ms,
        scenes: Vec::new(),
    };
    let made = |digest: Option<&str>| crate::dv_disk::VerifiedConversion {
        untouched: true,
        keep_original: false,
        publication_checked: digest.is_some(),
        fit: digest.map(|digest| crate::dv_disk::FitBasis {
            curve_digest: digest.into(),
            helper_identity: "helper".into(),
        }),
        fitted_rpu: true,
        replacement_written: 1_000,
    };
    // No fit applied: right for a refused title, wrong for a fitted one, as
    // from a build that did not know fits.
    let plain = crate::dv_disk::VerifiedConversion {
        fitted_rpu: false,
        ..made(None)
    };
    let refused = |reason: &str| {
        let mut table = current(900_000, None, "refusal");
        table.title.verdict = RefitVerdict::Refused;
        table.title.reason = Some(reason.into());
        table
    };
    assert!(!made_under_fit(&plain, &current(900_000, None, "fit")));
    assert!(made_under_fit(&plain, &refused("content")));
    assert!(!made_under_fit(&made(None), &refused("content")));
    for (conversion, table, matches) in [
        (made(Some("fit")), current(2_000_000, None, "fit"), true),
        (made(Some("fit")), current(1, None, "newer"), false),
        (made(Some("fit")), current(1, Some(2), "fit"), false),
        (made(None), current(900_000, None, "fit"), true),
        (made(None), current(999_000, None, "fit"), false),
        (made(None), current(2_000_000, None, "fit"), false),
    ] {
        assert_eq!(
            made_under_fit(&conversion, &table),
            matches,
            "{conversion:?} {table:?}"
        );
    }
}

/// The slots are cluster-wide: a node whose conversion would only wait for a
/// viewer must leave them, and the row, to a node that is free.
#[tokio::test]
async fn a_busy_node_leaves_queued_dv_conversions_to_other_nodes() {
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let media = crate::test_tempdir().expect("media");
    let artwork = crate::test_tempdir().expect("artwork");
    let library = store
        .create_library(&NewLibrary {
            name: "Movies".into(),
            kind: LibraryKind::Movies,
            paths: vec![media.path().to_path_buf()],
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Queued movie".into(),
            year: Some(2026),
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let source = media.path().join("movie.mkv");
    tokio::fs::write(&source, b"profile seven")
        .await
        .expect("source");
    let file_id = store
        .upsert_file(
            item,
            source.to_str().expect("utf8 source"),
            13,
            7,
            &ProbeResult {
                container: Some("mkv".to_owned()),
                dolby_vision: DolbyVisionFacts {
                    profile: Some(7),
                    bl_compat_id: Some(6),
                    el_present: Some(true),
                    rpu_present: Some(true),
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .await
        .expect("P7 file");
    assert!(store
        .set_library_dv_conversion_mode(library.id, DvConversionMode::Manual)
        .await
        .expect("enable manual conversion"));
    assert!(matches!(
        store.queue_dv_conversion(file_id, 1).await.expect("queue"),
        QueueDvConversionOutcome::Queued(_)
    ));
    let jobs = Arc::new(
        JobManager::new(Arc::clone(&store), artwork.path().to_path_buf())
            .with_dv_disk_capabilities(crate::dv_disk::DvDiskCapabilities {
                available: true,
                ..Default::default()
            }),
    );
    let cursor = jobs.local_job_key(keys::JOB_DV_DISK_CONVERT_CURSOR);
    let capacity = dv_disk_capacity(&jobs);

    let viewer = capacity.test_mark_live_waiting();
    Arc::clone(&jobs)
        .work_dv_disk_queue(Arc::clone(&capacity) as _)
        .await;
    assert_eq!(
        store.get_setting(&cursor).await.expect("cursor"),
        None,
        "no candidate was taken under a viewer"
    );

    drop(viewer);
    Arc::clone(&jobs).work_dv_disk_queue(capacity).await;
    assert_eq!(
        store.get_setting(&cursor).await.expect("cursor"),
        Some(file_id.to_string()),
        "the free node examines it"
    );
}

#[tokio::test]
async fn scheduler_converges_guardless_committed_scratch_after_commit_crash() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let media = crate::test_tempdir().expect("media");
    let artwork = crate::test_tempdir().expect("artwork");
    let library = store
        .create_library(&NewLibrary {
            name: "Committed cleanup".into(),
            kind: LibraryKind::Movies,
            paths: vec![media.path().to_path_buf()],
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Committed cleanup movie".into(),
            year: Some(2026),
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let source = media.path().join("movie.mkv");
    tokio::fs::write(&source, b"published profile eight")
        .await
        .expect("published source");
    let file_id = store
        .upsert_file(
            item,
            source.to_str().expect("utf8 source"),
            80_000,
            7,
            &ProbeResult {
                container: Some("mkv".to_owned()),
                dolby_vision: DolbyVisionFacts {
                    profile: Some(7),
                    bl_compat_id: Some(6),
                    el_present: Some(true),
                    rpu_present: Some(true),
                    ..Default::default()
                },
                ..Default::default()
            },
        )
        .await
        .expect("P7 file");
    assert!(store
        .set_library_dv_conversion_mode(library.id, DvConversionMode::Manual)
        .await
        .expect("enable manual conversion"));
    assert!(matches!(
        store.queue_dv_conversion(file_id, 1).await.expect("queue"),
        QueueDvConversionOutcome::Queued(_)
    ));
    assert!(store
        .mark_dv_conversion_running(file_id, 80_000)
        .await
        .expect("running"));
    assert!(store
        .mark_dv_conversion_verified(file_id, Some("fel"), 60_000)
        .await
        .expect("verified"));
    assert!(store
        .mark_dv_conversion_committed(
            file_id,
            Some(
                source
                    .with_extension("mkv.p7.orig")
                    .to_str()
                    .expect("retained path")
            ),
            60_000,
            2,
        )
        .await
        .expect("commit before simulated crash"));

    let scratch = media.path().join(format!(".movie.mkv.plurx-dv-{file_id}"));
    tokio::fs::create_dir(&scratch).await.expect("scratch root");
    let owner = json!({
        "version": 5,
        "file_id": file_id,
        "source_path": source.to_str().expect("utf8 source"),
        "source": {
            "content": { "size": 80_000, "sha256": "test-source" },
            "local": {
                "node_id": "test-node",
                "identity": {
                    "device": 1,
                    "inode": 1,
                    "size": 80_000,
                    "modified_seconds": 1,
                    "modified_nanoseconds": 0,
                    "changed_seconds": 1,
                    "changed_nanoseconds": 0
                }
            }
        },
        "replacement": null,
        "expected_bytes": 60_000,
        "keep_original": true,
        "rollback_reason": null,
        "rollback_restore": null,
        "discard_pending": false,
        "recovery_guard_id": null
    });
    tokio::fs::write(
        scratch.join(".plurx-dv-owner.json"),
        serde_json::to_vec(&owner).expect("owner JSON"),
    )
    .await
    .expect("owner marker");
    tokio::fs::write(scratch.join("bounded-residue"), b"residue")
        .await
        .expect("residual scratch");

    let store_handle: Arc<dyn Store> = store.clone();
    let jobs = Arc::new(JobManager::new(store_handle, artwork.path().to_path_buf()));
    assert!(!jobs.dv_disk_capabilities.available);

    let slot = jobs
        .acquire_job("media:dv-disk-convert:0".to_owned())
        .await
        .expect("slot claim")
        .expect("hold cleanup slot");
    Arc::clone(&jobs)
        .work_dv_disk_queue(dv_disk_capacity(&jobs))
        .await;
    assert!(scratch.exists(), "cleanup must respect the shared I/O slot");
    slot.release().await.expect("release cleanup slot");

    let file_lease = jobs
        .acquire_job(format!("media:dv-disk-convert:file:{file_id}"))
        .await
        .expect("file claim")
        .expect("hold cleanup file lease");
    Arc::clone(&jobs)
        .work_dv_disk_queue(dv_disk_capacity(&jobs))
        .await;
    assert!(scratch.exists(), "cleanup must respect the per-file lease");
    file_lease.release().await.expect("release file lease");

    Arc::clone(&jobs)
        .work_dv_disk_queue(dv_disk_capacity(&jobs))
        .await;
    assert!(
        !scratch.exists(),
        "the next tool-independent bounded pass converges post-commit scratch"
    );
}

#[tokio::test]
async fn safe_rollback_hands_guarded_scratch_to_tool_independent_orphan_retirement() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let media = crate::test_tempdir().expect("media");
    let artwork = crate::test_tempdir().expect("artwork");
    let work = crate::test_tempdir().expect("transcode work");
    let media_root = media.path().join("library");
    tokio::fs::create_dir(&media_root)
        .await
        .expect("media root");
    let library = store
        .create_library(&NewLibrary {
            name: "Movies".into(),
            kind: LibraryKind::Movies,
            paths: vec![media_root.clone()],
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Guarded movie".into(),
            year: Some(2026),
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let source = media_root.join("movie.mkv");
    tokio::fs::write(&source, vec![b'7'; 80_000])
        .await
        .expect("real Profile 7 source");
    let source_metadata = tokio::fs::metadata(&source).await.expect("source metadata");
    #[cfg(unix)]
    let source_mtime = {
        use std::os::unix::fs::MetadataExt;
        source_metadata.mtime()
    };
    #[cfg(not(unix))]
    let source_mtime = source_metadata
        .modified()
        .expect("source modified time")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("source modified after epoch")
        .as_secs() as i64;
    let file_id = store
        .upsert_file(
            item,
            source.to_str().expect("utf8 source"),
            source_metadata.len() as i64,
            source_mtime,
            &ProbeResult {
                container: Some("mkv".to_owned()),
                dolby_vision: DolbyVisionFacts {
                    profile: Some(7),
                    bl_compat_id: Some(6),
                    el_present: Some(true),
                    rpu_present: Some(true),
                    ..Default::default()
                },
                raw_json: Some("{}".to_owned()),
                ..Default::default()
            },
        )
        .await
        .expect("P7 file");
    assert!(store
        .set_library_dv_conversion_mode(library.id, DvConversionMode::Manual)
        .await
        .expect("enable manual conversion"));
    assert!(matches!(
        store.queue_dv_conversion(file_id, 1).await.expect("queue"),
        QueueDvConversionOutcome::Queued(_)
    ));
    assert!(store
        .mark_dv_conversion_running(file_id, 80_000)
        .await
        .expect("running"));
    let file = store
        .get_file(file_id)
        .await
        .expect("read file")
        .expect("stored file");
    // The replacement is no film, so its check after publication fails.
    let bytes = crate::dv_disk::prepare_test_verified_replacement(&file, b"profile eight", false)
        .await
        .expect("replacement");
    assert!(store
        .mark_dv_conversion_verified(file_id, Some("fel"), bytes)
        .await
        .expect("verified"));
    let intent = crate::dv_disk::recovery_guard_intent(&file)
        .await
        .expect("manifest")
        .expect("intent");
    assert!(store
        .begin_dv_recovery_guard(file_id, &intent.guard_id, &intent.recovery_path, 2,)
        .await
        .expect("guard intent"));
    let store_handle: Arc<dyn Store> = store.clone();
    let jobs = Arc::new(JobManager::new(
        Arc::clone(&store_handle),
        artwork.path().to_path_buf(),
    ));
    assert!(!jobs.dv_disk_capabilities.available);
    let outcome = crate::dv_disk::publish_verified(
        dv_disk_capacity(&jobs).as_ref(),
        &file,
        jobs.coordinator.node_id(),
        &CancellationToken::new(),
        bytes,
    )
    .await
    .expect("rolled back");
    assert!(matches!(
        outcome,
        crate::dv_disk::PublicationOutcome::SafelyRolledBack { .. }
    ));
    jobs.finish_dv_safe_rollback(
        dv_disk_capacity(&jobs).as_ref(),
        &PublicationStore::unfenced(store.as_ref()),
        &file,
        &CancellationToken::new(),
        "rolled back after guard publication",
    )
    .await
    .expect("handoff guarded rollback to orphan cleanup");
    assert!(
        std::path::Path::new(&intent.recovery_path).exists(),
        "safe rollback must preserve guard-owned scratch until the leased orphan lifecycle runs"
    );
    let failed = store
        .dv_conversion(file_id)
        .await
        .expect("read failed conversion")
        .expect("failed conversion row");
    assert_eq!(failed.state, DvConversionState::Failed);
    assert!(failed.recovery_guard.is_none());
    assert!(store
        .dv_recovery_guard_by_id(&intent.guard_id)
        .await
        .expect("read guard")
        .is_some());

    // Model a voter whose configured absolute path still exists but whose
    // media filesystem disappeared. The empty underlying directory has no
    // owned scratch and, critically, no source-parent witness.
    let mounted_media = media.path().join("library-mounted");
    tokio::fs::rename(&media_root, &mounted_media)
        .await
        .expect("hide real media mount");
    tokio::fs::create_dir(&media_root)
        .await
        .expect("empty underlying mount point");
    Arc::clone(&jobs)
        .work_dv_disk_queue(dv_disk_capacity(&jobs))
        .await;
    let stranded = store
        .dv_recovery_guard_by_id(&intent.guard_id)
        .await
        .expect("guard after missing mount")
        .expect("guard row remains");
    assert_eq!(
        stranded.state,
        DvRecoveryGuardState::Intent,
        "an empty underlying mount point must not advance any guard phase"
    );
    assert!(
        tokio::fs::read_dir(&media_root)
            .await
            .expect("underlying mount contents")
            .next_entry()
            .await
            .expect("underlying mount entry")
            .is_none(),
        "cleanup must not attest the empty underlying filesystem"
    );
    tokio::fs::remove_dir(&media_root)
        .await
        .expect("remove empty underlying mount point");
    tokio::fs::rename(&mounted_media, &media_root)
        .await
        .expect("restore real media mount");

    let cleanup_loss = CancellationToken::new();
    crate::dv_disk::remove_orphan_recovery_guard(
        file_id,
        source.to_str().expect("utf8 source"),
        &intent.recovery_path,
        &intent.guard_id,
        jobs.coordinator.node_id(),
        &cleanup_loss,
    )
    .await
    .expect("remove real guarded inode");
    assert!(store
        .advance_dv_recovery_guard(
            &intent.guard_id,
            DvRecoveryGuardState::Intent,
            DvRecoveryGuardState::GuardRemoved,
            4,
        )
        .await
        .expect("record guard removal"));

    tokio::fs::rename(&media_root, &mounted_media)
        .await
        .expect("hide media before scratch cleanup");
    tokio::fs::create_dir(&media_root)
        .await
        .expect("second empty underlying mount point");
    Arc::clone(&jobs)
        .work_dv_disk_queue(dv_disk_capacity(&jobs))
        .await;
    assert_eq!(
        store
            .dv_recovery_guard_by_id(&intent.guard_id)
            .await
            .expect("guard after second missing mount")
            .expect("guard row remains before scratch cleanup")
            .state,
        DvRecoveryGuardState::GuardRemoved,
        "missing-mounted witness must block the scratch-removed transition"
    );
    tokio::fs::remove_dir(&media_root)
        .await
        .expect("remove second empty underlying mount point");
    tokio::fs::rename(&mounted_media, &media_root)
        .await
        .expect("restore media for scratch cleanup");

    crate::dv_disk::remove_orphan_recovery_scratch(
        file_id,
        source.to_str().expect("utf8 source"),
        &intent.guard_id,
        jobs.coordinator.node_id(),
        &cleanup_loss,
    )
    .await
    .expect("remove real recovery scratch and persist tombstone");
    assert!(store
        .advance_dv_recovery_guard(
            &intent.guard_id,
            DvRecoveryGuardState::GuardRemoved,
            DvRecoveryGuardState::ScratchRemoved,
            5,
        )
        .await
        .expect("record scratch removal"));

    tokio::fs::rename(&media_root, &mounted_media)
        .await
        .expect("hide media before ledger retirement");
    tokio::fs::create_dir(&media_root)
        .await
        .expect("third empty underlying mount point");
    Arc::clone(&jobs)
        .work_dv_disk_queue(dv_disk_capacity(&jobs))
        .await;
    assert_eq!(
        store
            .dv_recovery_guard_by_id(&intent.guard_id)
            .await
            .expect("guard after third missing mount")
            .expect("terminal guard row remains")
            .state,
        DvRecoveryGuardState::ScratchRemoved,
        "missing terminal tombstone must block ledger-row deletion"
    );
    tokio::fs::remove_dir(&media_root)
        .await
        .expect("remove third empty underlying mount point");
    tokio::fs::rename(&mounted_media, &media_root)
        .await
        .expect("restore media for ledger retirement");

    let transcode = Arc::new(TranscodeManager::new(
        store_handle,
        work.path().join("work"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    assert!(jobs.schedule_tick(&transcode).await);

    tokio::time::timeout(
        Duration::from_secs(60),
        jobs.dv_disk_tick_finished.notified(),
    )
    .await
    .expect("scheduled Dolby Vision disk pass finishes");
    assert!(
        store
            .dv_recovery_guard_by_id(&intent.guard_id)
            .await
            .expect("read guard after scheduled cleanup")
            .is_none(),
        "the scheduled tool-independent cleanup retires the guard"
    );
}

/// The live property. The same manager, never restarted, starts acquiring
/// leases the moment its committed role changes — which is what makes this
/// a membership check rather than a boot-time flag.
#[tokio::test]
async fn a_promoted_node_starts_acquiring_without_a_restart() {
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = tempfile::tempdir().expect("artwork");
    let authority = MovableJobAuthority::learner();
    let jobs = Arc::new(JobManager::new_with_scan_prune_percent(
        Arc::clone(&store),
        artwork.path().to_path_buf(),
        plurx_core::config::DEFAULT_SCAN_PRUNE_PERCENT,
        "promoted-node".to_owned(),
        authority.clone(),
    ));

    assert!(jobs
        .acquire_job("provider:artwork".to_owned())
        .await
        .expect("lease acquisition")
        .is_none());

    authority.promote();

    assert!(jobs.may_run_cluster_jobs().await);
    let lease = jobs
        .acquire_job("provider:artwork".to_owned())
        .await
        .expect("lease acquisition")
        .expect("a promoted node acquires the lease it was refused a moment ago");
    let _ = lease.release().await;
}

/// The scheduler's startup arm asks the same question, and asks it after
/// its settle delay rather than before, so the answer is the one that
/// holds at the moment work would actually begin.
#[tokio::test(start_paused = true)]
async fn the_startup_scan_does_not_run_without_a_vote() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let media = tempfile::tempdir().expect("media");
    let artwork = tempfile::tempdir().expect("artwork");
    let library = store
        .create_library(&NewLibrary {
            name: "Movies".into(),
            kind: LibraryKind::Movies,
            paths: vec![media.path().to_path_buf()],
            anime: false,
        })
        .await
        .expect("library");
    store
        .put_setting(keys::JOB_SCAN_ON_STARTUP, "1")
        .await
        .expect("enable startup scan");
    let authority = MovableJobAuthority::learner();
    let store_handle: Arc<dyn Store> = store.clone();
    let jobs = Arc::new(JobManager::new_with_scan_prune_percent(
        store_handle,
        artwork.path().to_path_buf(),
        plurx_core::config::DEFAULT_SCAN_PRUNE_PERCENT,
        "learner-node".to_owned(),
        authority.clone(),
    ));

    let settle = |jobs: Arc<JobManager>| async move {
        let startup = tokio::spawn(async move { jobs.scan_on_startup().await });
        tokio::task::yield_now().await;
        tokio::time::advance(std::time::Duration::from_secs(30)).await;
        startup.await.expect("startup task");
    };

    settle(Arc::clone(&jobs)).await;
    assert!(
        jobs.all_statuses().await.is_empty(),
        "a node with no vote must not start the boot scan"
    );

    authority.promote();
    settle(Arc::clone(&jobs)).await;
    assert!(
        jobs.all_statuses().await.contains_key(&library.id),
        "and must start it once it carries one"
    );
}

#[tokio::test]
async fn successful_zero_row_cleanup_does_not_repeat_or_advance_busy_discovery() {
    let dir = tempfile::tempdir().expect("cleanup fixture");
    let path = dir.path().join("cleanup.db");
    let store = Arc::new(SqliteStore::open(&path).expect("store"));
    let jobs = manager(store.clone(), dir.path());
    let lost = CancellationToken::new();
    jobs.prune_fragment_index_catalog(dir.path(), &lost).await;
    let stamp = store
        .get_setting(keys::JOB_LAST_FRAGMENT_INDEX_CLEANUP)
        .await
        .expect("success stamp")
        .expect("zero-row success consumes interval");
    // Insert an eligible row AFTER success. If busy minute wakes repeat
    // prune, this row disappears even though discovery made no progress.
    rusqlite::Connection::open(&path).expect("seed connection").execute_batch(
            "INSERT INTO cluster_fragment_index_jobs(cache_key,target_node_id,file_id,source_size,source_mtime,source_sha256,pipeline_sha256,state,not_before_ms,created_at_ms,updated_at_ms)
             VALUES ('due-later','node',999,1,1,'source','pipeline','ready',1,1,1)")
             .expect("seed eligible history");
    for _ in 0..15 {
        jobs.prune_fragment_index_catalog(dir.path(), &lost).await;
    }
    assert!(store
        .cluster_fragment_index_job("due-later", "node")
        .await
        .expect("history")
        .is_some());
    assert_eq!(
        store
            .get_setting(keys::JOB_LAST_FRAGMENT_INDEX_CLEANUP)
            .await
            .expect("unchanged stamp"),
        Some(stamp)
    );
    assert_eq!(
        store
            .get_setting(&jobs.local_job_key(keys::JOB_LAST_VOD_INDEX))
            .await
            .expect("discovery stamp"),
        None
    );
    assert_eq!(
        store
            .get_setting(&jobs.local_job_key(keys::JOB_VOD_INDEX_CURSOR))
            .await
            .expect("discovery cursor"),
        None
    );
    // Both cluster-wide discovery permits still share this stamp.
    let authority = MovableJobAuthority::learner();
    authority.promote();
    let other = Arc::new(JobManager::new_with_scan_prune_percent(
        store.clone(),
        dir.path().to_path_buf(),
        plurx_core::config::DEFAULT_SCAN_PRUNE_PERCENT,
        "other-node".to_owned(),
        authority,
    ));
    other.prune_fragment_index_catalog(dir.path(), &lost).await;
    assert!(store
        .cluster_fragment_index_job("due-later", "node")
        .await
        .expect("shared interval")
        .is_some());
}

#[tokio::test]
async fn a_paused_analysis_group_looks_for_nothing_until_run() {
    let dir = crate::test_tempdir().expect("work directory");
    let database = dir.path().join("catalogue.sqlite");
    let store = Arc::new(SqliteStore::open(&database).expect("store"));
    let library = store
        .create_library(&NewLibrary {
            name: "Movies".to_owned(),
            kind: LibraryKind::Movies,
            paths: vec![dir.path().to_path_buf()],
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Waiting".to_owned(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    store
        .upsert_file(
            item,
            dir.path().join("waiting.mp4").to_str().expect("path"),
            100,
            1,
            &ProbeResult {
                video_codec: Some("h264".to_owned()),
                raw_json: Some(
                    r#"{"streams":[{"codec_type":"video","codec_name":"h264"}]}"#.to_owned(),
                ),
                ..Default::default()
            },
        )
        .await
        .expect("file");
    let jobs = manager(store.clone(), dir.path());
    let transcode = Arc::new(TranscodeManager::new(
        store.clone(),
        dir.path().join("work"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    let requests = || {
        rusqlite::Connection::open(&database)
            .expect("count connection")
            .query_row("SELECT COUNT(*) FROM analysis_requests", [], |row| {
                row.get::<_, i64>(0)
            })
            .expect("count requests")
    };
    let stamp = jobs.local_job_key(keys::JOB_LAST_VOD_INDEX);
    let pause = plurx_core::store::background_jobs::job_pause_key(Some("analysis"));

    store.put_setting(&pause, "true").await.expect("pause");
    Arc::clone(&jobs)
        .build_fragment_indexes(Arc::clone(&transcode))
        .await;
    assert_eq!(requests(), 0, "a paused group queues nothing");
    assert_eq!(
        store.get_setting(&stamp).await.expect("read stamp"),
        None,
        "a paused pass leaves discovery due for the moment Run is pressed"
    );

    // Activity's Run stores "false"; the next tick looks at once.
    store.put_setting(&pause, "false").await.expect("run");
    Arc::clone(&jobs).build_fragment_indexes(transcode).await;
    assert!(requests() > 0, "a running group queues the waiting file");
    assert!(store
        .get_setting(&stamp)
        .await
        .expect("read stamp")
        .is_some());
}

#[tokio::test]
async fn an_empty_vod_pass_does_not_delay_the_first_useful_index() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = tempfile::tempdir().expect("artwork");
    let transcode_dir = tempfile::tempdir().expect("transcode");
    let jobs = manager(store.clone(), artwork.path());
    let transcode = Arc::new(TranscodeManager::new(
        store.clone(),
        transcode_dir.path().join("work"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));

    Arc::clone(&jobs).build_fragment_indexes(transcode).await;

    let stamp = jobs.local_job_key(keys::JOB_LAST_VOD_INDEX);
    assert_eq!(
        store.get_setting(&stamp).await.expect("read VOD stamp"),
        None,
        "a boot tick before library creation must stay due for the first scan"
    );
    assert!(!jobs.indexing.load(Ordering::Relaxed));
}

/// Catalogue a ride-along fixture: a library, an item and a file row
/// whose size and mtime are the fixture's own, so freshness checks pass.
async fn catalogued_fixture(
    store: &Arc<SqliteStore>,
    fixture: &crate::subtitle_ride_along::testing::Fixture,
) -> MediaFile {
    let library = store
        .create_library(&NewLibrary {
            name: format!("Ride {}", fixture.file.id),
            kind: LibraryKind::Movies,
            paths: vec![fixture.dir.path().to_path_buf()],
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Ride along".into(),
            year: Some(2026),
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let probe = ProbeResult {
        duration_ms: Some(16_000),
        container: Some("matroska".into()),
        video_codec: Some("h264".into()),
        width: Some(64),
        height: Some(64),
        ..Default::default()
    };
    let file_id = store
        .upsert_file(
            item,
            &fixture.source.to_string_lossy(),
            fixture.file.size,
            fixture.file.mtime,
            &probe,
        )
        .await
        .expect("file");
    store.get_file(file_id).await.expect("read").expect("file")
}

/// Review finding 7: the decision both index paths make before a pass's
/// PGS tracks reach the store. A pass whose held source moved publishes
/// nothing; a pass whose catalog row moved publishes nothing; a current
/// pass publishes.
#[tokio::test]
async fn a_riding_pass_publishes_only_while_its_source_and_its_row_are_current() {
    use crate::subtitle_ride_along::testing::{fixture, Sub};

    let fixture = fixture(0, &[Sub::Pgs]);
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file = catalogued_fixture(&store, &fixture).await;
    let artwork = tempfile::tempdir().expect("artwork");
    let jobs = manager(store.clone(), artwork.path());
    let cache = crate::test_tempdir().expect("cache");
    let root = crate::subtitle_source::store_root(cache.path());
    let gate = crate::subtitle_ride_along::RideAlongGate::for_test(root.clone());
    let video = plurx_core::transcode::CopyVideoOptions::new(false, false);
    let dir = crate::subtitle_source::file_dir(&root, file.id);
    let pass = || async {
        let source = std::fs::File::open(&fixture.source).expect("held source");
        crate::fragindex::build_shared_from_attested_file_with_progress_and_store(
            &file,
            &source,
            "fixture-object-v1",
            &[video],
            cache.path(),
            std::time::Duration::from_secs(60),
            |_: &crate::fragindex::PassProgress| {},
            Some(&gate),
            &tokio_util::sync::CancellationToken::new(),
            None,
            false,
        )
        .await
        .into_iter()
        .next()
        .expect("the pass returned one identity")
        .ride_along
        .expect("the pass rode along")
    };

    assert!(
        jobs.settle_ride_along(&file, pass().await, false)
            .await
            .is_none(),
        "the held source moved"
    );
    assert!(!dir.exists());

    let rescanned = ProbeResult {
        duration_ms: Some(16_000),
        container: Some("matroska".into()),
        video_codec: Some("h264".into()),
        width: Some(64),
        height: Some(64),
        ..Default::default()
    };
    store
        .upsert_file(
            file.item_id,
            &fixture.source.to_string_lossy(),
            file.size + 1,
            file.mtime,
            &rescanned,
        )
        .await
        .expect("a rescan moves the row");
    assert!(
        jobs.settle_ride_along(&file, pass().await, true)
            .await
            .is_none(),
        "the catalog row moved"
    );
    assert!(!dir.exists());

    store
        .upsert_file(
            file.item_id,
            &fixture.source.to_string_lossy(),
            file.size,
            file.mtime,
            &rescanned,
        )
        .await
        .expect("and back");
    let manifest = jobs
        .settle_ride_along(&file, pass().await, true)
        .await
        .expect("a current pass publishes");
    assert_eq!(manifest.ordinals, vec![0]);
    assert!(dir.join(crate::subtitle_source::MANIFEST_NAME).is_file());
}

/// The row a finished pass over `file_id` left behind, as it stood when
/// the pass ended.
fn finished_row_of(jobs: &JobManager, file_id: i64) -> AnalysisProgress {
    jobs.finished_analysis_rows
        .lock()
        .expect("rows")
        .iter()
        .rev()
        .find(|row| row.file_id == file_id && row.component == "fragment_index")
        .cloned()
        .unwrap_or_else(|| panic!("no progress row for file {file_id}"))
}

/// #463 review finding 6: the queue worker's pass writes its ride-along
/// onto its progress row through the real wiring — request, resolve,
/// claim, build — not only through the row's own update call.
#[tokio::test]
async fn the_queue_worker_row_carries_its_ride_along() {
    use crate::subtitle_ride_along::testing::{fixture, Sub};

    let fixture = fixture(0, &[Sub::Pgs]);
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file = catalogued_fixture(&store, &fixture).await;
    let artwork = tempfile::tempdir().expect("artwork");
    let transcode_dir = crate::test_tempdir().expect("transcode");
    let jobs = manager(store.clone(), artwork.path());
    let transcode = Arc::new(TranscodeManager::new(
        store.clone(),
        transcode_dir.path().join("work"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    let _open = crate::subtitle_ride_along::force_gate_open_on_this_thread();
    jobs.request_file_analysis(file.id, false, "fragment_index", "admin")
        .await
        .expect("requested");
    for _ in 0..40 {
        Arc::clone(&jobs)
            .work_cluster_fragment_index_queue(Arc::clone(&transcode))
            .await;
        let done = jobs
            .finished_analysis_rows
            .lock()
            .expect("rows")
            .iter()
            .any(|row| row.file_id == file.id && row.pgs_tracks > 0);
        if done {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let row = finished_row_of(&jobs, file.id);
    assert!(!row.job_id.starts_with("local-index:"), "{row:?}");
    assert_eq!(
        row.pgs_tracks, 1,
        "the queue's row names the track: {row:?}"
    );
    assert!(row.fragments_indexed > 0, "{row:?}");
}

/// A targeted fragment-index job, resolved and queued but not yet built, over
/// a store file a second connection can seed.
struct QueuedIndexJob {
    _fixture: crate::subtitle_ride_along::testing::Fixture,
    _artwork: tempfile::TempDir,
    _transcode_dir: tempfile::TempDir,
    store: Arc<SqliteStore>,
    connection: rusqlite::Connection,
    jobs: Arc<JobManager>,
    transcode: Arc<TranscodeManager>,
    file: MediaFile,
    request_id: String,
    job_id: String,
    cache_key: String,
}

impl QueuedIndexJob {
    async fn new() -> Self {
        use crate::subtitle_ride_along::testing::{fixture, Sub};
        use plurx_core::store::ClusterFragmentIndexStore as _;

        let fixture = fixture(0, &[Sub::Pgs]);
        let artwork = tempfile::tempdir().expect("artwork");
        let transcode_dir = crate::test_tempdir().expect("transcode");
        let path = transcode_dir.path().join("index-job.db");
        let store = Arc::new(SqliteStore::open(&path).expect("store"));
        let file = catalogued_fixture(&store, &fixture).await;
        let jobs = manager(store.clone(), artwork.path());
        let transcode = Arc::new(TranscodeManager::new(
            store.clone(),
            transcode_dir.path().join("work"),
            EncoderCaps::default(),
            Pipeline::Cpu,
        ));
        let (request, _) = jobs
            .request_file_analysis(file.id, false, "fragment_index", "admin")
            .await
            .expect("requested");
        let node = jobs.coordinator.node_id().to_owned();
        let engine = crate::ffmpeg::fragment_index_engine_digest().await;
        let policy = jobs.analysis_retry_policy().await;
        let now = clock_ms();
        let claimed = store
            .claim_analysis_request_for_capacity(
                &node,
                Some(&engine),
                now,
                now + policy.lease_ms,
                false,
                false,
                false,
                &[],
            )
            .await
            .expect("claim")
            .expect("the request is claimable");
        jobs.work_claimed_analysis_request(&claimed, &node, &engine, &transcode, policy)
            .await;
        let submitted = store
            .analysis_request(&request.request_id)
            .await
            .expect("read")
            .expect("request");
        assert_eq!(submitted.state, "submitted", "{submitted:?}");
        let connection = rusqlite::Connection::open(&path).expect("seed connection");
        let job_id = connection
            .query_row(
                "SELECT job_id FROM background_job_waiters WHERE request_id = ?1",
                [&request.request_id],
                |row| row.get(0),
            )
            .expect("the queued job");
        Self {
            _fixture: fixture,
            _artwork: artwork,
            _transcode_dir: transcode_dir,
            store,
            connection,
            jobs,
            transcode,
            file,
            request_id: request.request_id,
            job_id,
            cache_key: submitted.result_cache_key,
        }
    }

    /// Catalogue an index of this job's source under `cache_key` and keep its
    /// bytes in this node's cache.
    async fn hold_artifact(&self, cache_key: &str) {
        use plurx_core::store::ClusterFragmentIndexStore as _;

        let (source, pipeline): (String, String) = self
            .connection
            .query_row(
                "SELECT json_extract(payload_json, '$.source_sha256'),
                     json_extract(payload_json, '$.pipeline_digest')
                   FROM background_jobs WHERE id = ?1",
                [&self.job_id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .expect("payload");
        let index = plurx_core::segplan::FragmentIndex::new(
            1000,
            vec![plurx_core::segplan::IndexRow {
                dts: 0,
                first_cto: None,
                duration: 1000,
                bytes: 100,
                video_bytes: 90,
                class: plurx_core::fmp4::CutClass::CleanIdr,
            }],
            "fixture-init",
            crate::fragindex::identity_for(
                &self.file,
                plurx_core::transcode::CopyVideoOptions::new(false, false),
            ),
        );
        let blob =
            plurx_core::store::encode_cluster_fragment_index_blob(&index, &source, &pipeline)
                .expect("blob");
        self.catalogue_artifact(
            cache_key,
            &plurx_core::store::cluster_fragment_index_blob_sha256(&blob),
            blob.len(),
        );
        let artifact = self
            .store
            .cluster_fragment_index_artifact(cache_key)
            .await
            .expect("lookup")
            .expect("artifact");
        crate::fragment_index_cluster::install_local_blob(
            &crate::fragment_index_cluster::cache_root(self.transcode.runtime_cache_dir()),
            &artifact,
            &blob,
        )
        .await
        .expect("install");
    }

    /// Catalogue an index of this job's source under `cache_key`, without its
    /// bytes.
    fn catalogue_artifact(&self, cache_key: &str, blob_sha256: &str, bytes: usize) {
        let inserted = self
            .connection
            .execute(
                "INSERT INTO cluster_fragment_index_artifacts (cache_key, file_id, source_size,
                     source_mtime, source_sha256, pipeline_sha256, blob_sha256, bytes,
                     built_by_node_id, built_at_ms)
                 SELECT ?1, json_extract(payload_json, '$.file_id'),
                     json_extract(payload_json, '$.source_size'),
                     json_extract(payload_json, '$.source_mtime'),
                     json_extract(payload_json, '$.source_sha256'),
                     json_extract(payload_json, '$.pipeline_digest'), ?2, ?3, 'elsewhere', 1
                   FROM background_jobs WHERE id = ?4",
                rusqlite::params![cache_key, blob_sha256, bytes as i64, self.job_id],
            )
            .expect("catalogue");
        assert_eq!(inserted, 1);
    }

    async fn work_until(&self, done: impl Fn(&rusqlite::Connection) -> bool) {
        for _ in 0..80 {
            Arc::clone(&self.jobs)
                .work_cluster_fragment_index_queue(Arc::clone(&self.transcode))
                .await;
            if done(&self.connection) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
}

/// Production, 2026-12-30: a forced rebuild finished while an older request's
/// job for the same index was still queued. The artifact lookup follows the
/// serving head, so the older job, with that artifact already on disk, tried to publish the rebuild's artifact, was
/// refused, and was requeued at once and uncharged, for days and with no end.
#[tokio::test]
async fn an_index_job_a_forced_rebuild_replaced_ends_once() {
    use plurx_core::store::background_jobs::{BackgroundJobStore as _, JobState};
    use plurx_core::store::ClusterFragmentIndexStore as _;

    let queued = QueuedIndexJob::new().await;
    let rebuilt = "7".repeat(64);
    queued.hold_artifact(&rebuilt).await;
    queued
        .connection
        .execute(
            "INSERT INTO cluster_fragment_index_heads
                 (logical_cache_key, generation_cache_key, request_id, updated_at_ms)
             VALUES (?1, ?2, 'forced-rebuild', 1)",
            [&queued.cache_key, &rebuilt],
        )
        .expect("move the head");
    let job_id = queued.job_id.clone();
    queued
        .work_until(|connection| {
            connection
                .query_row(
                    "SELECT state NOT IN ('queued', 'running') FROM background_jobs WHERE id = ?1",
                    [&job_id],
                    |row| row.get(0),
                )
                .expect("job state")
        })
        .await;

    let job = queued
        .store
        .background_job(&queued.job_id)
        .await
        .expect("read")
        .expect("job");
    assert_eq!(job.state, JobState::Failed, "{job:?}");
    assert_eq!(
        job.last_error_code.as_deref(),
        Some("publication_superseded")
    );
    let attempts = queued
        .store
        .job_attempts(&queued.job_id)
        .await
        .expect("attempts");
    assert_eq!(attempts.len(), 1, "it is claimed once: {attempts:?}");
    let request = queued
        .store
        .analysis_request(&queued.request_id)
        .await
        .expect("read")
        .expect("request");
    assert_eq!(
        (request.state.as_str(), request.last_error_code.as_str()),
        ("failed", "publication_superseded"),
        "{request:?}"
    );
    let summary = queued
        .store
        .analysis_status_summary(None)
        .await
        .expect("summary");
    assert_eq!(summary.attention, 0, "nothing is left to do about it");
    assert_eq!(
        queued
            .store
            .cluster_fragment_index_artifact(&queued.cache_key)
            .await
            .expect("lookup")
            .expect("artifact")
            .cache_key,
        rebuilt,
        "the rebuild still serves the file"
    );
}

/// A build the catalog refuses (here, other bytes are already recorded under
/// its key) spends an attempt, so it cannot read the whole file for ever.
#[tokio::test]
async fn an_index_build_the_catalog_refuses_is_charged() {
    let queued = QueuedIndexJob::new().await;
    queued.catalogue_artifact(&queued.cache_key, &"f".repeat(64), 128);
    let refusals = |connection: &rusqlite::Connection| -> i64 {
        connection
            .query_row(
                "SELECT COUNT(*) FROM background_jobs
                  WHERE instr(attempt_errors, 'publication_refused') > 0",
                [],
                |row| row.get(0),
            )
            .expect("refusals")
    };
    queued
        .work_until(|connection| refusals(connection) > 0)
        .await;
    assert_eq!(refusals(&queued.connection), 1);
    let (failed_attempts, not_before_ms, updated_at_ms): (i64, i64, i64) = queued
        .connection
        .query_row(
            "SELECT failed_attempts, not_before_ms, updated_at_ms FROM background_jobs
              WHERE instr(attempt_errors, 'publication_refused') > 0",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .expect("refused job");
    assert_eq!(failed_attempts, 1);
    assert!(not_before_ms > updated_at_ms, "the retry waits");
}

/// C1: one admission decision through execution. A foreground stream that
/// takes the source between the claim and the hash stops the read before its
/// first byte, and the request goes back to the queue uncharged.
#[tokio::test]
async fn a_foreground_permission_after_the_claim_yields_before_the_hash() {
    use crate::subtitle_ride_along::testing::{fixture, Sub};
    use plurx_core::store::background_jobs::BackgroundJobStore as _;
    use plurx_core::store::background_jobs_resources::{
        ForegroundSourceOwner, ForegroundSourcePolicy,
    };
    use plurx_core::store::ClusterFragmentIndexStore as _;

    let fixture = fixture(0, &[Sub::Pgs]);
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file = catalogued_fixture(&store, &fixture).await;
    let artwork = tempfile::tempdir().expect("artwork");
    let transcode_dir = crate::test_tempdir().expect("transcode");
    let jobs = manager(store.clone(), artwork.path());
    let transcode = Arc::new(TranscodeManager::new(
        store.clone(),
        transcode_dir.path().join("work"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    let (request, _) = jobs
        .request_file_analysis(file.id, false, "fragment_index", "admin")
        .await
        .expect("requested");
    let node = jobs.coordinator.node_id().to_owned();
    let engine = crate::ffmpeg::fragment_index_engine_digest().await;
    let policy = jobs.analysis_retry_policy().await;
    let now = clock_ms();
    let claimed = store
        .claim_analysis_request_for_capacity(
            &node,
            Some(&engine),
            now,
            now + policy.lease_ms,
            false,
            false,
            false,
            &[],
        )
        .await
        .expect("claim")
        .expect("an idle domain admits the claim");
    assert_eq!(claimed.request_id, request.request_id);
    // Playback takes the source after the claim.
    store
        .register_foreground_source(
            ForegroundSourceOwner {
                owner_id: uuid::Uuid::new_v4().to_string(),
                lifetime_id: "c1-gesture".into(),
                session_incarnation: uuid::Uuid::new_v4().to_string(),
                producer_attempt: "producer-1".into(),
                node_id: node.clone(),
                boot_id: uuid::Uuid::new_v4().to_string(),
                file_id: file.id,
                source_size: file.size,
                source_mtime: file.mtime,
                source_generation: "c1-source".into(),
                policy: ForegroundSourcePolicy::Rolling,
            },
            clock_ms(),
            clock_ms() + 20_000,
        )
        .await
        .expect("register")
        .expect("playback takes the source");
    jobs.work_claimed_analysis_request(&claimed, &node, &engine, &transcode, policy)
        .await;
    let row = store
        .analysis_request(&request.request_id)
        .await
        .expect("read")
        .expect("row");
    assert_eq!(row.state, "queued", "{row:?}");
    assert_eq!(row.attempts, 0, "the yield is uncharged: {row:?}");
    assert_eq!(row.last_error_code, "foreground_preempted", "{row:?}");
    let progress = finished_row_of(&jobs, file.id);
    assert_eq!(
        progress.bytes_read, 0,
        "no source byte was hashed: {progress:?}"
    );
    assert_ne!(
        progress.stage, "verifying",
        "the hash never started: {progress:?}"
    );
}

/// C1: an encoder in use no longer stops the indexer. A serving node (one
/// software encoder held, nobody queuing) claims and resolves its own
/// request but leaves another node's alone; once idle it takes that one too,
/// and the work keeps the requester as its target.
#[tokio::test]
async fn a_serving_node_indexes_its_own_requests_and_an_idle_one_takes_others() {
    use crate::subtitle_ride_along::testing::{fixture, Sub};
    use plurx_core::store::ClusterFragmentIndexStore as _;

    let fixture = fixture(0, &[Sub::Pgs]);
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file = catalogued_fixture(&store, &fixture).await;
    let artwork = tempfile::tempdir().expect("artwork");
    let transcode_dir = crate::test_tempdir().expect("transcode");
    let jobs = manager(store.clone(), artwork.path());
    let transcode = Arc::new(TranscodeManager::new(
        store.clone(),
        transcode_dir.path().join("work"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    let (own, _) = jobs
        .request_file_analysis(file.id, false, "fragment_index", "admin")
        .await
        .expect("requested");
    let engine = crate::ffmpeg::fragment_index_engine_digest().await;
    let now = clock_ms();
    let foreign = store
        .enqueue_analysis_request(&plurx_core::store::NewAnalysisRequest {
            request_id: uuid::Uuid::new_v4().to_string(),
            file_id: file.id,
            source_size: file.size,
            source_mtime: file.mtime,
            component: "fragment_index".into(),
            pipeline_version: engine.clone(),
            video_identity: own.video_identity.clone(),
            requested_generation: "c1-foreign-generation".into(),
            priority: "normal".into(),
            trigger: "admin".into(),
            force_rebuild: false,
            target_node_id: "serving-peer".into(),
            not_before_ms: now,
            created_at_ms: now,
        })
        .await
        .expect("another node's request");
    let row = |id: String| {
        let store = Arc::clone(&store);
        async move {
            store
                .analysis_request(&id)
                .await
                .expect("read")
                .expect("row")
        }
    };

    let encoder = transcode
        .test_hold_source_software_capacity()
        .expect("an encoder in use");
    assert!(!transcode.pretranscode_worker_idle(), "the node is serving");
    Arc::clone(&jobs)
        .resolve_analysis_requests(Arc::clone(&transcode))
        .await;
    let own_row = row(own.request_id.clone()).await;
    assert!(
        own_row.fence > 0,
        "an encoder in use does not stop the claim: {own_row:?}"
    );
    assert_eq!(
        own_row.state, "submitted",
        "nor the read it admitted: {own_row:?}"
    );
    let foreign_row = row(foreign.request_id.clone()).await;
    assert_eq!(
        foreign_row.fence, 0,
        "a serving node claims only its own: {foreign_row:?}"
    );

    drop(encoder);
    assert!(transcode.pretranscode_worker_idle(), "the node is idle");
    Arc::clone(&jobs)
        .resolve_analysis_requests(Arc::clone(&transcode))
        .await;
    let foreign_row = row(foreign.request_id.clone()).await;
    assert!(
        foreign_row.fence > 0,
        "an idle node takes another node's request: {foreign_row:?}"
    );
    assert_eq!(foreign_row.state, "submitted", "{foreign_row:?}");
    assert_eq!(
        foreign_row.target_node_id, "serving-peer",
        "the requester keeps it"
    );
}

/// Review 2 of C1 (B1): an idle node that cannot emit the copy-video
/// identity another node's request names gives the row back uncharged --
/// once. Its later passes leave the row to a node that can, instead of
/// claiming, refusing and requeueing it (a fenced claim, an attempt row, a
/// retry and a phase row through consensus) every time it comes due. The row
/// has a viewer waiting, so nothing else keeps this node from it.
#[tokio::test]
async fn an_idle_node_does_not_reclaim_an_identity_it_cannot_emit() {
    use crate::subtitle_ride_along::testing::{fixture, Sub};
    use plurx_core::store::background_jobs::{AnalysisViewerInterest, BackgroundJobStore as _};
    use plurx_core::store::{ClusterFragmentIndexStore as _, UserStore as _};

    let fixture = fixture(0, &[Sub::Pgs]);
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    for (key, value) in [
        // The uncharged retry comes due within a second.
        (keys::ANALYSIS_BACKOFF_BASE_SECS, "1"),
        (keys::ANALYSIS_BACKOFF_MAX_SECS, "1"),
    ] {
        store.put_setting(key, value).await.expect("setting");
    }
    let file = catalogued_fixture(&store, &fixture).await;
    let artwork = tempfile::tempdir().expect("artwork");
    let transcode_dir = crate::test_tempdir().expect("transcode");
    let jobs = manager(store.clone(), artwork.path());
    let transcode = Arc::new(TranscodeManager::new(
        store.clone(),
        transcode_dir.path().join("work"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    let engine = crate::ffmpeg::fragment_index_engine_digest().await;
    let now = clock_ms();
    let foreign = store
        .enqueue_analysis_request(&plurx_core::store::NewAnalysisRequest {
            request_id: uuid::Uuid::new_v4().to_string(),
            file_id: file.id,
            source_size: file.size,
            source_mtime: file.mtime,
            component: "fragment_index".into(),
            pipeline_version: engine.clone(),
            // A fingerprint no pipeline of this node renders (the target's
            // Dolby Vision tooling, say, which this node lacks).
            video_identity: "00c1b1d0b1d0c1c1".into(),
            requested_generation: "b1-foreign-generation".into(),
            priority: "normal".into(),
            trigger: "playback".into(),
            force_rebuild: false,
            target_node_id: "serving-peer".into(),
            not_before_ms: now,
            created_at_ms: now,
        })
        .await
        .expect("another node's request");
    let viewer = store
        .create_user("b1-viewer", "hash", false)
        .await
        .expect("viewer");
    assert!(store
        .join_analysis_viewer(AnalysisViewerInterest {
            analysis_request_id: foreign.request_id.clone(),
            requested_generation: foreign.requested_generation.clone(),
            pipeline_version: foreign.pipeline_version.clone(),
            video_identity: foreign.video_identity.clone(),
            target_node_id: foreign.target_node_id.clone(),
            principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                user_id: viewer.id,
            },
            playback_id: "b1-playback".into(),
            now_ms: now,
        })
        .await
        .expect("a viewer waits on the target"));
    let row = || {
        let store = Arc::clone(&store);
        let id = foreign.request_id.clone();
        async move {
            store
                .analysis_request(&id)
                .await
                .expect("read")
                .expect("row")
        }
    };
    assert!(transcode.pretranscode_worker_idle(), "the node is idle");

    Arc::clone(&jobs)
        .resolve_analysis_requests(Arc::clone(&transcode))
        .await;
    let refused = row().await;
    assert_eq!(refused.fence, 1, "claimed once: {refused:?}");
    assert_eq!(refused.state, "queued", "{refused:?}");
    assert_eq!(refused.attempts, 0, "uncharged: {refused:?}");
    assert_eq!(
        refused.last_error_code, "pipeline_version_unavailable",
        "{refused:?}"
    );

    // Once the retry is due, the next pass leaves it alone.
    let wait = refused.not_before_ms.saturating_sub(clock_ms()) + 50;
    tokio::time::sleep(Duration::from_millis(
        u64::try_from(wait.max(0)).unwrap_or(0),
    ))
    .await;
    assert!(clock_ms() >= refused.not_before_ms);
    Arc::clone(&jobs)
        .resolve_analysis_requests(Arc::clone(&transcode))
        .await;
    let left = row().await;
    assert_eq!(
        (left.fence, left.state.as_str(), left.attempts),
        (1, "queued", 0),
        "the identity it cannot emit is not claimed again: {left:?}"
    );
    assert_eq!(left.target_node_id, "serving-peer", "{left:?}");
}

/// A learner membership lets execute fragment-index work.
struct ArtifactLearnerAuthority;

#[plurx_core::cluster::coordination::cluster_job_async_trait]
impl ClusterJobAuthority for ArtifactLearnerAuthority {
    async fn may_run_cluster_jobs(&self) -> bool {
        false
    }

    async fn may_execute_job(&self, kind: plurx_core::store::background_jobs::JobKind) -> bool {
        kind.permits_learner_execution()
    }
}

/// Lab3 (2026-10-26): resolving analysis requests was gated on the voters'
/// singleton authority, so a learner allowed to execute fragment-index work
/// never resolved the requests targeted at it -- and nothing else claims a
/// targeted request. They sat queued for as long as it was a learner.
#[tokio::test]
async fn a_learner_resolves_the_analysis_request_targeted_at_it() {
    use crate::subtitle_ride_along::testing::{fixture, Sub};
    use plurx_core::store::ClusterFragmentIndexStore as _;

    let fixture = fixture(0, &[Sub::Pgs]);
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file = catalogued_fixture(&store, &fixture).await;
    let artwork = tempfile::tempdir().expect("artwork");
    let transcode_dir = crate::test_tempdir().expect("transcode");
    let jobs = Arc::new(JobManager::new_with_scan_prune_percent(
        store.clone(),
        artwork.path().to_path_buf(),
        plurx_core::config::DEFAULT_SCAN_PRUNE_PERCENT,
        "learner-node".to_owned(),
        Arc::new(ArtifactLearnerAuthority),
    ));
    let transcode = Arc::new(TranscodeManager::new(
        store.clone(),
        transcode_dir.path().join("work"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    let (request, _) = jobs
        .request_file_analysis(file.id, false, "fragment_index", "admin")
        .await
        .expect("requested");
    assert_eq!(request.target_node_id, "learner-node");
    let mut state = request.state.clone();
    for _ in 0..40 {
        Arc::clone(&jobs)
            .work_cluster_fragment_index_queue(Arc::clone(&transcode))
            .await;
        state = store
            .analysis_request(&request.request_id)
            .await
            .expect("read")
            .expect("request")
            .state;
        if state != "queued" && state != "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        matches!(state.as_str(), "submitted" | "ready"),
        "the learner resolved its own request: {state}"
    );
}

/// Lab3 (2026-10-26): background discovery had filled the analysis queue to
/// its active ceiling, and a viewer's copy preparation -- queued as ordinary
/// background work -- was refused with the rest. A viewer's request is
/// foreground work with its own headroom above that ceiling.
#[tokio::test]
async fn a_viewer_preparation_is_queued_when_background_work_fills_the_ceiling() {
    use plurx_core::store::{ClusterFragmentIndexStore as _, UserStore as _};
    let dir = crate::test_tempdir().expect("db dir");
    let path = dir.path().join("ceiling.db");
    let store = SqliteStore::open(&path).expect("store");
    // A full daemon has already observed live engines. Keep that real
    // inventory here so the ceiling cannot pass only in a cold test process.
    let engines = crate::background_jobs::analysis_reconcile::engines_in(
        crate::background_jobs::analysis_reconcile::ReconcileContext {
            store: &store,
            node_id: "node-a",
            jobs: None,
            peers: None,
            build: "test",
        },
    )
    .await
    .expect("read the real FFmpeg engine inventory");
    assert!(
        !engines.is_empty(),
        "the ceiling regression requires a usable real FFmpeg engine"
    );
    let library = store
        .create_library(&NewLibrary {
            name: "Movies".to_owned(),
            kind: LibraryKind::Movies,
            paths: Vec::new(),
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Ceiling".to_owned(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let id = store
        .upsert_file(
            item,
            "/absent/ceiling.mkv",
            100,
            1,
            &ProbeResult {
                video_codec: Some("h264".to_owned()),
                ..Default::default()
            },
        )
        .await
        .expect("file");
    let file = store.get_file(id).await.expect("read").expect("file");
    // Queued fragment-index work with a retired engine is stranded backlog,
    // not runnable pressure. Use valid, unbound background marker work so
    // every filler row still holds the real ceiling with a warm inventory.
    let connection = rusqlite::Connection::open(&path).expect("seed connection");
    connection
        .execute_batch(&format!(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i + 1 FROM n WHERE i < {ceiling})
             INSERT INTO analysis_requests (request_id, file_id, source_size, source_mtime,
                 component, pipeline_version, video_identity, requested_generation, priority,
                 trigger, force_rebuild, target_node_id, state, not_before_ms, created_at_ms,
                 updated_at_ms)
             SELECT 'filler-' || i, {id}, 100, 1, 'skip_markers', 'filler', '',
                    'filler-' || i, 'normal', 'background', 0, '', 'queued', 0, 0, 0
               FROM n",
            ceiling = plurx_core::store::MAX_ACTIVE_ANALYSIS_REQUESTS,
        ))
        .expect("fill the active ceiling");
    let seeded: i64 = connection
        .query_row(
            "SELECT COUNT(*) FROM analysis_requests WHERE component = 'skip_markers'
           AND priority = 'normal' AND trigger = 'background'
           AND target_node_id = '' AND state = 'queued'",
            [],
            |row| row.get(0),
        )
        .expect("count runnable background requests");
    assert_eq!(seeded, plurx_core::store::MAX_ACTIVE_ANALYSIS_REQUESTS);
    drop(connection);
    let video = plurx_core::transcode::CopyVideoOptions::new(false, false);
    let refusal = enqueue_copy_preparation_for_object(&store, "node-a", &file, video, None)
        .await
        .expect_err("background preparation still stops at the ceiling");
    assert!(
        matches!(
            &refusal,
            plurx_core::error::StoreError::AnalysisAdmission(
                plurx_core::error::AnalysisAdmissionRefusal::QueueFull
            )
        ),
        "background preparation must hit the real queue cap, not an unrelated error: {refusal}"
    );
    let viewer = store
        .create_user("ceiling-viewer", "hash", false)
        .await
        .expect("viewer");
    let request = enqueue_copy_preparation_for_object_with_viewer(
        &store,
        "node-a",
        &file,
        video,
        None,
        Some(&PlaybackViewerDemand {
            principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                user_id: viewer.id,
            },
            playback_id: "ceiling-play".into(),
        }),
    )
    .await
    .expect("a viewer's preparation is admitted above the ceiling");
    assert_eq!(request.state, "queued");
    assert_eq!(request.priority, "foreground");
    assert_eq!(request.trigger, "playback");

    // A viewer's subtitle source shares the headroom; discovery does not.
    let stamp = SubtitleSourceStamp {
        file_id: file.id,
        source_size: file.size,
        source_mtime: file.mtime,
        pipeline_version: "ceiling-subtitles".to_owned(),
    };
    assert!(
        !matches!(
            store
                .enqueue_or_promote_subtitle_source(&stamp, "normal", 10)
                .await,
            Ok(Some(_))
        ),
        "background subtitle discovery still stops at the ceiling"
    );
    let subtitle = store
        .enqueue_or_promote_subtitle_source(&stamp, "foreground", 11)
        .await
        .expect("a viewer's subtitle source is admitted above the ceiling")
        .expect("request");
    assert_eq!(subtitle.priority, "foreground");
}

/// #463 review finding 3: the switch turned off while a riding pass runs
/// stops that pass's tracks reaching the store, and is counted.
#[tokio::test]
async fn a_riding_pass_finished_after_the_switch_went_off_publishes_nothing() {
    use crate::subtitle_ride_along::testing::{fixture, Sub};
    use crate::subtitle_ride_along::{discarded, Discard};

    let fixture = fixture(0, &[Sub::Pgs]);
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let file = catalogued_fixture(&store, &fixture).await;
    let artwork = tempfile::tempdir().expect("artwork");
    let jobs = manager(store.clone(), artwork.path());
    let cache = crate::test_tempdir().expect("cache");
    let root = crate::subtitle_source::store_root(cache.path());
    let gate = crate::subtitle_ride_along::RideAlongGate::for_test(root.clone());
    let source = std::fs::File::open(&fixture.source).expect("held source");
    let pending = crate::fragindex::build_shared_from_attested_file_with_progress_and_store(
        &file,
        &source,
        "fixture-object-v1",
        &[plurx_core::transcode::CopyVideoOptions::new(false, false)],
        cache.path(),
        std::time::Duration::from_secs(60),
        |_: &crate::fragindex::PassProgress| {},
        Some(&gate),
        &tokio_util::sync::CancellationToken::new(),
        None,
        false,
    )
    .await
    .into_iter()
    .next()
    .expect("the pass returned one identity")
    .ride_along
    .expect("the pass rode along");
    // Turned off after the gate let the pass ride.
    store
        .put_setting(keys::SUBTITLE_STORED_SOURCES, "0")
        .await
        .expect("switch off");
    let before = discarded(Discard::SwitchOff);
    assert!(jobs.settle_ride_along(&file, pending, true).await.is_none());
    assert!(discarded(Discard::SwitchOff) > before, "counted");
    assert!(
        crate::subtitle_source::read_manifest(&crate::subtitle_source::file_dir(&root, file.id))
            .await
            .is_none(),
        "nothing was published"
    );
}

/// PR 3: the analysis row of a pass that rides along says how many PGS
/// tracks it keeps and what it has written.
#[tokio::test]
async fn an_analysis_row_carries_its_ride_along() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = tempfile::tempdir().expect("artwork");
    let jobs = manager(store.clone(), artwork.path());
    let _guard = jobs.start_analysis_progress(
        ("job-ride", "node-a"),
        7,
        "fragment_index",
        "fragment_index",
        1_000,
        60_000,
    );
    let row = |jobs: &JobManager| {
        jobs.analysis_progress_snapshot()
            .into_iter()
            .find(|row| row.job_id == "job-ride")
            .expect("row")
    };
    assert_eq!(
        (row(&jobs).pgs_tracks, row(&jobs).pgs_bytes_written),
        (0, 0)
    );
    jobs.update_analysis_ride_along("job-ride", "node-a", 2, 18_866);
    assert_eq!(
        (row(&jobs).pgs_tracks, row(&jobs).pgs_bytes_written),
        (2, 18_866)
    );
    // A peer that predates the fields still parses, as not riding.
    let mut value = serde_json::to_value(row(&jobs)).expect("json");
    value.as_object_mut().expect("object").remove("pgs_tracks");
    value.as_object_mut().expect("object").remove("text_tracks");
    value
        .as_object_mut()
        .expect("object")
        .remove("pgs_bytes_written");
    let parsed: AnalysisProgress = serde_json::from_value(value).expect("old row");
    assert_eq!(
        (
            parsed.pgs_tracks,
            parsed.text_tracks,
            parsed.pgs_bytes_written
        ),
        (0, 0, 0)
    );
}

#[tokio::test]
async fn analysis_hash_stop_signal_observes_foreground_playback() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = tempfile::tempdir().expect("artwork");
    let transcode_dir = tempfile::tempdir().expect("transcode");
    let jobs = manager(store.clone(), artwork.path());
    let transcode = Arc::new(TranscodeManager::new(
        store,
        transcode_dir.path().join("work"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));
    let lost = tokio_util::sync::CancellationToken::new();
    let waiter = {
        let jobs = Arc::clone(&jobs);
        let transcode = Arc::clone(&transcode);
        let lost = lost.clone();
        tokio::spawn(async move {
            jobs.wait_for_cluster_fragment_index_stop(
                &transcode,
                None,
                &lost,
                &AnalysisAttestationBudget::default(),
            )
            .await;
            lost.is_cancelled()
        })
    };
    tokio::task::yield_now().await;
    let _waiting_viewer = transcode.test_mark_live_waiting();
    let claim_was_lost = tokio::time::timeout(Duration::from_secs(2), waiter)
        .await
        .expect("foreground demand cancels the hash selector")
        .expect("wait task");
    assert!(
        !claim_was_lost,
        "foreground cancellation is a no-charge retry, not claim loss"
    );
}

/// Discovery order: the files a scan published come first, in the order the
/// fresh list gives them, then the backlog from its cursor -- each file once,
/// and only files a library still lists. A fresh entry carries the row to
/// settle; a fresh row no library lists comes back apart.
#[test]
fn fresh_files_go_before_the_backlog() {
    use plurx_core::store::fragment_index_fresh::FreshIndexFile;
    let paths = [1, 9, 17, 120, 5910]
        .into_iter()
        .map(|file_id| (file_id, PathBuf::from(format!("/{file_id}.mkv"))))
        .collect();
    let row = |file_id| FreshIndexFile {
        file_id,
        revision: 1,
    };
    let (listed, unlisted) = fresh_first(
        ordered_index_paths(paths, Some(17)),
        &[row(9), row(404), row(1), row(5910)],
    );
    let ordered: Vec<(i64, bool)> = listed
        .into_iter()
        .map(|(file_id, _, fresh)| (file_id, fresh.is_none()))
        .collect();
    assert_eq!(
        ordered,
        [
            (9, false),
            (1, false),
            (5910, false),
            (120, true),
            (17, true)
        ]
    );
    assert_eq!(unlisted, [row(404)]);
}

#[test]
fn the_vod_index_cursor_wraps_past_failed_low_ids() {
    let paths = [1, 9, 17, 120, 5910]
        .into_iter()
        .map(|file_id| (file_id, PathBuf::from(format!("/{file_id}.mkv"))))
        .collect();
    let ordered: Vec<i64> = ordered_index_paths(paths, Some(17))
        .into_iter()
        .map(|(file_id, _)| file_id)
        .collect();
    assert_eq!(ordered, [120, 5910, 1, 9, 17]);
}

#[test]
fn long_remuxes_receive_a_complete_pass_budget() {
    assert_eq!(
        index_file_budget(None, 0, None),
        Duration::from_secs(INDEX_FILE_BUDGET_FLOOR_SECS)
    );
    let steel = index_file_budget(Some(7_095_005), 0, None);
    assert!(steel >= Duration::from_secs(15 * 60));
    assert!(steel <= Duration::from_secs(INDEX_FILE_BUDGET_CEILING_SECS));
}

fn budget_exceeded(
    elapsed_ms: u64,
    covered_ms: i64,
    expected_ms: i64,
) -> plurx_core::segplan::FragmentIndexOutcome {
    plurx_core::segplan::FragmentIndexOutcome {
        source: plurx_core::segplan::SourceIdentity::new(1, 1, "argv"),
        refusal: plurx_core::segplan::IndexRefusal::Truncated { rows: 900 },
        reason: "exceeded the 1511s index budget".to_owned(),
        attempts: 1,
        next_attempt_at_ms: 0,
        updated_at_ms: 0,
        typed_code: Some(plurx_core::content_analysis::IndexFailureCode::IndexBudgetExceeded),
        typed_retryable: Some(true),
        retry_deadline_ms: 0,
        policy_revision: 1,
        terminal_reason: None,
        diagnostic: Some(plurx_core::content_analysis::IndexDiagnostic {
            version: 1,
            code: "index_budget_exceeded".to_owned(),
            retryable: true,
            claim_fence: 0,
            attempt: 1,
            selected_stream: None,
            expectation_provenance: None,
            covered_ms: Some(covered_ms),
            expected_ms: Some(expected_ms),
            container_ms: None,
            fragment_count: None,
            output_bytes: None,
            elapsed_ms: Some(elapsed_ms),
            budget_ms: Some(1_511_000),
            exit_category: Some("signal: 9 (SIGKILL)".to_owned()),
            stderr_tail: Vec::new(),
            recorded_at_ms: 0,
        }),
    }
}

/// a lab5 remux (79 GB, 197 min): killed by a 1511 s budget at 64% of
/// the film. Its retry is budgeted from that measured rate, past the old
/// 30-minute ceiling, instead of repeating the same kill.
#[test]
fn a_budget_failure_budgets_the_retry_from_the_rate_it_measured() {
    let film_ms = 11_820_000;
    let first = index_file_budget(Some(film_ms), 0, None);
    assert_eq!(first, Duration::from_secs(1_508));
    let previous = budget_exceeded(1_511_000, film_ms * 64 / 100, film_ms);
    let retry = index_file_budget(Some(film_ms), 0, Some(&previous));
    // 1511 s for 64% is 2361 s for the film; a quarter more, plus headroom.
    assert!(retry >= Duration::from_secs(2_966), "{retry:?}");
    assert!(retry > Duration::from_secs(INDEX_FILE_BUDGET_CEILING_SECS));
    // Only a budget failure says anything about the rate.
    let mut other = previous.clone();
    other.typed_code = Some(plurx_core::content_analysis::IndexFailureCode::IndexSourceIo);
    assert_eq!(index_file_budget(Some(film_ms), 0, Some(&other)), first);
    // A measurement that covered nothing gives no rate.
    let nothing = budget_exceeded(1_511_000, 0, film_ms);
    assert_eq!(index_file_budget(Some(film_ms), 0, Some(&nothing)), first);
    // And it is bounded, however slow the read was.
    let crawl = budget_exceeded(1_511_000, 1_000, film_ms);
    assert_eq!(
        index_file_budget(Some(film_ms), 0, Some(&crawl)),
        Duration::from_secs(INDEX_MEASURED_BUDGET_CEILING_SECS)
    );
}

/// A first attempt on a large, high-bitrate remux is budgeted from its size
/// too: 79 GB at the slowest planned read rate, not 197 minutes at 8x.
#[test]
fn a_first_attempt_on_a_large_remux_is_budgeted_from_its_size() {
    let remux = index_file_budget(Some(11_820_000), 79_000_000_000, None);
    assert!(remux >= Duration::from_secs(3_000), "{remux:?}");
    // A small file keeps the duration budget.
    assert_eq!(
        index_file_budget(Some(11_820_000), 4_000_000_000, None),
        Duration::from_secs(1_508)
    );
}

/// A node whose storage measures slower than the planned minimum budgets its
/// first attempt from what it measured, so the pass is not killed a third of
/// the way through and reread from byte 0.
#[test]
fn a_first_attempt_plans_for_the_read_rate_this_node_measured() {
    assert_eq!(
        planned_index_read_rate_from(0),
        INDEX_EXPECTED_MIN_READ_BYTES_PER_SEC
    );
    assert_eq!(planned_index_read_rate_from(8_000_000), 6_000_000);
    assert_eq!(
        planned_index_read_rate_from(200_000_000),
        INDEX_EXPECTED_MIN_READ_BYTES_PER_SEC
    );
    assert_eq!(
        planned_index_read_rate_from(1_000),
        INDEX_PLANNED_READ_FLOOR_BYTES_PER_SEC
    );
    // Cinema's remuxes: 79 GB at a measured 8 MB/s needs about 2.7 hours.
    let slow = index_file_budget_at(Some(11_820_000), 79_000_000_000, None, 6_000_000);
    assert_eq!(
        slow,
        Duration::from_secs(79_000_000_000_u64.div_ceil(6_000_000) + 30)
    );
    assert!(
        slow > index_file_budget_at(
            Some(11_820_000),
            79_000_000_000,
            None,
            INDEX_EXPECTED_MIN_READ_BYTES_PER_SEC
        )
    );
    // The six-hour ceiling still bounds a pathological rate.
    assert_eq!(
        index_file_budget_at(Some(11_820_000), 79_000_000_000, None, 1),
        Duration::from_secs(INDEX_MEASURED_BUDGET_CEILING_SECS)
    );
}

#[tokio::test]
async fn targeted_request_failures_queue_every_waiter_and_stay_bounded() {
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = crate::test_tempdir().expect("artwork");
    let media = crate::test_tempdir().expect("media");
    let jobs = manager(Arc::clone(&store), artwork.path());
    assert!(jobs
        .request_scan(scan_request_fixture("missing", 404))
        .await
        .is_err());
    assert!(
        jobs.scan_request("missing").await.is_none(),
        "rejected work has no acceptance receipt"
    );
    let library = store
        .create_library(&NewLibrary {
            name: "Durable".into(),
            kind: LibraryKind::Movies,
            paths: vec![media.path().to_path_buf()],
            anime: false,
        })
        .await
        .expect("library");
    for id in ["queued-1", "queued-2"] {
        assert!(jobs
            .request_scan(scan_request_fixture(id, library.id))
            .await
            .expect("durable admission")
            .is_none());
    }
    // Reconstruct the manager with no process-local request ring.
    let restarted = manager(store, artwork.path());
    for id in ["queued-1", "queued-2"] {
        assert_eq!(
            restarted
                .scan_request(id)
                .await
                .expect("survived restart")
                .status,
            "queued"
        );
    }
    drain_library(&restarted, library.id).await;
    for id in ["queued-1", "queued-2"] {
        let record = restarted.scan_request(id).await.expect("durable result");
        assert_eq!(record.status, "failed");
        assert!(record
            .error
            .expect("path error")
            .contains("not under any root"));
    }
}

#[tokio::test]
async fn same_path_waiters_all_finish_and_apply_their_own_ids() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let media = crate::test_tempdir().expect("media");
    let artwork = crate::test_tempdir().expect("artwork");
    let folder = media.path().join("Queued");
    std::fs::create_dir_all(&folder).expect("queued folder");
    std::fs::write(folder.join("clip.mp4"), b"not really video").expect("queued clip");
    let library = store
        .create_library(&NewLibrary {
            name: "Queued Home".to_owned(),
            kind: LibraryKind::Home,
            paths: vec![media.path().to_path_buf()],
            anime: false,
        })
        .await
        .expect("library");
    let jobs = manager(store.clone(), artwork.path());
    jobs.statuses.lock().await.insert(
        library.id,
        ScanStatus {
            running: true,
            ..Default::default()
        },
    );

    let first = ScanRequest {
        id: "same-path-first".to_owned(),
        library_id: library.id,
        path: folder.clone(),
        ids: None,
        book: None,
        correlation_id: None,
        source: Some("first".to_owned()),
    };
    let second = ScanRequest {
        id: "same-path-second".to_owned(),
        ids: Some(IdHints {
            tmdb: Some(4242),
            ..Default::default()
        }),
        source: Some("second".to_owned()),
        ..first.clone()
    };
    assert!(jobs
        .request_scan(first)
        .await
        .expect("queue first")
        .is_none());
    assert!(jobs
        .request_scan(second)
        .await
        .expect("queue second")
        .is_none());
    jobs.statuses.lock().await.remove(&library.id);
    drain_library(&jobs, library.id).await;

    for request_id in ["same-path-first", "same-path-second"] {
        assert_eq!(
            jobs.scan_request(request_id)
                .await
                .expect("terminal waiter")
                .status,
            "done",
            "every same-path waiter must reach a terminal state"
        );
    }
    let (counts, _) = jobs.metrics().snapshot();
    assert_eq!(
        counts
            .into_iter()
            .find(|(trigger, _)| *trigger == "targeted")
            .map(|(_, count)| count),
        Some(1),
        "same-path waiters share one physical scan/enrichment pass"
    );
    let second = jobs
        .scan_request("same-path-second")
        .await
        .expect("second waiter record");
    let item_id = second
        .items
        .expect("second waiter placed items")
        .first()
        .expect("placed item")
        .item_id;
    assert_eq!(
        store
            .get_item(item_id)
            .await
            .expect("item lookup")
            .expect("placed item")
            .tmdb_id,
        Some(4242),
        "the later waiter's caller-specific ids must not be discarded"
    );
}

#[tokio::test]
async fn scan_identity_queued_target_keeps_full_scan_directory_owner() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let media = crate::test_tempdir().expect("media");
    let artwork = crate::test_tempdir().expect("artwork");
    let season_one = media.path().join("Signal House/Season 1");
    std::fs::create_dir_all(&season_one).expect("season one");
    std::fs::write(season_one.join("Signal House S01E01.mkv"), b"video").expect("episode one");
    let library = store
        .create_library(&NewLibrary {
            name: "Shows".into(),
            kind: LibraryKind::Shows,
            paths: vec![media.path().to_path_buf()],
            anime: false,
        })
        .await
        .expect("library");
    scan::scan_library(store.as_ref(), &library)
        .await
        .expect("full scan");
    let original = store
        .find_show(library.id, "Signal House", None)
        .await
        .expect("show lookup")
        .expect("show");
    store
        .update_item_fields(
            original.id,
            &ItemEdit {
                title: Some("Signal House (North)".into()),
                ..ItemEdit::default()
            },
        )
        .await
        .expect("provider-style rename");

    let season_two = media.path().join("Signal House/Season 2");
    std::fs::create_dir_all(&season_two).expect("season two");
    std::fs::write(season_two.join("Signal House S02E01.mkv"), b"video").expect("episode two");
    let jobs = manager(store.clone(), artwork.path());
    jobs.statuses.lock().await.insert(
        library.id,
        ScanStatus {
            running: true,
            ..Default::default()
        },
    );
    assert!(jobs
        .request_scan(ScanRequest {
            id: "scan-identity-queued".into(),
            library_id: library.id,
            path: season_two,
            ids: None,
            book: None,
            correlation_id: Some("scan-identity".into()),
            source: Some("fixture".into()),
        })
        .await
        .expect("queue request")
        .is_none());
    jobs.statuses.lock().await.remove(&library.id);
    drain_library(&jobs, library.id).await;

    let request = jobs
        .scan_request("scan-identity-queued")
        .await
        .expect("request record");
    assert_eq!(request.status, "done");
    let episode_id = request
        .items
        .expect("placed items")
        .first()
        .expect("placed episode")
        .item_id;
    let episode = store
        .get_item(episode_id)
        .await
        .expect("episode lookup")
        .expect("episode");
    let season = store
        .get_item(episode.parent_id.expect("season id"))
        .await
        .expect("season lookup")
        .expect("season");
    assert_eq!(season.parent_id, Some(original.id));
    assert_eq!(
        store
            .get_item_children(original.id)
            .await
            .expect("seasons")
            .len(),
        2,
        "the queued target must extend the full-scan show rather than split it"
    );
}

#[tokio::test]
async fn scan_identity_hint_routes_only_series_id_and_surfaces_conflict() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = crate::test_tempdir().expect("artwork");
    let library = store
        .create_library(&NewLibrary {
            name: "Hint Shows".into(),
            kind: LibraryKind::Shows,
            paths: vec![],
            anime: false,
        })
        .await
        .expect("library");
    let show = store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Show,
            parent_id: None,
            title: "Hint Show".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("show");
    let season = store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Season,
            parent_id: Some(show),
            title: "Season 1".into(),
            year: None,
            season_number: Some(1),
            episode_number: None,
        })
        .await
        .expect("season");
    let episode = store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Episode,
            parent_id: Some(season),
            title: "Episode 1".into(),
            year: None,
            season_number: Some(1),
            episode_number: Some(1),
        })
        .await
        .expect("episode");
    let jobs = manager(store.clone(), artwork.path());
    let publisher = PublicationStore::unfenced(store.as_ref());
    let placed = vec![
        PlacedFile {
            item_id: episode,
            file_id: 1,
            path: "/fixture/one.mkv".into(),
        },
        PlacedFile {
            item_id: episode,
            file_id: 2,
            path: "/fixture/two.mkv".into(),
        },
    ];
    let request = |series_tmdb, tmdb| ScanRequest {
        id: "hint-routing".into(),
        library_id: library.id,
        path: PathBuf::from("/fixture"),
        ids: Some(IdHints {
            tmdb,
            series_tmdb,
            episodeish: true,
            ..Default::default()
        }),
        book: None,
        correlation_id: Some("hint-routing".into()),
        source: Some("fixture".into()),
    };

    assert!(jobs
        .apply_ids(&request(None, Some(9001)), &placed, &publisher)
        .await
        .is_empty());
    assert_eq!(
        store
            .get_item(show)
            .await
            .expect("show")
            .expect("show")
            .tmdb_id,
        None,
        "an episode TMDB id is never reinterpreted as a series id"
    );
    assert!(jobs
        .apply_ids(&request(Some(42), Some(9001)), &placed, &publisher)
        .await
        .is_empty());
    assert_eq!(
        store
            .get_item(show)
            .await
            .expect("show")
            .expect("show")
            .tmdb_id,
        Some(42)
    );
    let problems = jobs
        .apply_ids(&request(Some(43), None), &placed, &publisher)
        .await;
    assert_eq!(
        problems.len(),
        1,
        "duplicate files report one show conflict"
    );
    assert!(problems[0].contains("43") && problems[0].contains("42"));
    assert_eq!(
        store
            .get_item(show)
            .await
            .expect("show")
            .expect("show")
            .tmdb_id,
        Some(42),
        "the known provider id wins"
    );
}

#[tokio::test]
async fn scan_identity_season_pack_import_applies_its_series_id() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let media = crate::test_tempdir().expect("media");
    let artwork = crate::test_tempdir().expect("artwork");
    let season = media.path().join("Beacon Field/Season 1");
    std::fs::create_dir_all(&season).expect("season");
    for name in ["Beacon Field S01E01.mkv", "Alias S01E02.mkv"] {
        std::fs::write(season.join(name), b"video").expect("episode");
    }
    let library = store
        .create_library(&NewLibrary {
            name: "Shows".into(),
            kind: LibraryKind::Shows,
            paths: vec![media.path().to_path_buf()],
            anime: false,
        })
        .await
        .expect("library");
    let jobs = manager(store.clone(), artwork.path());
    let scan = completed_scan(
        &jobs,
        ScanRequest {
            id: "scan-identity-season-pack".into(),
            library_id: library.id,
            path: season,
            ids: Some(IdHints {
                series_tmdb: Some(42),
                episodeish: true,
                ..Default::default()
            }),
            book: None,
            correlation_id: None,
            source: Some("fixture".into()),
        },
    )
    .await
    .expect("targeted scan")
    .expect("ran immediately");
    assert_eq!(scan.items.len(), 2);
    let show = store
        .find_show(library.id, "Beacon Field", None)
        .await
        .expect("show lookup")
        .expect("show");
    assert_eq!(show.tmdb_id, Some(42));
}

#[tokio::test]
async fn scan_identity_hint_conflict_keeps_targeted_scan_playable_and_visible() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let media = crate::test_tempdir().expect("media");
    let artwork = crate::test_tempdir().expect("artwork");
    let season_one = media.path().join("Beacon Field/Season 1");
    std::fs::create_dir_all(&season_one).expect("season one");
    std::fs::write(season_one.join("Beacon Field S01E01.mkv"), b"video").expect("episode one");
    let library = store
        .create_library(&NewLibrary {
            name: "Shows".into(),
            kind: LibraryKind::Shows,
            paths: vec![media.path().to_path_buf()],
            anime: false,
        })
        .await
        .expect("library");
    scan::scan_library(store.as_ref(), &library)
        .await
        .expect("initial scan");
    let show = store
        .find_show(library.id, "Beacon Field", None)
        .await
        .expect("show lookup")
        .expect("show");
    store
        .apply_series_tmdb_hint(library.id, show.id, 42)
        .await
        .expect("seed show id");
    let season_two = media.path().join("Beacon Field/Season 2");
    std::fs::create_dir_all(&season_two).expect("season two");
    std::fs::write(season_two.join("Beacon Field S02E01.mkv"), b"video").expect("episode two");
    let jobs = manager(store.clone(), artwork.path());
    let scan = completed_scan(
        &jobs,
        ScanRequest {
            id: "scan-identity-hint-conflict".into(),
            library_id: library.id,
            path: season_two,
            ids: Some(IdHints {
                series_tmdb: Some(43),
                episodeish: true,
                ..Default::default()
            }),
            book: None,
            correlation_id: Some("hint-conflict".into()),
            source: Some("fixture".into()),
        },
    )
    .await
    .expect("targeted scan")
    .expect("ran immediately");

    assert_eq!(
        scan.items.len(),
        1,
        "the conflicting import remains playable"
    );
    assert!(scan.report.problems.iter().any(|problem| {
        problem.contains("43") && problem.contains("42") && problem.contains(&show.id.to_string())
    }));
    let episode = store
        .get_item(scan.items[0].item_id)
        .await
        .expect("episode read")
        .expect("episode");
    let season = store
        .get_item(episode.parent_id.expect("season id"))
        .await
        .expect("season read")
        .expect("season");
    let owner = store
        .get_item(season.parent_id.expect("show id"))
        .await
        .expect("owner read")
        .expect("show");
    assert_ne!(
        owner.id, show.id,
        "a conflicting series cannot attach to the previous show"
    );
    assert_eq!(owner.tmdb_id, Some(43));
    assert_eq!(
        store
            .get_item(show.id)
            .await
            .expect("show")
            .expect("show")
            .tmdb_id,
        Some(42)
    );
}

#[tokio::test]
async fn scan_identity_hint_coalesced_order_keeps_first_series_id() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let media = crate::test_tempdir().expect("media");
    let artwork = crate::test_tempdir().expect("artwork");
    let season = media.path().join("Ordered Signals/Season 1");
    std::fs::create_dir_all(&season).expect("season");
    std::fs::write(season.join("Ordered Signals S01E01.mkv"), b"video").expect("episode");
    let library = store
        .create_library(&NewLibrary {
            name: "Shows".into(),
            kind: LibraryKind::Shows,
            paths: vec![media.path().to_path_buf()],
            anime: false,
        })
        .await
        .expect("library");
    let jobs = manager(store.clone(), artwork.path());
    jobs.statuses.lock().await.insert(
        library.id,
        ScanStatus {
            running: true,
            ..Default::default()
        },
    );
    for (id, series_tmdb) in [("ordered-first", 42), ("ordered-second", 43)] {
        assert!(jobs
            .request_scan(ScanRequest {
                id: id.into(),
                library_id: library.id,
                path: season.clone(),
                ids: Some(IdHints {
                    series_tmdb: Some(series_tmdb),
                    episodeish: true,
                    ..Default::default()
                }),
                book: None,
                correlation_id: Some(id.into()),
                source: Some("fixture".into()),
            })
            .await
            .expect("queue waiter")
            .is_none());
    }
    jobs.statuses.lock().await.remove(&library.id);
    drain_library(&jobs, library.id).await;

    let second = jobs
        .scan_request("ordered-second")
        .await
        .expect("second record");
    assert_eq!(second.status, "done");
    assert!(second
        .report
        .as_ref()
        .expect("scan report")
        .problems
        .iter()
        .any(|problem| problem.contains("43") && problem.contains("42")));
    let episode_id = second
        .items
        .expect("placed items")
        .first()
        .expect("episode")
        .item_id;
    let episode = store
        .get_item(episode_id)
        .await
        .expect("episode")
        .expect("episode");
    let season_item = store
        .get_item(episode.parent_id.expect("season"))
        .await
        .expect("season")
        .expect("season");
    let show = store
        .get_item(season_item.parent_id.expect("show"))
        .await
        .expect("show")
        .expect("show");
    assert_eq!(show.tmdb_id, Some(42));
}

#[tokio::test]
async fn targeted_waiter_queue_is_bounded_and_overflow_is_terminal() {
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = crate::test_tempdir().expect("artwork");
    let media = crate::test_tempdir().expect("media");
    let library = store
        .create_library(&NewLibrary {
            name: "Bounded".into(),
            kind: LibraryKind::Movies,
            paths: vec![media.path().to_path_buf()],
            anime: false,
        })
        .await
        .expect("library");
    let jobs = manager(store.clone(), artwork.path());
    for index in 0..MAX_PENDING_PER_LIBRARY {
        assert!(jobs
            .request_scan(scan_request_fixture(format!("bounded-{index}"), library.id))
            .await
            .expect("within bound")
            .is_none());
    }
    let error = jobs
        .request_scan(scan_request_fixture("bounded-overflow", library.id))
        .await
        .expect_err("overflow explicit");
    assert!(error.to_string().contains("QueueFull"));
    assert!(
        matches!(error, TargetError::Refused(_)),
        "a full queue is a refusal the caller retries, not a storage failure: {error}"
    );
    assert!(
        jobs.scan_request("bounded-overflow").await.is_none(),
        "rejection must not claim durable acceptance"
    );
    let rows = store
        .library_work_requests(
            plurx_core::store::background_jobs_library::LibraryWorkQuery {
                limit: MAX_PENDING_PER_LIBRARY,
                pending_only: true,
                ..Default::default()
            },
        )
        .await
        .expect("durable pending requests");
    assert_eq!(rows.len(), MAX_PENDING_PER_LIBRARY);
}

/// Two nodes' job managers over one Store: the recordings sweep's production
/// entry point leaves one request, where an ordinary targeted request from
/// each would leave two.
#[tokio::test]
async fn a_recording_offered_by_two_nodes_is_one_request() {
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = crate::test_tempdir().expect("artwork");
    let media = crate::test_tempdir().expect("media");
    let library = store
        .create_library(&NewLibrary {
            name: "Recordings".into(),
            kind: LibraryKind::Recordings,
            paths: vec![media.path().to_path_buf()],
            anime: false,
        })
        .await
        .expect("library");
    let path = media.path().join("programme.ts");
    for _sweep in 0..2 {
        for node in ["node-a", "node-b"] {
            manager(store.clone(), artwork.path())
                .offer_recording(library.id, path.clone(), Duration::from_secs(60))
                .await
                .unwrap_or_else(|error| panic!("{node}: {error}"));
        }
    }
    let rows = store
        .library_work_requests(
            plurx_core::store::background_jobs_library::LibraryWorkQuery {
                limit: MAX_PENDING_PER_LIBRARY,
                pending_only: true,
                ..Default::default()
            },
        )
        .await
        .expect("durable pending requests");
    assert_eq!(rows.len(), 1);
}

#[tokio::test]
async fn refresh_of_a_missing_library_finishes_with_an_error() {
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = crate::test_tempdir().expect("artwork");
    let jobs = manager(store, artwork.path());
    assert!(!jobs.trigger_refresh_as(999, ScanTrigger::Scheduled).await);
    assert!(
        jobs.scan_requests().await.is_empty(),
        "missing library was never accepted"
    );
}

#[tokio::test(start_paused = true)]
async fn startup_scan_is_opt_in_and_runs_each_library_after_settling() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let media = crate::test_tempdir().expect("media");
    let artwork = crate::test_tempdir().expect("artwork");
    let library = store
        .create_library(&NewLibrary {
            name: "Movies".into(),
            kind: LibraryKind::Movies,
            paths: vec![media.path().to_path_buf()],
            anime: false,
        })
        .await
        .expect("library");
    let jobs = manager(store.clone(), artwork.path());

    jobs.scan_on_startup().await;
    assert!(
        jobs.all_statuses().await.is_empty(),
        "startup scan is opt in"
    );

    store
        .put_setting(keys::JOB_SCAN_ON_STARTUP, "1")
        .await
        .expect("enable startup scan");
    let startup = tokio::spawn({
        let jobs = Arc::clone(&jobs);
        async move { jobs.scan_on_startup().await }
    });
    tokio::task::yield_now().await;
    tokio::time::advance(std::time::Duration::from_secs(30)).await;
    startup.await.expect("startup task");

    tokio::time::resume();
    drain_library(&jobs, library.id).await;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if jobs
                .all_statuses()
                .await
                .get(&library.id)
                .is_some_and(|status| !status.running)
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("startup scan finished");
    let status = jobs
        .all_statuses()
        .await
        .remove(&library.id)
        .expect("startup scan status");
    assert!(!status.running);
    assert!(status.last_scan.is_some());
    let (counts, _) = jobs.metrics().snapshot();
    assert_eq!(
        counts
            .into_iter()
            .find(|(trigger, _)| *trigger == "startup")
            .map(|(_, count)| count),
        Some(1)
    );
}

#[tokio::test]
async fn schedule_loop_dispatches_a_due_library_scan() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let media = crate::test_tempdir().expect("media");
    let artwork = crate::test_tempdir().expect("artwork");
    let transcode = crate::test_tempdir().expect("transcode");
    let library = store
        .create_library(&NewLibrary {
            name: "Movies".into(),
            kind: LibraryKind::Movies,
            paths: vec![media.path().to_path_buf()],
            anime: false,
        })
        .await
        .expect("library");
    store
        .set_library_schedule(library.id, 1, 0)
        .await
        .expect("schedule scan");
    let jobs = manager(store.clone(), artwork.path());
    let transcode = Arc::new(TranscodeManager::new(
        store.clone(),
        transcode.path().join("work"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));

    let scheduler = tokio::spawn(Arc::clone(&jobs).schedule_loop(Arc::clone(&transcode)));
    tokio::time::timeout(Duration::from_secs(30), async {
        while jobs.scan_requests().await.is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("scheduler durably admitted scan");
    assert!(jobs.work_library_queue(&transcode, Some(library.id)).await);
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            if jobs
                .all_statuses()
                .await
                .get(&library.id)
                .is_some_and(|status| !status.running)
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("scheduled scan finished");
    scheduler.abort();
    assert!(scheduler
        .await
        .expect_err("scheduler keeps ticking")
        .is_cancelled());

    let status = jobs
        .all_statuses()
        .await
        .remove(&library.id)
        .expect("scheduled scan status");
    assert!(status.last_scan.is_some());
    assert!(status.error.is_none());
    let (counts, _) = jobs.metrics().snapshot();
    assert_eq!(
        counts
            .into_iter()
            .find(|(trigger, _)| *trigger == "scheduled")
            .map(|(_, count)| count),
        Some(1)
    );
}

#[tokio::test]
async fn due_jobs_dispatches_a_scheduled_metadata_refresh() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let media = crate::test_tempdir().expect("media");
    let artwork = crate::test_tempdir().expect("artwork");
    let transcode = crate::test_tempdir().expect("transcode");
    let library = store
        .create_library(&NewLibrary {
            name: "Movies".into(),
            kind: LibraryKind::Movies,
            paths: vec![media.path().to_path_buf()],
            anime: false,
        })
        .await
        .expect("library");
    store
        .set_library_schedule(library.id, 0, 1)
        .await
        .expect("schedule refresh");
    let jobs = manager(store.clone(), artwork.path());
    let transcode = Arc::new(TranscodeManager::new(
        store.clone(),
        transcode.path().join("work"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));

    jobs.run_due_jobs(&transcode).await.expect("scheduler tick");
    assert!(jobs.work_library_queue(&transcode, Some(library.id)).await);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            if jobs
                .all_statuses()
                .await
                .get(&library.id)
                .is_some_and(|status| !status.running)
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("scheduled refresh finished");

    let refreshed = store
        .get_library(library.id)
        .await
        .expect("read library")
        .expect("library remains");
    assert!(refreshed.last_refresh_at.is_some());
    let status = jobs
        .all_statuses()
        .await
        .remove(&library.id)
        .expect("scheduled refresh status");
    assert!(status.last_scan.is_some());
    assert!(status.error.is_none());
    let (counts, _) = jobs.metrics().snapshot();
    assert_eq!(
        counts
            .into_iter()
            .find(|(trigger, _)| *trigger == "scheduled")
            .map(|(_, count)| count),
        Some(1)
    );
}

#[tokio::test]
async fn refreshing_missing_item_artwork_is_an_empty_success() {
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = crate::test_tempdir().expect("artwork");
    let jobs = manager(store, artwork.path());

    let outcome = jobs
        .refresh_item_artwork(i64::MAX)
        .await
        .expect("missing item is not a store failure");
    assert!(outcome.enrich.is_none());
    assert!(outcome.local_art.is_none());
}

/// The bug this whole change exists for, in one test.
///
/// Curator POSTs `/api/v1/scan` the moment an import finishes and waits for
/// the answer. Before this, the handler placed the row and stopped — no
/// enrichment, no artwork — and the item sat with a blank card until
/// somebody pressed Scan on the whole library. A home library is the
/// provider-free way to prove it: its enrichment adopts the picture
/// already sitting next to the file, so the assertion is about *whether
/// enrichment ran at all*, not about anyone's network.
#[tokio::test]
async fn a_targeted_scan_enriches_what_it_placed() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let media = crate::test_tempdir().expect("media");
    let artwork = crate::test_tempdir().expect("artwork");
    std::fs::create_dir_all(media.path().join("Holiday")).expect("mkdir");
    std::fs::write(media.path().join("Holiday/clip.mp4"), b"not really video").expect("clip");
    std::fs::write(media.path().join("Holiday/clip-thumb.jpg"), b"jpeg-ish").expect("thumb");

    let lib = store
        .create_library(&NewLibrary {
            name: "Home".into(),
            kind: LibraryKind::Home,
            paths: vec![media.path().to_path_buf()],
            anime: false,
        })
        .await
        .expect("lib");

    let jobs = manager(store.clone(), artwork.path());
    let scan = completed_scan(
        &jobs,
        ScanRequest {
            id: "req-1".into(),
            library_id: lib.id,
            path: media.path().join("Holiday"),
            ids: None,
            book: None,
            correlation_id: None,
            source: Some("monarr".into()),
        },
    )
    .await
    .expect("scan ran")
    .expect("not queued");
    assert_eq!(scan.items.len(), 1, "the clip was placed");

    let clip = store
        .get_item(scan.items[0].item_id)
        .await
        .expect("get")
        .expect("item");
    assert!(
        clip.poster_path.is_some(),
        "a peer-ingested item must come out of the targeted scan with \
             artwork; before the fix this was None and stayed None"
    );

    // And the folder above it inherited that poster — which only happens
    // if the ancestors were enriched too, not just the placed row.
    let folder = store
        .get_item(clip.parent_id.expect("parent"))
        .await
        .expect("get")
        .expect("folder");
    assert_eq!(folder.kind, ItemKind::Folder);
    assert!(folder.poster_path.is_some());
}

/// A show can be old while the episode is brand new. The show row is the
/// gateway to TMDB's season endpoint, so treating its earlier enrichment
/// stamp as a reason to skip it strands the new season and episode with
/// blank cards. This is the shape seen in the live library: movies from
/// the same import window had posters, episodes under known shows did not.
#[tokio::test]
async fn a_targeted_scan_enriches_new_children_of_an_existing_show() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let media = crate::test_tempdir().expect("media");
    let artwork = crate::test_tempdir().expect("artwork");
    let show = media.path().join("Severance (2022)");
    let season_one = show.join("Season 01");
    std::fs::create_dir_all(&season_one).expect("mkdir s1");
    std::fs::write(season_one.join("Severance.S01E01.mkv"), b"video").expect("episode 1");

    let lib = store
        .create_library(&NewLibrary {
            name: "TV".into(),
            kind: LibraryKind::Shows,
            paths: vec![media.path().to_path_buf()],
            anime: false,
        })
        .await
        .expect("lib");
    store
        .put_setting(keys::TMDB_API_KEY, "test-key")
        .await
        .expect("key");

    let show_hits = Arc::new(AtomicUsize::new(0));
    let season_one_hits = Arc::new(AtomicUsize::new(0));
    let base = serve(targeted_show_tmdb(
        Arc::clone(&show_hits),
        Arc::clone(&season_one_hits),
        Some("/season-1.jpg"),
    ))
    .await;
    let jobs = manager_with_tmdb(store.clone(), artwork.path(), &base);
    let ids = Some(IdHints {
        series_tmdb: Some(42),
        episodeish: true,
        ..Default::default()
    });

    let first = completed_scan(
        &jobs,
        ScanRequest {
            id: "s1".into(),
            library_id: lib.id,
            path: season_one,
            ids: ids.clone(),
            book: None,
            correlation_id: None,
            source: Some("monarr".into()),
        },
    )
    .await
    .expect("first scan")
    .expect("first ran");
    let first_episode = store
        .get_item(first.items[0].item_id)
        .await
        .expect("get first")
        .expect("first episode");
    assert!(first_episode.poster_path.is_some(), "initial episode art");
    let first_season = store
        .get_item(first_episode.parent_id.expect("first season"))
        .await
        .expect("get first season")
        .expect("first season");
    let first_show = store
        .get_item(first_season.parent_id.expect("first show"))
        .await
        .expect("get first show")
        .expect("first show");
    assert!(first_show.poster_path.is_some(), "initial show poster");
    assert!(first_show.backdrop_path.is_some(), "initial show backdrop");

    // The show is now metadata-stamped. A later notification for a new
    // season must still walk through it to hydrate the newly placed rows.
    let season_two = show.join("Season 02");
    std::fs::create_dir_all(&season_two).expect("mkdir s2");
    std::fs::write(season_two.join("Severance.S02E01.mkv"), b"video").expect("episode 2");
    let second = completed_scan(
        &jobs,
        ScanRequest {
            id: "s2".into(),
            library_id: lib.id,
            path: season_two,
            ids,
            book: None,
            correlation_id: None,
            source: Some("monarr".into()),
        },
    )
    .await
    .expect("second scan")
    .expect("second ran");
    let second_episode = store
        .get_item(second.items[0].item_id)
        .await
        .expect("get second")
        .expect("second episode");
    assert!(
        second_episode.poster_path.is_some(),
        "a new episode under an existing show must leave the notification path with artwork"
    );
    let second_season = store
        .get_item(second_episode.parent_id.expect("season"))
        .await
        .expect("get season")
        .expect("second season");
    assert!(second_season.poster_path.is_some(), "new season poster");
    assert_eq!(
        season_one_hits.load(Ordering::SeqCst),
        1,
        "the targeted retry must not re-download every existing season"
    );
    assert_eq!(
        show_hits.load(Ordering::SeqCst),
        1,
        "the second import routes through the known show id without re-fetching the show"
    );
}

/// `scan_path` hands back the rows that own the *files* — episodes, not
/// shows. Enriching those ids alone would enrich nothing, because a show
/// is what the provider is asked about.
#[tokio::test]
async fn enrich_targets_walks_up_to_the_show() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = crate::test_tempdir().expect("artwork");
    let lib = store
        .create_library(&NewLibrary {
            name: "Shows".into(),
            kind: LibraryKind::Shows,
            paths: vec![],
            anime: false,
        })
        .await
        .expect("lib");
    let new = |kind: ItemKind, parent: Option<i64>, title: &str| {
        let store = store.clone();
        let item = NewItem {
            library_id: lib.id,
            kind,
            parent_id: parent,
            title: title.into(),
            year: None,
            season_number: None,
            episode_number: None,
        };
        async move { store.insert_item(&item).await.expect("insert") }
    };
    let show = new(ItemKind::Show, None, "Severance").await;
    let season = new(ItemKind::Season, Some(show), "S1").await;
    let episode = new(ItemKind::Episode, Some(season), "E1").await;

    let jobs = manager(store.clone(), artwork.path());
    let targets = jobs.enrich_targets(&[episode]).await;
    assert!(targets.contains(&show), "the identity lives on the show");
    assert!(targets.contains(&season));
    assert!(targets.contains(&episode));

    // Two episodes of the same show contribute the show once, not twice —
    // a season import must not enrich the show ten times over.
    let episode2 = new(ItemKind::Episode, Some(season), "E2").await;
    let targets = jobs.enrich_targets(&[episode, episode2]).await;
    assert_eq!(targets.iter().filter(|id| **id == show).count(), 1);

    // A full 16-step walk that lands on a row seen by a later start still
    // has not proved that row's parent was visited. The later start must
    // continue walking rather than treating output deduplication as a
    // traversal cutoff.
    let mut chain = vec![show];
    for depth in 1..=16 {
        let parent = *chain.last().expect("parent");
        chain.push(new(ItemKind::Folder, Some(parent), &format!("F{depth}")).await);
    }
    let deepest = *chain.last().expect("deepest");
    let first_ancestor = chain[1];
    let targets = jobs.enrich_targets(&[deepest, first_ancestor]).await;
    assert!(
        targets.contains(&show),
        "a later start must finish a depth-capped ancestor walk"
    );
}

/// The sweep with nothing to sweep must not invent work — and must not
/// need a provider key to say so.
#[tokio::test]
async fn the_artwork_sweep_is_a_no_op_on_a_healthy_library() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = crate::test_tempdir().expect("artwork");
    let jobs = manager(store.clone(), artwork.path());
    assert_eq!(jobs.sweep_artwork().await.expect("sweep"), 0);
}

/// A library enriched before title logos existed gains them from the scheduled
/// artwork pass alone, and each title is asked about once, whether or not it
/// has a logo.
#[tokio::test]
async fn the_artwork_pass_gives_an_enriched_library_its_title_logos() {
    use axum::routing::get;
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = crate::test_tempdir().expect("artwork");
    let library = store
        .create_library(&NewLibrary {
            name: "Movies".into(),
            kind: LibraryKind::Movies,
            paths: vec!["/movies".into()],
            anime: false,
        })
        .await
        .expect("library");
    let mut movies = Vec::new();
    for tmdb_id in [7_i64, 8] {
        let movie = store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: format!("Movie {tmdb_id}"),
                year: Some(2026),
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("movie");
        store
            .apply_metadata(
                movie,
                &MetadataPatch {
                    tmdb_id: Some(tmdb_id),
                    poster_path: Some(format!("{movie}-poster.jpg")),
                    backdrop_path: Some(format!("{movie}-backdrop.jpg")),
                    enriched: true,
                    ..Default::default()
                },
            )
            .await
            .expect("enriched");
        movies.push(movie);
    }
    let requests = Arc::new(AtomicUsize::new(0));
    let log = Arc::clone(&requests);
    let images = |logos: serde_json::Value| {
        get(move || async move { axum::Json(serde_json::json!({ "logos": logos })) })
    };
    let app = axum::Router::new()
        .route(
            "/movie/7/images",
            images(serde_json::json!([{ "file_path": "/seven.png", "iso_639_1": "en" }])),
        )
        .route("/movie/8/images", images(serde_json::json!([])))
        .route(
            "/original/seven.png",
            get(|| async { b"\x89PNG\r\n\x1a\nseven".to_vec() }),
        )
        .layer(axum::middleware::from_fn(
            move |request: axum::extract::Request, next: axum::middleware::Next| {
                log.fetch_add(1, Ordering::SeqCst);
                next.run(request)
            },
        ));
    let base = serve(app).await;
    let jobs = manager_with_tmdb(store.clone(), artwork.path(), &base);
    store
        .put_setting(keys::TMDB_API_KEY, "test-key")
        .await
        .expect("fixture key");

    Arc::clone(&jobs).artwork_retry_pass().await;

    let logo = store
        .title_logo(movies[0])
        .await
        .expect("read")
        .expect("logo");
    assert!(artwork.path().join(&logo).is_file());
    assert_eq!(store.title_logo(movies[1]).await.expect("read"), None);
    assert_eq!(requests.load(Ordering::SeqCst), 3);

    Arc::clone(&jobs).title_logo_pass().await;
    assert_eq!(requests.load(Ordering::SeqCst), 3, "nothing is asked twice");
}

/// Fix Match and Refresh artwork need the artwork lease, so a logo pass must
/// not hold it; and a match changed under the pass keeps nothing of the old.
#[tokio::test]
async fn a_title_logo_pass_leaves_the_artwork_lease_free_and_yields_to_a_new_match() {
    use axum::routing::get;
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = crate::test_tempdir().expect("artwork");
    let library = store
        .create_library(&NewLibrary {
            name: "Movies".into(),
            kind: LibraryKind::Movies,
            paths: vec!["/movies".into()],
            anime: false,
        })
        .await
        .expect("library");
    let movie = store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Movie".into(),
            year: Some(2026),
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("movie");
    let matched = |tmdb_id: i64| MetadataPatch {
        tmdb_id: Some(tmdb_id),
        enriched: true,
        ..Default::default()
    };
    store
        .apply_metadata(movie, &matched(7))
        .await
        .expect("first match");
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let (reached, held) = (Arc::clone(&entered), Arc::clone(&release));
    let app = axum::Router::new()
        .route(
            "/movie/7/images",
            get(|| async {
                axum::Json(serde_json::json!({
                    "logos": [{ "file_path": "/seven.png", "iso_639_1": "en" }]
                }))
            }),
        )
        .route(
            "/original/seven.png",
            get(move || async move {
                reached.notify_one();
                held.notified().await;
                b"\x89PNG\r\n\x1a\nseven".to_vec()
            }),
        );
    let base = serve(app).await;
    let jobs = manager_with_tmdb(store.clone(), artwork.path(), &base);
    store
        .put_setting(keys::TMDB_API_KEY, "test-key")
        .await
        .expect("fixture key");

    let pass = tokio::spawn(Arc::clone(&jobs).title_logo_pass());
    tokio::time::timeout(PROVIDER_LIVENESS, entered.notified())
        .await
        .expect("the logo is being downloaded");
    let lease = jobs
        .acquire_job("provider:artwork".to_owned())
        .await
        .expect("lease store")
        .expect("Fix Match can take the artwork lease");
    store
        .apply_metadata(movie, &matched(8))
        .await
        .expect("new match");
    let _ = lease.release().await;
    release.notify_one();
    tokio::time::timeout(PROVIDER_LIVENESS, pass)
        .await
        .expect("pass ends")
        .expect("pass");

    assert_eq!(store.title_logo(movie).await.expect("read"), None);
    let due = store.title_logo_candidates(now(), 10).await.expect("due");
    assert_eq!(due.len(), 1, "the new match is asked about next");
    assert_eq!(due[0].tmdb_id, 8);
}

/// The daemon owns the bound, not merely the store query. An inherited
/// backlog larger than one batch advances by exactly that batch and leaves
/// the tail due for the next scheduler tick.
#[tokio::test]
async fn the_artwork_sweep_claims_exactly_one_bounded_batch() {
    const EXTRA: usize = 7;
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = crate::test_tempdir().expect("artwork");
    let episodes = seeded_episode_backlog(&store, ARTWORK_RETRY_BATCH as usize + EXTRA).await;
    let season_hits = Arc::new(AtomicUsize::new(0));
    let base = serve(empty_season_tmdb(Arc::clone(&season_hits))).await;
    let jobs = manager_with_tmdb(store.clone(), artwork.path(), &base);

    assert_eq!(jobs.sweep_artwork().await.expect("sweep"), 0);
    let mut stamped = 0;
    for id in episodes {
        if store
            .get_item(id)
            .await
            .expect("get episode")
            .expect("episode")
            .artwork_attempted_at
            .is_some()
        {
            stamped += 1;
        }
    }
    assert_eq!(stamped, ARTWORK_RETRY_BATCH as usize);
    let due = store
        .items_missing_artwork(
            None,
            keys::ARTWORK_RETRY_BACKOFF_SECS,
            ARTWORK_RETRY_BATCH + EXTRA as i64,
        )
        .await
        .expect("remaining due");
    assert_eq!(
        due.len(),
        EXTRA,
        "the unclaimed tail remains immediately due"
    );
    assert_eq!(season_hits.load(Ordering::SeqCst), 1);
}

/// A zero backoff is an adversarial but supported setting for the store
/// query. Never-attempted rows must still all get one turn before an old
/// row is reclaimed from the head of a larger-than-batch backlog.
#[tokio::test]
async fn artwork_retry_fairness_drains_fresh_rows_before_reclaiming_any() {
    const EXTRA: usize = 7;
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = crate::test_tempdir().expect("artwork");
    let episodes = seeded_episode_backlog(&store, ARTWORK_RETRY_BATCH as usize + EXTRA).await;
    let season_hits = Arc::new(AtomicUsize::new(0));
    let base = serve(empty_season_tmdb(Arc::clone(&season_hits))).await;
    let jobs = manager_with_tmdb(store.clone(), artwork.path(), &base);

    let first = jobs
        .sweep_artwork_with_backoff(0)
        .await
        .expect("first pass");
    let second = jobs
        .sweep_artwork_with_backoff(0)
        .await
        .expect("second pass");
    assert_eq!(first.claimed_ids.len(), ARTWORK_RETRY_BATCH as usize);
    assert_eq!(second.claimed_ids.len(), EXTRA);
    let first_ids: HashSet<i64> = first.claimed_ids.into_iter().collect();
    assert!(
        second.claimed_ids.iter().all(|id| !first_ids.contains(id)),
        "no row is reclaimed before every never-attempted row is claimed"
    );
    let mut all = first_ids;
    all.extend(second.claimed_ids);
    assert_eq!(all.len(), episodes.len());
    assert_eq!(season_hits.load(Ordering::SeqCst), 2);
}

/// A missing key or a transient provider failure made no artwork attempt.
/// Neither may be laundered into the 24-hour "provider has no image"
/// backoff; the normal half-hour scheduler should get another chance.
#[tokio::test]
async fn artwork_retry_does_not_back_off_work_that_never_reached_a_provider_result() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = crate::test_tempdir().expect("artwork");
    let episode = seeded_episode_backlog(&store, 1).await[0];
    store
        .put_setting(keys::TMDB_API_KEY, "")
        .await
        .expect("remove key");
    let jobs = manager(store.clone(), artwork.path());
    assert_eq!(jobs.sweep_artwork().await.expect("missing-key pass"), 0);
    assert!(
        store
            .get_item(episode)
            .await
            .expect("get")
            .expect("episode")
            .artwork_attempted_at
            .is_none(),
        "skipping for a missing key is not an artwork attempt"
    );

    store
        .put_setting(keys::TMDB_API_KEY, "test-key")
        .await
        .expect("restore key");
    use axum::http::StatusCode;
    use axum::routing::get;
    let base = serve(axum::Router::new().route(
        "/tv/42/season/1",
        get(|| async { StatusCode::SERVICE_UNAVAILABLE }),
    ))
    .await;
    let jobs = manager_with_tmdb(store.clone(), artwork.path(), &base);
    assert_eq!(jobs.sweep_artwork().await.expect("transient pass"), 0);
    let episode = store
        .get_item(episode)
        .await
        .expect("get")
        .expect("episode");
    assert!(episode.artwork_attempted_at.is_none());
    assert!(episode.artwork_error.is_none());
    assert_eq!(
        store
            .items_missing_artwork(None, keys::ARTWORK_RETRY_BACKOFF_SECS, 100)
            .await
            .expect("still due")
            .len(),
        1,
        "a transient failure remains eligible for the next scheduler pass"
    );
}

/// The spawned entry point itself is single-flight. A second tick while a
/// provider request is blocked must return without issuing another pass.
#[tokio::test]
async fn artwork_retry_pass_is_single_flight() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = crate::test_tempdir().expect("artwork");
    seeded_episode_backlog(&store, 1).await;
    let hits = Arc::new(AtomicUsize::new(0));
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let base = serve(blocking_season_tmdb(
        Arc::clone(&hits),
        Arc::clone(&entered),
        Arc::clone(&release),
    ))
    .await;
    let jobs = manager_with_tmdb(store, artwork.path(), &base);

    let first = tokio::spawn(Arc::clone(&jobs).artwork_retry_pass());
    tokio::time::timeout(PROVIDER_LIVENESS, entered.notified())
        .await
        .expect("first pass reached provider");
    tokio::time::timeout(PROVIDER_LIVENESS, Arc::clone(&jobs).artwork_retry_pass())
        .await
        .expect("second pass returned");
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    release.notify_waiters();
    first.await.expect("first pass task");
    assert!(!jobs.retrying_artwork.load(Ordering::Relaxed));
}

/// Dispatching a slow artwork retry must not hold the scheduler loop. The
/// cleanup job comes after artwork in `due_jobs`, so its persisted stamp is
/// direct evidence that the tick continued while TMDB was still blocked.
#[tokio::test]
async fn due_jobs_continue_while_artwork_retry_is_in_flight() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = crate::test_tempdir().expect("artwork");
    let transcode_dir = crate::test_tempdir().expect("transcode");
    seeded_episode_backlog(&store, 1).await;
    store
        .put_setting(keys::JOB_TRANSCODE_CLEANUP_MINS, "15")
        .await
        .expect("schedule cleanup");
    let hits = Arc::new(AtomicUsize::new(0));
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let base = serve(blocking_season_tmdb(
        Arc::clone(&hits),
        Arc::clone(&entered),
        Arc::clone(&release),
    ))
    .await;
    let jobs = manager_with_tmdb(store.clone(), artwork.path(), &base);
    let transcode = Arc::new(TranscodeManager::new(
        store.clone(),
        transcode_dir.path().join("work"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));

    tokio::time::timeout(PROVIDER_LIVENESS, jobs.run_due_jobs(&transcode))
        .await
        .expect("scheduler returned while artwork was blocked")
        .expect("scheduler tick");
    tokio::time::timeout(PROVIDER_LIVENESS, entered.notified())
        .await
        .expect("artwork reached provider");
    let cleanup_key = jobs.local_job_key(keys::JOB_LAST_TRANSCODE_CLEANUP);
    assert!(
        store
            .get_setting(&cleanup_key)
            .await
            .expect("cleanup stamp")
            .is_some(),
        "a job ordered after artwork completed in the same tick"
    );
    assert!(
        store
            .get_setting(keys::JOB_LAST_TRANSCODE_CLEANUP)
            .await
            .expect("legacy global cleanup stamp")
            .is_none(),
        "node-local cleanup must not recreate the cluster-wide clock"
    );
    let other_store: Arc<dyn Store> = store.clone();
    let other = JobManager::new_with_scan_prune_percent(
        other_store,
        artwork.path().to_path_buf(),
        plurx_core::config::DEFAULT_SCAN_PRUNE_PERCENT,
        "other-cleanup-node".to_owned(),
        Arc::new(plurx_core::cluster::coordination::UnclusteredJobAuthority),
    );
    let other_key = other.local_job_key(keys::JOB_LAST_TRANSCODE_CLEANUP);
    assert_ne!(cleanup_key, other_key);
    assert_eq!(other.job_stamp(&other_key).await, None);
    other.stamp_local(keys::JOB_LAST_TRANSCODE_CLEANUP).await;
    assert!(jobs.job_stamp(&cleanup_key).await.is_some());
    assert!(other.job_stamp(&other_key).await.is_some());
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    release.notify_waiters();
    tokio::time::timeout(PROVIDER_LIVENESS, async {
        while jobs.retrying_artwork.load(Ordering::Relaxed) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("artwork pass finished");
}

#[tokio::test]
async fn scheduled_telemetry_prune_is_aged_bounded_and_stamped() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let now_secs = now();
    for (name, at) in [
        ("expired", (now_secs - 31 * 24 * 60 * 60) * 1_000),
        ("kept", (now_secs - 29 * 24 * 60 * 60) * 1_000),
    ] {
        store
            .record_playback_event(&PlaybackEvent {
                at_unix_ms: at,
                event: name.to_owned(),
                ..PlaybackEvent::default()
            })
            .await
            .expect("seed telemetry");
    }
    let artwork = crate::test_tempdir().expect("artwork");
    let transcode_dir = crate::test_tempdir().expect("transcode");
    let jobs = manager(store.clone(), artwork.path());
    let transcode = Arc::new(TranscodeManager::new(
        store.clone(),
        transcode_dir.path().join("work"),
        EncoderCaps::default(),
        Pipeline::Cpu,
    ));

    jobs.run_due_jobs(&transcode).await.expect("scheduler tick");
    let events = store
        .playback_events(&PlaybackEventQuery {
            limit: 10,
            ..PlaybackEventQuery::default()
        })
        .await
        .expect("remaining telemetry");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].event, "kept");
    assert!(
        store
            .get_setting(&jobs.local_job_key(keys::JOB_LAST_TELEMETRY_PRUNE))
            .await
            .expect("prune stamp")
            .is_some(),
        "the scheduler persists the prune clock"
    );
}

/// Production shape: the known show has a poster and an enrichment stamp,
/// while later-imported children have neither artwork nor an attempt
/// stamp. One valid episode is repaired; one local episode TMDB does not
/// list is stamped and backed off. The show is only a route and stays
/// byte-for-byte untouched.
#[tokio::test]
async fn the_artwork_sweep_repairs_and_converges_blank_tv_children() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = crate::test_tempdir().expect("artwork");
    let (library_id, show, season) = seeded_enriched_show(&store).await;
    let episode = store
        .insert_item(&NewItem {
            library_id,
            kind: ItemKind::Episode,
            parent_id: Some(season),
            title: "Episode 1".into(),
            year: None,
            season_number: Some(1),
            episode_number: Some(1),
        })
        .await
        .expect("episode");
    let ghost = store
        .insert_item(&NewItem {
            library_id,
            kind: ItemKind::Episode,
            parent_id: Some(season),
            title: "Episode 99".into(),
            year: None,
            season_number: Some(1),
            episode_number: Some(99),
        })
        .await
        .expect("ghost episode");

    let show_hits = Arc::new(AtomicUsize::new(0));
    let season_hits = Arc::new(AtomicUsize::new(0));
    let base = serve(targeted_show_tmdb(
        Arc::clone(&show_hits),
        Arc::clone(&season_hits),
        Some("/season-1.jpg"),
    ))
    .await;
    let jobs = manager_with_tmdb(store.clone(), artwork.path(), &base);
    assert_eq!(
        jobs.sweep_artwork().await.expect("sweep"),
        2,
        "the return value counts repaired candidate rows, not the routing show"
    );

    let show = store.get_item(show).await.expect("get show").expect("show");
    let season = store
        .get_item(season)
        .await
        .expect("get season")
        .expect("season");
    let episode = store
        .get_item(episode)
        .await
        .expect("get episode")
        .expect("episode");
    let ghost = store
        .get_item(ghost)
        .await
        .expect("get ghost")
        .expect("ghost");
    assert_eq!(show.poster_path.as_deref(), Some("existing-show.jpg"));
    assert!(season.poster_path.is_some(), "season card repaired");
    assert!(episode.poster_path.is_some(), "episode card repaired");
    assert!(ghost.poster_path.is_none(), "TMDB has no episode 99");
    assert!(
        ghost.artwork_attempted_at.is_some(),
        "an unmatched child is stamped so the daily backoff can engage"
    );
    assert!(store
        .items_missing_artwork(None, keys::ARTWORK_RETRY_BACKOFF_SECS, 100)
        .await
        .expect("due after sweep")
        .is_empty());
    assert_eq!(jobs.sweep_artwork().await.expect("second sweep"), 0);
    assert_eq!(show_hits.load(Ordering::SeqCst), 0);
    assert_eq!(
        season_hits.load(Ordering::SeqCst),
        1,
        "a converged child cannot pin its show to a half-hour retry loop"
    );
}

/// A blank season is independently repairable even when every episode
/// still is healthy. This is the empty-bucket path: no episode should be
/// downloaded merely to make the season endpoint run.
#[tokio::test]
async fn the_artwork_sweep_repairs_a_blank_season_without_touching_healthy_rows() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = crate::test_tempdir().expect("artwork");
    let (library_id, show, season) = seeded_enriched_show(&store).await;
    let episode = store
        .insert_item(&NewItem {
            library_id,
            kind: ItemKind::Episode,
            parent_id: Some(season),
            title: "Episode 1".into(),
            year: None,
            season_number: Some(1),
            episode_number: Some(1),
        })
        .await
        .expect("episode");
    store
        .apply_metadata(
            episode,
            &MetadataPatch {
                poster_path: Some("healthy-episode.jpg".into()),
                artwork: Some(ArtworkAttempt::Stored),
                ..Default::default()
            },
        )
        .await
        .expect("healthy episode");

    let show_hits = Arc::new(AtomicUsize::new(0));
    let season_hits = Arc::new(AtomicUsize::new(0));
    let base = serve(targeted_show_tmdb(
        Arc::clone(&show_hits),
        Arc::clone(&season_hits),
        Some("/season-1.jpg"),
    ))
    .await;
    let jobs = manager_with_tmdb(store.clone(), artwork.path(), &base);
    assert_eq!(jobs.sweep_artwork().await.expect("sweep"), 1);

    let show = store.get_item(show).await.expect("show").expect("show");
    let season = store
        .get_item(season)
        .await
        .expect("season")
        .expect("season");
    let episode = store
        .get_item(episode)
        .await
        .expect("episode")
        .expect("episode");
    assert_eq!(show.poster_path.as_deref(), Some("existing-show.jpg"));
    assert!(season.poster_path.is_some());
    assert_eq!(episode.poster_path.as_deref(), Some("healthy-episode.jpg"));
    assert_eq!(show_hits.load(Ordering::SeqCst), 0);
    assert_eq!(season_hits.load(Ordering::SeqCst), 1);
}

/// TMDB can legitimately have no poster for a season. That is an attempt,
/// not silence: the row stays blank but leaves the immediate due set.
#[tokio::test]
async fn the_artwork_sweep_stamps_a_season_when_tmdb_has_no_poster() {
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = crate::test_tempdir().expect("artwork");
    let (_, show, season) = seeded_enriched_show(&store).await;
    let show_hits = Arc::new(AtomicUsize::new(0));
    let season_hits = Arc::new(AtomicUsize::new(0));
    let base = serve(targeted_show_tmdb(
        Arc::clone(&show_hits),
        Arc::clone(&season_hits),
        None,
    ))
    .await;
    let jobs = manager_with_tmdb(store.clone(), artwork.path(), &base);
    assert_eq!(jobs.sweep_artwork().await.expect("sweep"), 0);

    let show = store.get_item(show).await.expect("show").expect("show");
    let season = store
        .get_item(season)
        .await
        .expect("season")
        .expect("season");
    assert_eq!(show.poster_path.as_deref(), Some("existing-show.jpg"));
    assert!(season.poster_path.is_none());
    assert!(season.artwork_attempted_at.is_some());
    assert!(store
        .items_missing_artwork(None, keys::ARTWORK_RETRY_BACKOFF_SECS, 100)
        .await
        .expect("due after unavailable poster")
        .is_empty());
    assert_eq!(show_hits.load(Ordering::SeqCst), 0);
    assert_eq!(season_hits.load(Ordering::SeqCst), 1);
}

/// An admin reanalyze while another node runs the probe repair, or on a node
/// without a vote, is refused with that reason, never as a storage failure.
#[tokio::test]
async fn reanalyze_reports_a_held_or_ineligible_probe_repair_as_typed_refusals() {
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = tempfile::tempdir().expect("artwork");
    let manager = |node: &str, authority: Arc<dyn ClusterJobAuthority>| {
        Arc::new(JobManager::new_with_scan_prune_percent(
            Arc::clone(&store),
            artwork.path().to_owned(),
            plurx_core::config::DEFAULT_SCAN_PRUNE_PERCENT,
            node.to_owned(),
            authority,
        ))
    };
    let holder = manager(
        "holder",
        Arc::new(plurx_core::cluster::coordination::UnclusteredJobAuthority),
    );
    let caller = manager(
        "caller",
        Arc::new(plurx_core::cluster::coordination::UnclusteredJobAuthority),
    );
    let lease = holder
        .acquire_job("repair:probe".to_owned())
        .await
        .expect("lease")
        .expect("the holder takes the probe-repair lease");

    match caller.reanalyze_files(&[]).await {
        Err(ReprobeError::Busy {
            owner_node_id,
            held_here,
        }) => {
            assert_eq!(owner_node_id, "holder");
            assert!(!held_here, "another node holds it");
        }
        Err(other) => panic!("a held lease must be Busy, got {other:?}"),
        Ok(_) => panic!("a held lease must not run a second probe repair"),
    }
    let learner = manager("learner", MovableJobAuthority::learner());
    assert!(
        matches!(
            learner.reanalyze_files(&[]).await,
            Err(ReprobeError::NotEligible)
        ),
        "a node without a vote is ineligible, not busy"
    );

    lease.release().await.expect("release");
    let report = caller
        .reanalyze_files(&[])
        .await
        .expect("a free lease runs the pass");
    assert_eq!(report.attempted, 0);
}

/// A Dolby Vision title job's Activity row: its plain-language stage, the
/// elapsed time measured at read, the attempt it belongs to, and nothing a
/// reader could turn into a percentage. The row leaves with its attempt on
/// every exit (finish, failure, a panic), and a stale attempt's guard never
/// removes the row of the attempt that replaced it after a yield or a lost
/// lease.
#[test]
fn dv_title_progress_reports_stage_and_elapsed_and_leaves_with_its_attempt() {
    use crate::analysis_progress::test_dv_title_stage as stage;
    let store = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let artwork = crate::test_tempdir().expect("artwork");
    let jobs = manager(store, artwork.path());
    let token = |fence| plurx_core::store::background_jobs::JobToken {
        job_id: "dv-title-job".into(),
        node_id: "node".into(),
        boot_id: uuid::Uuid::new_v4().to_string(),
        claim_id: uuid::Uuid::new_v4().to_string(),
        fence,
        revision: 1,
        lease_expires_ms: clock_ms() + 30_000,
    };
    let probing = || {
        jobs.analysis_metrics.current_by_stage[AnalysisRuntimeMetrics::stage_index("probing")]
            .load(Ordering::Relaxed)
    };
    let idle = || {
        jobs.analysis_metrics
            .current_by_stage
            .iter()
            .all(|value| value.load(Ordering::Relaxed) == 0)
    };

    let first = jobs.start_title_progress(&token(3), 9);
    let row = jobs.analysis_progress_snapshot().remove(0);
    assert_eq!(row.component, "dolby_vision_title");
    assert_eq!(row.stage, stage::STARTING);
    assert_eq!(row.durable_job_id.as_deref(), Some("dv-title-job"));
    assert_eq!(row.durable_fence, Some(3));
    assert_eq!(row.file_id, 9);
    assert_eq!((row.total_bytes, row.bytes_read), (0, 0), "no percentage");
    assert_eq!((row.throughput_bps, row.eta_ms), (0, None));
    assert_eq!(probing(), 1, "title work counts as source-probe lane work");

    for next in [
        stage::SCANNING,
        stage::RENDER_AND_COMPARE,
        stage::PREPARING_PLAYBACK,
        stage::FINGERPRINTING,
        stage::PLANNING,
        stage::COMPARING,
        stage::PUBLISHING,
    ] {
        first.stage(next);
        assert_eq!(jobs.analysis_progress_snapshot()[0].stage, next);
        assert_eq!(probing(), 1, "{next} stays in the probing gauge");
    }

    // Elapsed is measured when the row is read; keep_fresh refreshes the
    // observation without touching the stage the owner last reported.
    let before = jobs.analysis_progress_snapshot().remove(0);
    std::thread::sleep(std::time::Duration::from_millis(30));
    first.keep_fresh();
    let after = jobs.analysis_progress_snapshot().remove(0);
    assert_eq!(after.stage, stage::PUBLISHING);
    assert!(
        after.updated_at_ms >= before.updated_at_ms + 30,
        "{after:?}"
    );
    assert!(after.elapsed_ms >= before.elapsed_ms + 30, "{after:?}");
    assert_eq!(after.started_at_ms, before.started_at_ms);

    // A reclaimed attempt (after a yield or a lost lease) owns the row; the
    // old attempt's guard leaving does not take it away.
    let second = jobs.start_title_progress(&token(4), 9);
    second.stage(stage::SCANNING);
    drop(first);
    let row = jobs.analysis_progress_snapshot().remove(0);
    assert_eq!(
        (row.durable_fence, row.stage.as_str()),
        (Some(4), stage::SCANNING)
    );
    assert_eq!(probing(), 1);
    drop(second);
    assert!(jobs.analysis_progress_snapshot().is_empty());
    assert!(idle());
    // The replaced attempt was discarded, the second finished: one wall-time
    // sample and no zero byte samples.
    let metrics = &jobs.analysis_metrics;
    assert_eq!(metrics.wall_seconds.count.load(Ordering::Relaxed), 1);
    for histogram in [&metrics.bytes, &metrics.media_seconds, &metrics.throughput] {
        assert_eq!(histogram.count.load(Ordering::Relaxed), 0);
    }

    // An attempt that unwinds leaves no running row behind either.
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let guard = jobs.start_title_progress(&token(5), 9);
        guard.stage(stage::RENDER_AND_COMPARE);
        panic!("title attempt failed");
    }));
    assert!(unwound.is_err());
    assert!(jobs.analysis_progress_snapshot().is_empty());
    assert!(idle());
}

/// A pairing refusal never licenses the disk conversion that drops the
/// enhancement layer; a content refusal, identity or fit keeps its old
/// meaning.
#[test]
fn a_pairing_refusal_keeps_the_enhancement_layer_on_disk() {
    use plurx_core::store::dv_refit_jobs::RefitVerdict;
    use plurx_core::transcode::dv_processing::el_pairing_refusal;
    use plurx_core::transcode::dv_refit_title::{refusal, RefitSource};
    let source = RefitSource {
        file_id: 7,
        source_size: 1,
        source_mtime: 2,
        video_index: 0,
        probe_revision: 3,
        helper_identity: "helper".into(),
        fit_version: plurx_core::transcode::dv_refit::FIT_VERSION.into(),
    };
    let paired = refusal(
        &source,
        &el_pairing_refusal("unmatched or ambiguous BL/EL PTS/duration"),
    );
    assert!(refit_keeps_el(&paired));
    let content = refusal(
        &source,
        "Segment refused: full-resolution enhancement layer",
    );
    assert!(!refit_keeps_el(&content));
    let identity = plurx_core::store::dv_refit_jobs::RefitTitle {
        verdict: RefitVerdict::Identity,
        ..paired
    };
    assert!(!refit_keeps_el(&identity));
}
