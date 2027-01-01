//! Synthetic execution-protocol evidence with real held files and real jobs.
//! The recognizer scripts/model below are test doubles, never installed-model
//! or hardware qualification. Media decoding uses the actual configured tools.
use super::*;
use crate::{
    background_jobs::ActiveBackgroundJob,
    playback_cache::{CacheCandidate, CacheOwner},
    subtitle_models::test_fixture::SubtitleWorkerFixture,
};
use plurx_core::{
    domain::{AudioStream, ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult},
    store::{
        background_jobs::{
            CandidateQuery, ClaimJob, EnqueueJob, EnqueueOutcome, JobKind, JobPayload, JobRequest,
        },
        subtitle_translation::{SourceProofKind, TranslationProfile},
        subtitle_translation_mutation::{TranslationAction, TranslationMutation},
        subtitle_translation_settings::{TranslationSettings, SETTINGS_KEY},
    },
};
use serde_json::json;
use std::{
    os::unix::fs::{symlink, PermissionsExt},
    path::PathBuf,
    sync::Arc,
};

const MODEL: &[u8] = b"synthetic owned model fixture, not a qualified speech model";
struct Fixture {
    state: SubtitleWorkerFixture,
    file: MediaFile,
    revision: SourceRevision,
    profile: TranslationProfile,
    operation: String,
    prepare_id: String,
    prepare_payload: JobPayload,
    active: Option<ActiveBackgroundJob>,
    root: tempfile::TempDir,
    /// The admin viewer whose live demand keeps the operation wanted.
    user: i64,
}
impl Drop for Fixture {
    fn drop(&mut self) {
        self.state.shutdown.cancel();
    }
}
impl Fixture {
    fn fence(&self) -> JobFence {
        self.active.as_ref().expect("owned active job").fence()
    }
    async fn finish(&mut self) {
        if let Some(active) = self.active.take() {
            active.finish().await;
        }
    }
}
fn absolute_tool(configured: String) -> PathBuf {
    if Path::new(&configured).is_absolute() {
        return configured.into();
    }
    std::env::split_paths(&std::env::var_os("PATH").unwrap_or_default())
        .map(|directory| directory.join(&configured))
        .find(|path| path.is_file())
        .and_then(|path| path.canonicalize().ok())
        .expect("configured actual media tool")
}
async fn begin(state: &SubtitleWorkerFixture, job_id: &str, kind: JobKind) -> ActiveBackgroundJob {
    let candidate = state
        .store
        .job_candidates(CandidateQuery {
            node_id: state.node_id.clone(),
            kinds: vec![kind],
            after: None,
            now_ms: crate::clock::clock_ms(),
            limit: 32,
            admissible_only: false,
        })
        .await
        .expect("candidates")
        .jobs
        .into_iter()
        .find(|candidate| candidate.id == job_id)
        .expect("owned candidate");
    let now = crate::clock::clock_ms();
    let (job, deadline) = crate::background_jobs::claim_with_resolution(
        state.store.as_ref(),
        &candidate,
        ClaimJob {
            job_id: job_id.into(),
            expected_revision: candidate.revision,
            node_id: state.node_id.clone(),
            boot_id: state.subtitle_models.boot_id.clone(),
            claim_id: uuid::Uuid::new_v4().to_string(),
            kind,
            payload_version: 1,
            now_ms: now,
            dispatched_at_ms: now,
        },
    )
    .await
    .expect("claim")
    .expect("claim granted");
    ActiveBackgroundJob::start(
        Arc::clone(&state.store),
        state.execution_authority(),
        job.token.expect("claim token"),
        deadline,
        kind,
    )
    .await
    .expect("active claim")
}
async fn fixture(media: bool) -> Fixture {
    fixture_with(media, true).await
}
/// A fixture whose operation uses the registered profile unchanged, so the
/// manager's executor admits its preparation. Ranges need `fixture`.
async fn registered_fixture() -> Fixture {
    fixture_with(false, false).await
}
async fn fixture_with(media: bool, synthetic_model: bool) -> Fixture {
    let root = crate::test_tempdir().expect("owned runtime fixture");
    let directory = root.path().canonicalize().expect("canonical owned root");
    let state = SubtitleWorkerFixture::new(
        &directory,
        Arc::new(plurx_core::store::SqliteStore::open_in_memory().expect("SQLite schema")),
        "runtime-fixture-worker",
        "test",
    );
    let user = state
        .store
        .create_user("runtime-fixture-admin", "unused", true)
        .await
        .expect("admin");
    state
        .store
        .put_setting(
            SETTINGS_KEY,
            &serde_json::to_string(&TranslationSettings {
                enabled: true,
                ..Default::default()
            })
            .expect("complete versioned settings fixture"),
        )
        .await
        .expect("translation on");
    state
        .store
        .put_setting(
            "subtitles.ai.v1",
            crate::ai_subtitles::settings::TEST_ADMINS_ALL_ON,
        )
        .await
        .expect("AI subtitles on");
    let library = state
        .store
        .create_library(&NewLibrary {
            name: "Runtime fixture".into(),
            kind: LibraryKind::Movies,
            paths: vec![directory.clone()],
            anime: false,
        })
        .await
        .expect("library");
    let item = state
        .store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Owned source".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let path = directory.join(if media { "source.mkv" } else { "source.bin" });
    let raw = if media {
        let mut encoder = tokio::process::Command::new(absolute_tool(crate::ffmpeg::ffmpeg_bin()));
        encoder
            .args([
                "-nostdin",
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=c=black:size=16x16:rate=5:duration=1",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=600:sample_rate=16000:duration=1",
                "-c:v",
                "ffv1",
                "-c:a",
                "pcm_s16le",
                "-shortest",
            ])
            .arg(&path);
        child_output(&mut encoder, Duration::from_secs(15), 64 * 1024, false)
            .await
            .expect("one-second real MKV");
        let mut probe = tokio::process::Command::new(absolute_tool(crate::ffmpeg::ffprobe_bin()));
        probe.args(["-v", "error", "-show_entries", "stream=index,codec_type,start_time,start_pts,time_base,duration:format=start_time,duration", "-of", "json"]).arg(&path);
        let observed = child_output(&mut probe, Duration::from_secs(15), 64 * 1024, false)
            .await
            .expect("real source clock");
        String::from_utf8(observed.stdout).expect("probe JSON UTF-8")
    } else {
        std::fs::write(&path, vec![b'x'; 300_000]).expect("multi-chunk held source");
        json!({"format":{"start_time":"0.000"},"streams":[{"index":0,"codec_type":"audio","start_time":"0.000","duration":"1.000"}]}).to_string()
    };
    if media {
        let observed: serde_json::Value =
            serde_json::from_str(&raw).expect("measured source clock JSON");
        let clock = super::super::source_clock(&observed, 0, 1000).expect("first audio ordinal");
        assert_eq!(
            clock.source_index,
            Some(1),
            "audio ordinal zero selects actual stream one after video stream zero"
        );
    }
    let metadata = std::fs::metadata(&path).expect("source metadata");
    let mtime = metadata
        .modified()
        .expect("mtime")
        .duration_since(std::time::UNIX_EPOCH)
        .expect("epoch")
        .as_secs() as i64;
    // AudioStream.index is the ordinal within audio streams, not ffprobe's
    // global stream index. The measured fixture above has video 0 and audio 1.
    let probe = ProbeResult {
        duration_ms: Some(1000),
        video_codec: Some("ffv1".into()),
        audio_streams: vec![AudioStream {
            index: 0,
            codec: "pcm_s16le".into(),
            language: Some("deu".into()),
            default: true,
            ..Default::default()
        }],
        raw_json: Some(raw),
        ..Default::default()
    };
    let file_id = state
        .store
        .upsert_file(
            item,
            &path.to_string_lossy(),
            metadata.len() as i64,
            mtime,
            &probe,
        )
        .await
        .expect("source catalogue");
    let file = state
        .store
        .get_file(file_id)
        .await
        .expect("file read")
        .expect("file");
    let revision = SourceRevision {
        file_id,
        source_size: file.size,
        source_mtime: file.mtime,
    };
    let mut profile = super::super::profile::selected_profile();
    // The runtime accepts a typed recipe; production's registry check remains
    // in the manager. Bind this synthetic recipe to the actual tiny test model.
    if synthetic_model {
        profile.model_sha256 = hex::encode(Sha256::digest(MODEL));
    }
    let now = crate::clock::clock_ms();
    let receipt = state
        .store
        .mutate_subtitle_translation(TranslationMutation {
            user_id: user.id,
            request_id: uuid::Uuid::new_v4().to_string(),
            request_digest: "a".repeat(64),
            intent_expires_at_ms: now + 120_000,
            now_ms: now,
            action: TranslationAction::Create {
                source: revision.clone(),
                profile: profile.clone(),
                audio_index: 0,
                spoken_language: "de".into(),
                duration_ms: 1000,
                target_node_id: state.node_id.clone(),
                playback_id: uuid::Uuid::new_v4().to_string(),
                position_ms: 0,
                playback_rate: 1.0,
                paused: false,
                finish: false,
                continuity_id: None,
            },
        })
        .await
        .expect("admitted synthetic recipe");
    assert_eq!(receipt["outcome"], "accepted");
    let operation = receipt["operation_id"]
        .as_str()
        .expect("operation")
        .to_owned();
    let prepare_id = receipt["job_id"].as_str().expect("prepare job").to_owned();
    let active = begin(&state, &prepare_id, JobKind::SubtitleTranslationPrepare).await;
    let prepare_payload = state
        .store
        .background_job(&prepare_id)
        .await
        .expect("prepare")
        .expect("present")
        .supported_payload()
        .expect("typed prepare");
    Fixture {
        state,
        file,
        revision,
        profile,
        operation,
        prepare_id,
        prepare_payload,
        active: Some(active),
        root,
        user: user.id,
    }
}
/// This boot's held source with its complete digest, as the background hash
/// lane leaves it.
async fn verified(f: &Fixture) -> VerifiedSource {
    let source = attest_local_source(
        f.state.local_worker().execution(),
        &f.file,
        &f.revision,
        &f.fence(),
        &CancellationToken::new(),
    )
    .await
    .expect("held source attestation");
    let held = source
        .fence
        .handle
        .try_clone()
        .expect("independent held descriptor");
    source.set_content_sha256(
        hash_source(held, source.identity(), &CancellationToken::new())
            .expect("complete held source hash"),
    );
    source
}
async fn range(f: &mut Fixture, source: &VerifiedSource) -> RangeRecipe {
    assert!(f
        .fence()
        .bind_translation_source(
            f.prepare_payload.clone(),
            source.content_sha256().expect("complete digest").into(),
            plurx_core::store::subtitle_translation::SourceProofKind::Sha256,
            None,
            crate::subtitle_models::artifacts::identity_key(source.identity()),
            None,
            false,
        )
        .await
        .expect("authoritative source publication"));
    f.finish().await;
    let mut recipe = RangeRecipe {
        asset_id: String::new(),
        operation_id: f.operation.clone(),
        operation_epoch: 1,
        source: f.revision.clone(),
        source_sha256: source.content_sha256().expect("complete digest").into(),
        source_proof: plurx_core::store::subtitle_translation::SourceProofKind::Sha256,
        profile: f.profile.clone(),
        audio_index: 0,
        spoken_language: "de".into(),
        duration_ms: 1000,
        core_index: 0,
    };
    recipe.asset_id = recipe.expected_asset_id().expect("asset identity");
    let id = uuid::Uuid::new_v4().to_string();
    let now = crate::clock::clock_ms();
    let outcome = f
        .state
        .store
        .enqueue_job(EnqueueJob {
            id: id.clone(),
            payload: JobPayload::SubtitleTranslationRange {
                file_id: f.file.id,
                recipe: recipe.clone(),
                producer_preparation_job_id: f.prepare_id.clone(),
                target_node_id: f.state.node_id.clone(),
            },
            dedupe_key: format!("runtime-range:{id}"),
            priority: 1,
            not_before_ms: now,
            now_ms: now,
            request: JobRequest {
                scope: "runtime-protocol-test".into(),
                request_id: uuid::Uuid::new_v4().to_string(),
                request_digest: "d".repeat(64),
                consumer_kind: "subtitle_translation".into(),
                consumer_ref: f.operation.clone(),
                target_node_id: Some(f.state.node_id.clone()),
                deadline_ms: None,
                retain_identity: false,
            },
        })
        .await
        .expect("range queue");
    assert!(matches!(outcome, EnqueueOutcome::Accepted { .. }));
    f.active = Some(begin(&f.state, &id, JobKind::SubtitleTranslationRange).await);
    recipe
}
fn synthetic_engine(f: &Fixture, script: &str) -> (Engine, ManagedModel) {
    let directory = f.root.path().canonicalize().expect("canonical root");
    let path = directory.join("recognizer");
    std::fs::write(&path, script).expect("owned recognizer script");
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700))
        .expect("executable fixture");
    let handle = std::fs::File::open(&path).expect("held executable");
    let identity = local_file_identity(&handle).expect("executable identity");
    let fixture_path = directory.join("self-test.wav");
    let fixture_bytes = include_bytes!("../subtitle_models/self-test.wav");
    std::fs::write(&fixture_path, fixture_bytes).expect("owned companion");
    let self_test_handle = std::fs::File::open(fixture_path).expect("held companion");
    let self_test_identity = local_file_identity(&self_test_handle).expect("companion identity");
    let platform = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "macos-arm64",
        ("macos", "x86_64") => "macos-x86_64",
        ("linux", "aarch64") => "linux-aarch64",
        ("linux", "x86_64") => "linux-x86_64",
        _ => panic!("synthetic engine fixture requires a supported execution host"),
    };
    let engine = Engine {
        device: RecognizerDevice::Cpu,
        handle,
        path,
        binary_sha256: hex::encode(Sha256::digest(script.as_bytes())),
        adapter_contract: f.profile.adapter_contract.clone(),
        platform: platform.into(),
        identity,
        self_test_handle,
        self_test_identity,
        self_test_sha256: hex::encode(Sha256::digest(fixture_bytes)),
    };
    let path = directory.join("model.bin");
    std::fs::write(&path, MODEL).expect("owned model bytes");
    let handle = std::fs::File::open(&path).expect("held model");
    let model = ManagedModel {
        identity: local_file_identity(&handle).expect("model identity"),
        handle,
        path,
        sha256: hex::encode(Sha256::digest(MODEL)),
    };
    (engine, model)
}
fn recognizer(vtt: &str) -> String {
    format!("#!/bin/sh\nset -eu\nout=\nwhile [ $# -gt 0 ]; do\n if [ \"$1\" = --output-file ]; then out=$2; shift 2; else shift; fi\ndone\nif [ \"$out\" = - ]; then printf '%s' '{vtt}'; else printf '%s' '{vtt}' > \"$out.vtt\"; fi\n")
}
fn decoded(signal: bool) -> DecodedPcm {
    let mut file = tempfile::tempfile().expect("owned PCM");
    let bytes = 32_000_u32;
    use std::io::Write;
    file.write_all(b"RIFF").expect("RIFF");
    file.write_all(&(36 + bytes).to_le_bytes()).expect("length");
    file.write_all(b"WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\0\x7d\0\0\x02\0\x10\0data")
        .expect("PCM header");
    file.write_all(&bytes.to_le_bytes()).expect("data length");
    for _ in 0..16_000 {
        file.write_all(&(if signal { 1_000_i16 } else { 0_i16 }).to_le_bytes())
            .expect("PCM sample");
    }
    DecodedPcm {
        identity: local_file_identity(&file).expect("PCM identity"),
        file,
        clock: ClockObservation {
            raw_first_sample: 0,
            anchor_sample: 0,
            samples: 16_000,
        },
        has_signal: signal,
    }
}
fn window() -> Window {
    Window {
        purpose: Purpose::Range,
        core_begin_ms: 0,
        core_end_ms: 1000,
        begin_ms: 0,
        end_ms: 1000,
        audio_index: 0,
        audio_start_samples: 0,
        input_tolerance_samples: 1,
        source_end_ms: None,
    }
}
fn reason<T>(result: Result<T, StoreError>, expected: &str) {
    match result {
        Err(StoreError::Task(reason)) => assert_eq!(reason, expected),
        Err(error) => panic!("unexpected error: {error}"),
        Ok(_) => panic!("operation unexpectedly succeeded"),
    }
}
fn assert_no_attempts(f: &Fixture) {
    let root = f.state.runtime_cache_dir.join("subtitle-translation");
    if root.exists() {
        assert!(
            std::fs::read_dir(root)
                .expect("attempt directory")
                .all(|entry| !entry
                    .expect("entry")
                    .file_name()
                    .to_string_lossy()
                    .starts_with("attempt-")),
            "attempt files must retire before return"
        );
    }
}

