//! The F+ job against a real store and a fake helper child: demand, the
//! helper contract through the bounded child owner, classification,
//! publication, refusal, the spool and resume, preemption and cancellation
//! through `execute`, and the durable terminal outcome.
#![cfg_attr(not(test), allow(dead_code, unused_imports))]

#[cfg(all(not(test), feature = "test-support"))]
use super::super::daemon_tests::test_tempdir;
use super::super::dv_refit::{
    classify, settle_child, settle_quick, spawn, Exit, HelperRun, Pass, RunError, Spool,
};
use super::*;
#[cfg(test)]
use crate::test_tempdir;
use plurx_core::{
    domain::{
        DolbyVisionFacts, ItemKind, LibraryKind, MediaFile, NewItem, NewLibrary, ProbeResult,
    },
    scan::dv_title::{DvTitleStats, TitleConstant},
    store::{
        background_jobs::{BackgroundJob, JobPublishOutcome, JobState},
        dv_refit_jobs::{PublishRefitJob, RefitVerdict},
        dv_title_jobs::{PublishTitleJob, TitleOutput},
        SqliteStore, Store,
    },
    transcode::{
        dv_fel_qualification::FelVerdict,
        dv_refit::{summarise, RefitScene, RefitStats},
        dv_refit_title::DigestScene,
    },
};
use std::path::{Path, PathBuf};

fn helper() -> String {
    "c".repeat(64)
}

/// Samples of a composition that is the base layer moved by `offset` codes,
/// ±`noise` alternating, with chroma passed through.
fn stats(offset: i32, noise: i32, phase: u32) -> RefitStats {
    let mut stats = RefitStats::new();
    for i in 0..4000u32 {
        let y = 64 + (i * 7 + phase) % 896;
        let u = 256 + (i * 37 + phase * 3) % 512;
        let v = 256 + (i * 91 + phase * 5) % 512;
        let sign = if i % 2 == 0 { 1 } else { -1 };
        let composed = (4 * y as i32 + offset + sign * noise).clamp(0, 4095) as u16;
        stats.add(
            [y as u16, u as u16, v as u16],
            [composed, (4 * u) as u16, (4 * v) as u16],
        );
    }
    stats
}

/// Scene lines in the helper's contract, each pooled from RPU scenes of
/// `rpu_scene` frames (the last takes the remainder), starting at `frame`.
fn scene_lines(scenes: &[(u64, RefitStats, RefitStats)], rpu_scene: u64) -> Vec<String> {
    let mut lines = Vec::new();
    let mut frame = 0u64;
    let pts = |frame: u64| 125 + frame as i64 * 42;
    for (frames, fit, held_out) in scenes {
        let mut lengths = vec![rpu_scene; (*frames / rpu_scene).max(1) as usize];
        *lengths.last_mut().expect("one") += frames - lengths.iter().sum::<u64>();
        lines.push(
            serde_json::json!({"kind":"refit_scene","first_frame":frame,"frames":frames,
                "first_pts":pts(frame),"end_pts":pts(frame + frames) - 1,"time_base":"1/1000",
                "rpu_scene_frames":lengths,"fit":fit,"held_out":held_out})
            .to_string(),
        );
        frame += frames;
    }
    lines
}

/// `lines` and the summary an uninterrupted (or resumed) run writes after them.
fn with_summary(lines: &[String]) -> String {
    let scenes: Vec<RefitScene> = lines
        .iter()
        .map(|l| RefitScene::from_line(l).expect("scene"))
        .collect();
    let summary = serde_json::to_string(&summarise(&scenes).expect("summary")).expect("json");
    let mut text = lines.join("\n");
    text.push('\n');
    text.push_str(&summary);
    text.push('\n');
    text
}

fn recorded(scenes: &[(u64, RefitStats, RefitStats)], rpu_scene: u64) -> String {
    with_summary(&scene_lines(scenes, rpu_scene))
}

/// The real helper's output for the Michael5400 window.
const MICHAEL5400: &str =
    include_str!("../../../plurx-core/tests/fixtures/dv-refit/helper-run-michael5400.jsonl");

fn mixed_scenes() -> Vec<(u64, RefitStats, RefitStats)> {
    vec![
        (48, stats(12, 0, 0), stats(12, 0, 1)),
        (96, stats(-10, 0, 2), stats(-10, 0, 3)),
        (72, stats(30, 0, 4), stats(0, 0, 5)),
    ]
}

/// Two scenes the fit helps; one whose held-out samples refuse its fit.
fn mixed() -> String {
    recorded(&mixed_scenes(), 48)
}

fn executable(path: &Path, script: &str) {
    std::fs::write(path, script).expect("fake helper");
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).expect("mode");
}

/// A fake helper: checks the refit arguments, prints `stdout` (from a
/// file), then runs `tail`.
fn fake(dir: &Path, name: &str, stdout: &str, tail: &str) -> PathBuf {
    let data = dir.join(format!("{name}.jsonl"));
    std::fs::write(&data, stdout).expect("recorded output");
    let script = dir.join(format!("{name}.sh"));
    executable(
        &script,
        &format!(
            "#!/bin/sh\n[ \"$1\" = --refit-stats ] && [ \"$4\" = --threads ] && [ \"$5\" = 2 ] || exit 64\n[ \"$BUNDLE\" = kept ] || exit 65\ncat '{}'\n{tail}\n",
            data.display()
        ),
    );
    script
}

fn spool_in(dir: &Path, name: &str) -> Spool {
    Spool::new(dir.join("spool"), 1, 2, 3, 0, name)
}

