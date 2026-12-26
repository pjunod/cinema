//! Ordinary-probe publication is distinct from atomic probe-document grafts.
use super::super::{acquired, for_each_backend, for_each_strandable_backend, StrandedFieldOrder};
use super::{active, bound, demand, enqueue, probe, publication, reprobe, seed};
use plurx_core::{
    domain::{MediaFile, ProbeResult},
    scan::{
        dv_active_area::{StoredKind, StoredOutcome},
        dv_levels::DvLevelsRecord,
        dv_title::PROBE_FIELD,
    },
    store::{background_jobs::*, background_jobs_probe::*, Store},
};
use std::sync::Arc;

#[derive(Clone, Copy, Debug)]
enum Decoration {
    Chapters,
    Hevc,
    Encoding,
    DvLevels,
}
const DECORATIONS: [Decoration; 4] = [
    Decoration::Chapters,
    Decoration::Hevc,
    Decoration::Encoding,
    Decoration::DvLevels,
];

fn levels_record(top_level: u8) -> DvLevelsRecord {
    DvLevelsRecord::Recorded {
        schema: 1,
        levels: vec![1, top_level],
        untyped: vec![],
        cm_v40: false,
        rpus: 4,
        unparsed: 0,
        parser: plurx_core::scan::dv_levels::PARSER,
    }
}