#[tokio::test]
async fn attempt_cache_only_discovers_owned_directories_and_evicts_inside_its_root() {
    let root = crate::test_tempdir().expect("cache fixture");
    let root = root.path().canonicalize().expect("canonical cache");
    let owner = TranslationAttempts {
        root: root.join("attempts"),
    };
    assert!(owner.candidates().await.expect("missing cache").is_empty());
    std::fs::create_dir_all(owner.root.join("attempt-one")).expect("owned attempt");
    std::fs::write(owner.root.join("attempt-one/pcm.wav"), b"private attempt")
        .expect("attempt bytes");
    std::fs::create_dir_all(owner.root.join("ordinary")).expect("unrelated directory");
    std::fs::write(owner.root.join("attempt-file"), b"not a directory").expect("ordinary file");
    let outside = root.join("outside");
    std::fs::create_dir_all(&outside).expect("outside");
    std::fs::write(outside.join("keep"), b"unrelated bytes").expect("outside bytes");
    symlink(&outside, owner.root.join("attempt-link")).expect("symlink fixture");
    let candidates = owner.candidates().await.expect("candidates");
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].path, owner.root.join("attempt-one"));
    for path in [
        outside.clone(),
        owner.root.join("ordinary"),
        owner.root.join("attempt-missing"),
    ] {
        assert!(!owner
            .evict(&CacheCandidate {
                path,
                last_used: std::time::UNIX_EPOCH
            })
            .await
            .expect("refuse non-owned candidate"));
    }
    assert!(owner
        .evict(&candidates[0])
        .await
        .expect("evict owned attempt"));
    assert!(!candidates[0].path.exists());
    let _ = owner
        .evict(&CacheCandidate {
            path: owner.root.join("attempt-link"),
            last_used: std::time::UNIX_EPOCH,
        })
        .await;
    assert_eq!(
        std::fs::read(outside.join("keep")).expect("outside preserved"),
        b"unrelated bytes"
    );
    assert!(owner.root.join("ordinary").is_dir());
}

