//! The audio equivalence pass: decodes the centre channels of a source's
//! candidate soundtracks over windows spread across the title and records
//! whether each pair is one program (`plurx_audio_equivalence_v1`), the proof
//! the playback decision needs before it copies a sibling soundtrack instead
//! of encoding the selected one (`scan::audio_equivalence`).
//!
//! It shares the Dolby Vision levels pass's lane, admission and job
//! discipline: one durable job per source generation, claimed and budgeted,
//! published atomically under the claim, and preempted by ordinary probes.
use std::{sync::Arc, time::Duration};

use crate::background_jobs::{claim_with_resolution, ActiveBackgroundJob};
use crate::fragment_index_cluster::{open_source_playback_fence, SourceFence};
use plurx_core::domain::MediaFile;
use plurx_core::error::StoreError;
use plurx_core::scan::audio_equivalence::{
    self as equivalence, AudioEquivalenceRecord, PairVerdict, TrackIdentity, WindowMeasure,
};
use plurx_core::store::background_jobs::{
    BackgroundJob, ClaimJob, EnqueueJob, EnqueueOutcome, JobKind, JobPayload, JobRequest,
    JobSettlement, JobState, REQUEST_RETENTION_MS,
};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use super::ProbeDeps;
use crate::source_input::SourceInput;

use super::dv_title::{source_read, SourceRead, TitleScanError};
use super::levels_work::LevelsTask;

/// One window decodes 30 s of a few soundtracks; a seek on a cold mount and
/// a TrueHD decode stay far inside this.
const WINDOW_WALL_TIME: Duration = Duration::from_secs(5 * 60);
/// Bytes of one window's two interleaved 32-bit channels, with room.
const MAX_WINDOW_BYTES: usize =
    2 * 2 * 4 * equivalence::SAMPLE_RATE as usize * equivalence::WINDOW_SECONDS as usize;
const RETRY_FIRST: Duration = Duration::from_secs(15 * 60);
const RETRY_MAX: Duration = Duration::from_secs(24 * 60 * 60);
const PAGE: i64 = 1;

fn retry_delay(failed_attempts: i64) -> Duration {
    RETRY_FIRST
        .saturating_mul(1 << failed_attempts.clamp(0, 16))
        .min(RETRY_MAX)
}

/// Starts at most one measurement when the levels pass found nothing to
/// run. `after` walks the sources still lacking a current record.
pub(super) async fn start(
    state: &ProbeDeps,
    after: &mut i64,
    boot: &str,
) -> Result<Option<LevelsTask>, StoreError> {
    if !state
        .jobs
        .execution_authority()
        .may_run_cluster_jobs()
        .await
    {
        return Ok(None);
    }
    let page = state
        .store
        .files_missing_audio_equivalence(*after, PAGE)
        .await?;
    let Some(file) = page.into_iter().next() else {
        *after = 0;
        return Ok(None);
    };
    let Some(probe_pipeline) = plurx_core::scan::probe::pipeline_digest().await else {
        return Ok(None);
    };
    // Software decodes of a few soundtracks, no GPU: the title scan's
    // admission, like the levels read beside it.
    let Some(admission) = state.transcode.admit_dv_title(false).await else {
        return Ok(None);
    };
    *after = file.id;
    let Ok(source) = open_source_playback_fence(&file, None).await else {
        return Ok(None);
    };
    let Some(ffmpeg) = crate::ffmpeg::encoder_executable_path() else {
        return Ok(None);
    };
    let Some(job) = candidate(state.store.as_ref(), &file).await? else {
        return Ok(None);
    };
    let now = super::now_ms();
    if job.not_before_ms > now
        || job.state == JobState::Cancelling
        || job
            .token
            .as_ref()
            .is_some_and(|token| token.lease_expires_ms > now)
    {
        return Ok(None);
    }
    if state
        .store
        .claim_verdict(&job.id, JobKind::AudioEquivalenceScan, &state.node_id, now)
        .await?
        .is_some_and(|verdict| verdict.block.is_some())
    {
        return Ok(None);
    }
    let Some((job, deadline)) = claim_with_resolution(
        state.store.as_ref(),
        &job,
        ClaimJob {
            job_id: job.id.clone(),
            expected_revision: job.revision,
            node_id: state.node_id.clone(),
            boot_id: boot.to_owned(),
            claim_id: uuid::Uuid::new_v4().to_string(),
            kind: JobKind::AudioEquivalenceScan,
            payload_version: 1,
            now_ms: now,
            dispatched_at_ms: now,
        },
    )
    .await?
    else {
        return Ok(None);
    };
    let token = job
        .token
        .clone()
        .ok_or_else(|| StoreError::Task("claimed equivalence job has no token".into()))?;
    let active = ActiveBackgroundJob::start(
        Arc::clone(&state.store),
        state.jobs.execution_authority(),
        token,
        deadline,
        JobKind::AudioEquivalenceScan,
    )
    .await?;
    let cancel = CancellationToken::new();
    let work = Box::pin(run(
        state.transcode.clone(),
        Measure {
            file,
            source,
            ffmpeg,
        },
        Arc::new(admission),
        cancel.clone(),
        job,
        active,
    ));
    Ok(Some(LevelsTask::from_work(work, cancel, probe_pipeline)))
}