fn active_area(runs: u32) -> StoredOutcome {
    StoredOutcome {
        outcome: StoredKind::Timeline,
        body: Some(format!(r#"{{"runs":{runs}}}"#)),
    }
}

async fn decorate(store: &Arc<dyn Store>, file: &MediaFile, kind: Decoration, value: i32) {
    let body = format!(r#"{{"witness":{value}}}"#);
    match kind {
        Decoration::Chapters => store
            .merge_file_probe_chapters(file.id, &format!("[{body}]"))
            .await
            .expect("chapter graft"),
        Decoration::Hevc => assert!(store
            .merge_file_probe_hevc_parameter_sets(file.id, file.size, file.mtime, &body)
            .await
            .expect("HEVC graft")),
        Decoration::Encoding => assert!(store
            .merge_file_probe_content_encoding(file.id, file.size, file.mtime, &body)
            .await
            .expect("encoding graft")),
        Decoration::DvLevels => assert!(store
            .merge_file_probe_dv_levels(
                file.id,
                file.size,
                file.mtime,
                &levels_record(2 + value as u8)
            )
            .await
            .expect("DV levels graft")),
    }
}
async fn aggregate(store: &Arc<dyn Store>, file: i64) -> serde_json::Value {
    let raw = store
        .get_file_probe_json(file)
        .await
        .expect("probe")
        .expect("probe");
    serde_json::from_str::<serde_json::Value>(&raw).expect("JSON")[PROBE_FIELD].clone()
}

#[tokio::test]
async fn title_decorations_preserve_queued_running_published_and_cancelled_generations() {
    for_each_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        let mut now = 1_000;
        for kind in DECORATIONS {
            for state in ["queued", "running", "published", "cancelled"] {
                let file = seed(&store, &format!("graft-{kind:?}-{state}")).await;
                let current = bound(&store, file.id, &scanner).await;
                let EnqueueOutcome::Accepted { job_id, .. } =
                    enqueue(&store, &current, &scanner, now).await
                else {
                    panic!("{backend}: fresh demand");
                };
                let mut job = store
                    .background_job(&job_id)
                    .await
                    .expect("job")
                    .expect("job");
                if state != "queued" {
                    // Let the shared claim helper use the same live-attempt fencing.
                    job = super::claim(&store, &job_id, now).await;
                }
                if state == "published" {
                    assert!(matches!(
                        store
                            .publish_dv_title_job(publication(&current, &job, &scanner, now + 1))
                            .await
                            .expect("publish"),
                        JobPublishOutcome::Published { .. }
                    ));
                } else if state == "cancelled" {
                    store
                        .cancel_job(CancelJob {
                            job_id: job_id.clone(),
                            now_ms: now + 1,
                        })
                        .await
                        .expect("manual cancel");
                }
                let before = store
                    .background_job(&job_id)
                    .await
                    .expect("job")
                    .expect("job");
                let before_aggregate = aggregate(&store, file.id).await;
                assert_eq!(before_aggregate.is_null(), state != "published");
                // A changed graft followed by an identical write and another changed graft.
                for value in [1, 1, 2] {
                    decorate(&store, &file, kind, value).await;
                    assert_eq!(
                        aggregate(&store, file.id).await,
                        before_aggregate,
                        "{backend}: {kind:?}/{state} aggregate"
                    );
                    let after = store
                        .background_job(&job_id)
                        .await
                        .expect("job")
                        .expect("job");
                    assert_eq!(after.state, before.state, "{backend}: {kind:?}/{state}");
                    assert_eq!(after.token, before.token, "{backend}: exact attempt");
                    assert_eq!(
                        after.revision, before.revision,
                        "{backend}: exact job revision"
                    );
                    assert_eq!(
                        store
                            .bind_dv_title_demand(current.probe_revision, &scanner, 1, 1_000)
                            .await
                            .expect("same scanner"),
                        Some(current.probe_revision)
                    );
                    let eligible = store
                        .dv_title_demands(&scanner, 0, 1_000)
                        .await
                        .expect("demand");
                    if matches!(state, "published" | "cancelled") {
                        assert!(
                            !eligible.iter().any(|d| d.file_id == file.id),
                            "{backend}: {kind:?} cannot undo terminal suppression"
                        );
                        assert!(
                            !matches!(
                                enqueue(&store, &current, &scanner, now + 2).await,
                                EnqueueOutcome::Accepted { .. }
                            ),
                            "no new title job"
                        );
                    } else {
                        let after = eligible
                            .iter()
                            .find(|d| d.file_id == file.id)
                            .expect("same demand");
                        assert_eq!(after.probe_revision, current.probe_revision);
                        // Exact same-scanner binding above must not rotate the revision.
                    }
                }
                if state == "running" {
                    assert!(matches!(
                        store
                            .publish_dv_title_job(publication(&current, &job, &scanner, now + 3))
                            .await
                            .expect("unchanged attempt still publishes"),
                        JobPublishOutcome::Published { .. }
                    ));
                } else if state == "queued" {
                    store
                        .cancel_job(CancelJob {
                            job_id,
                            now_ms: now + 3,
                        })
                        .await
                        .expect("retire queued");
                }
                // Same ordinary facts are a new probe even if their timestamp does not move.
                reprobe(&store, &file).await;
                assert!(
                    demand(&store, file.id, &scanner).await.probe_revision > current.probe_revision
                );
                assert!(aggregate(&store, file.id).await.is_null());
                now += 40_000;
            }
        }
    })
    .await;
}

#[tokio::test]
async fn title_source_only_invalidation_cannot_be_undone_by_any_decoration() {
    for_each_strandable_backend(|store, backend, raw| async move {
        let scanner = "a".repeat(64);
        for (index, kind) in DECORATIONS.into_iter().enumerate() {
            let mut file = seed(&store, &format!("source-graft-{kind:?}")).await;
            let now = 1_000 + index as i64 * 40_000;
            let (current, job) = active(&store, file.id, &scanner, now).await;
            // Retain the real ordinary facts, as a source-only external catalogue update does.
            match raw.as_ref() {
                StrandedFieldOrder::Sqlite(path) => {
                    let conn = rusqlite::Connection::open(path).expect("raw SQLite");
                    conn.execute(
                        "UPDATE files SET size=size+1,mtime=mtime+1 WHERE id=?1",
                        rusqlite::params![file.id],
                    )
                    .expect("source-only change");
                }
                #[cfg(feature = "hiqlite-contract-tests")]
                StrandedFieldOrder::Hiqlite(client) => {
                    client
                        .execute(
                            "UPDATE files SET size=size+1,mtime=mtime+1 WHERE id=$1",
                            hiqlite::params!(file.id),
                        )
                        .await
                        .expect("replicated source-only change");
                }
            }
            file.size += 1;
            file.mtime += 1;
            for value in [1, 1, 2] {
                decorate(&store, &file, kind, value).await;
                assert!(
                    !store
                        .dv_title_demands(&scanner, 0, 1_000)
                        .await
                        .expect("no stale demand")
                        .iter()
                        .any(|d| d.file_id == file.id),
                    "{backend}: {kind:?}"
                );
                assert!(aggregate(&store, file.id).await.is_null());
            }
            assert!(matches!(
                store
                    .publish_dv_title_job(publication(&current, &job, &scanner, now + 1))
                    .await
                    .expect("stale attempt"),
                JobPublishOutcome::LostOwnership
            ));
            reprobe(&store, &file).await;
            let refreshed = demand(&store, file.id, &scanner).await;
            assert!(refreshed.probe_revision > current.probe_revision);
            assert_eq!(
                (refreshed.source_size, refreshed.source_mtime),
                (file.size, file.mtime)
            );
        }
    })
    .await;
}

#[tokio::test]
async fn title_fresh_source_and_identical_probe_upserts_rotate_atomically_in_both_paths() {
    for_each_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        for fenced in [false, true] {
            let mut file = seed(&store, &format!("fresh-source-{fenced}")).await;
            let mut previous = bound(&store, file.id, &scanner).await.probe_revision;
            let now = i64::try_from(
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .expect("clock")
                    .as_millis(),
            )
            .expect("Unix milliseconds");
            let mut lease = if fenced {
                Some(acquired(
                    store
                        .acquire_lease("repair:probe", "direct-probe", now, now + 200_000)
                        .await
                        .expect("coordinator"),
                    backend,
                ))
            } else {
                None
            };
            for change_source in [false, true, false] {
                if change_source {
                    file.size += 1;
                    file.mtime += 1;
                }
                if fenced {
                    let current = lease.as_ref().expect("fenced lease");
                    let replacement = current.publication_successor().expect("successor");
                    store
                        .upsert_file_fenced(
                            file.item_id,
                            file.path.to_str().expect("path"),
                            file.size,
                            file.mtime,
                            &probe(),
                            current,
                            &replacement,
                        )
                        .await
                        .expect("fenced fresh probe");
                    lease = Some(replacement);
                } else {
                    reprobe(&store, &file).await;
                }
                let fresh = demand(&store, file.id, &scanner).await;
                assert!(
                    fresh.probe_revision > previous,
                    "{backend}: fenced={fenced}"
                );
                assert_eq!(
                    (fresh.source_size, fresh.source_mtime),
                    (file.size, file.mtime)
                );
                previous = fresh.probe_revision;
            }
        }
    })
    .await;
}