#[tokio::test]
async fn full_source_verification_hashes_every_chunk_and_rechecks_catalogue_and_named_identity() {
    let mut f = fixture(false).await;
    let source = verified(&f).await;
    assert_eq!(
        source.content_sha256().expect("complete digest"),
        hex::encode(Sha256::digest(
            std::fs::read(&f.file.path).expect("source bytes")
        ))
    );
    assert_eq!(source.revision(), &f.revision);
    assert!(source.unchanged().await);
    source
        .recheck(f.state.store.as_ref(), &f.file, &CancellationToken::new())
        .await
        .expect("unchanged source");
    f.state
        .store
        .upsert_file(
            f.file.item_id,
            &f.file.path.to_string_lossy(),
            f.file.size + 1,
            f.file.mtime + 1,
            &ProbeResult::default(),
        )
        .await
        .expect("scanner revision changed");
    reason(
        source
            .recheck(f.state.store.as_ref(), &f.file, &CancellationToken::new())
            .await,
        "source_changed",
    );
    f.finish().await;
    let mut f = fixture(false).await;
    let source = verified(&f).await;
    let previous = f.file.path.with_extension("old");
    std::fs::rename(&f.file.path, &previous).expect("hold previous inode");
    std::fs::write(&f.file.path, vec![b'x'; f.file.size as usize])
        .expect("same bytes at a different inode");
    reason(
        source
            .recheck(f.state.store.as_ref(), &f.file, &CancellationToken::new())
            .await,
        "source_changed",
    );
    f.finish().await;
}

#[tokio::test]
async fn attestation_rejects_cancelled_or_mismatched_revisions_without_a_source_binding() {
    let mut f = fixture(false).await;
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    reason(
        attest_local_source(
            f.state.local_worker().execution(),
            &f.file,
            &f.revision,
            &f.fence(),
            &cancelled,
        )
        .await,
        "worker_interrupted",
    );
    let mut changed = f.revision.clone();
    changed.source_size += 1;
    reason(
        attest_local_source(
            f.state.local_worker().execution(),
            &f.file,
            &changed,
            &f.fence(),
            &CancellationToken::new(),
        )
        .await,
        "source_changed",
    );
    let mut moved = f.file.clone();
    moved.path = f.file.path.with_extension("not-catalogued");
    reason(
        check_revision(
            f.state.store.as_ref(),
            &moved,
            &f.revision,
            &CancellationToken::new(),
        )
        .await,
        "source_changed",
    );
    assert!(f
        .state
        .subtitle_models
        .translation
        .cached(&f.file)
        .await
        .is_none());
    f.finish().await;
}

#[tokio::test]
async fn infer_window_preserves_literals_skips_silence_and_refuses_bad_output_or_changed_pcm() {
    let mut f = fixture(false).await;
    let vtt = "WEBVTT\n\n00:00:00.000 --> 00:00:00.500\nA & B <literal>\n\n";
    let (engine, model) = synthetic_engine(&f, &recognizer(vtt));
    let scratch = crate::subtitle_transcription::private_attempt(
        &f.root.path().canonicalize().expect("root"),
    )
    .expect("private scratch");
    let cues = infer_window(
        &decoded(true),
        window(),
        &"a".repeat(64),
        0,
        "de",
        SpeechTask::TranslateToEnglish,
        2,
        &engine,
        &model,
        None,
        false,
        scratch.path(),
        f.root.path(),
        &f.fence(),
        &CancellationToken::new(),
    )
    .await
    .expect("synthetic recognizer output");
    assert_eq!(cues.len(), 1);
    assert_eq!(cues[0].text, "A & B <literal>");
    assert_eq!((cues[0].start_ms, cues[0].end_ms), (0, 500));
    let silent = decoded(false);
    assert!(infer_window(
        &silent,
        window(),
        &"a".repeat(64),
        0,
        "de",
        SpeechTask::Transcribe,
        2,
        &engine,
        &model,
        None,
        false,
        scratch.path(),
        f.root.path(),
        &f.fence(),
        &CancellationToken::new()
    )
    .await
    .expect("silent core")
    .is_empty());
    silent
        .file
        .set_len(44)
        .expect("PCM truncated after validation");
    reason(
        infer_window(
            &silent,
            window(),
            &"a".repeat(64),
            0,
            "de",
            SpeechTask::Transcribe,
            2,
            &engine,
            &model,
            None,
            false,
            scratch.path(),
            f.root.path(),
            &f.fence(),
            &CancellationToken::new(),
        )
        .await,
        "output_invalid",
    );
    drop(scratch);
    let (bad_engine, bad_model) = synthetic_engine(&f, &recognizer("not a WebVTT document\n"));
    let scratch = crate::subtitle_transcription::private_attempt(
        &f.root.path().canonicalize().expect("root"),
    )
    .expect("private scratch");
    reason(
        infer_window(
            &decoded(true),
            window(),
            &"a".repeat(64),
            0,
            "de",
            SpeechTask::TranslateToEnglish,
            2,
            &bad_engine,
            &bad_model,
            None,
            false,
            scratch.path(),
            f.root.path(),
            &f.fence(),
            &CancellationToken::new(),
        )
        .await,
        "output_invalid",
    );
    f.finish().await;
}

/// Every multilingual model is proved on the window path, with voice activity
/// detection or without. Its timed run has to report compute time on each
/// engine, or whole-track work could never be given to the GPU.
#[tokio::test]
async fn a_timed_window_run_of_every_multilingual_model_reports_compute_time() {
    use crate::subtitle_models::selection::{capture_recognizer, timed};
    use plurxd_media::subtitle_models::{self_test_for, SelfTest};
    let mut f = fixture(false).await;
    let vtt = "WEBVTT\n\n00:00:00.000 --> 00:00:00.500\nSynthetic recognized speech\n\n";
    let vad_path = f.root.path().canonicalize().expect("root").join("vad.bin");
    std::fs::write(&vad_path, b"vad").expect("vad bytes");
    let handle = std::fs::File::open(&vad_path).expect("held vad");
    let vad_model = ManagedModel {
        identity: local_file_identity(&handle).expect("vad identity"),
        handle,
        path: vad_path,
        sha256: hex::encode(Sha256::digest(b"vad")),
    };
    let mut covered = 0;
    for spec in &crate::subtitle_models::catalog().models {
        if self_test_for(spec) != SelfTest::GermanToEnglish {
            continue;
        }
        covered += 1;
        let vad = super::super::profile::model_specs()
            .iter()
            .any(|model| model.id == spec.id);
        let metal = if vad {
            ("metal-m5max-vad", 277)
        } else {
            ("metal-m5max", 168)
        };
        for (device, (capture, compute_ms)) in [
            (RecognizerDevice::Cpu, ("cpu-avx2", 7960)),
            (RecognizerDevice::Metal, metal),
            (RecognizerDevice::Vulkan, ("vulkan-uhd630-warm-30s", 12226)),
        ] {
            let (mut engine, model) = synthetic_engine(&f, &capture_recognizer(capture, vtt));
            engine.device = device;
            let scratch = crate::subtitle_transcription::private_attempt(
                &f.root.path().canonicalize().expect("root"),
            )
            .expect("private scratch");
            let (result, timing) = timed(infer_window(
                &decoded(true),
                window(),
                &"a".repeat(64),
                0,
                "de",
                SpeechTask::TranslateToEnglish,
                2,
                &engine,
                &model,
                vad.then_some(&vad_model),
                false,
                scratch.path(),
                f.root.path(),
                &f.fence(),
                &CancellationToken::new(),
            ))
            .await;
            result.expect("recognized");
            assert_eq!(
                timing.compute_ms,
                Some(compute_ms),
                "{} {device:?}",
                spec.id
            );
        }
    }
    assert!(covered > 0);
    f.finish().await;
}