async fn candidate(
    store: &dyn plurx_core::store::Store,
    file: &MediaFile,
) -> Result<Option<BackgroundJob>, StoreError> {
    let key = equivalence::job_key(file.id, file.size, file.mtime);
    if let Some(existing) = store.active_audio_equivalence_job(&key).await? {
        return Ok(Some(existing));
    }
    let now = super::now_ms();
    let outcome = store
        .enqueue_job(EnqueueJob {
            id: uuid::Uuid::new_v4().to_string(),
            payload: JobPayload::AudioEquivalenceScan {
                file_id: file.id,
                source_size: file.size,
                source_mtime: file.mtime,
            },
            dedupe_key: key.clone(),
            priority: 0,
            not_before_ms: now,
            now_ms: now,
            request: JobRequest {
                scope: "audio-equivalence".into(),
                request_id: uuid::Uuid::new_v4().to_string(),
                request_digest: hex::encode(Sha256::digest(key.as_bytes())),
                consumer_kind: "audio_equivalence_scan".into(),
                consumer_ref: file.id.to_string(),
                target_node_id: None,
                deadline_ms: Some(now.saturating_add(REQUEST_RETENTION_MS)),
                retain_identity: false,
            },
        })
        .await?;
    match outcome {
        EnqueueOutcome::Accepted { job_id, .. }
        | EnqueueOutcome::Existing {
            job_id,
            cancelled: false,
            ..
        } => store.background_job(&job_id).await,
        _ => Ok(None),
    }
}

struct Measure {
    file: MediaFile,
    source: SourceFence,
    ffmpeg: std::path::PathBuf,
}