#[tokio::test]
async fn title_command_probe_application_rotates_only_on_admitted_ordinary_publication() {
    for_each_backend(|store, backend| async move {
        let scanner = "a".repeat(64);
        let file = seed(&store, "command-probe-title").await;
        let (current, title_job) = active(&store, file.id, &scanner, 1_000).await;
        assert!(matches!(
            store
                .publish_dv_title_job(publication(&current, &title_job, &scanner, 1_001))
                .await
                .expect("title publish"),
            JobPublishOutcome::Published { .. }
        ));
        let coordinator = acquired(
            store
                .acquire_lease("repair:probe", "probe-coordinator", 1_000, 200_000)
                .await
                .expect("coordinator"),
            backend,
        );
        let probe_coordinator = ProbeCoordinator::from_lease(&coordinator);
        let probe_digest = "a".repeat(64);
        let payload = JobPayload::MediaProbe {
            file_id: file.id,
            source_generation: generation(
                file.id,
                file.size,
                file.mtime,
                &probe_coordinator,
                &probe_digest,
            ),
            probe_digest,
            source_size: file.size,
            source_mtime: file.mtime,
            coordinator: probe_coordinator,
        };
        let id = uuid::Uuid::new_v4().to_string();
        assert!(matches!(
            store
                .enqueue_job(EnqueueJob {
                    id: id.clone(),
                    payload: payload.clone(),
                    dedupe_key: format!("probe:{id}"),
                    priority: 1,
                    not_before_ms: 2_000,
                    now_ms: 2_000,
                    request: JobRequest {
                        scope: "probe-contract".into(),
                        request_id: id.clone(),
                        request_digest: "b".repeat(64),
                        consumer_kind: "probe".into(),
                        consumer_ref: file.id.to_string(),
                        target_node_id: None,
                        deadline_ms: None,
                        retain_identity: false
                    },
                })
                .await
                .expect("probe enqueue"),
            EnqueueOutcome::Accepted { .. }
        ));
        let ClaimOutcome::Claimed { job } = store
            .claim_artifact_job(ClaimJob {
                job_id: id.clone(),
                expected_revision: 0,
                node_id: "leaf-worker".into(),
                boot_id: uuid::Uuid::new_v4().to_string(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind: JobKind::MediaProbe,
                payload_version: 1,
                now_ms: 2_000,
                dispatched_at_ms: 2_000,
            })
            .await
            .expect("probe claim")
        else {
            panic!("{backend}: probe claim");
        };
        let publication = PublishProbeJob {
            token: job.token.expect("probe token"),
            output: ProbeOutput {
                source: payload,
                probe: probe(),
            },
            now_ms: 2_001,
        };
        assert!(matches!(
            store
                .publish_probe_job(publication.clone())
                .await
                .expect("facts publish"),
            JobPublishOutcome::Published { .. }
        ));
        // Worker result publication is not catalogue application.
        assert!(!aggregate(&store, file.id).await.is_null());
        let apply = ApplyProbeJob {
            job_id: id,
            lease: coordinator,
            now_ms: 2_002,
        };
        let mut refused = apply.clone();
        refused.lease.fence += 1;
        assert!(!store
            .apply_probe_job(refused)
            .await
            .expect("wrong coordinator"));
        assert!(!aggregate(&store, file.id).await.is_null());
        assert!(store
            .apply_probe_job(apply.clone())
            .await
            .expect("ordinary publication"));
        let fresh = demand(&store, file.id, &scanner).await;
        assert!(fresh.probe_revision > current.probe_revision);
        assert!(aggregate(&store, file.id).await.is_null());
        assert!(matches!(
            store
                .publish_probe_job(publication)
                .await
                .expect("worker replay"),
            JobPublishOutcome::AlreadyPublished { .. }
        ));
        assert_eq!(
            demand(&store, file.id, &scanner).await.probe_revision,
            fresh.probe_revision
        );
        assert!(store
            .apply_probe_job(apply)
            .await
            .expect("identical catalogue reprobe"));
        assert!(demand(&store, file.id, &scanner).await.probe_revision > fresh.probe_revision);
    })
    .await;
}

async fn probe_text(store: &Arc<dyn Store>, file: i64) -> String {
    store
        .get_file_probe_json(file)
        .await
        .expect("probe")
        .expect("probe")
}

fn missing_ids(page: &[MediaFile]) -> Vec<i64> {
    page.iter().map(|f| f.id).collect()
}

#[tokio::test]
async fn dv_levels_graft_is_source_fenced_and_dropped_by_a_probe_republish() {
    for_each_backend(|store, backend| async move {
        let file = seed(&store, "dv-levels-graft").await;
        let record = levels_record(3);
        let before = probe_text(&store, file.id).await;
        assert!(DvLevelsRecord::from_probe_json(&before).is_none());

        for (id, size, mtime) in [
            (file.id, file.size + 1, file.mtime),
            (file.id, file.size, file.mtime + 1),
            (i64::MAX, file.size, file.mtime),
        ] {
            assert!(
                !store
                    .merge_file_probe_dv_levels(id, size, mtime, &record)
                    .await
                    .expect("fenced graft"),
                "{backend}: stale or absent source is refused"
            );
        }
        assert_eq!(
            probe_text(&store, file.id).await,
            before,
            "{backend}: refused writes leave the probe untouched"
        );

        assert!(store
            .merge_file_probe_dv_levels(file.id, file.size, file.mtime, &record)
            .await
            .expect("current graft"));
        let after = probe_text(&store, file.id).await;
        assert_eq!(
            DvLevelsRecord::from_probe_json(&after),
            Some(record.clone())
        );
        let mut expected: serde_json::Value = serde_json::from_str(&before).expect("before");
        expected["plurx_dv_levels_v1"] = serde_json::to_value(&record).expect("record");
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&after).expect("after"),
            expected,
            "{backend}: only the levels member changes"
        );
        let grafted = store.get_file(file.id).await.expect("file").expect("file");
        assert_eq!(
            (
                grafted.size,
                grafted.mtime,
                &grafted.path,
                grafted.scanned_at
            ),
            (file.size, file.mtime, &file.path, file.scanned_at),
            "{backend}: no file column moves"
        );

        reprobe(&store, &file).await;
        assert!(
            DvLevelsRecord::from_probe_json(&probe_text(&store, file.id).await).is_none(),
            "{backend}: an ordinary probe republish drops the record"
        );
    })
    .await;
}