#[tokio::test]
async fn infer_window_runs_a_gpu_engine_on_its_device_and_requires_the_backend_log() {
    let mut f = fixture(false).await;
    let vtt = "WEBVTT\n\n00:00:00.000 --> 00:00:00.500\nSynthetic recognized speech\n\n";
    let arguments = f
        .root
        .path()
        .canonicalize()
        .expect("root")
        .join("arguments");
    let record = format!("printf '%s\\n' \"$@\" > '{}'\n", arguments.display());
    // A real run's diagnostics (M5 Max, 2026-12-22, head ae1cfab1e0).
    let log = concat!(
        "/bin/cat '",
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/subtitle-engine/metal-m5max.stderr",
        "' >&2\n"
    );
    for (device, log, proven) in [
        (RecognizerDevice::Cpu, "", true),
        (RecognizerDevice::Metal, "", false),
        (RecognizerDevice::Metal, log, true),
    ] {
        let script = recognizer(vtt).replacen("set -eu\n", &format!("set -eu\n{record}{log}"), 1);
        let (mut engine, model) = synthetic_engine(&f, &script);
        engine.device = device;
        let scratch = crate::subtitle_transcription::private_attempt(
            &f.root.path().canonicalize().expect("root"),
        )
        .expect("private scratch");
        let result = infer_window(
            &decoded(true),
            window(),
            &"a".repeat(64),
            0,
            "de",
            SpeechTask::TranslateToEnglish,
            2,
            &engine,
            &model,
            None,
            false,
            scratch.path(),
            f.root.path(),
            &f.fence(),
            &CancellationToken::new(),
        )
        .await;
        if proven {
            assert_eq!(result.expect("recognized on the declared device").len(), 1);
        } else {
            // Only a GPU engine can be unproved, and that failure is its own.
            reason(result, "accelerator_inference_failed");
        }
        let observed = std::fs::read_to_string(&arguments).expect("recorded arguments");
        for flag in ["--no-gpu", "--no-prints"] {
            assert_eq!(
                observed.lines().any(|line| line == flag),
                device == RecognizerDevice::Cpu,
                "{flag} {device:?}"
            );
        }
    }
    f.finish().await;
}

/// Captions past the bound are `output_too_large` on every engine, so the CPU
/// retry of a GPU engine's oversize window reproduces its code.
#[tokio::test]
async fn an_oversize_window_is_output_too_large_on_every_engine() {
    let mut f = fixture(false).await;
    let big = f.root.path().canonicalize().expect("root").join("big.vtt");
    // Cut at the bound, this is still a caption file.
    let cue = "00:00:00.000 --> 00:00:00.500\nSynthetic recognized speech\n\n";
    std::fs::write(&big, format!("WEBVTT\n\n{}", cue.repeat(5_000))).expect("oversize");
    let script = format!(
        "#!/bin/sh\nset -eu\nout=\nwhile [ $# -gt 0 ]; do\n if [ \"$1\" = --output-file ]; then out=$2; shift 2; else shift; fi\ndone\n/bin/cat '{log}' >&2\nif [ \"$out\" = - ]; then /bin/cat '{big}'; else /bin/cat '{big}' > \"$out.vtt\" || true; fi\n",
        log = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/fixtures/subtitle-engine/metal-m5max.stderr"
        ),
        big = big.display()
    );
    for (device, expected) in [
        (RecognizerDevice::Metal, "accelerator_output_too_large"),
        (RecognizerDevice::Cpu, "output_too_large"),
    ] {
        let (mut engine, model) = synthetic_engine(&f, &script);
        engine.device = device;
        let scratch = crate::subtitle_transcription::private_attempt(
            &f.root.path().canonicalize().expect("root"),
        )
        .expect("private scratch");
        reason(
            infer_window(
                &decoded(true),
                window(),
                &"a".repeat(64),
                0,
                "de",
                SpeechTask::TranslateToEnglish,
                2,
                &engine,
                &model,
                None,
                false,
                scratch.path(),
                f.root.path(),
                &f.fence(),
                &CancellationToken::new(),
            )
            .await,
            expected,
        );
    }
    f.finish().await;
}

#[tokio::test]
async fn translate_range_uses_real_source_clock_and_decoder_then_removes_private_attempts() {
    let mut f = fixture(true).await;
    let source = verified(&f).await;
    let recipe = range(&mut f, &source).await;
    let (engine, model) = synthetic_engine(
        &f,
        &recognizer("WEBVTT\n\n00:00:00.000 --> 00:00:00.500\nSynthetic recognized speech\n\n"),
    );
    let admission = f
        .state
        .transcode
        .admit_speech()
        .await
        .expect("speech admission");
    let draft = translate_range(
        f.state.local_worker().execution(),
        &f.file,
        &source,
        &recipe,
        &engine,
        &model,
        &f.fence(),
        &admission,
        &CancellationToken::new(),
    )
    .await
    .expect("synthetic protocol over actual media");
    draft
        .validate(&recipe)
        .expect("typed cue publication contract");
    assert_eq!(draft.cues[0].text, "Synthetic recognized speech");
    assert_eq!((draft.start_ms, draft.end_ms), (0, 1000));
    assert_eq!(
        draft.provenance.source_sha256,
        source.content_sha256().expect("complete digest")
    );
    assert_no_attempts(&f);
    drop(admission);
    f.finish().await;
}

/// However a GPU engine fails, at the start of a range or part way through it,
/// the failure is the engine's, and the same range then completes on the CPU.
#[tokio::test]
async fn a_range_whose_gpu_engine_fails_completes_on_the_cpu() {
    let mut f = fixture(true).await;
    let source = verified(&f).await;
    let recipe = range(&mut f, &source).await;
    let admission = f
        .state
        .transcode
        .admit_speech()
        .await
        .expect("speech admission");
    let vtt = "WEBVTT\n\n00:00:00.000 --> 00:00:00.500\nSynthetic recognized speech\n\n";
    // A real run's diagnostics (M5 Max, 2026-12-22, head ae1cfab1e0).
    let log = concat!(
        "/bin/cat '",
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/subtitle-engine/metal-m5max.stderr",
        "' >&2\n"
    );
    let killed = format!("#!/bin/sh\n{log}printf 'WEBVTT\\n\\n00:00:00.000 --> '\nkill -9 $$\n");
    let healthy = recognizer(vtt).replacen("set -eu\n", &format!("set -eu\n{log}"), 1);
    for (case, script, replaced, code) in [
        (
            "does not start",
            "#!/bin/sh\nexit 1\n".to_owned(),
            false,
            "inference_failed",
        ),
        ("killed part way", killed, false, "inference_failed"),
        ("no backend", recognizer(vtt), false, "inference_failed"),
        ("file replaced", healthy, true, "packaged_engine_changed"),
    ] {
        let execution = f.state.local_worker().execution();
        let (mut gpu, model) = synthetic_engine(&f, &script);
        gpu.device = RecognizerDevice::Metal;
        if replaced {
            std::fs::write(&gpu.path, "another engine").expect("replaced engine");
        }
        let error = translate_range(
            execution,
            &f.file,
            &source,
            &recipe,
            &gpu,
            &model,
            &f.fence(),
            &admission,
            &CancellationToken::new(),
        )
        .await
        .expect_err(case);
        let translation = f.state.local_worker().execution().translation;
        let error = translation.attempt_error(&gpu, "base.en", "job", error);
        assert!(
            matches!(&error, StoreError::Task(reason) if *reason == format!("accelerator_{code}")),
            "{case}: {error}"
        );
        assert!(
            translation.accelerator_failed(&gpu.binary_sha256, "base.en"),
            "{case}: the next claim must not choose this engine"
        );
        let (cpu, model) = synthetic_engine(&f, &recognizer(vtt));
        let draft = translate_range(
            f.state.local_worker().execution(),
            &f.file,
            &source,
            &recipe,
            &cpu,
            &model,
            &f.fence(),
            &admission,
            &CancellationToken::new(),
        )
        .await
        .expect(case);
        assert_eq!(draft.cues[0].text, "Synthetic recognized speech", "{case}");
        assert_no_attempts(&f);
    }
    drop(admission);
    f.finish().await;
}

#[tokio::test]
async fn translate_range_errors_do_not_leave_scratch_or_accept_replaced_models() {
    let mut f = fixture(true).await;
    let source = verified(&f).await;
    let recipe = range(&mut f, &source).await;
    let (engine, model) = synthetic_engine(&f, &recognizer("not a subtitle\n"));
    let admission = f
        .state
        .transcode
        .admit_speech()
        .await
        .expect("speech admission");
    reason(
        translate_range(
            f.state.local_worker().execution(),
            &f.file,
            &source,
            &recipe,
            &engine,
            &model,
            &f.fence(),
            &admission,
            &CancellationToken::new(),
        )
        .await,
        "output_invalid",
    );
    assert_no_attempts(&f);
    let mut other_source = recipe.clone();
    other_source.source_sha256 = "f".repeat(64);
    other_source.asset_id = other_source
        .expected_asset_id()
        .expect("self-consistent changed-source recipe");
    reason(
        translate_range(
            f.state.local_worker().execution(),
            &f.file,
            &source,
            &other_source,
            &engine,
            &model,
            &f.fence(),
            &admission,
            &CancellationToken::new(),
        )
        .await,
        "source_changed",
    );
    std::fs::write(&model.path, b"replacement").expect("model replaced after opening");
    reason(
        translate_range(
            f.state.local_worker().execution(),
            &f.file,
            &source,
            &recipe,
            &engine,
            &model,
            &f.fence(),
            &admission,
            &CancellationToken::new(),
        )
        .await,
        "artifact_digest_mismatch",
    );
    assert_no_attempts(&f);
    drop(admission);
    f.finish().await;
}