async fn run(
    worker: Arc<dyn crate::fragment_admission::FragmentWorker + Send>,
    input: Measure,
    admission: Arc<crate::fragment_admission::FragmentAdmission>,
    shutdown: CancellationToken,
    job: BackgroundJob,
    active: ActiveBackgroundJob,
) -> bool {
    let fence = active.fence();
    let cancel = fence.loss_token().child_token();
    let file = &input.file;
    let read = super::run_source_admitted_probe(
        worker.as_ref(),
        &admission,
        &cancel,
        &shutdown,
        None,
        &fence,
        || async {
            crate::fragment_index_cluster::inspect_source(file)
                .await
                .as_deref()
                == Ok(input.source.object_version())
        },
        measure(&input, fence.source_budget(), &cancel),
    )
    .await;
    let now = super::now_ms();
    let outcome = match read {
        _ if cancel.is_cancelled() || shutdown.is_cancelled() => Err(JobSettlement::Yield {
            error_code: Some("equivalence_preempted".into()),
            checkpoint: None,
            not_before_ms: now,
        }),
        Ok(record) => Ok(record),
        Err(TitleScanError::SourceInterrupted(error)) => {
            tracing::debug!(file_id=file.id,%error,"audio equivalence source temporarily unavailable");
            Err(JobSettlement::Yield {
                error_code: Some("equivalence_source_interrupted".into()),
                checkpoint: None,
                not_before_ms: now
                    .saturating_add(retry_delay(job.failed_attempts).as_millis() as i64),
            })
        }
        Err(error) if job.failed_attempts + 1 >= job.attempt_limit => {
            Ok(AudioEquivalenceRecord::unreadable(format!(
                "{} measurements did not finish; last: {error}",
                job.failed_attempts + 1
            )))
        }
        Err(error) => {
            tracing::debug!(file_id=file.id,%error,"audio equivalence measurement deferred");
            Err(JobSettlement::Retry {
                error_code: "equivalence_read_failed".into(),
                not_before_ms: now
                    .saturating_add(retry_delay(job.failed_attempts).as_millis() as i64),
            })
        }
    };
    let settlement = match outcome {
        Ok(record) => match fence.publish_audio_equivalence(&record).await {
            Ok(true) => None,
            Ok(false) => Some(JobSettlement::Stop {
                error_code: "equivalence_source_changed".into(),
            }),
            Err(error) => {
                tracing::warn!(file_id=file.id,%error,"audio equivalence publication unavailable");
                None
            }
        },
        Err(settlement) => Some(settlement),
    };
    if let Some(settlement) = settlement {
        if let Err(error) = fence.settle(settlement).await {
            tracing::warn!(file_id=file.id,%error,"audio equivalence settlement unavailable");
        }
    }
    active.finish().await;
    drop(admission);
    true
}

/// The record for a source: every candidate pair judged over the same
/// windows. A source with no candidate pair, or too short to hold the
/// windows apart, is recorded too, so it is not selected again.
async fn measure(
    input: &Measure,
    budget: Arc<crate::background_jobs::SourceReadBudget>,
    cancel: &CancellationToken,
) -> Result<AudioEquivalenceRecord, TitleScanError> {
    let file = &input.file;
    let ffmpeg = crate::ffmpeg::engine_path_version(&input.ffmpeg)
        .map(|version| format!("ffmpeg {version}"))
        .unwrap_or_else(|_| "ffmpeg".into());
    let identity = |index: i64| {
        file.audio_streams
            .iter()
            .find(|stream| stream.index == index)
            .and_then(TrackIdentity::of)
    };
    let mut pairs = Vec::new();
    for (a, b) in equivalence::candidate_pairs(&file.audio_streams) {
        if let (Some(a), Some(b)) = (identity(a), identity(b)) {
            pairs.push((a, b));
        }
    }
    let starts = file
        .duration_ms
        .and_then(|ms| equivalence::window_starts(ms as f64 / 1000.0));
    let Some(starts) = starts.filter(|_| !pairs.is_empty()) else {
        let verdicts = pairs
            .into_iter()
            .map(|(a, b)| equivalence::judge(a, b, &[]))
            .collect();
        return Ok(AudioEquivalenceRecord::measured(ffmpeg, verdicts));
    };
    // Each pair is decoded on its own, so a track the decoder cannot take
    // (no centre after all, a damaged stream) costs only its own pairs.
    let mut verdicts: Vec<PairVerdict> = Vec::with_capacity(pairs.len());
    let mut refused = Vec::new();
    for (a, b) in pairs {
        let mut windows: Vec<WindowMeasure> = Vec::with_capacity(starts.len());
        for start in &starts {
            if cancel.is_cancelled() {
                return Err(TitleScanError::SourceInterrupted(
                    "the equivalence measurement was preempted".into(),
                ));
            }
            match decode_window(input, &[a.index, b.index], *start, Arc::clone(&budget)).await {
                Ok(channels) => {
                    windows.push(equivalence::measure_window(&channels[0], &channels[1]))
                }
                Err(TitleScanError::Failed(reason)) => {
                    refused.push(reason);
                    windows.clear();
                    break;
                }
                Err(error) => return Err(error),
            }
        }
        // A pair the decoder refused is recorded with no windows:
        // inconclusive, never equivalent.
        verdicts.push(equivalence::judge(a, b, &windows));
    }
    if !refused.is_empty() && refused.len() == verdicts.len() {
        // Every pair refused: retried like any failed read, and recorded as
        // unreadable once the attempts are spent.
        return Err(TitleScanError::Failed(refused.swap_remove(0)));
    }
    if !input.source.unchanged().await || input.source.reopen(file).await.is_err() {
        return Err(TitleScanError::SourceInterrupted(
            "source changed during the equivalence measurement".into(),
        ));
    }
    Ok(AudioEquivalenceRecord::measured(ffmpeg, verdicts))
}