fn two_soundtracks() -> Vec<plurx_core::domain::AudioStream> {
    let track = |index: i64, codec: &str, channels: i64, profile: &str| {
        let mut stream: plurx_core::domain::AudioStream =
            serde_json::from_value(serde_json::json!({
                "index": index, "codec": codec, "channels": channels,
                "language": "eng", "title": null, "default": index == 1
            }))
            .expect("stream");
        stream.profile = Some(profile.into());
        stream
    };
    vec![
        track(1, "truehd", 8, "Dolby TrueHD + Dolby Atmos"),
        track(2, "eac3", 6, "Dolby Digital Plus + Dolby Atmos"),
    ]
}

async fn probe_with_two_soundtracks(store: &Arc<dyn Store>, file: &MediaFile) {
    store
        .upsert_file(
            file.item_id,
            file.path.to_str().expect("path"),
            file.size,
            file.mtime,
            &ProbeResult {
                container: Some("mkv".into()),
                audio_streams: two_soundtracks(),
                raw_json: Some(r#"{"streams":[]}"#.into()),
                ..Default::default()
            },
        )
        .await
        .expect("probe with two soundtracks");
}

fn equivalence_record(lag_us: i64) -> plurx_core::scan::audio_equivalence::AudioEquivalenceRecord {
    use plurx_core::scan::audio_equivalence::{
        AudioEquivalenceRecord, PairVerdict, TrackIdentity, Verdict,
    };
    let streams = two_soundtracks();
    AudioEquivalenceRecord::measured(
        "ffmpeg 9.1",
        vec![PairVerdict {
            a: TrackIdentity::of(&streams[0]).expect("identity"),
            b: TrackIdentity::of(&streams[1]).expect("identity"),
            verdict: Verdict::Equivalent,
            lag_us,
            lag_spread_us: 250,
            min_score_milli: 940,
            max_residual_decibel_tenths: -160,
            windows: 12,
            voiced: 11,
            misses: None,
        }],
    )
}

#[tokio::test]
async fn dv_levels_selection_pages_only_ungrafted_dolby_vision_hevc_sources() {
    for_each_backend(|store, backend| async move {
        let first = seed(&store, "dv-levels-page-a").await;
        let second = seed(&store, "dv-levels-page-b").await;
        // An h264 source and an unprobed file are never eligible.
        let plain = seed(&store, "dv-levels-page-plain").await;
        store
            .upsert_file(
                plain.item_id,
                plain.path.to_str().expect("path"),
                plain.size,
                plain.mtime,
                &ProbeResult {
                    video_codec: Some("h264".into()),
                    raw_json: Some(r#"{"streams":[]}"#.into()),
                    ..Default::default()
                },
            )
            .await
            .expect("plain probe");
        let unprobed = seed_unprobed(&store, "dv-levels-page-unprobed").await;

        let all = store.files_missing_dv_levels(0, 100).await.expect("page");
        assert_eq!(
            missing_ids(&all),
            vec![first.id, second.id],
            "{backend}: eligible files only, by id"
        );
        assert!(!missing_ids(&all).contains(&plain.id));
        assert!(!missing_ids(&all).contains(&unprobed));
        let page = store.files_missing_dv_levels(0, 1).await.expect("limit");
        assert_eq!(missing_ids(&page), vec![first.id], "{backend}: limit");
        let rest = store
            .files_missing_dv_levels(first.id, 100)
            .await
            .expect("after");
        assert_eq!(missing_ids(&rest), vec![second.id], "{backend}: after_id");

        let scanner = "a".repeat(64);
        let demand_before = demand(&store, first.id, &scanner).await;
        assert!(store
            .merge_file_probe_dv_levels(first.id, first.size, first.mtime, &levels_record(3))
            .await
            .expect("graft"));
        let remaining = store.files_missing_dv_levels(0, 100).await.expect("page");
        assert_eq!(
            missing_ids(&remaining),
            vec![second.id],
            "{backend}: a grafted file leaves the selection"
        );
        let demand_after = demand(&store, first.id, &scanner).await;
        assert_eq!(
            demand_after.probe_revision, demand_before.probe_revision,
            "{backend}: the graft does not disturb title demand"
        );

        reprobe(&store, &first).await;
        assert_eq!(
            missing_ids(&store.files_missing_dv_levels(0, 100).await.expect("page")),
            vec![first.id, second.id],
            "{backend}: a republish makes the file eligible again"
        );
    })
    .await;
}

async fn seed_unprobed(store: &Arc<dyn Store>, name: &str) -> i64 {
    super::super::seed_file(store, name).await.1
}

#[tokio::test]
async fn audio_equivalence_jobs_page_claim_once_and_fence_publication() {
    for fixture in super::super::sqlite_fixtures() {
        equivalence_job_contract(&fixture.store, fixture.name).await;
        equivalence_revision_contract(&fixture.store, fixture.name).await;
    }
    #[cfg(feature = "hiqlite-contract-tests")]
    {
        use super::super::{open_contract_hiqlite_store, ContractCluster, HIQLITE_CASE};
        let _case = HIQLITE_CASE.lock().await;
        let cluster = ContractCluster::start().await;
        let store: Arc<dyn Store> = Arc::new(open_contract_hiqlite_store(&cluster).await);
        equivalence_job_contract(&store, "hiqlite-3-voter").await;
        equivalence_revision_contract(&store, "hiqlite-3-voter").await;
    }
}

/// A revision 2 record is measured again only where revision 3 can judge
/// otherwise, and then once.
async fn equivalence_revision_contract(store: &Arc<dyn Store>, backend: &str) {
    use plurx_core::scan::audio_equivalence::{job_key, AudioEquivalenceRecord, PROBE_FIELD};
    let near = seed(store, "equivalence-near-miss").await;
    let settled = seed(store, "equivalence-settled").await;
    let request = |file: &MediaFile| EnqueueJob {
        id: uuid::Uuid::new_v4().to_string(),
        payload: JobPayload::AudioEquivalenceScan {
            file_id: file.id,
            source_size: file.size,
            source_mtime: file.mtime,
        },
        dedupe_key: job_key(file.id, file.size, file.mtime),
        priority: 0,
        not_before_ms: 1000,
        now_ms: 1000,
        request: JobRequest {
            scope: "audio-equivalence".into(),
            request_id: "revision".into(),
            request_digest: "b".repeat(64),
            consumer_kind: "audio_equivalence_scan".into(),
            consumer_ref: file.id.to_string(),
            target_node_id: None,
            deadline_ms: None,
            retain_identity: false,
        },
    };
    for (file, verdict) in [(&near, "different"), (&settled, "equivalent")] {
        let mut record = serde_json::to_value(equivalence_record(2_000)).expect("record");
        record["schema"] = 2.into();
        record["algorithm"] = 2.into();
        record["pairs"][0]["verdict"] = verdict.into();
        store
            .upsert_file(
                file.item_id,
                file.path.to_str().expect("path"),
                file.size,
                file.mtime,
                &ProbeResult {
                    audio_streams: two_soundtracks(),
                    raw_json: Some(
                        serde_json::json!({"streams": [], PROBE_FIELD: record}).to_string(),
                    ),
                    ..Default::default()
                },
            )
            .await
            .expect("probe with a revision 2 record");
    }
    let selected = || async {
        missing_ids(
            &store
                .files_missing_audio_equivalence(0, 100)
                .await
                .expect("page"),
        )
    };
    let page = selected().await;
    assert!(
        page.contains(&near.id) && !page.contains(&settled.id),
        "{backend}: {page:?}"
    );
    assert!(
        !matches!(
            store.enqueue_job(request(&settled)).await,
            Ok(EnqueueOutcome::Accepted { .. })
        ),
        "{backend}: a settled record has no demand"
    );
    let job = request(&near);
    assert!(matches!(
        store.enqueue_job(job.clone()).await.expect("enqueue"),
        EnqueueOutcome::Accepted { .. }
    ));
    let queued = store
        .background_job(&job.id)
        .await
        .expect("lookup")
        .expect("queued");
    let ClaimOutcome::Claimed { job } = store
        .claim_job(ClaimJob {
            job_id: job.id.clone(),
            expected_revision: queued.revision,
            node_id: "equivalence-a".into(),
            boot_id: uuid::Uuid::new_v4().to_string(),
            claim_id: uuid::Uuid::new_v4().to_string(),
            kind: JobKind::AudioEquivalenceScan,
            payload_version: 1,
            now_ms: 1000,
            dispatched_at_ms: 1000,
        })
        .await
        .expect("claim")
    else {
        panic!("{backend}: not claimed");
    };
    let measured = equivalence_record(24_500);
    assert!(store
        .publish_audio_equivalence_job(job.token.expect("token"), &measured, 1003)
        .await
        .expect("published"));
    assert!(!selected().await.contains(&near.id), "{backend}: once");
    let stored = store
        .get_file_probe_json(near.id)
        .await
        .expect("read")
        .and_then(|json| AudioEquivalenceRecord::from_probe_json(&json));
    assert_eq!(stored, Some(measured), "{backend}");
}

async fn equivalence_job_contract(store: &Arc<dyn Store>, backend: &str) {
    use plurx_core::scan::audio_equivalence::{job_key, AudioEquivalenceRecord};
    let file = seed(store, "equivalence-job").await;
    let plain = seed(store, "equivalence-plain").await;
    assert!(
        !missing_ids(
            &store
                .files_missing_audio_equivalence(0, 100)
                .await
                .expect("page")
        )
        .contains(&file.id),
        "{backend}: a source without object audio beside another track is not measured"
    );
    probe_with_two_soundtracks(store, &file).await;
    let page = missing_ids(
        &store
            .files_missing_audio_equivalence(0, 100)
            .await
            .expect("page"),
    );
    assert!(
        page.contains(&file.id) && !page.contains(&plain.id),
        "{backend}: {page:?}"
    );
    let id = uuid::Uuid::new_v4().to_string();
    let request = EnqueueJob {
        id: id.clone(),
        payload: JobPayload::AudioEquivalenceScan {
            file_id: file.id,
            source_size: file.size,
            source_mtime: file.mtime,
        },
        dedupe_key: job_key(file.id, file.size, file.mtime),
        priority: 0,
        not_before_ms: 1000,
        now_ms: 1000,
        request: JobRequest {
            scope: "audio-equivalence".into(),
            request_id: "one".into(),
            request_digest: "a".repeat(64),
            consumer_kind: "audio_equivalence_scan".into(),
            consumer_ref: file.id.to_string(),
            target_node_id: None,
            deadline_ms: None,
            retain_identity: false,
        },
    };
    assert!(matches!(
        store.enqueue_job(request.clone()).await.expect("enqueue"),
        EnqueueOutcome::Accepted { .. }
    ));
    let candidate = store
        .active_audio_equivalence_job(&request.dedupe_key)
        .await
        .expect("lookup")
        .expect("active");
    // The worker retries through the admissible listing on replicas.
    // Listing must preserve the original claim revision and ownership.
    let page = store
        .job_candidates(plurx_core::store::background_jobs::CandidateQuery {
            node_id: "equivalence-a".into(),
            kinds: vec![JobKind::AudioEquivalenceScan],
            now_ms: 1000,
            after: None,
            limit: 1,
            admissible_only: true,
        })
        .await
        .expect("admissible equivalence jobs");
    assert_eq!(page.jobs.len(), 1, "{backend}");
    assert_eq!(page.jobs[0].id, id, "{backend}");
    assert_eq!(page.jobs[0].revision, candidate.revision, "{backend}");
    assert!(page.jobs[0].token.is_none(), "{backend}");
    let claim = |node: &str| ClaimJob {
        job_id: id.clone(),
        expected_revision: candidate.revision,
        node_id: node.into(),
        boot_id: uuid::Uuid::new_v4().to_string(),
        claim_id: uuid::Uuid::new_v4().to_string(),
        kind: JobKind::AudioEquivalenceScan,
        payload_version: 1,
        now_ms: 1000,
        dispatched_at_ms: 1000,
    };
    let (a, b) = tokio::join!(
        store.claim_job(claim("equivalence-a")),
        store.claim_job(claim("equivalence-b"))
    );
    let outcomes = [a.expect("claim a"), b.expect("claim b")];
    let mut won = outcomes.iter().filter_map(|reply| match reply {
        ClaimOutcome::Claimed { job } => job.token.clone(),
        _ => None,
    });
    let token = won.next().expect("one winner");
    assert!(won.next().is_none(), "{backend}: one winner per generation");
    let mut stale = token.clone();
    stale.claim_id = uuid::Uuid::new_v4().to_string();
    assert!(!store
        .publish_audio_equivalence_job(stale, &equivalence_record(2_000), 1002)
        .await
        .expect("refused"));
    assert!(store
        .publish_audio_equivalence_job(token.clone(), &equivalence_record(2_000), 1003)
        .await
        .expect("published"));
    assert!(store
        .publish_audio_equivalence_job(token.clone(), &equivalence_record(2_000), 1004)
        .await
        .expect("replay"));
    assert_eq!(
        AudioEquivalenceRecord::from_probe_json(&probe_text(store, file.id).await),
        Some(equivalence_record(2_000)),
        "{backend}"
    );
    assert_eq!(
        store
            .get_file(file.id)
            .await
            .expect("file")
            .expect("file")
            .audio_equivalence
            .len(),
        1,
        "{backend}: the published fact reaches the file"
    );
    assert_eq!(
        store
            .files_for_item(file.item_id)
            .await
            .expect("item files")
            .iter()
            .find(|listed| listed.id == file.id)
            .expect("listed")
            .audio_equivalence
            .len(),
        1,
        "{backend}: listings carry it too"
    );
    assert!(!missing_ids(
        &store
            .files_missing_audio_equivalence(0, 100)
            .await
            .expect("page")
    )
    .contains(&file.id));
    let mut late = request;
    late.id = uuid::Uuid::new_v4().to_string();
    late.request.request_id = "late".into();
    assert!(matches!(
        store.enqueue_job(late).await.expect("stale candidate"),
        EnqueueOutcome::NoDemand
    ));
    probe_with_two_soundtracks(store, &file).await;
    assert!(
        missing_ids(
            &store
                .files_missing_audio_equivalence(0, 100)
                .await
                .expect("page")
        )
        .contains(&file.id),
        "{backend}: a republish asks for a new measurement"
    );
    assert!(store
        .publish_audio_equivalence_job(token, &equivalence_record(2_000), 1005)
        .await
        .expect("committed receipt"));
    assert!(
        AudioEquivalenceRecord::from_probe_json(&probe_text(store, file.id).await).is_none(),
        "{backend}: a replay leaves the fresh probe alone"
    );
}

#[tokio::test]
async fn dv_levels_jobs_deduplicate_claims_and_fence_budgeted_publication() {
    for fixture in super::super::sqlite_fixtures() {
        levels_job_contract(&fixture.store, fixture.name).await;
    }
    #[cfg(feature = "hiqlite-contract-tests")]
    {
        use super::super::{open_contract_hiqlite_store, ContractCluster, HIQLITE_CASE};
        let _case = HIQLITE_CASE.lock().await;
        let cluster = ContractCluster::start().await;
        let store: Arc<dyn Store> = Arc::new(open_contract_hiqlite_store(&cluster).await);
        levels_job_contract(&store, "hiqlite-3-voter").await;
    }
}

async fn levels_job_contract(store: &Arc<dyn Store>, backend: &str) {
    let file = seed(store, "levels-job").await;
    let id = uuid::Uuid::new_v4().to_string();
    let request = EnqueueJob {
        id: id.clone(),
        payload: JobPayload::DvLevelsScan {
            file_id: file.id,
            source_size: file.size,
            source_mtime: file.mtime,
        },
        dedupe_key: plurx_core::scan::dv_levels::job_key(file.id, file.size, file.mtime),
        priority: 0,
        not_before_ms: 1000,
        now_ms: 1000,
        request: JobRequest {
            scope: "dv-levels".into(),
            request_id: "one".into(),
            request_digest: "a".repeat(64),
            consumer_kind: "dv_levels_scan".into(),
            consumer_ref: file.id.to_string(),
            target_node_id: None,
            deadline_ms: None,
            retain_identity: false,
        },
    };
    let first = store
        .enqueue_job(request.clone())
        .await
        .expect("enqueue generation");
    assert!(
        matches!(first, EnqueueOutcome::Accepted { .. }),
        "{backend}: {first:?}"
    );
    let mut duplicate = request.clone();
    duplicate.id = uuid::Uuid::new_v4().to_string();
    duplicate.request.request_id = "two".into();
    let duplicate = store
        .enqueue_job(duplicate)
        .await
        .expect("second discoverer");
    assert!(
        matches!(duplicate, EnqueueOutcome::Accepted { job_id, .. } | EnqueueOutcome::Existing { job_id, .. } if job_id == id),
        "{backend}"
    );
    let candidate = store
        .active_dv_levels_job(&request.dedupe_key)
        .await
        .expect("lookup")
        .expect("active");
    let claim = |node: &str| ClaimJob {
        job_id: id.clone(),
        expected_revision: candidate.revision,
        node_id: node.into(),
        boot_id: uuid::Uuid::new_v4().to_string(),
        claim_id: uuid::Uuid::new_v4().to_string(),
        kind: JobKind::DvLevelsScan,
        payload_version: 1,
        now_ms: 1000,
        dispatched_at_ms: 1000,
    };
    let (a, b) = tokio::join!(
        store.claim_job(claim("levels-a")),
        store.claim_job(claim("levels-b"))
    );
    let outcomes = [a.expect("claim a"), b.expect("claim b")];
    let mut won = outcomes.iter().filter_map(|reply| match reply {
        ClaimOutcome::Claimed { job } => job.token.clone(),
        _ => None,
    });
    let token = won.next().expect("one winner");
    assert!(
        won.next().is_none(),
        "{backend}: same file generation has one winner"
    );
    let holders = store.source_io_holders(1001).await.expect("source holders");
    assert!(
        holders.iter().any(|holder| holder.work_id == id
            && holder.active_occupancy
            && !holder.live_demand
            && holder.priority == "maintenance"
            && holder.origin_node_id.as_ref() == Some(&token.node_id)),
        "{backend}: original source is charged as maintenance"
    );
    let mut stale = token.clone();
    stale.claim_id = uuid::Uuid::new_v4().to_string();
    assert!(!store
        .publish_dv_levels_job(stale, &levels_record(2), &active_area(2), 1002)
        .await
        .expect("refused"));
    assert_eq!(
        store.dv_active_area(file.id).await.expect("outcome"),
        None,
        "{backend}: a refused publication writes no outcome"
    );
    // An outcome that disagrees with its record is refused before any write.
    assert!(store
        .publish_dv_levels_job(
            token.clone(),
            &levels_record(4),
            &StoredOutcome::unreadable(),
            1002
        )
        .await
        .is_err());
    // A pre-upgrade voter can finish its scan without acquiring this job.
    assert!(store
        .merge_file_probe_dv_levels(file.id, file.size, file.mtime, &levels_record(2))
        .await
        .expect("legacy publication"));
    assert!(!store
        .publish_dv_levels_job(token.clone(), &levels_record(4), &active_area(4), 1003)
        .await
        .expect("another result cannot acknowledge our publication"));
    assert_eq!(
        DvLevelsRecord::from_probe_json(&probe_text(store, file.id).await),
        Some(levels_record(2))
    );
    assert_eq!(
        store.dv_active_area(file.id).await.expect("outcome"),
        None,
        "{backend}: the outcome lands only with its graft"
    );
    reprobe(store, &file).await;
    assert!(store
        .publish_dv_levels_job(token.clone(), &levels_record(4), &active_area(4), 1003)
        .await
        .expect("published"));
    assert_eq!(
        store.dv_active_area(file.id).await.expect("outcome"),
        Some(active_area(4)),
        "{backend}: the graft and its outcome commit together"
    );
    assert!(store
        .publish_dv_levels_job(token.clone(), &levels_record(4), &active_area(4), 1004)
        .await
        .expect("replay"));
    assert!(!store
        .publish_dv_levels_job(token.clone(), &levels_record(2), &active_area(4), 1005)
        .await
        .expect("changed replay refused"));
    assert!(!store
        .publish_dv_levels_job(token.clone(), &levels_record(4), &active_area(2), 1005)
        .await
        .expect("changed outcome replay refused"));
    assert_eq!(
        store.dv_active_area(file.id).await.expect("outcome"),
        Some(active_area(4)),
        "{backend}: a refused replay leaves the outcome alone"
    );
    let doc: serde_json::Value =
        serde_json::from_str(&probe_text(store, file.id).await).expect("probe document");
    assert_eq!(
        doc["plurx_dv_levels_v1"],
        serde_json::to_value(levels_record(4)).expect("levels JSON"),
        "{backend}"
    );
    assert!(store
        .active_dv_levels_job(&request.dedupe_key)
        .await
        .expect("lookup")
        .is_none());
    let mut late = request;
    late.id = uuid::Uuid::new_v4().to_string();
    late.request.request_id = "late".into();
    assert!(matches!(
        store.enqueue_job(late).await.expect("stale candidate"),
        EnqueueOutcome::NoDemand
    ));
    reprobe(store, &file).await;
    assert!(store
        .publish_dv_levels_job(token, &levels_record(4), &active_area(4), 1006)
        .await
        .expect("committed receipt"));
    assert!(
        DvLevelsRecord::from_probe_json(&probe_text(store, file.id).await).is_none(),
        "{backend}: replay leaves fresh probe alone"
    );
    // The outcome describes the source's bytes, not its probe document: it
    // survives a reprobe of the same size and mtime, and any other size or
    // mtime reads as a miss.
    assert_eq!(
        store.dv_active_area(file.id).await.expect("outcome"),
        Some(active_area(4))
    );
    let mut changed = file.clone();
    changed.mtime += 1;
    reprobe(store, &changed).await;
    assert_eq!(
        store.dv_active_area(file.id).await.expect("outcome"),
        None,
        "{backend}: a changed source is a miss"
    );
    reprobe(store, &file).await;
    assert_eq!(
        store.dv_active_area(file.id).await.expect("outcome"),
        Some(active_area(4)),
        "{backend}: the stamp, not a later write, decides"
    );
    store.delete_files(&[file.id]).await.expect("delete");
    assert_eq!(
        store.dv_active_area(file.id).await.expect("outcome"),
        None,
        "{backend}: removing the file removes its outcome"
    );
}