#[tokio::test]
async fn cancelling_translation_awaits_the_owned_recognizer_before_removing_attempt_files() {
    let mut f = fixture(true).await;
    let source = verified(&f).await;
    let recipe = range(&mut f, &source).await;
    let script = "#!/bin/sh\nset -eu\nout=\nwhile [ $# -gt 0 ]; do\n if [ \"$1\" = --output-file ]; then out=$2; shift 2; else shift; fi\ndone\nprintf '%s' $$ > \"$out.pid\"\ntouch \"$out.started\"\nexec /bin/sleep 60\n";
    let (engine, model) = synthetic_engine(&f, script);
    let admission = f
        .state
        .transcode
        .admit_speech()
        .await
        .expect("speech admission");
    let cancel = CancellationToken::new();
    let fence = f.fence();
    let mut operation = Box::pin(translate_range(
        f.state.local_worker().execution(),
        &f.file,
        &source,
        &recipe,
        &engine,
        &model,
        &fence,
        &admission,
        &cancel,
    ));
    let attempts = f.state.runtime_cache_dir.join("subtitle-translation");
    let started = async {
        loop {
            let pid = std::fs::read_dir(&attempts)
                .ok()
                .into_iter()
                .flatten()
                .filter_map(Result::ok)
                .map(|entry| entry.path().join("caption.started"))
                .find(|path| path.exists());
            if let Some(started) = pid {
                // The helper finishes writing its PID before announcing start.
                return std::fs::read_to_string(started.with_file_name("caption.pid"))
                    .expect("owned announcement")
                    .parse::<i32>()
                    .expect("owned child PID");
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    let pid = tokio::select! { result=&mut operation => panic!("translation ended before recognizer start: {}", match result { Ok(_) => "success".into(), Err(error) => error.to_string() }), pid=tokio::time::timeout(Duration::from_secs(15),started) => pid.expect("bounded recognizer startup") };
    cancel.cancel();
    reason(
        tokio::time::timeout(Duration::from_secs(5), operation)
            .await
            .expect("cancellation joined child"),
        "worker_interrupted",
    );
    // POSIX kill(pid, 0) works on both supported Unix hosts; this test does
    // not inspect /proc or assert Linux process-adoption behavior.
    // SAFETY: this positive PID was announced by the exact owned child and signal zero never changes it.
    assert_eq!(
        unsafe { libc::kill(pid, 0) },
        -1,
        "owned child must be reaped before return"
    );
    assert_eq!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::ESRCH)
    );
    assert_no_attempts(&f);
    drop(admission);
    f.finish().await;
}

#[tokio::test]
async fn media_program_resolves_path_defaults_and_explicit_aliases_without_silent_substitution() {
    let cancel = CancellationToken::new();
    let ordinary = media_program("ffprobe", &cancel)
        .await
        .expect("normal PATH fallback must be launchable under a clean environment");
    assert!(ordinary.is_absolute());
    assert_eq!(ordinary, absolute_tool("ffprobe".into()));
    let root = crate::test_tempdir().expect("owned executable fixture");
    let root = root.path().canonicalize().expect("canonical root");
    let executable = root.join("explicit-probe");
    std::fs::write(&executable, b"#!/bin/sh\nexit 0\n").expect("explicit executable");
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700))
        .expect("executable mode");
    let alias = root.join("probe-alias");
    symlink(&executable, &alias).expect("explicit alias");
    assert_eq!(
        media_program(alias.to_str().expect("fixture alias"), &cancel)
            .await
            .expect("capture explicit alias"),
        executable
    );
    let missing = root.join("missing-explicit-probe");
    reason(
        media_program(missing.to_str().expect("fixture path"), &cancel).await,
        "engine_unavailable",
    );
    cancel.cancel();
    reason(
        media_program("ffprobe", &cancel).await,
        "worker_interrupted",
    );
}

async fn operation_row(f: &Fixture) -> serde_json::Value {
    f.state
        .store
        .read_subtitle_translation(
            plurx_core::store::subtitle_translation_read::TranslationRead {
                user_id: 0,
                now_ms: crate::clock::clock_ms(),
                query: plurx_core::store::subtitle_translation_read::TranslationQuery::Operation {
                    operation_id: f.operation.clone(),
                },
            },
        )
        .await
        .expect("operation read")
        .pop()
        .expect("operation")
}

/// Run the operation's preparation through the manager's executor: it binds
/// this boot's provisional proof and queues its promotion. Returns the held
/// source and its asset.
async fn provisional(f: &mut Fixture) -> (Arc<VerifiedSource>, String) {
    assert!(prepare(f).await, "the preparation bound its source");
    let held = f
        .state
        .subtitle_models
        .translation
        .cached(&f.file)
        .await
        .expect("held source");
    // Nothing was hashed: the binding rests on this boot's attestation.
    assert!(held.content_sha256().is_none());
    assert_eq!(
        held.local_key(),
        local_revision_key(
            &f.state.node_id,
            &f.state.subtitle_models.boot_id,
            held.identity(),
            &f.revision,
        )
        .expect("local key")
    );
    let op = operation_row(f).await;
    assert_eq!(op["source_proof_kind"], "local");
    assert_eq!(op["content_revision"], held.local_key());
    assert!(op["content_sha256"].is_null());
    let asset = op["asset_id"].as_str().expect("bound asset").to_owned();
    assert!(
        super::super::manager::this_boot_binding(
            f.state.store.as_ref(),
            f.state.local_worker().boot(),
            &asset,
            &f.operation,
            1,
        )
        .await
        .expect("binding read")
        .is_some_and(|(key, kind)| kind == SourceProofKind::Local && key == held.local_key()),
        "ranges can run before any content is hashed"
    );
    assert_eq!(
        super::super::promotion::queued(&f.state.subtitle_models.translation),
        vec![asset.clone()],
        "the executor queued the asset's background promotion"
    );
    (held, asset)
}

/// Execute the fixture's current preparation job on its own state and
/// settle it. Returns whether it bound the source.
async fn prepare(f: &mut Fixture) -> bool {
    let admission = f
        .state
        .transcode
        .admit_speech()
        .await
        .expect("idle speech admission");
    let bound = super::super::manager::execute(
        &f.state.local_worker(),
        &f.prepare_payload.clone(),
        &f.fence(),
        &CancellationToken::new(),
        &admission,
    )
    .await
    .expect("preparation");
    drop(admission);
    f.finish().await;
    bound
}

/// Re-prepare the operation in the same epoch, as reconciliation does after
/// a producer stops: the viewer's live demand retargets it to `state`'s node,
/// and `state`'s boot claims the replacement preparation.
async fn retarget(f: &mut Fixture, state: &SubtitleWorkerFixture) {
    f.finish().await;
    let op = operation_row(f).await;
    let counter = |key: &str| super::super::manager::number(&op[key]).expect("counter");
    let now = crate::clock::clock_ms();
    let receipt = f
        .state
        .store
        .mutate_subtitle_translation(TranslationMutation {
            user_id: f.user,
            request_id: uuid::Uuid::new_v4().to_string(),
            request_digest: "e".repeat(64),
            intent_expires_at_ms: now + 120_000,
            now_ms: now,
            action: TranslationAction::Retarget {
                operation_id: f.operation.clone(),
                expected_operation_epoch: counter("operation_epoch"),
                expected_view_revision: counter("view_revision"),
                expected_preparation_job_id: op["preparation_job_id"]
                    .as_str()
                    .expect("producer")
                    .into(),
                expected_target_node_id: op["target_node_id"].as_str().expect("target").into(),
                target_node_id: state.node_id.clone(),
            },
        })
        .await
        .expect("retarget");
    assert_eq!(receipt["outcome"], "accepted", "{receipt}");
    f.prepare_id = receipt["job_id"]
        .as_str()
        .expect("replacement preparation")
        .into();
    f.active = Some(begin(state, &f.prepare_id, JobKind::SubtitleTranslationPrepare).await);
    f.prepare_payload = f
        .state
        .store
        .background_job(&f.prepare_id)
        .await
        .expect("prepare")
        .expect("present")
        .supported_payload()
        .expect("typed prepare");
}

/// The same node after a restart: the same store and directories, a new boot.
fn restarted(f: &Fixture) -> SubtitleWorkerFixture {
    let directory = f.root.path().canonicalize().expect("canonical owned root");
    SubtitleWorkerFixture::new(
        &directory,
        Arc::clone(&f.state.store),
        &f.state.node_id,
        "test",
    )
}