/// The centre channel of each track over one window, mono at the
/// measurement rate, one vector per track in `tracks` order.
#[cfg(unix)]
async fn decode_window(
    input: &Measure,
    tracks: &[i64],
    start: f64,
    budget: Arc<crate::background_jobs::SourceReadBudget>,
) -> Result<Vec<Vec<f32>>, TitleScanError> {
    use crate::producer_spawn::{ChildStdio, ChildStdios, Descriptors};
    use std::io::Read;

    let (mut reader, writer) =
        std::io::pipe().map_err(|error| TitleScanError::SourceInterrupted(error.to_string()))?;
    let writer: std::fs::File = std::os::fd::OwnedFd::from(writer).into();
    let mut command = tokio::process::Command::new(&input.ffmpeg);
    let manifest = Descriptors::from_files(None, None, None, false)
        .prepare(
            &mut command,
            ChildStdios {
                stdin: ChildStdio::Null,
                stdout: ChildStdio::File(&writer),
                stderr: ChildStdio::Piped,
            },
        )
        .map_err(|error| TitleScanError::SourceInterrupted(error.to_string()))?;
    let source = SourceInput::open_background_held(
        SourceFence::clone_held(&input.source.handle, input.source.object_version())
            .map_err(|error| TitleScanError::SourceInterrupted(error.to_string()))?,
        crate::source_input::file_range::file_content_type(&input.file.path),
        budget,
    )
    .await
    .map_err(TitleScanError::SourceInterrupted)?;
    command.args(window_args(source.url(), tracks, start));
    let draining = tokio::task::spawn_blocking(move || {
        let mut bytes = Vec::new();
        let mut chunk = vec![0; 1 << 16];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) => return Ok(bytes),
                Ok(read) if bytes.len() + read <= MAX_WINDOW_BYTES => {
                    bytes.extend_from_slice(&chunk[..read])
                }
                Ok(_) => return Err("the window decode exceeded its bound".to_owned()),
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error.to_string()),
            }
        }
    });
    let output = plurx_core::process::bounded::output_command_bundle_env_to_file(
        &mut command,
        WINDOW_WALL_TIME,
        64 * 1024,
        64 * 1024,
        plurx_core::process::ChildWork::background("audio equivalence window decode"),
        &[],
        writer,
        Some(manifest),
    );
    let output = plurx_core::process::source_lifetime::mediated(output).await;
    drop(command);
    let read = source_read(Some(&source));
    let closed = source.close_and_wait().await;
    let bytes = draining
        .await
        .map_err(|error| TitleScanError::SourceInterrupted(error.to_string()))?
        .map_err(TitleScanError::Failed)?;
    closed.map_err(|error| TitleScanError::SourceInterrupted(error.to_string()))?;
    match (read, output) {
        (SourceRead::StorageFailed, _) => {
            return Err(TitleScanError::SourceReadFailed(
                "source storage read failed during the equivalence decode".into(),
            ))
        }
        (SourceRead::Interrupted, _) => {
            return Err(TitleScanError::SourceInterrupted(
                "source service interrupted the equivalence decode".into(),
            ))
        }
        (SourceRead::Clean, Ok(output)) if output.status.success() => {}
        (SourceRead::Clean, Ok(output)) => {
            return Err(TitleScanError::Failed(format!(
                "the window decode failed ({}; stderr: {})",
                output.status,
                super::dv_title::stderr_tail(&output.stderr)
            )))
        }
        (SourceRead::Clean, Err(error)) => {
            return Err(TitleScanError::SourceInterrupted(format!(
                "the window decode did not run: {error}"
            )))
        }
    }
    Ok(deinterleave(&bytes, tracks.len()))
}