/// One run of a fake helper through the bounded child owner, its stdout in
/// a fresh spool, as `dv_refit::run` settles it.
async fn run_fake(dir: &Path, script: &Path) -> Result<HelperRun, RunError> {
    let spool = spool_in(dir, &script.display().to_string());
    // A just-written script can briefly be busy for exec in a threaded test.
    for _ in 0..20 {
        let stdout = spool.open_run().await.expect("run file");
        let output = spawn(
            script,
            &[("BUNDLE".into(), "kept".into())],
            "/dev/null",
            0,
            Pass::Full { resume: None },
            stdout,
            |command, stdout| {
                crate::producer_spawn::Descriptors::default().prepare(
                    command,
                    crate::producer_spawn::ChildStdios {
                        stdin: crate::producer_spawn::ChildStdio::Null,
                        stdout: crate::producer_spawn::ChildStdio::File(stdout),
                        stderr: crate::producer_spawn::ChildStdio::Piped,
                    },
                )
            },
        )
        .await;
        if !matches!(&output, Err(e) if e.raw_os_error() == Some(libc::ETXTBSY)) {
            return settle_child(&spool, Vec::new(), None, classify(&output)).await;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("fake helper stayed busy");
}

struct Fixture {
    dir: tempfile::TempDir,
    root: PathBuf,
    store: Arc<dyn Store>,
    library: i64,
}

async fn fixture() -> Fixture {
    let dir = test_tempdir().expect("scratch");
    let root = dir.path().to_path_buf();
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let library = store
        .create_library(&NewLibrary {
            name: "refit".into(),
            kind: LibraryKind::Movies,
            paths: vec![root.clone()],
            anime: false,
        })
        .await
        .expect("library")
        .id;
    Fixture {
        dir,
        root,
        store,
        library,
    }
}

/// A Profile `profile` title with an enhancement layer whose complete title
/// facts are published; `fel` also stores the FEL route's verdict for it.
async fn title(fx: &Fixture, name: &str, profile: i64, fel: bool) -> MediaFile {
    let store = &fx.store;
    let item = store
        .insert_item(&NewItem {
            library_id: fx.library,
            kind: ItemKind::Movie,
            parent_id: None,
            title: name.into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let path = fx.dir.path().join(format!("{name}.mkv"));
    tokio::fs::write(&path, name.as_bytes())
        .await
        .expect("source");
    let (size, mtime) = snapshot(&path).await.expect("snapshot");
    let verdict = serde_json::to_value(FelVerdict::unmeasurable("d".repeat(64), size, mtime, 1))
        .expect("verdict");
    // Only a Profile 7 row takes a FEL verdict through the store; another
    // profile's probe document carries one as if a probe had written it.
    let mut raw = serde_json::json!({"streams":[{"index":0,"codec_type":"video"}]});
    if fel && profile != 7 {
        raw[plurx_core::transcode::dv_fel_qualification::PROBE_KEY] = verdict.clone();
    }
    let id = store
        .upsert_file(
            item,
            path.to_str().expect("path"),
            size,
            mtime,
            &ProbeResult {
                video_codec: Some("hevc".into()),
                // The coarse HDR column is independent of the numeric DV
                // configuration and is the delivery predicate's first check.
                hdr: Some("dolby_vision".into()),
                dolby_vision: DolbyVisionFacts {
                    profile: Some(profile),
                    // New serving selections need the numeric configuration
                    // fields, independently of a complete FEL/refit verdict.
                    level: Some(6),
                    bl_compat_id: Some(1),
                    rpu_present: Some(true),
                    el_present: Some(true),
                    in_band_only: false,
                },
                raw_json: Some(raw.to_string()),
                ..Default::default()
            },
        )
        .await
        .expect("DV file");
    let scanner = "a".repeat(64);
    let demand = store
        .dv_title_demands(&scanner, 0, now_ms())
        .await
        .expect("title demand")
        .into_iter()
        .find(|d| d.file_id == id)
        .expect("title demand for the file");
    let revision = store
        .bind_dv_title_demand(demand.probe_revision, &scanner, 1, 1_000)
        .await
        .expect("bind")
        .expect("bound");
    let now = now_ms();
    let EnqueueOutcome::Accepted { job_id, .. } = store
        .enqueue_job(EnqueueJob {
            id: uuid::Uuid::new_v4().to_string(),
            payload: JobPayload::DvTitleScan {
                file_id: id,
                source_size: size,
                source_mtime: mtime,
                probe_revision: revision,
                scanner_digest: scanner.clone(),
            },
            dedupe_key: format!("dv-title:{name}"),
            priority: 0,
            not_before_ms: now,
            now_ms: now,
            request: JobRequest {
                scope: "dv-title".into(),
                request_id: format!("title-{name}"),
                request_digest: "e".repeat(64),
                consumer_kind: "dv_title_scan".into(),
                consumer_ref: id.to_string(),
                target_node_id: None,
                deadline_ms: None,
                retain_identity: false,
            },
        })
        .await
        .expect("title job")
    else {
        panic!("title job accepted");
    };
    let job = claim(store, &job_id, JobKind::DvTitleScan).await;
    let stats = complete_title_stats(fel && profile == 7);
    store
        .publish_dv_title_job(PublishTitleJob {
            token: job.token.expect("token"),
            output: TitleOutput {
                file_id: id,
                probe_revision: revision,
                source_size: size,
                source_mtime: mtime,
                scanner_digest: scanner,
                stats,
            },
            m7: None,
            now_ms: now_ms(),
        })
        .await
        .expect("title facts");
    if fel && profile == 7 {
        assert!(store
            .put_dv_fel_verdict(id, size, mtime, &verdict)
            .await
            .expect("FEL verdict"));
    }
    store.get_file(id).await.expect("file").expect("file")
}

fn complete_title_stats(fel: bool) -> DvTitleStats {
    DvTitleStats {
        schema: 1,
        complete: true,
        decoded_frames: 216,
        valid_l1_frames: 216,
        missing_l1_frames: 0,
        invalid_l1_frames: 0,
        max_l1_pq: Some(3900),
        mastering_luminance: TitleConstant::Unknown,
        mastering_primaries: TitleConstant::Unknown,
        el_kind: if fel {
            TitleConstant::Consistent(plurx_core::scan::dv_title::TitleElKind::Fel)
        } else {
            TitleConstant::Consistent(plurx_core::scan::dv_title::TitleElKind::Mel)
        },
    }
}

pub async fn seed_preparation_refit(store: &Arc<dyn Store>, file: &MediaFile) -> String {
    use plurx_core::store::dv_title_jobs::{AnalysisTitleOutcome, AnalysisTitleOutput};

    let file_id = store
        .upsert_file(
            file.item_id,
            file.path.to_str().expect("fixture source path"),
            file.size,
            file.mtime,
            &ProbeResult {
                duration_ms: file.duration_ms,
                height: Some(2160),
                video_codec: Some("hevc".into()),
                hdr: Some("dolby_vision".into()),
                dolby_vision: DolbyVisionFacts {
                    profile: Some(7),
                    level: Some(6),
                    bl_compat_id: Some(1),
                    rpu_present: Some(true),
                    el_present: Some(true),
                    in_band_only: false,
                },
                raw_json: Some(
                    serde_json::json!({"streams":[{"index":0,"codec_type":"video"}]}).to_string(),
                ),
                ..ProbeResult::default()
            },
        )
        .await
        .expect("Profile 7 source");
    assert_eq!(file_id, file.id);
    assert_eq!(
        store
            .publish_dv_title_from_analysis(AnalysisTitleOutput {
                file_id,
                source_size: file.size,
                source_mtime: file.mtime,
                scanner_digest: "a".repeat(64),
                scanner_generation: 1,
                stats: complete_title_stats(true),
            })
            .await
            .expect("publish title aggregate"),
        AnalysisTitleOutcome::Published,
    );
    let found = demand(store, file_id).await.expect("F+ demand");
    let source = source(&found, &helper());
    let stats = dv_refit_title::parse(MICHAEL5400.as_bytes()).expect("recorded helper output");
    let (_, settlement) = fit_with(store, &source, Ok(HelperRun::Stats(stats))).await;
    assert!(
        settlement.is_none(),
        "the attempt published: {settlement:?}"
    );
    let table = table(store, file_id).await;
    assert_eq!(table.title.verdict, RefitVerdict::Fitted);
    table.title.curve_digest
}

async fn claim(store: &Arc<dyn Store>, id: &str, kind: JobKind) -> BackgroundJob {
    let candidate = store.background_job(id).await.expect("job").expect("job");
    let now = now_ms();
    crate::background_jobs::claim_with_resolution(
        store.as_ref(),
        &candidate,
        ClaimJob {
            job_id: id.into(),
            expected_revision: candidate.revision,
            node_id: "refit-node".into(),
            boot_id: uuid::Uuid::new_v4().to_string(),
            claim_id: uuid::Uuid::new_v4().to_string(),
            kind,
            payload_version: 1,
            now_ms: now,
            dispatched_at_ms: now,
        },
    )
    .await
    .expect("claim")
    .expect("claimed")
    .0
}

async fn demand_for(store: &Arc<dyn Store>, file: i64, helper: &str) -> Option<RefitDemand> {
    store
        .dv_refit_demands(
            helper,
            FIT_VERSION,
            true,
            RefitWalk::Files { after_file_id: 0 },
            16,
        )
        .await
        .expect("F+ demand")
        .into_iter()
        .find(|d| d.file_id == file)
}

async fn demand(store: &Arc<dyn Store>, file: i64) -> Option<RefitDemand> {
    demand_for(store, file, &helper()).await
}

fn source(demand: &RefitDemand, helper: &str) -> RefitSource {
    source_of(demand, helper, Method::Full).expect("a selected video stream")
}

/// Enqueue (or reuse the queued job) and claim the file's fit, as
/// `RefitTask::start` does.
async fn attempt(
    store: &Arc<dyn Store>,
    source: &RefitSource,
) -> (BackgroundJob, ActiveBackgroundJob) {
    let job_id = match store
        .enqueue_job(enqueue_request(source, now_ms()))
        .await
        .expect("enqueue")
    {
        EnqueueOutcome::Accepted { job_id, .. }
        | EnqueueOutcome::Existing {
            job_id,
            cancelled: false,
            ..
        } => job_id,
        other => panic!("fit accepted: {other:?}"),
    };
    let candidate = store
        .background_job(&job_id)
        .await
        .expect("job")
        .expect("job");
    let now = now_ms();
    let (job, deadline) = crate::background_jobs::claim_with_resolution(
        store.as_ref(),
        &candidate,
        ClaimJob {
            job_id,
            expected_revision: candidate.revision,
            node_id: "refit-node".into(),
            boot_id: uuid::Uuid::new_v4().to_string(),
            claim_id: uuid::Uuid::new_v4().to_string(),
            kind: JobKind::DvRefit,
            payload_version: 1,
            now_ms: now,
            dispatched_at_ms: now,
        },
    )
    .await
    .expect("claim")
    .expect("claimed");
    let active = ActiveBackgroundJob::start(
        Arc::clone(store),
        Arc::new(plurx_core::cluster::coordination::UnclusteredJobAuthority),
        job.token.clone().expect("token"),
        deadline,
        JobKind::DvRefit,
    )
    .await
    .expect("active");
    (job, active)
}

/// One whole attempt with a fake helper's answer.
async fn fit_with(
    store: &Arc<dyn Store>,
    source: &RefitSource,
    run: Result<HelperRun, RunError>,
) -> (BackgroundJob, Option<JobSettlement>) {
    let (job, active) = attempt(store, source).await;
    let fence = active.fence();
    let settlement = settle_run(&fence, &job, source, run).await;
    if let Some(settlement) = settlement.clone() {
        fence.settle(settlement).await.expect("settle");
    }
    active.finish().await;
    (job, settlement)
}

async fn state(store: &Arc<dyn Store>, job: &BackgroundJob) -> JobState {
    store
        .background_job(&job.id)
        .await
        .expect("job")
        .expect("job")
        .state
}

async fn table(
    store: &Arc<dyn Store>,
    file: i64,
) -> plurx_core::store::dv_refit_jobs::RefitCurveTable {
    store
        .dv_refit_curves(file)
        .await
        .expect("curves")
        .expect("a current curve table")
}

fn digest_of(table: &plurx_core::store::dv_refit_jobs::RefitCurveTable) -> String {
    let served: Vec<_> = table
        .scenes
        .iter()
        .map(|s| s.curves.as_ref().map(|c| c.quantised()))
        .collect();
    dv_refit_title::curve_digest(table.scenes.iter().zip(&served).map(|(s, q)| DigestScene {
        first_frame: s.first_frame as u64,
        frames: s.frames as u64,
        first_pts: s.first_pts,
        end_pts: s.end_pts,
        time_base: &s.time_base,
        coefficients: q.as_ref(),
    }))
}

#[tokio::test]
async fn demand_selects_current_fel_titles_only() {
    let fx = fixture().await;
    let fel = title(&fx, "fel", 7, true).await;
    let mel = title(&fx, "mel", 7, false).await;
    let p8 = title(&fx, "p8", 8, true).await;
    let found = demand(&fx.store, fel.id)
        .await
        .expect("a P7 FEL title is demanded");
    assert_eq!(
        (found.source_size, found.source_mtime),
        (fel.size, fel.mtime)
    );
    assert!(found.queued.is_none() && found.stored_video_index.is_none());
    assert!(
        demand(&fx.store, mel.id).await.is_none(),
        "no FEL facts: MEL or unknown"
    );
    assert!(demand(&fx.store, p8.id).await.is_none(), "not Profile 7");
    let src = source(&found, &helper());
    assert_eq!(src.video_index, 0);
    let run = run_fake(&fx.root, &fake(&fx.root, "demand", &mixed(), "")).await;
    let (job, settlement) = fit_with(&fx.store, &src, run).await;
    assert!(settlement.is_none(), "{settlement:?}");
    assert_eq!(state(&fx.store, &job).await, JobState::Succeeded);
    assert!(
        demand(&fx.store, fel.id).await.is_none(),
        "current after publication"
    );
    assert!(
        demand_for(&fx.store, fel.id, &"f".repeat(64))
            .await
            .is_some(),
        "another helper identity makes the fit stale"
    );
    // A fresh probe moves the title generation and drops the published
    // title facts: no demand until the title scan publishes them again.
    fx.store
        .upsert_file(
            fel.item_id,
            fel.path.to_str().expect("path"),
            fel.size,
            fel.mtime,
            &ProbeResult {
                video_codec: Some("hevc".into()),
                dolby_vision: DolbyVisionFacts {
                    profile: Some(7),
                    rpu_present: Some(true),
                    el_present: Some(true),
                    ..Default::default()
                },
                raw_json: Some("{}".into()),
                ..Default::default()
            },
        )
        .await
        .expect("reprobe");
    assert!(demand(&fx.store, fel.id).await.is_none());
}

/// Decision C: the job runs only while one platform's switch is on.
#[cfg(feature = "test-support")]
pub async fn demand_runs_only_while_a_platform_switch_is_on<A>(
    app: impl FnOnce(&Path, Arc<dyn Store>, &str) -> (ProbeDeps, A),
) {
    let fx = fixture().await;
    let (state, _app) = app(fx.dir.path(), Arc::clone(&fx.store), "refit-node");
    assert!(
        !enabled(state.store.as_ref()).await.expect("settings"),
        "default off"
    );
    for key in plurx_core::store::keys::DV_REFIT_PLATFORMS {
        fx.store.put_setting(key, "1").await.expect("on");
        assert!(
            enabled(state.store.as_ref()).await.expect("settings"),
            "{key}"
        );
        fx.store.put_setting(key, "0").await.expect("off");
    }
    assert!(!enabled(state.store.as_ref()).await.expect("settings"));
    let mut turns = MethodTurns::default();
    assert!(RefitTask::start(&state, "boot", &mut turns)
        .await
        .expect("start")
        .is_none());
}

#[tokio::test]
async fn a_fake_helper_run_publishes_solved_and_refused_scenes() {
    let fx = fixture().await;
    let file = title(&fx, "mixed", 7, true).await;
    let src = source(
        &demand(&fx.store, file.id).await.expect("demand"),
        &helper(),
    );
    let run = run_fake(&fx.root, &fake(&fx.root, "mixed", &mixed(), "")).await;
    assert!(matches!(run, Ok(HelperRun::Stats(_))), "{run:?}");
    let (_, settlement) = fit_with(&fx.store, &src, run).await;
    assert!(settlement.is_none(), "{settlement:?}");
    let table = table(&fx.store, file.id).await;
    assert_eq!(table.title.verdict, RefitVerdict::Fitted);
    assert_eq!(table.title.fit_version, FIT_VERSION);
    assert_eq!(table.title.helper_identity, helper());
    assert!(table.title.gain.is_some_and(|g| g > 0.05));
    let served: Vec<bool> = table.scenes.iter().map(|s| s.curves.is_some()).collect();
    assert_eq!(served, [true, true, false]);
    // Scenes are keyed by presentation time, [first_ptsᵢ, first_ptsᵢ₊₁).
    let keys: Vec<(i64, i64, i64)> = table
        .scenes
        .iter()
        .map(|s| (s.first_frame, s.first_pts, s.end_pts))
        .collect();
    assert_eq!(keys, [(0, 125, 2140), (48, 2141, 6172), (144, 6173, 9196)]);
    // The stored integers and keys reproduce the stored digest.
    assert_eq!(digest_of(&table), table.title.curve_digest);
    // And the same table by its digest.
    assert_eq!(
        fx.store
            .dv_refit_curves_by_digest(file.id, &table.title.curve_digest)
            .await
            .expect("by digest"),
        Some(table)
    );
}

/// A fit-method upgrade stops new selections without rewriting a table an
/// existing session pinned, including its legacy off-grid coefficients.
#[tokio::test]
async fn new_refit_selections_require_current_method_but_legacy_pins_keep_exact_curves() {
    use crate::dv_refit_serving::{current_table, digest_bytes, pinned_table};

    let fx = fixture().await;
    let file = title(&fx, "fit-method-upgrade", 7, true).await;
    // Check the persisted fixture independently of the compound predicate.
    assert_eq!(file.hdr.as_deref(), Some("dolby_vision"));
    assert_eq!(file.dolby_vision.profile, Some(7));
    assert_eq!(file.dolby_vision.bl_compat_id, Some(1));
    assert_eq!(file.dolby_vision.level, Some(6));
    assert!(
        plurx_core::playback::file_can_convert_to_p81(&file),
        "the fixture must be eligible for new selections before testing fit versions"
    );
    let src = source(
        &demand(&fx.store, file.id).await.expect("demand"),
        &helper(),
    );
    let legacy_version = "dv-refit-safe-v1";
    assert_ne!(
        FIT_VERSION, legacy_version,
        "the method upgrade is versioned"
    );
    let (mut legacy_title, mut legacy_scenes) =
        dv_refit_title::fit(dv_refit_title::parse(mixed().as_bytes()).expect("run"))
            .rows(&src)
            .expect("rows");
    legacy_title.fit_version = legacy_version.into();
    let legacy_coefficients = legacy_scenes[0]
        .coefficients
        .as_mut()
        .expect("first scene fitted");
    // Retained v1 curves need not lie on the new method's Q12 grid.
    legacy_coefficients.chroma[0][0] += 1;
    let legacy_coefficients = legacy_coefficients.clone();
    let legacy_pts = legacy_scenes[0].first_pts;
    legacy_title.curve_digest =
        dv_refit_title::curve_digest(legacy_scenes.iter().map(|s| DigestScene {
            first_frame: s.first_frame as u64,
            frames: s.frames as u64,
            first_pts: s.first_pts,
            end_pts: s.end_pts,
            time_base: &s.time_base,
            coefficients: s.coefficients.as_ref(),
        }));
    let legacy_digest = digest_bytes(&legacy_title.curve_digest).expect("legacy digest");
    let mut request = enqueue_request(&src, now_ms());
    let JobPayload::DvRefit { fit_version, .. } = &mut request.payload else {
        panic!("refit payload");
    };
    *fit_version = legacy_version.into();
    request.dedupe_key = format!("dv-refit:{}", "f".repeat(64));
    request.request.request_id = "f".repeat(64);
    request.request.request_digest = "f".repeat(64);
    let EnqueueOutcome::Accepted { job_id, .. } = fx
        .store
        .enqueue_job(request)
        .await
        .expect("enqueue legacy fit")
    else {
        panic!("legacy fit accepted");
    };
    let job = claim(&fx.store, &job_id, JobKind::DvRefit).await;
    assert!(matches!(
        fx.store
            .publish_dv_refit_job(PublishRefitJob {
                token: job.token.expect("token"),
                title: legacy_title,
                scenes: legacy_scenes,
                now_ms: now_ms(),
            })
            .await
            .expect("publish legacy fit"),
        JobPublishOutcome::Published { .. }
    ));
    assert!(current_table(fx.store.as_ref(), &file)
        .await
        .expect("current selection")
        .is_none());
    let pinned = pinned_table(fx.store.as_ref(), &file, legacy_digest)
        .await
        .expect("legacy pin")
        .expect("legacy table retained");
    assert_eq!(
        pinned
            .curves_at(legacy_pts)
            .expect("legacy scene")
            .quantised(),
        legacy_coefficients
    );

    let found = demand(&fx.store, file.id)
        .await
        .expect("new method demanded");
    let src = source(&found, &helper());
    let output = dv_refit_title::parse(mixed().as_bytes()).expect("run");
    let (_, settlement) = fit_with(&fx.store, &src, Ok(HelperRun::Stats(output))).await;
    assert!(settlement.is_none(), "{settlement:?}");
    let current = table(&fx.store, file.id).await;
    assert_eq!(current.title.fit_version, FIT_VERSION);
    assert_eq!(current.title.verdict, RefitVerdict::Fitted);
    assert_eq!(digest_of(&current), current.title.curve_digest);
    let selected = current_table(fx.store.as_ref(), &file)
        .await
        .expect("current selection")
        .expect("current method selected");
    assert_eq!(selected.digest(), current.title.curve_digest);
    assert_ne!(selected.digest(), pinned.digest());
    let retained = pinned_table(fx.store.as_ref(), &file, legacy_digest)
        .await
        .expect("superseded legacy pin")
        .expect("legacy table retained after replacement");
    assert_eq!(retained.digest(), pinned.digest());
    assert_eq!(
        retained
            .curves_at(legacy_pts)
            .expect("legacy scene")
            .quantised(),
        legacy_coefficients
    );
}

#[tokio::test]
async fn degenerate_and_low_gain_titles_store_identity_curves() {
    let fx = fixture().await;
    for (name, output, reason) in [
        (
            "degenerate",
            recorded(&[(48, stats(12, 0, 0), stats(12, 0, 1))], 12),
            "scene_refresh_flag",
        ),
        (
            "low-gain",
            recorded(
                &[
                    (48, stats(2, 20, 0), stats(2, 20, 1)),
                    (48, stats(2, 20, 2), stats(2, 20, 3)),
                ],
                48,
            ),
            "floor",
        ),
    ] {
        let file = title(&fx, name, 7, true).await;
        let src = source(
            &demand(&fx.store, file.id).await.expect("demand"),
            &helper(),
        );
        let run = run_fake(&fx.root, &fake(&fx.root, name, &output, "")).await;
        let (_, settlement) = fit_with(&fx.store, &src, run).await;
        assert!(settlement.is_none(), "{name}: {settlement:?}");
        let table = table(&fx.store, file.id).await;
        assert_eq!(table.title.verdict, RefitVerdict::Identity, "{name}");
        assert!(
            table
                .title
                .reason
                .as_deref()
                .is_some_and(|r| r.contains(reason)),
            "{name}"
        );
        assert!(
            !table.scenes.is_empty() && table.scenes.iter().all(|s| s.curves.is_none()),
            "{name}"
        );
    }
}

#[tokio::test]
async fn the_digest_is_stable_across_two_identical_runs() {
    let fx = fixture().await;
    let mut digests = Vec::new();
    for name in ["first", "second"] {
        let file = title(&fx, name, 7, true).await;
        let src = source(
            &demand(&fx.store, file.id).await.expect("demand"),
            &helper(),
        );
        let run = run_fake(&fx.root, &fake(&fx.root, name, MICHAEL5400, "")).await;
        fit_with(&fx.store, &src, run).await;
        digests.push(table(&fx.store, file.id).await.title.curve_digest);
    }
    assert_eq!(digests[0], digests[1]);
    let recorded = dv_refit_title::fit(dv_refit_title::parse(MICHAEL5400.as_bytes()).expect("run"));
    assert_eq!(digests[0], recorded.curve_digest);
}

/// What a FEL recipe cites: the stored whole-title pass, only for its own
/// helper, stream, frame count and mode.
#[cfg(test)]
#[tokio::test]
async fn a_fel_recipe_cites_only_its_own_titles_pairing_record() {
    use plurx_core::transcode::dv_processing::{DvProcessingMode, DvTitlePairing};
    let fx = fixture().await;
    let file = title(&fx, "pairing", 7, true).await;
    let manager = crate::transcode::TranscodeManager::new(
        Arc::clone(&fx.store),
        fx.root.join("transcode"),
        plurx_core::transcode::EncoderCaps::default(),
        plurx_core::transcode::Pipeline::Cpu,
    );
    let probe = |frames: i64, complete: bool| {
        let mut stats = complete_title_stats(true);
        stats.decoded_frames = frames.try_into().expect("frames");
        stats.complete = complete;
        serde_json::json!({ plurx_core::scan::dv_title::PROBE_FIELD: stats }).to_string()
    };
    let fel = DvProcessingMode::Fel;
    let unmeasured = manager
        .title_pairing(&file, fel, 0, &helper(), Some(&probe(216, true)))
        .await;
    assert_eq!(unmeasured, DvTitlePairing::Unproven);

    let src = source(
        &demand(&fx.store, file.id).await.expect("demand"),
        &helper(),
    );
    let run = run_fake(&fx.root, &fake(&fx.root, "pairing", MICHAEL5400, "")).await;
    fit_with(&fx.store, &src, run).await;
    let frames = table(&fx.store, file.id).await.title.frames;
    let whole = probe(frames, true);
    assert!(matches!(
        manager
            .title_pairing(&file, fel, 0, &helper(), Some(&whole))
            .await,
        DvTitlePairing::Proven { .. }
    ));
    let other = "d".repeat(64);
    for (what, mode, stream, identity, document) in [
        ("another helper", fel, 0, other.as_str(), whole.clone()),
        ("another stream", fel, 1, &helper(), whole.clone()),
        ("another count", fel, 0, &helper(), probe(frames + 1, true)),
        ("a partial scan", fel, 0, &helper(), probe(frames, false)),
        ("no FEL", DvProcessingMode::BaseRpu, 0, &helper(), whole),
    ] {
        assert_eq!(
            manager
                .title_pairing(&file, mode, stream, identity, Some(&document))
                .await,
            DvTitlePairing::Unproven,
            "{what}"
        );
    }
}

/// A decoder can fail before the timestamp queues see the gap. Exercise the
/// full helper's proven-drift refusal through publication and recipe lookup.
#[tokio::test]
async fn a_proven_layer_gap_survives_publication_as_a_pairing_refusal() {
    use plurx_core::transcode::dv_processing::{DvProcessingMode, DvTitlePairing};
    let fx = fixture().await;
    let file = title(&fx, "layer-gap", 7, true).await;
    let src = source(
        &demand(&fx.store, file.id).await.expect("demand"),
        &helper(),
    );
    let reason = "base picture gap with displaced enhancement-layer restarts";
    let script = fake(
        &fx.root,
        "layer-gap",
        "",
        &format!("echo 'Segment refused: {reason}' >&2; exit 4"),
    );
    let (_, settlement) = fit_with(&fx.store, &src, run_fake(&fx.root, &script).await).await;
    assert!(settlement.is_none());
    assert!(demand(&fx.store, file.id).await.is_none());
    let stored = table(&fx.store, file.id).await;
    assert_eq!(stored.title.verdict, RefitVerdict::Refused);
    assert!(stored.scenes.is_empty());

    let manager = crate::transcode::TranscodeManager::new(
        Arc::clone(&fx.store),
        fx.root.join("transcode"),
        plurx_core::transcode::EncoderCaps::default(),
        plurx_core::transcode::Pipeline::Cpu,
    );
    let fel = DvProcessingMode::Fel;
    assert_eq!(
        manager.title_pairing(&file, fel, 0, &helper(), None).await,
        DvTitlePairing::Refused {
            reason: reason.into()
        }
    );
    assert_eq!(
        manager.title_pairing(&file, fel, 1, &helper(), None).await,
        DvTitlePairing::Unproven
    );
}

/// Decision D through the real child owner: exit 3 is a content refusal,
/// stored as refused; exit 1 and a signal are retried, whatever stderr says.
#[tokio::test]
async fn a_content_refusal_is_recorded_and_other_failures_retry() {
    let fx = fixture().await;
    let file = title(&fx, "refused", 7, true).await;
    let src = source(
        &demand(&fx.store, file.id).await.expect("demand"),
        &helper(),
    );
    let reason = "full-resolution enhancement layer is not supported";
    let run = run_fake(
        &fx.root,
        &fake(
            &fx.root,
            "refused",
            "",
            &format!("echo 'a decoder note' >&2; echo 'Segment refused: {reason}' >&2; exit 3"),
        ),
    )
    .await;
    assert!(
        matches!(&run, Ok(HelperRun::Refused(r)) if r == reason),
        "{run:?}"
    );
    let (_, settlement) = fit_with(&fx.store, &src, run).await;
    assert!(settlement.is_none());
    let table = table(&fx.store, file.id).await;
    assert_eq!(table.title.verdict, RefitVerdict::Refused);
    assert_eq!(table.title.reason.as_deref(), Some(reason));
    assert!(table.scenes.is_empty());
    assert!(demand(&fx.store, file.id).await.is_none());
    for (name, tail) in [
        (
            "io",
            "echo 'Segment refused: cannot read the source' >&2; exit 1",
        ),
        ("silent", "exit 1"),
        ("killed", "kill -9 $$"),
    ] {
        let run = run_fake(&fx.root, &fake(&fx.root, name, "", tail)).await;
        assert!(
            matches!(run, Err(RunError::Transient(_))),
            "{name}: {run:?}"
        );
        let file = title(&fx, name, 7, true).await;
        let src = source(
            &demand(&fx.store, file.id).await.expect("demand"),
            &helper(),
        );
        let (job, settlement) = fit_with(&fx.store, &src, run).await;
        assert!(
            matches!(settlement, Some(JobSettlement::Retry { .. })),
            "{name}: {settlement:?}"
        );
        assert_eq!(state(&fx.store, &job).await, JobState::Queued, "{name}");
    }
}

/// Decisions E and I: malformed output fails, deterministically; the
/// identity stays terminal; the jobs page offers Retry, which lifts it.
#[cfg(feature = "test-support")]
pub async fn malformed_output_fails_terminally_until_retried(
    summary: impl Fn(&BackgroundJob, i64) -> serde_json::Value,
) {
    let fx = fixture().await;
    let good = mixed();
    for (name, output) in [
        ("truncated", good[..good.len() / 2].to_owned()),
        (
            "no-summary",
            good.lines().take(3).collect::<Vec<_>>().join("\n"),
        ),
        ("garbage", "not json\n".to_owned()),
    ] {
        let file = title(&fx, name, 7, true).await;
        let src = source(
            &demand(&fx.store, file.id).await.expect("demand"),
            &helper(),
        );
        let run = run_fake(&fx.root, &fake(&fx.root, name, &output, "")).await;
        assert!(
            matches!(run, Err(RunError::Malformed(_))),
            "{name}: {run:?}"
        );
        let (job, settlement) = fit_with(&fx.store, &src, run).await;
        assert!(
            matches!(settlement, Some(JobSettlement::Fail { .. })),
            "{name}"
        );
        let failed = fx
            .store
            .background_job(&job.id)
            .await
            .expect("job")
            .expect("job");
        assert_eq!(failed.state, JobState::Failed, "{name}");
        assert_eq!(
            summary(&failed, now_ms())["retry_supported"],
            serde_json::Value::Bool(true),
            "{name}: Retry is offered"
        );
        assert!(
            fx.store
                .dv_refit_curves(file.id)
                .await
                .expect("curves")
                .is_none(),
            "{name}"
        );
        assert!(
            demand(&fx.store, file.id).await.is_none(),
            "{name}: no automatic re-decode"
        );
        if name == "garbage" {
            fx.store
                .retry_background_job(
                    &job.id,
                    &uuid::Uuid::new_v4().to_string(),
                    1,
                    now_ms(),
                    None,
                )
                .await
                .expect("retry")
                .expect("retried");
            assert_eq!(
                demand(&fx.store, file.id)
                    .await
                    .and_then(|d| d.queued)
                    .map(|q| q.identity),
                Some(identity(&src)),
                "Retry clears the outcome and queues the same identity"
            );
        }
    }
}

/// Decision G: a newer title-scan generation that selects the same stream
/// rebinds the stored table instead of fitting again.
#[tokio::test]
async fn a_newer_generation_of_the_same_stream_rebinds() {
    let fx = fixture().await;
    let file = title(&fx, "rebind", 7, true).await;
    let found = demand(&fx.store, file.id).await.expect("demand");
    let src = source(&found, &helper());
    let run = run_fake(&fx.root, &fake(&fx.root, "rebind", &mixed(), "")).await;
    fit_with(&fx.store, &src, run).await;
    // As if the title had been read under an older generation.
    let mut older = rebind_of(
        &RefitDemand {
            stored_video_index: Some(0),
            ..found.clone()
        },
        &src,
    )
    .expect("a known stream rebinds");
    older.probe_revision += 7;
    fx.store.rebind_dv_refit(older).await.expect("rebind");
    let stale = demand(&fx.store, file.id)
        .await
        .expect("generation differs");
    assert_eq!(stale.stored_video_index, Some(0));
    let rebind = rebind_of(&stale, &source(&stale, &helper())).expect("rebind, no fit");
    fx.store.rebind_dv_refit(rebind).await.expect("rebind");
    assert!(demand(&fx.store, file.id).await.is_none());
    // Another stream is another identity: no rebind.
    let other = RefitSource {
        video_index: 1,
        ..source(&stale, &helper())
    };
    assert!(rebind_of(&stale, &other).is_none());
}

/// Yields are bounded: one that kept no new scene adds to a stall count,
/// and past the bound the attempt retries (counting against its limit).
#[tokio::test]
async fn stalled_yields_are_bounded() {
    let fx = fixture().await;
    let file = title(&fx, "stalled", 7, true).await;
    let src = source(
        &demand(&fx.store, file.id).await.expect("demand"),
        &helper(),
    );
    let (mut job, active) = attempt(&fx.store, &src).await;
    let stalled = |settlement: JobSettlement| match settlement {
        JobSettlement::Yield { checkpoint, .. } => checkpoint.and_then(|c| {
            c.get("refit_stalled_yields")
                .and_then(serde_json::Value::as_i64)
        }),
        _ => None,
    };
    assert_eq!(stalled(interrupted(&job, "node-a", 0, 0)), Some(1));
    job.checkpoint = Some(serde_json::json!({ "refit_stalled_yields": 3 }));
    assert_eq!(
        stalled(interrupted(&job, "node-a", 2, 5)),
        Some(0),
        "progress resets it"
    );
    let JobSettlement::Yield { checkpoint, .. } = interrupted(&job, "node-a", 2, 5) else {
        panic!("progress yields");
    };
    let mut kept = job.clone();
    kept.checkpoint = checkpoint;
    let now = now_ms();
    assert!(
        kept_elsewhere(&kept, "node-b", now),
        "another node would decode the kept scenes again"
    );
    assert!(!kept_elsewhere(&kept, "node-a", now));
    assert!(
        !kept_elsewhere(&kept, "node-b", now + 3 * 60 * 60 * 1000),
        "a node that stays away does not keep the job"
    );
    assert!(!kept_elsewhere(&job, "node-b", now));
    assert_eq!(stalled(interrupted(&job, "node-a", 2, 2)), Some(4));
    job.checkpoint = Some(serde_json::json!({ "refit_stalled_yields": MAX_STALLED_YIELDS }));
    assert!(matches!(
        interrupted(&job, "node-a", 2, 2),
        JobSettlement::Retry { error_code, .. } if error_code == "refit_preempted"
    ));
    active.finish().await;
}

/// A complete spool answers without running the helper: a fit-method
/// change re-solves the title from it.
#[tokio::test]
async fn a_complete_spool_re_solves_without_decoding() {
    let fx = fixture().await;
    let file = title(&fx, "spooled", 7, true).await;
    let spool = Spool::new(
        Spool::root(&fx.root.join("runtime")),
        file.id,
        file.size,
        file.mtime,
        0,
        &helper(),
    );
    spool
        .keep_complete(MICHAEL5400.to_owned())
        .await
        .expect("spooled");
    let never = fx.root.join("never.sh");
    executable(&never, "#!/bin/sh\nexit 1\n");
    let tools = ToolSet::refit_fixture(never).expect("tools");
    let run = super::super::dv_refit::run(&file, 0, &tools, &spool).await;
    let Ok(HelperRun::Stats(output)) = run else {
        panic!("{run:?}");
    };
    assert_eq!(
        output,
        dv_refit_title::parse(MICHAEL5400.as_bytes()).expect("run")
    );
}

#[tokio::test]
async fn refit_helper_reads_the_held_source_descriptor() {
    let fx = fixture().await;
    let file = title(&fx, "held-source", 7, true).await;
    let script = fx.root.join("read-held-source.sh");
    let data = fx.root.join("stats.jsonl");
    std::fs::write(&data, MICHAEL5400).expect("recorded helper output");
    executable(
        &script,
        &format!(
            "#!/bin/sh\n[ \"$(/bin/cat \"$2\")\" = held-source ] || exit 66\n/bin/cat '{}'\n",
            data.display()
        ),
    );
    let tools = ToolSet::refit_fixture(script).expect("tools");
    let spool = Spool::new(
        Spool::root(&fx.root.join("runtime")),
        file.id,
        file.size,
        file.mtime,
        0,
        &tools.refit_helper_identity(),
    );
    let run = super::super::dv_refit::run(&file, 0, &tools, &spool).await;
    let Ok(HelperRun::Stats(output)) = run else {
        panic!("{run:?}");
    };
    assert_eq!(
        output,
        dv_refit_title::parse(MICHAEL5400.as_bytes()).expect("recorded stats")
    );
}

/// A node crash bypasses `settle_child`; the next attempt recovers whole
/// initial or resumed lines before `open_run` truncates the old file.
#[tokio::test]
async fn a_crashed_fit_recovers_its_initial_and_resumed_scene_lines() {
    use std::io::Write;
    let dir = tempfile::tempdir().expect("scratch");
    let spool = spool_in(dir.path(), "crashed-helper");
    let lines: Vec<_> = MICHAEL5400
        .lines()
        .filter(|line| line.contains("refit_scene"))
        .map(str::to_owned)
        .collect();
    assert!(lines.len() >= 5, "fixture exercises both crash boundaries");
    let mut run = spool.open_run().await.expect("run file");
    write!(
        run,
        "{}\n{}",
        lines[..3].join("\n"),
        &lines[3][..lines[3].len() / 2]
    )
    .expect("interrupted initial output");
    drop(run);
    spool
        .recover_interrupted()
        .await
        .expect("initial crash recovered");
    assert_eq!(
        spool
            .partial()
            .await
            .into_iter()
            .map(|(line, _)| line)
            .collect::<Vec<_>>(),
        lines[..3]
    );
    let mut run = spool.open_run().await.expect("resumed run file");
    write!(
        run,
        "{}\n{}",
        lines[2..4].join("\n"),
        &lines[4][..lines[4].len() / 2]
    )
    .expect("interrupted resumed output");
    drop(run);
    spool
        .recover_interrupted()
        .await
        .expect("resumed crash recovered");
    assert_eq!(
        spool
            .partial()
            .await
            .into_iter()
            .map(|(line, _)| line)
            .collect::<Vec<_>>(),
        lines[..4]
    );
    drop(spool.open_run().await.expect("empty run file"));
    spool
        .recover_interrupted()
        .await
        .expect("crash before first line");
    assert_eq!(
        spool.partial().await.len(),
        4,
        "empty output preserves previous progress"
    );
}

/// Decision F through `execute`: a preemption mid-run keeps the helper's
/// whole scene lines and yields; the next attempt resumes at the last kept
/// scene's start, and the published table is the uninterrupted run's.
#[cfg(feature = "test-support")]
pub async fn a_preempted_fit_resumes_and_equals_an_uninterrupted_one<A>(
    app: impl FnOnce(&Path, Arc<dyn Store>, &str) -> (ProbeDeps, A),
) {
    let fx = fixture().await;
    fx.store
        .put_setting(
            plurx_core::store::keys::SW_POOL_THREADS,
            &super::super::dv_refit::RESERVED_THREADS.to_string(),
        )
        .await
        .expect("configured fit budget");
    let (state, _app) = app(fx.dir.path(), Arc::clone(&fx.store), "refit-node");
    std::fs::create_dir_all(fx.root.join("runtime")).expect("runtime");
    let file = title(&fx, "resumed", 7, true).await;
    let found = demand(&fx.store, file.id).await.expect("demand");
    let scenes: Vec<_> = (0..5)
        .map(|i| {
            (
                48 + 8 * i as u64,
                stats(12 - 3 * i, 1, i as u32),
                stats(12 - 3 * i, 1, 10 + i as u32),
            )
        })
        .collect();
    let lines = scene_lines(&scenes, 24);
    let whole = with_summary(&lines);
    let parsed: Vec<RefitScene> = lines
        .iter()
        .map(|l| RefitScene::from_line(l).expect("scene"))
        .collect();
    // The uninterrupted answer, for comparison.
    let expected = dv_refit_title::fit(dv_refit_title::parse(whole.as_bytes()).expect("whole"));
    // First run: three whole lines and half of a fourth, then it hangs.
    let first = fx.root.join("first.jsonl");
    std::fs::write(
        &first,
        format!(
            "{}\n{}",
            lines[..3].join("\n"),
            &lines[3][..lines[3].len() / 2]
        ),
    )
    .expect("first");
    // Second run: only from the third scene's start, as `--resume` asks.
    let rest = fx.root.join("rest.jsonl");
    std::fs::write(&rest, with_summary(&lines[2..])).expect("rest");
    let script = fx.root.join("resumable.sh");
    executable(
        &script,
        &format!(
            "#!/bin/sh\n[ \"$1\" = --refit-stats ] || exit 64\nif [ \"$6\" = --resume ]; then\n [ \"$7\" = {} ] && [ \"$8\" = {} ] || exit 66\n cat '{}'\n exit 0\nfi\ncat '{}'\nexec sleep 60\n",
            parsed[2].first_frame,
            parsed[2].first_pts,
            rest.display(),
            first.display()
        ),
    );
    let tools = Arc::new(ToolSet::refit_fixture(script).expect("tools"));
    let src = source(&found, &tools.refit_helper_identity());
    let spool = Spool::new(
        Spool::root(state.transcode.runtime_cache_dir()),
        src.file_id,
        src.source_size,
        src.source_mtime,
        src.video_index,
        &src.helper_identity,
    );
    let admit = || async {
        state
            .transcode
            .admit_dv_refit(super::super::dv_refit::RESERVED_THREADS)
            .await
            .expect("admit the original fit reservation")
    };
    // Preempted once the helper has written its lines.
    let (job, active) = attempt(&fx.store, &src).await;
    let shutdown = CancellationToken::new();
    let work = tokio::spawn(execute(
        state.clone(),
        file.clone(),
        src.clone(),
        Arc::clone(&tools),
        admit().await,
        job.clone(),
        active,
        None,
        Arc::default(),
        shutdown.clone(),
    ));
    let run_file = Spool::root(state.transcode.runtime_cache_dir());
    for _ in 0..200 {
        let written = std::fs::read_dir(&run_file)
            .ok()
            .and_then(|mut d| {
                d.find_map(|e| {
                    e.ok()
                        .filter(|e| e.path().extension().is_some_and(|x| x == "run"))
                })
            })
            .and_then(|e| std::fs::read(e.path()).ok())
            .map_or(0, |b| b.len());
        if written > lines[..3].join("\n").len() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    shutdown.cancel();
    let published = tokio::time::timeout(std::time::Duration::from_secs(20), work)
        .await
        .expect("execute returns")
        .expect("task");
    assert!(!published);
    let yielded = fx
        .store
        .background_job(&job.id)
        .await
        .expect("job")
        .expect("job");
    assert_eq!(yielded.state, JobState::Queued, "a preemption yields");
    assert_eq!(
        yielded
            .checkpoint
            .as_ref()
            .and_then(|c| c.get("refit_stalled_yields")),
        Some(&serde_json::json!(0)),
        "progress was kept"
    );
    let kept = spool.partial().await;
    assert_eq!(kept.len(), 3, "the torn fourth line is not kept");
    assert!(kept
        .iter()
        .zip(&lines)
        .all(|((line, _), want)| line == want));
    // The next attempt resumes and publishes the uninterrupted table, once
    // the yield's short back-off has passed.
    let wait = yielded.not_before_ms.saturating_sub(now_ms()).max(0) as u64 + 50;
    tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
    let again = demand(&fx.store, file.id).await.expect("still demanded");
    assert_eq!(again.queued.as_ref().map(|q| &q.job_id), Some(&job.id));
    // The title's quick fit, still queued when the full one lands.
    let quick = quick_source(
        &quick_demand(&fx.store, file.id)
            .await
            .expect("quick demand"),
    );
    let EnqueueOutcome::Accepted { job_id, .. } = fx
        .store
        .enqueue_job(enqueue_request(&quick, now_ms()))
        .await
        .expect("enqueue")
    else {
        panic!("the quick fit is queued");
    };
    let leftover = Some(job_id.clone());
    let (job, active) = attempt(&fx.store, &src).await;
    let published = execute(
        state.clone(),
        file.clone(),
        src.clone(),
        Arc::clone(&tools),
        admit().await,
        job.clone(),
        active,
        leftover,
        Arc::default(),
        CancellationToken::new(),
    )
    .await;
    assert!(published, "{:?}", fx.store.background_job(&job.id).await);
    let left = fx.store.background_job(&job_id).await.expect("job");
    assert_eq!(left.expect("job").state, JobState::Cancelled);
    let table = table(&fx.store, file.id).await;
    assert_eq!(table.title.curve_digest, expected.curve_digest);
    assert_eq!(table.scenes.len(), 5);
    assert!(
        spool.partial().await.is_empty(),
        "the partial lines became the complete spool"
    );
    assert!(spool.complete().await.is_some());
    let listed = super::super::dv_refit::list(&Spool::root(state.transcode.runtime_cache_dir()));
    assert_eq!(listed.iter().filter(|e| e.complete).count(), 1);
}

/// A cancel from the jobs page while the helper runs: the child is reaped,
/// nothing is published, and the identity stays terminal.
#[cfg(feature = "test-support")]
pub async fn a_cancelled_fit_publishes_nothing_and_stays_terminal<A>(
    app: impl FnOnce(&Path, Arc<dyn Store>, &str) -> (ProbeDeps, A),
) {
    let fx = fixture().await;
    fx.store
        .put_setting(
            plurx_core::store::keys::SW_POOL_THREADS,
            &super::super::dv_refit::RESERVED_THREADS.to_string(),
        )
        .await
        .expect("configured fit budget");
    let (state, _app) = app(fx.dir.path(), Arc::clone(&fx.store), "refit-node");
    std::fs::create_dir_all(fx.root.join("runtime")).expect("runtime");
    let file = title(&fx, "cancelled", 7, true).await;
    let found = demand(&fx.store, file.id).await.expect("demand");
    let script = fx.root.join("hang.sh");
    executable(&script, "#!/bin/sh\nexec sleep 60\n");
    let tools = Arc::new(ToolSet::refit_fixture(script).expect("tools"));
    let src = source(&found, &tools.refit_helper_identity());
    let (job, active) = attempt(&fx.store, &src).await;
    let shutdown = CancellationToken::new();
    let admission = state
        .transcode
        .admit_dv_refit(super::super::dv_refit::RESERVED_THREADS)
        .await
        .expect("admit the original fit reservation");
    let work = tokio::spawn(execute(
        state.clone(),
        file.clone(),
        src.clone(),
        Arc::clone(&tools),
        admission,
        job.clone(),
        active,
        None,
        Arc::default(),
        shutdown.clone(),
    ));
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    fx.store
        .cancel_job(CancelJob {
            job_id: job.id.clone(),
            now_ms: now_ms(),
        })
        .await
        .expect("cancel from the jobs page");
    shutdown.cancel();
    let published = tokio::time::timeout(std::time::Duration::from_secs(20), work)
        .await
        .expect("reaped")
        .expect("task");
    assert!(!published);
    assert!(fx
        .store
        .dv_refit_curves(file.id)
        .await
        .expect("curves")
        .is_none());
    assert!(matches!(
        self::state(&fx.store, &job).await,
        JobState::Cancelling | JobState::Cancelled
    ));
    assert!(
        demand_for(&fx.store, file.id, &src.helper_identity)
            .await
            .is_none(),
        "a cancel stops automatic demand"
    );
}

/// A publication whose rows fail their own check is not sent, and the
/// attempt fails rather than retrying the same rows.
#[tokio::test]
async fn rows_that_fail_their_check_fail_the_attempt() {
    let fx = fixture().await;
    let file = title(&fx, "invalid", 7, true).await;
    let src = source(
        &demand(&fx.store, file.id).await.expect("demand"),
        &helper(),
    );
    let output = dv_refit_title::parse(mixed().as_bytes()).expect("run");
    let (mut title_row, scenes) = dv_refit_title::fit(output).rows(&src).expect("rows");
    title_row.curve_digest = "0".repeat(64);
    let (job, active) = attempt(&fx.store, &src).await;
    let fence = active.fence();
    assert!(matches!(
        fence.publish_dv_refit(title_row, scenes).await,
        Ok(RefitPublication::Invalid(_))
    ));
    assert!(fence
        .settle(JobSettlement::Fail {
            error_code: "refit_rows_invalid".into()
        })
        .await
        .expect("settle"));
    active.finish().await;
    assert_eq!(state(&fx.store, &job).await, JobState::Failed);
    assert!(fx
        .store
        .dv_refit_curves(file.id)
        .await
        .expect("curves")
        .is_none());
}

#[cfg(feature = "test-support")]
pub async fn disabling_all_platforms_yields_active_catalogue_work_until_reenabled<A>(
    app: impl FnOnce(&Path, Arc<dyn Store>, &str) -> (ProbeDeps, A),
) {
    let fx = fixture().await;
    let (state, _app) = app(fx.dir.path(), Arc::clone(&fx.store), "refit-node");
    let mut task = RefitTask {
        work: Box::pin(async { false }),
        cancel: CancellationToken::new(),
        job_id: "paused-refit".into(),
        file_id: 1,
        probe_pipeline: "probe".into(),
        probe_after: None,
        progress: None,
    };
    assert!(task.should_yield(&state).await.expect("disabled"));
    fx.store
        .put_setting(plurx_core::store::keys::DV_REFIT_PLATFORMS[0], "1")
        .await
        .expect("enable");
    assert!(!task
        .should_yield(&state)
        .await
        .expect("enabled without preempting probes"));

    // A full fit past its slice, with an index build waiting for the disk.
    let film = title(&fx, "slice", 7, true).await;
    fx.store
        .put_setting("jobs.source_readers_per_root", "1")
        .await
        .expect("one background reader");
    let end = now_ms();
    let start = end - plurx_core::store::reader_turns::SLICE_MS - 60_000;
    let queue = |payload: JobPayload, name: &'static str| {
        let store = Arc::clone(&fx.store);
        async move {
            let id = uuid::Uuid::new_v4().to_string();
            let accepted = store
                .enqueue_job(EnqueueJob {
                    id: id.clone(),
                    payload,
                    dedupe_key: name.into(),
                    priority: 0,
                    not_before_ms: start,
                    now_ms: start,
                    request: JobRequest {
                        scope: name.into(),
                        request_id: name.into(),
                        request_digest: "e".repeat(64),
                        consumer_kind: "analysis".into(),
                        consumer_ref: name.into(),
                        target_node_id: None,
                        deadline_ms: None,
                        retain_identity: false,
                    },
                })
                .await
                .expect("enqueue");
            assert!(matches!(accepted, EnqueueOutcome::Accepted { .. }));
            id
        }
    };
    // Any Dolby Vision job stands in for the fit: only its lease matters.
    let held = queue(
        JobPayload::DvLevelsScan {
            file_id: film.id,
            source_size: film.size,
            source_mtime: film.mtime,
        },
        "slice-holder",
    )
    .await;
    let waiting = queue(
        JobPayload::FragmentIndexBuild {
            file_id: film.id,
            source_generation: "slice".into(),
            source_size: film.size,
            source_mtime: film.mtime,
            source_sha256: "d".repeat(64),
            cache_key: "c".repeat(64),
            pipeline_digest: "a".repeat(64),
        },
        "slice-waiter",
    )
    .await;
    let plurx_core::store::background_jobs::ClaimOutcome::Claimed { job } = fx
        .store
        .claim_job(ClaimJob {
            job_id: held.clone(),
            expected_revision: 0,
            node_id: "refit-node".into(),
            boot_id: uuid::Uuid::new_v4().to_string(),
            claim_id: uuid::Uuid::new_v4().to_string(),
            kind: JobKind::DvLevelsScan,
            payload_version: 1,
            now_ms: start,
            dispatched_at_ms: start,
        })
        .await
        .expect("claim")
    else {
        panic!("the holder claims the reader");
    };
    let mut token = job.token.expect("token");
    let mut now = start;
    while now < end {
        now = (now + 20_000).min(end);
        fx.store
            .want_reader_for_jobs(std::slice::from_ref(&waiting), "refit-node", now)
            .await
            .expect("want");
        let renewed = fx
            .store
            .renew_jobs(plurx_core::store::background_jobs::RenewJobs {
                tokens: vec![token],
                now_ms: now,
            })
            .await
            .expect("renew")
            .pop();
        let Some(plurx_core::store::background_jobs::RenewOutcome::Renewed { token: next }) =
            renewed
        else {
            panic!("the holder keeps its reader");
        };
        token = next;
    }
    task.job_id = held;
    assert!(
        !task.should_yield(&state).await.expect("quick fit"),
        "a fit that keeps no progress runs through"
    );
    let spool = spool_in(&fx.root, "slice");
    let mut run = spool.open_run().await.expect("run file");
    use std::io::Write;
    let lines = scene_lines(&mixed_scenes(), 48);
    writeln!(run, "{}", lines[0]).expect("first scene");
    task.progress = Some(spool);
    assert!(
        !task.should_yield(&state).await.expect("no new scene"),
        "stopping now would lose the slice's work"
    );
    writeln!(run, "{}", lines[1]).expect("second scene");
    assert!(
        task.should_yield(&state).await.expect("slice over"),
        "the next kind of work gets the disk"
    );
}

#[tokio::test]
async fn a_queued_same_source_fit_publishes_under_its_claimed_probe_generation() {
    let fx = fixture().await;
    let file = title(&fx, "queued-generation", 7, true).await;
    let old = source(
        &demand(&fx.store, file.id).await.expect("demand"),
        &helper(),
    );
    fx.store
        .enqueue_job(enqueue_request(&old, now_ms()))
        .await
        .expect("enqueue old generation");
    let fresh = RefitSource {
        probe_revision: old.probe_revision + 7,
        ..old.clone()
    };
    let (job, active) = attempt(&fx.store, &fresh).await;
    let claimed = claimed_source(fresh, &job).expect("supported fit payload");
    assert_eq!(claimed.probe_revision, old.probe_revision);
    let run = run_fake(&fx.root, &fake(&fx.root, "queued-generation", &mixed(), "")).await;
    let fence = active.fence();
    let settlement = settle_run(&fence, &job, &claimed, run).await;
    if let Some(settlement) = settlement {
        fence.settle(settlement).await.expect("settle");
    }
    active.finish().await;
    assert_eq!(state(&fx.store, &job).await, JobState::Succeeded);
}

fn wanted(file_id: i64, recent_at: i64) -> RefitDemand {
    RefitDemand {
        file_id,
        source_size: 1,
        source_mtime: 1,
        probe_revision: 1,
        probe_json: "{}".into(),
        recent_at,
        stored_video_index: None,
        terminal: Vec::new(),
        queued: None,
        queued_quick: None,
        outranked: false,
    }
}

/// A node's lane over plain lists: `start_next` is the real dispatch.
#[derive(Default)]
struct FakeLane {
    titles: Vec<RefitDemand>,
    /// Titles this node cannot open, and titles whose start fails.
    unmounted: std::collections::HashSet<i64>,
    failing: std::collections::HashSet<i64>,
    full: bool,
    laps: usize,
    pages: usize,
    method: Option<Method>,
    /// Titles that still need their quick fit.
    quick: std::collections::HashSet<i64>,
}

#[async_trait::async_trait]
impl RefitLane for FakeLane {
    type Fit = i64;

    fn methods(&self) -> Vec<Method> {
        Method::ORDER.to_vec()
    }

    fn select(&mut self, method: Method) {
        self.method = Some(method);
    }

    async fn page(&mut self, walk: RefitWalk) -> Result<Vec<RefitDemand>, StoreError> {
        self.pages += 1;
        let mut page = self.titles.clone();
        if self.method == Some(Method::Quick) {
            page.retain(|d| self.quick.contains(&d.file_id));
        }
        match walk {
            RefitWalk::Files { after_file_id } => {
                page.retain(|d| d.file_id > after_file_id);
                page.sort_by_key(|d| d.file_id);
            }
            RefitWalk::Recent { after } => {
                page.retain(|d| {
                    after.is_none_or(|at| (d.recent_at, d.file_id) < (at.recent_at, at.file_id))
                });
                page.sort_by_key(|d| std::cmp::Reverse((d.recent_at, d.file_id)));
            }
        }
        page.truncate(DEMAND_PAGE as usize);
        Ok(page)
    }

    async fn try_start(&mut self, demand: &RefitDemand) -> Result<Attempt<i64>, StoreError> {
        let id = demand.file_id;
        if self.unmounted.contains(&id) {
            return Ok(Attempt::Passed);
        }
        if self.full {
            return Ok(Attempt::NoRoom);
        }
        if self.failing.contains(&id) {
            return Err(StoreError::Task("start failed".into()));
        }
        if self.method != Some(Method::Quick) || !self.quick.remove(&id) {
            self.titles.retain(|d| d.file_id != id);
        }
        Ok(Attempt::Started(id))
    }

    async fn backlog_ended(&mut self) {
        self.laps += 1;
    }
}

impl FakeLane {
    fn of(titles: impl IntoIterator<Item = i64>) -> Self {
        Self {
            titles: titles.into_iter().map(|id| wanted(id, id)).collect(),
            ..Self::default()
        }
    }

    async fn next(&mut self, turns: &mut RefitTurns) -> Option<i64> {
        match start_next(self, turns).await.expect("dispatch") {
            Attempt::Started(id) => Some(id),
            Attempt::Passed | Attempt::NoRoom => None,
        }
    }
}

#[tokio::test]
async fn recent_and_backlog_titles_alternate_so_neither_waits_for_the_other() {
    let mut turns = RefitTurns::default();
    let mut lane = FakeLane::of(1..=6);
    assert_eq!(lane.next(&mut turns).await, Some(6));
    // A new title arrives before every recent turn, for ever; the oldest
    // files are still reached, one for each of them.
    for new in 7..=11 {
        lane.titles.push(wanted(new, new));
        assert_eq!(lane.next(&mut turns).await, Some(new - 6));
        assert_eq!(lane.next(&mut turns).await, Some(new));
    }
}

/// Forty titles of a library this node does not mount are the most recent:
/// they cost neither walk its turn, and a play above them is seen at once.
#[tokio::test]
async fn unstartable_titles_at_the_top_do_not_cost_the_recent_walk_its_turn() {
    let mut turns = RefitTurns::default();
    let mut lane = FakeLane::of((1..=9).chain(100..140));
    lane.unmounted = (100..140).collect();
    assert_eq!(lane.next(&mut turns).await, Some(9));
    assert_eq!(lane.next(&mut turns).await, Some(1));
    assert_eq!(lane.next(&mut turns).await, Some(8));
    assert_eq!(lane.next(&mut turns).await, Some(2));
    lane.titles.retain(|d| d.file_id != 3);
    lane.titles.push(wanted(3, 500));
    assert_eq!(lane.next(&mut turns).await, Some(3));
}

/// More unstartable titles than one tick reads: the other walk gets the
/// lane, and the walk goes on from its place while still seeing the top.
#[tokio::test]
async fn a_walk_past_its_page_bound_goes_on_from_its_place() {
    let bound = i64::from(DEMAND_PAGE) * WALK_PAGES as i64;
    let mut turns = RefitTurns::default();
    let mut lane = FakeLane::of((1..=9).chain(1_000..1_000 + bound));
    lane.unmounted = (1_000..1_000 + bound).collect();
    assert_eq!(lane.next(&mut turns).await, Some(1), "the backlog's start");
    assert_eq!(lane.pages, WALK_PAGES + 1);
    assert_eq!(turns.order(), [Turn::Recent, Turn::Backlog]);
    assert_eq!(lane.next(&mut turns).await, Some(9), "past the block");
    assert_eq!(lane.next(&mut turns).await, Some(2));
    lane.titles.push(wanted(20, 5_000));
    assert_eq!(lane.next(&mut turns).await, Some(20), "a play at the top");
}

#[tokio::test]
async fn a_full_node_keeps_the_titles_place_and_a_failing_start_is_passed() {
    let mut turns = RefitTurns::default();
    let mut lane = FakeLane::of(1..=3);
    lane.full = true;
    assert_eq!(lane.next(&mut turns).await, None);
    assert_eq!(lane.pages, 1, "no other title would start either");
    lane.full = false;
    assert_eq!(lane.next(&mut turns).await, Some(3));
    // The backlog's first title fails to start; the next tick goes on.
    lane.failing.insert(1);
    assert!(start_next(&mut lane, &mut turns).await.is_err());
    assert_eq!(lane.next(&mut turns).await, Some(2));
    // With nothing left to start, each lap of the backlog prunes.
    lane.unmounted.insert(1);
    let laps = lane.laps;
    assert_eq!(lane.next(&mut turns).await, None);
    assert_eq!(lane.laps, laps + 1);
}

/// Every quick fit that can start comes before a full one, and a full fit's
/// titles are the same ones again.
#[tokio::test]
async fn quick_fits_start_before_full_ones() {
    let mut turns = MethodTurns::default();
    let mut lane = FakeLane::of(1..=3);
    lane.quick = [1, 2, 3].into();
    let mut order = Vec::new();
    while let Some(id) = start_methods(&mut lane, &mut turns).await.expect("start") {
        order.push((lane.method.expect("selected"), id));
    }
    use Method::{Full, Quick};
    assert_eq!(
        order,
        [
            (Quick, 3),
            (Quick, 1),
            (Quick, 2),
            (Full, 3),
            (Full, 1),
            (Full, 2)
        ]
    );
    lane = FakeLane::of(1..=3);
    lane.quick = [2].into();
    lane.full = true;
    assert_eq!(
        start_methods(&mut lane, &mut turns).await.expect("start"),
        None
    );
    assert_eq!(
        lane.method,
        Some(Quick),
        "no room for one is none for either"
    );
}

/// Quick fits keep nothing when interrupted, so on a node that interrupts
/// every one the full fits, which resume, still get their turn.
#[tokio::test]
async fn interrupted_quick_fits_let_a_full_one_go_first() {
    let mut turns = MethodTurns::default();
    let mut lane = FakeLane::of(1..=9);
    lane.quick = (1..=9).collect();
    let mut order = Vec::new();
    for _ in 0..8 {
        start_methods(&mut lane, &mut turns)
            .await
            .expect("start")
            .expect("a fit");
        let method = lane.method.expect("selected");
        if method == Method::Quick {
            turns.interrupted.fetch_add(1, Relaxed);
        }
        order.push(method);
    }
    use Method::{Full, Quick};
    assert_eq!(
        order,
        [Quick, Quick, Quick, Full, Quick, Quick, Quick, Full]
    );
}

fn quick_source(demand: &RefitDemand) -> RefitSource {
    source_of(demand, &helper(), Method::Quick).expect("a selected video stream")
}

async fn quick_demand(store: &Arc<dyn Store>, file: i64) -> Option<RefitDemand> {
    store
        .dv_refit_demands(
            &helper(),
            QUICK_FIT_VERSION,
            true,
            RefitWalk::Files { after_file_id: 0 },
            16,
        )
        .await
        .expect("quick demand")
        .into_iter()
        .find(|d| d.file_id == file)
}

fn quick_fitted(source: &RefitSource) -> HelperRun {
    // The solver's own rows are covered in plurx-core; here only the version
    // and the publication matter.
    let fit = dv_refit_title::fit(dv_refit_title::parse(mixed().as_bytes()).expect("run"));
    HelperRun::Quick(Box::new(fit.rows(source).expect("rows")))
}

#[tokio::test]
async fn a_quick_table_serves_until_the_full_fit_replaces_it_and_never_after() {
    let fx = fixture().await;
    let file = title(&fx, "quick-then-full", 7, true).await;
    let quick = quick_source(
        &quick_demand(&fx.store, file.id)
            .await
            .expect("quick demand"),
    );
    let full = source(
        &demand(&fx.store, file.id).await.expect("full demand"),
        &helper(),
    );
    assert_ne!(identity(&quick), identity(&full));
    let (job, _) = fit_with(&fx.store, &quick, Ok(quick_fitted(&quick))).await;
    assert_eq!(state(&fx.store, &job).await, JobState::Succeeded);
    let served = table(&fx.store, file.id).await;
    assert_eq!(served.title.fit_version, QUICK_FIT_VERSION);
    let progress = fx.store.dv_refit_progress().await.expect("progress");
    assert_eq!((progress.quick, progress.fitted), (1, 0));
    assert!(quick_demand(&fx.store, file.id).await.is_none());
    // The title still needs its full fit, which replaces the quick table.
    assert!(demand(&fx.store, file.id).await.is_some());
    let run = dv_refit_title::parse(mixed().as_bytes()).expect("run");
    let (job, _) = fit_with(&fx.store, &full, Ok(HelperRun::Stats(run))).await;
    assert_eq!(state(&fx.store, &job).await, JobState::Succeeded);
    assert_eq!(
        table(&fx.store, file.id).await.title.fit_version,
        FIT_VERSION
    );
    let progress = fx.store.dv_refit_progress().await.expect("progress");
    assert_eq!((progress.quick, progress.fitted), (0, 1));
    // A quick fit still queued then publishes nothing and stops for good.
    let mut other = quick.clone();
    other.helper_identity = "e".repeat(64);
    let (late, active) = attempt(&fx.store, &other).await;
    let fence = active.fence();
    let settlement = settle_run(&fence, &late, &other, Ok(quick_fitted(&other))).await;
    assert!(
        matches!(&settlement, Some(JobSettlement::Stop { error_code }) if error_code == "refit_already_full"),
        "{settlement:?}"
    );
    fence
        .settle(settlement.expect("stop"))
        .await
        .expect("settle");
    active.finish().await;
    assert_eq!(
        table(&fx.store, file.id).await.title.fit_version,
        FIT_VERSION
    );
    // Nor is another quick fit asked for, whatever the helper.
    assert!(fx
        .store
        .dv_refit_demands(
            &"d".repeat(64),
            QUICK_FIT_VERSION,
            true,
            RefitWalk::Files { after_file_id: 0 },
            16
        )
        .await
        .expect("demand")
        .is_empty());
}

#[tokio::test]
async fn a_sparse_pass_the_helper_refuses_declines_and_leaves_the_full_fit_due() {
    let fx = fixture().await;
    let file = title(&fx, "quick-refused", 7, true).await;
    let quick = quick_source(&quick_demand(&fx.store, file.id).await.expect("demand"));
    let spool = spool_in(fx.dir.path(), "quick-refused");
    let run = settle_quick(&spool, &quick, Exit::Refused("no EL".into())).await;
    let (job, _) = fit_with(&fx.store, &quick, run).await;
    assert_eq!(state(&fx.store, &job).await, JobState::Succeeded);
    let stored = table(&fx.store, file.id).await;
    // Never a content refusal: that would let a conversion drop the EL.
    assert_eq!(stored.title.verdict, RefitVerdict::Identity);
    assert!(quick_demand(&fx.store, file.id).await.is_none());
    assert!(demand(&fx.store, file.id).await.is_some());
    // A crashed pass retries; a broken contract does not publish.
    assert!(matches!(
        settle_quick(&spool, &quick, Exit::Failed("signal".into())).await,
        Err(RunError::Transient(_))
    ));
    drop(spool.open_run().await.expect("run file"));
    assert!(matches!(
        settle_quick(&spool, &quick, Exit::Success).await,
        Err(RunError::Malformed(_))
    ));
}

/// A quick fit waiting out a delay holds back its own title's full fit, not
/// one whose quick fit a busy node keeps preempting.
#[tokio::test]
async fn a_titles_full_fit_waits_for_its_delayed_quick_one_but_not_for_ever() {
    let fx = fixture().await;
    let file = title(&fx, "quick-delayed", 7, true).await;
    let store = fx.store.as_ref();
    let found = demand(&fx.store, file.id).await.expect("full demand");
    assert!(!quick_first(store, &found, &helper(), "refit-node")
        .await
        .expect("read"));
    let quick = quick_source(&quick_demand(&fx.store, file.id).await.expect("demand"));
    let (job, active) = attempt(&fx.store, &quick).await;
    let before = now_ms();
    let settlement = interrupted(&job, "node-a", 0, 0);
    let JobSettlement::Yield { not_before_ms, .. } = &settlement else {
        panic!("{settlement:?}");
    };
    assert!((5_000..7_000).contains(&(not_before_ms - before)));
    active.fence().settle(settlement).await.expect("yield");
    active.finish().await;
    let found = demand(&fx.store, file.id).await.expect("full demand");
    assert_eq!(
        found.queued_quick.as_ref().map(|queued| &queued.job_id),
        Some(&job.id)
    );
    assert!(quick_first(store, &found, &helper(), "refit-node")
        .await
        .expect("read"));
    // One sent to another node may never come.
    let mut sent = found.clone();
    sent.queued_quick.as_mut().expect("queued").target_node_id = Some("other-node".into());
    assert!(!quick_first(store, &sent, &helper(), "refit-node")
        .await
        .expect("read"));
    assert!(quick_first(store, &sent, &helper(), "other-node")
        .await
        .expect("read"));
    // Another helper's quick fit is not this node's to wait for.
    assert!(!quick_first(store, &found, &"e".repeat(64), "refit-node")
        .await
        .expect("read"));
    // However often it is preempted it yields, ever later, and never fails.
    let mut job = fx
        .store
        .background_job(&job.id)
        .await
        .expect("job")
        .expect("job");
    for stalled in [MAX_STALLED_YIELDS, 500] {
        job.checkpoint = Some(serde_json::json!({ "refit_stalled_yields": stalled }));
        let before = now_ms();
        let settlement = interrupted(&job, "node-a", 0, 0);
        let JobSettlement::Yield {
            not_before_ms,
            checkpoint,
            ..
        } = settlement
        else {
            panic!("{settlement:?}");
        };
        assert!((600_000..=721_000).contains(&(not_before_ms - before)));
        job.checkpoint = checkpoint;
        assert_eq!(stalled_yields(&job), stalled + 1);
        assert!(stalled_yields(&job) > MAX_STALLED_YIELDS);
    }
}