async fn promoted_to(f: &Fixture, state: &SubtitleWorkerFixture, expected: &str) {
    let until = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        super::super::promotion::pass(&state.local_worker())
            .await
            .expect("promotion pass");
        if operation_row(f).await["content_sha256"] == expected {
            return;
        }
        assert!(
            tokio::time::Instant::now() < until,
            "background promotion did not finish"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Wait for the running background promotion, if any, to settle and release
/// its admission.
async fn promotion_idle(state: &SubtitleWorkerFixture) {
    let until = tokio::time::Instant::now() + Duration::from_secs(20);
    while super::super::promotion::running(&state.subtitle_models.translation) {
        assert!(
            tokio::time::Instant::now() < until,
            "background promotion did not settle"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn file_sha256(f: &Fixture) -> String {
    hex::encode(Sha256::digest(
        std::fs::read(&f.file.path).expect("source bytes"),
    ))
}

fn promotion(
    f: &Fixture,
    held: &Arc<VerifiedSource>,
    asset: &str,
) -> super::super::promotion::Promotion {
    super::super::promotion::Promotion {
        asset_id: asset.into(),
        operation_id: f.operation.clone(),
        operation_epoch: 1,
        revision_key: held.local_key().into(),
        expected: None,
        file: f.file.clone(),
        source: Arc::clone(held),
    }
}

#[tokio::test]
async fn local_attestation_binds_before_hash_and_promotion_resumes_parked_prefix() {
    let mut f = registered_fixture().await;
    let (held, asset) = provisional(&mut f).await;
    let translation = &f.state.subtitle_models.translation;

    // Playback pressure parked a prefix of the same held object. Mark its
    // digest state: only a resumed hash can produce the expected digest.
    let fence = open_source_playback_fence(&f.file, None)
        .await
        .expect("held source");
    let identity = plurx_core::media_io::identity(&fence.handle)
        .await
        .expect("held identity");
    let mut hash =
        SourceHash::new(fence.handle.try_clone().expect("held"), identity).expect("source hash");
    assert!(hash
        .step(&CancellationToken::new())
        .expect("first chunk")
        .is_none());
    let prefix = hash.bytes;
    assert!(prefix > 0 && prefix < f.file.size as u64);
    hash.hash = Sha256::new();
    hash.hash.update(b"parked prefix");
    super::super::promotion::park(
        translation,
        PausedVerification::new(f.revision.clone(), fence, identity, hash),
    );
    let mut expected = Sha256::new();
    expected.update(b"parked prefix");
    expected.update(vec![b'x'; f.file.size as usize - prefix as usize]);
    let expected = hex::encode(expected.finalize());

    super::super::promotion::enqueue(
        &f.state.subtitle_models.translation,
        promotion(&f, &held, &asset),
    );
    let until = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        super::super::promotion::pass(&f.state.local_worker())
            .await
            .expect("promotion pass");
        if operation_row(&f).await["content_sha256"] == expected.as_str() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < until,
            "background promotion did not finish"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // The asset kept its revision key; the complete digest sits beside it.
    let op = operation_row(&f).await;
    assert_eq!(op["asset_id"], asset.as_str());
    assert_eq!(op["content_revision"], held.local_key());
    assert_eq!(held.content_sha256(), Some(expected.as_str()));
    assert!(super::super::promotion::queued(&f.state.subtitle_models.translation).is_empty());
}

#[tokio::test]
async fn promotion_retires_when_the_attested_inode_was_renamed_away() {
    let mut f = registered_fixture().await;
    let (held, asset) = provisional(&mut f).await;
    // The background hash of the held object finished...
    let bytes = std::fs::read(&f.file.path).expect("source bytes");
    held.set_content_sha256(hex::encode(Sha256::digest(&bytes)));
    // ...but the attested inode was renamed away (its ctime moved) and the
    // path now names another inode with the same bytes and the same
    // catalogue revision. The final recheck refuses the held object.
    let previous = f.file.path.with_extension("old");
    std::fs::rename(&f.file.path, &previous).expect("hold previous inode");
    std::fs::write(&f.file.path, &bytes).expect("same bytes at a different inode");

    super::super::promotion::enqueue(
        &f.state.subtitle_models.translation,
        promotion(&f, &held, &asset),
    );
    super::super::promotion::pass(&f.state.local_worker())
        .await
        .expect("promotion pass");
    let op = operation_row(&f).await;
    assert!(
        op["asset_id"].is_null(),
        "the replaced provisional asset retired"
    );
    assert_eq!(op["operation_epoch"], "2");
    assert!(op["content_sha256"].is_null());
    assert!(super::super::promotion::queued(&f.state.subtitle_models.translation).is_empty());
    let retired: Vec<serde_json::Value> = f
        .state
        .store
        .read_subtitle_translation(
            plurx_core::store::subtitle_translation_read::TranslationRead {
                user_id: 0,
                now_ms: crate::clock::clock_ms(),
                query: plurx_core::store::subtitle_translation_read::TranslationQuery::Asset {
                    asset_id: asset.clone(),
                },
            },
        )
        .await
        .expect("asset read");
    assert!(retired.is_empty(), "no reader can reach the retired asset");
}

#[tokio::test]
async fn retry_after_the_source_changed_identity_discards_this_boots_provisional_asset() {
    let mut f = registered_fixture().await;
    let (_held, asset) = provisional(&mut f).await;
    // The producer stopped; reconciliation re-prepares in the same epoch.
    // The retried preparation clears its readiness but keeps this boot's
    // binding of the asset.
    let state = f.state.clone();
    retarget(&mut f, &state).await;
    // The same bytes and catalogue revision, but not the attested object:
    // chmod moves the inode's ctime.
    let mode = std::fs::metadata(&f.file.path)
        .expect("source metadata")
        .permissions()
        .mode();
    std::fs::set_permissions(&f.file.path, std::fs::Permissions::from_mode(mode ^ 0o040))
        .expect("move the source's ctime");

    assert!(
        !prepare(&mut f).await,
        "the replaced provisional proof is discarded, not re-bound"
    );
    let op = operation_row(&f).await;
    assert!(op["asset_id"].is_null(), "this boot's asset retired: {op}");
    assert_eq!(
        op["operation_epoch"], "2",
        "the operation re-proves in a new epoch"
    );
    let retired = f
        .state
        .store
        .read_subtitle_translation(
            plurx_core::store::subtitle_translation_read::TranslationRead {
                user_id: 0,
                now_ms: crate::clock::clock_ms(),
                query: plurx_core::store::subtitle_translation_read::TranslationQuery::Asset {
                    asset_id: asset,
                },
            },
        )
        .await
        .expect("asset read");
    assert!(retired.is_empty(), "no reader can reach the retired asset");
    super::super::promotion::pass(&f.state.local_worker())
        .await
        .expect("promotion pass");
    assert!(super::super::promotion::queued(&f.state.subtitle_models.translation).is_empty());
}

/// The unconfirmed mark of `state`'s boot's binding of the operation's asset.
async fn unconfirmed_mark(
    f: &Fixture,
    state: &SubtitleWorkerFixture,
    asset: &str,
) -> Option<String> {
    state
        .store
        .read_subtitle_translation(
            plurx_core::store::subtitle_translation_read::TranslationRead {
                user_id: 0,
                now_ms: crate::clock::clock_ms(),
                query:
                    plurx_core::store::subtitle_translation_read::TranslationQuery::SourceBinding {
                        asset_id: asset.into(),
                        node_id: state.node_id.clone(),
                    },
            },
        )
        .await
        .expect("binding read")
        .iter()
        .find(|b| {
            b["operation_id"] == f.operation.as_str()
                && b["boot_id"] == state.subtitle_models.boot_id.as_str()
        })
        .expect("this boot's binding")["unconfirmed"]
        .as_str()
        .map(str::to_owned)
}

#[tokio::test]
async fn a_restarted_boot_rejoins_the_promoted_asset_unconfirmed_and_re_proves_it_in_the_background(
) {
    // Regression: a restarted boot used to re-hash the whole source in the
    // foreground preparation, holding the node's heavy permit, before any
    // range of a promoted asset could run.
    let mut f = registered_fixture().await;
    let (held, asset) = provisional(&mut f).await;
    let key = held.local_key().to_owned();
    let sha256 = file_sha256(&f);
    let first = f.state.clone();
    promoted_to(&f, &first, &sha256).await;

    // The node restarted: a new boot re-prepares the operation and joins the
    // asset under its key without hashing the source.
    let next = restarted(&f);
    assert_ne!(
        next.subtitle_models.boot_id,
        f.state.subtitle_models.boot_id
    );
    retarget(&mut f, &next).await;
    let admission = next
        .transcode
        .admit_speech()
        .await
        .expect("idle speech admission");
    let bound = super::super::manager::execute(
        &next.local_worker(),
        &f.prepare_payload.clone(),
        &f.fence(),
        &CancellationToken::new(),
        &admission,
    )
    .await
    .expect("rejoin the promoted asset");
    drop(admission);
    f.finish().await;
    assert!(bound, "the new boot bound the promoted asset");
    let op = operation_row(&f).await;
    assert_eq!(
        op["asset_id"],
        asset.as_str(),
        "the asset kept its identity"
    );
    assert_eq!(op["content_revision"], key.as_str());
    assert_eq!(op["content_sha256"], sha256.as_str());

    let translation = &next.subtitle_models.translation;
    let rejoined = translation
        .cached(&f.file)
        .await
        .expect("held on the new boot");
    assert!(
        rejoined.content_sha256().is_none(),
        "the preparation read no content"
    );
    assert!(
        !rejoined.vouches(SourceProofKind::Local, &key),
        "the new boot's own local key differs"
    );
    assert!(
        translation.vouches(&rejoined, SourceProofKind::Local, &key),
        "the joined key vouches for this boot's ranges at once"
    );
    assert!(super::super::manager::this_boot_binding(
        next.store.as_ref(),
        next.local_worker().boot(),
        &asset,
        &f.operation,
        1,
    )
    .await
    .expect("binding read")
    .is_some_and(|(bound, kind)| kind == SourceProofKind::Local && bound == key));
    assert_eq!(
        unconfirmed_mark(&f, &next, &asset).await.as_deref(),
        Some("bound")
    );
    assert_eq!(
        super::super::promotion::queued(translation),
        vec![asset.clone()],
        "the re-proof waits on the background hash lane"
    );

    // The background lane re-proves the recorded digest and confirms.
    let until = tokio::time::Instant::now() + Duration::from_secs(20);
    while !super::super::promotion::queued(translation).is_empty()
        || super::super::promotion::running(translation)
    {
        super::super::promotion::pass(&next.local_worker())
            .await
            .expect("promotion pass");
        assert!(
            tokio::time::Instant::now() < until,
            "background re-proof did not finish"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(unconfirmed_mark(&f, &next, &asset).await, None, "confirmed");
    assert_eq!(rejoined.content_sha256(), Some(sha256.as_str()));
    // The join is kept per file: a re-held source of the same object still
    // vouches after the held cache lost it.
    translation.forget_sources().await;
    let again = hold_local_source(
        next.store.as_ref(),
        next.local_worker().boot(),
        &f.file,
        &f.revision,
        &CancellationToken::new(),
    )
    .await
    .expect("re-held source");
    assert!(translation.vouches(&again, SourceProofKind::Local, &key));
    next.shutdown.cancel();
}

#[tokio::test]
async fn the_attesting_boot_reads_its_unpromoted_asset_and_re_attests_after_eviction() {
    let mut f = registered_fixture().await;
    let (_held, asset) = provisional(&mut f).await;
    let translation = &f.state.subtitle_models.translation;
    assert!(
        super::super::authorize_asset_source(&f.state.read_services(), &asset)
            .await
            .is_ok(),
        "the attesting node and boot vouch for their unpromoted asset"
    );
    // The held cache lost the source: the same object re-attests in
    // milliseconds to the same local key, reading no content.
    translation.forget_sources().await;
    assert!(
        super::super::authorize_asset_source(&f.state.read_services(), &asset)
            .await
            .is_ok()
    );
    assert_eq!(translation.reads.entry_count(), 0, "nothing was hashed");
    // Another object at the path is not the attested one.
    translation.forget_sources().await;
    let mode = std::fs::metadata(&f.file.path)
        .expect("source metadata")
        .permissions()
        .mode();
    std::fs::set_permissions(&f.file.path, std::fs::Permissions::from_mode(mode ^ 0o040))
        .expect("move the source's ctime");
    assert!(
        super::super::authorize_asset_source(&f.state.read_services(), &asset)
            .await
            .is_err()
    );
    assert_eq!(translation.reads.entry_count(), 0);
    // The attesting boot retired the asset: later reads find it gone rather
    // than re-holding the source each time.
    let op = operation_row(&f).await;
    assert!(op["asset_id"].is_null(), "{op}");
    assert_eq!(op["operation_epoch"], "2");
}

#[tokio::test]
async fn promotion_survives_a_same_boot_retry_and_a_lost_queue() {
    let mut f = registered_fixture().await;
    let (held, asset) = provisional(&mut f).await;
    let state = f.state.clone();
    retarget(&mut f, &state).await;
    // The retried preparation's binding is not ready, yet the asset is still
    // this boot's to promote.
    super::super::promotion::pass(&f.state.local_worker())
        .await
        .expect("promotion pass");
    assert!(
        super::super::promotion::queued(&f.state.subtitle_models.translation).contains(&asset)
            || operation_row(&f).await["content_sha256"].is_string()
    );
    // The pass may have started this boot's background hash, which holds a
    // read-attestation thread until it settles. `prepare` admits speech
    // without waiting (a viewer's preparation queues for capacity instead),
    // so let the hash release its thread first.
    promotion_idle(&f.state).await;
    assert!(
        prepare(&mut f).await,
        "the same boot re-binds its own proof"
    );
    assert_eq!(operation_row(&f).await["asset_id"], asset.as_str());
    // The in-memory queue lost the entry: the store's promotable set
    // refills it, and the asset is promoted.
    super::super::promotion::clear(&f.state.subtitle_models.translation);
    let sha256 = file_sha256(&f);
    promoted_to(&f, &f.state, &sha256).await;
    assert_eq!(held.content_sha256(), Some(sha256.as_str()));
    let op = operation_row(&f).await;
    assert_eq!(op["asset_id"], asset.as_str());
    assert_eq!(op["content_revision"], held.local_key());
}

#[tokio::test]
async fn a_waiting_reader_preempts_promotion_and_the_hash_parks_its_prefix() {
    use super::super::read_attestation::{promotion_resource, HashScope, Hashed, Work};
    let mut f = registered_fixture().await;
    let (held, _asset) = provisional(&mut f).await;
    let translation = &f.state.subtitle_models.translation;
    // The node's one hash lane is busy.
    let lane = translation.reads.hash_lane();
    // A foreground read attestation finds it held and says it waits...
    assert!(translation
        .reads
        .authorize(&f.state.read_services(), &f.file, &file_sha256(&f))
        .await
        .is_err());
    let waiting = translation.reads.reader_waiting();
    assert!(waiting.waiting());
    // ...so no promotion starts while it waits...
    super::super::promotion::pass(&f.state.local_worker())
        .await
        .expect("promotion pass");
    assert!(!super::super::promotion::running(
        &f.state.subtitle_models.translation
    ));
    // ...and a promotion hash already running yields the lane at its next
    // chunk, keeping its prefix for a later pass to resume.
    let limits = f.state.transcode.read_attestation_limits().await;
    let permit = f
        .state
        .transcode
        .admit_read_attestation(limits)
        .expect("read admission");
    let fence = open_source_playback_fence(&f.file, Some(held.object_version()))
        .await
        .expect("independent description");
    let hash = SourceHash::new(fence.handle.try_clone().expect("held"), held.identity())
        .expect("source hash");
    let scope = HashScope {
        store: Arc::clone(&f.state.store),
        transcode: f.state.transcode.clone(),
        node_id: f.state.node_id.clone(),
        resource: promotion_resource(&f.state.node_id),
        file_id: f.file.id,
        source_size: f.revision.source_size,
        source_mtime: f.revision.source_mtime,
        limits,
        cancel: CancellationToken::new(),
        shutdown: f.state.shutdown.clone(),
        yield_to: Some(Arc::clone(&waiting)),
        yield_demand: None,
    };
    match super::super::read_attestation::custodied_hash(scope, Work { fence, hash }, lane, permit)
        .await
    {
        Hashed::Paused(work) => assert!(work.hash.bytes < f.file.size as u64),
        _ => panic!("the promotion hash must yield to the waiting reader"),
    }
}

/// The hash outranks background jobs, so while it read a finished title a
/// viewer's captions on the same disk were claimed and refused their bytes
/// until the whole film was hashed. It must not go on, or start, beside them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn promotion_leaves_the_disk_to_a_viewers_captions() {
    use super::super::read_attestation::{promotion_resource, HashScope, Hashed, Work};
    let mut f = registered_fixture().await;
    let (held, _asset) = provisional(&mut f).await;
    let state = f.state.clone();
    let waiting = || async {
        !state
            .store
            .files_viewers_wait_for(vec![f.file.id], crate::clock::clock_ms())
            .await
            .expect("demand")
            .is_empty()
    };
    assert!(!waiting().await, "the preparation is done");

    // A hash that takes far longer than this test, and nobody waiting.
    let limits = state.transcode.read_attestation_limits().await;
    let permit = state
        .transcode
        .admit_read_attestation(limits)
        .expect("read admission");
    let fence = open_source_playback_fence(&f.file, Some(held.object_version()))
        .await
        .expect("independent description");
    let film_size = 64 << 30;
    let film = std::fs::File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(f.root.path().join("long-film"))
        .expect("sparse film");
    film.set_len(film_size).expect("sparse length");
    let identity = plurx_core::media_io::identity(&film).await.expect("film");
    let hash = SourceHash::new(film, identity).expect("source hash");
    let scope = HashScope {
        store: Arc::clone(&state.store),
        transcode: state.transcode.clone(),
        node_id: state.node_id.clone(),
        resource: promotion_resource(&state.node_id),
        file_id: f.file.id,
        source_size: f.revision.source_size,
        source_mtime: f.revision.source_mtime,
        limits,
        cancel: CancellationToken::new(),
        shutdown: state.shutdown.clone(),
        yield_to: None,
        yield_demand: None,
    };
    let lane = state.subtitle_models.translation.reads.hash_lane();
    let running = tokio::spawn(super::super::read_attestation::custodied_hash(
        scope,
        Work { fence, hash },
        lane,
        permit,
    ));
    let until = tokio::time::Instant::now() + Duration::from_secs(20);
    while state
        .store
        .source_io_holders(crate::clock::clock_ms())
        .await
        .expect("holders")
        .is_empty()
    {
        assert!(
            tokio::time::Instant::now() < until,
            "the hash took its lease"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert!(!running.is_finished(), "nobody waits, so it reads on");

    // A viewer's preparation is claimed: the hash stops with its prefix.
    retarget(&mut f, &state).await;
    match tokio::time::timeout(Duration::from_secs(20), running)
        .await
        .expect("the hash leaves")
        .expect("hash task")
    {
        Hashed::Paused(work) => {
            assert!(work.hash.bytes > 0 && work.hash.bytes < film_size);
        }
        _ => panic!("the promotion hash must leave the disk to the viewer"),
    }
    // Nor does one start.
    super::super::promotion::pass(&state.local_worker())
        .await
        .expect("promotion pass");
    assert!(!super::super::promotion::running(
        &state.subtitle_models.translation
    ));

    // Its wait is its own: a finished title on another disk may be hashed.
    let translation = &state.subtitle_models.translation;
    assert!(super::super::promotion::all_wait(translation));
    assert!(!super::super::promotion::holds_others(translation));

    // The captions are prepared: the hash runs to its end.
    assert!(prepare(&mut f).await, "the viewer's preparation bound");
    let sha256 = file_sha256(&f);
    promoted_to(&f, &state, &sha256).await;
}

#[tokio::test]
async fn promotion_parks_beyond_eight_sources_without_losing_the_long_prefix() {
    let f = registered_fixture().await;
    let held_prefix = |revision: SourceRevision, chunks: usize| {
        let file = f.file.clone();
        async move {
            let fence = open_source_playback_fence(&file, None)
                .await
                .expect("held source");
            let identity = plurx_core::media_io::identity(&fence.handle)
                .await
                .expect("held identity");
            let mut hash = SourceHash::new(fence.handle.try_clone().expect("held"), identity)
                .expect("source hash");
            for _ in 0..chunks {
                assert!(hash
                    .step(&CancellationToken::new())
                    .expect("chunk")
                    .is_none());
            }
            PausedVerification::new(revision, fence, identity, hash)
        }
    };
    let revision = |file_id| SourceRevision {
        file_id,
        ..f.revision.clone()
    };
    // A long-running promotion parked two chunks of a large source...
    let long = held_prefix(revision(f.file.id), 2).await;
    let long_bytes = long.hashed_bytes();
    super::super::promotion::park(&f.state.subtitle_models.translation, long);
    // ...then nine other sources each paused after a single chunk, as under
    // sustained playback pressure. None of them evicts the long prefix.
    let mut parked = Vec::new();
    for other in 1..=9 {
        parked = super::super::promotion::park(
            &f.state.subtitle_models.translation,
            held_prefix(revision(f.file.id + 1000 + other), 1).await,
        );
    }
    assert_eq!(parked.len(), 8, "{parked:?}");
    assert!(
        parked.contains(&(f.file.id, long_bytes)),
        "the long prefix survives: {parked:?}"
    );
    let parked = super::super::promotion::park(
        &f.state.subtitle_models.translation,
        held_prefix(revision(f.file.id), 1).await,
    );
    assert!(
        parked.contains(&(f.file.id, long_bytes)),
        "a shorter prefix of the same object never replaces it: {parked:?}"
    );
}

#[tokio::test]
async fn settlement_respects_the_promotion_backoff() {
    let mut f = registered_fixture().await;
    let (held, _asset) = provisional(&mut f).await;
    let sha256 = file_sha256(&f);
    held.set_content_sha256(sha256.clone());
    super::super::promotion::back_off(&f.state.subtitle_models.translation, true);
    super::super::promotion::pass(&f.state.local_worker())
        .await
        .expect("promotion pass");
    assert!(
        operation_row(&f).await["content_sha256"].is_null(),
        "a backed-off asset is not settled"
    );
    super::super::promotion::back_off(&f.state.subtitle_models.translation, false);
    super::super::promotion::pass(&f.state.local_worker())
        .await
        .expect("promotion pass");
    assert_eq!(operation_row(&f).await["content_sha256"], sha256.as_str());
}

#[tokio::test]
async fn a_promotion_the_store_would_refuse_is_not_hashed_again() {
    let mut f = registered_fixture().await;
    let (held, _asset) = provisional(&mut f).await;
    held.set_content_sha256(file_sha256(&f));
    // The worker was removed from the cluster: the store refuses its
    // promotions, and its promotable set says so up front.
    f.state
        .store
        .put_setting(
            &format!("internal.cluster_job_owner_removed.{}", f.state.node_id),
            "1",
        )
        .await
        .expect("removed owner");
    for _ in 0..3 {
        super::super::promotion::pass(&f.state.local_worker())
            .await
            .expect("promotion pass");
        assert!(super::super::promotion::queued(&f.state.subtitle_models.translation).is_empty());
        assert!(!super::super::promotion::running(
            &f.state.subtitle_models.translation
        ));
        assert!(operation_row(&f).await["content_sha256"].is_null());
    }
}

struct NoOwners;
#[async_trait::async_trait]
impl super::super::TranslationOwners for NoOwners {
    async fn owner(
        &self,
        _: &str,
    ) -> Result<
        Option<crate::subtitle_models::OwnerAvailability>,
        plurxd_cluster::cluster::ClusterError,
    > {
        Ok(None)
    }

    async fn learner(&self, _: &str) -> Result<bool, plurxd_cluster::cluster::ClusterError> {
        Ok(false)
    }
}

/// After a viewer's preparation binds, the carried turn schedules only that
/// operation's viewer window: its first core, at viewer priority. It leaves
/// the shared operation cursor and demand rotation as the pass left them and
/// queues no finish core. Of the queued ranges it may run only those of the
/// prepared operation and epoch.
#[tokio::test]
async fn a_carried_turn_schedules_only_its_operations_viewer_window() {
    let mut f = registered_fixture().await;
    assert!(prepare(&mut f).await, "the preparation bound its source");
    let owners = NoOwners;
    let manager = super::super::Manager {
        worker: f.state.local_worker(),
        owners: &owners,
    };
    let translation = &f.state.subtitle_models.translation;
    // A shared pass's page cursor, ordered before every operation.
    const SHARED_CURSOR: &str = "00000000-0000-4000-8000-000000000000";
    *translation.operation_cursor.write().await = Some(SHARED_CURSOR.into());
    let turn = translation.turn.load(std::sync::atomic::Ordering::Relaxed);
    assert!(
        super::super::manager::schedule_operations(&manager, Some(&f.operation))
            .await
            .expect("carried scheduling"),
        "the prepared operation is demanded"
    );
    assert_eq!(
        translation.operation_cursor.read().await.as_deref(),
        Some(SHARED_CURSOR)
    );
    assert_eq!(
        translation.turn.load(std::sync::atomic::Ordering::Relaxed),
        turn
    );
    let candidates = f
        .state
        .store
        .job_candidates(CandidateQuery {
            node_id: f.state.node_id.clone(),
            kinds: vec![JobKind::SubtitleTranslationRange],
            after: None,
            now_ms: crate::clock::clock_ms(),
            limit: 32,
            admissible_only: false,
        })
        .await
        .expect("queued ranges")
        .jobs;
    assert_eq!(candidates.len(), 1, "one viewer core and no finish core");
    assert_eq!(candidates[0].priority, 1, "viewer priority");
    let JobPayload::SubtitleTranslationRange { recipe, .. } =
        candidates[0].supported_payload().expect("range payload")
    else {
        panic!("range payload")
    };
    assert_eq!(recipe.core_index, 0);

    let variant = |edit: &dyn Fn(&mut serde_json::Value)| {
        let mut job = candidates[0].clone();
        edit(&mut job.payload);
        job.id = uuid::Uuid::new_v4().to_string();
        job
    };
    let mut ranges = vec![
        variant(&|payload| {
            payload["recipe"]["operation_epoch"] = json!(recipe.operation_epoch + 1);
        }),
        variant(&|payload| {
            payload["recipe"]["operation_id"] = json!(uuid::Uuid::new_v4().to_string());
        }),
    ];
    for other in &ranges {
        assert!(other.supported_payload().is_ok(), "{}", other.payload);
    }
    ranges.push(candidates[0].clone());
    let carried: Vec<_> =
        super::super::manager::carried_ranges(&ranges, &f.operation, recipe.operation_epoch)
            .map(|job| job.id.clone())
            .collect();
    assert_eq!(carried, [candidates[0].id.clone()]);

    // The shared pass, by contrast, moves the cursor and the rotation.
    super::super::manager::schedule_operations(&manager, None)
        .await
        .expect("shared scheduling");
    assert_eq!(translation.operation_cursor.read().await.as_deref(), None);
    assert!(translation.turn.load(std::sync::atomic::Ordering::Relaxed) > turn);
}