#[cfg(not(unix))]
async fn decode_window(
    _: &Measure,
    _: &[i64],
    _: f64,
    _: Arc<crate::background_jobs::SourceReadBudget>,
) -> Result<Vec<Vec<f32>>, TitleScanError> {
    Err(TitleScanError::SourceInterrupted(
        "the equivalence decode needs a Unix descriptor handoff".into(),
    ))
}

/// One ffmpeg run per window. The input seek is accurate, so every track's
/// samples start at the same presentation time, and `first_pts=0` pads a
/// track that starts late instead of shifting it: the lag between tracks is
/// what the container presents.
fn window_args(input: &str, tracks: &[i64], start: f64) -> Vec<String> {
    let seconds = equivalence::WINDOW_SECONDS;
    let rate = equivalence::SAMPLE_RATE;
    let mut graph = String::new();
    for (at, track) in tracks.iter().enumerate() {
        graph.push_str(&format!(
            "[0:a:{track}]pan=mono|c0=FC,aresample={rate}:async=1:first_pts=0,\
             atrim=end={seconds},aformat=sample_fmts=flt:sample_rates={rate}:channel_layouts=mono[c{at}];"
        ));
    }
    for at in 0..tracks.len() {
        graph.push_str(&format!("[c{at}]"));
    }
    graph.push_str(&format!(
        "amerge=inputs={},aformat=sample_fmts=flt[out]",
        tracks.len()
    ));
    [
        "-nostdin".to_owned(),
        "-v".to_owned(),
        "error".to_owned(),
        "-ss".to_owned(),
        format!("{start:.3}"),
        "-t".to_owned(),
        (seconds + 1).to_string(),
        // AC-3 and E-AC-3 decoders apply the stream's dynamic range
        // compression by default and TrueHD's does not; gain changes faster
        // than a block would read as a different mix.
        "-drc_scale".to_owned(),
        "0".to_owned(),
        "-i".to_owned(),
        input.to_owned(),
        "-filter_complex".to_owned(),
        graph,
        "-map".to_owned(),
        "[out]".to_owned(),
        "-f".to_owned(),
        "f32le".to_owned(),
        "pipe:1".to_owned(),
    ]
    .to_vec()
}

fn deinterleave(bytes: &[u8], channels: usize) -> Vec<Vec<f32>> {
    let mut out = vec![Vec::new(); channels];
    for (at, sample) in bytes.chunks_exact(4).enumerate() {
        out[at % channels].push(f32::from_le_bytes([
            sample[0], sample[1], sample[2], sample[3],
        ]));
    }
    out
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn ffmpeg() -> Option<String> {
        let ffmpeg = crate::ffmpeg::ffmpeg_bin();
        std::process::Command::new(&ffmpeg)
            .arg("-version")
            .output()
            .ok()?;
        Some(ffmpeg)
    }

    /// Decode a window with the pass's own command line.
    fn window(ffmpeg: &str, path: &std::path::Path, tracks: &[i64]) -> Vec<Vec<f32>> {
        let output = std::process::Command::new(ffmpeg)
            .args(window_args(path.to_str().expect("path"), tracks, 1.0))
            .output()
            .expect("ffmpeg runs");
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        deinterleave(&output.stdout, tracks.len())
    }

    #[test]
    fn the_window_decode_turns_off_dynamic_range_compression_for_every_input() {
        let args = window_args("in.mkv", &[0, 1], 60.0);
        let input = args.iter().position(|arg| arg == "-i").expect("input");
        let drc = args
            .iter()
            .position(|arg| arg == "-drc_scale")
            .expect("drc");
        assert!(drc < input, "an input (decoder) option");
        assert_eq!(args[drc + 1], "0");
    }

    /// The real decoder and the pass's command line, over a synthetic film:
    /// one dialogue programme encoded twice in different codecs and a dub.
    /// The re-encode is equivalent at its small lag; the dub is not.
    #[test]
    fn the_window_decode_proves_a_re_encode_and_refuses_a_dub() {
        let Some(ffmpeg) = ffmpeg() else {
            eprintln!("skipping: ffmpeg not installed");
            return;
        };
        let dir = tempfile::tempdir().expect("scratch");
        let path = dir.path().join("film.mkv");
        // Dialogue-like centre: band-limited noise under a syllable-rate
        // envelope, different seeds for the film and the dub; quiet beds.
        let voice = |seed: u32| {
            format!(
                "anoisesrc=d=40:c=pink:r=48000:a=0.5:s={seed},\
                 volume='0.5+0.5*sin(2*PI*3.1*t)*sin(2*PI*0.37*t+{seed})':eval=frame,\
                 lowpass=f=3400,highpass=f=200"
            )
        };
        let status = std::process::Command::new(&ffmpeg)
            .args(["-nostdin", "-v", "error", "-y"])
            .args(["-f", "lavfi", "-i", &voice(7)])
            .args(["-f", "lavfi", "-i", &voice(99)])
            .args([
                "-filter_complex",
                "[0:a]asplit=2[v1][v2];\
                 [v1]pan=5.1|FL=0.05*c0|FR=0.05*c0|FC=c0|LFE=0*c0|BL=0.05*c0|BR=0.05*c0[film];\
                 [v2]adelay=2,pan=5.1|FL=0.04*c0|FR=0.04*c0|FC=c0|LFE=0*c0|BL=0.04*c0|BR=0.04*c0[copy];\
                 [1:a]pan=5.1|FL=0.05*c0|FR=0.05*c0|FC=c0|LFE=0*c0|BL=0.05*c0|BR=0.05*c0[dub]",
            ])
            .args(["-map", "[film]", "-map", "[copy]", "-map", "[dub]"])
            .args(["-c:a:0", "eac3", "-b:a:0", "640k"])
            .args(["-c:a:1", "ac3", "-b:a:1", "448k"])
            .args(["-c:a:2", "ac3", "-b:a:2", "448k"])
            .args(["-t", "40"])
            .arg(&path)
            .status()
            .expect("ffmpeg runs");
        assert!(status.success(), "fixture");

        let channels = window(&ffmpeg, &path, &[0, 1, 2]);
        assert_eq!(channels.len(), 3);
        assert!(channels[0].len() >= equivalence::SAMPLE_RATE as usize * 25);
        let same = equivalence::measure_window(&channels[0], &channels[1]);
        assert!(same.voiced && same.score >= 0.85, "{same:?}");
        assert!(same.residual_db <= -10.0, "{same:?}");
        assert!((same.lag_us - 2_000).abs() <= 1_000, "{same:?}");
        let dub = equivalence::measure_window(&channels[0], &channels[2]);
        assert!(dub.voiced && dub.score < 0.85, "{dub:?}");
    }
}
