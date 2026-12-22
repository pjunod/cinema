//! Full-title facts acquired only by the persistent, admitted title job.
use crate::{dv_tools::ToolSet, source_input::SourceInput};
use plurx_core::{
    domain::MediaFile,
    scan::dv_title::{DvTitleStats, TitleEligibility},
};

/// Why a complete-title scan produced no aggregate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum TitleScanError {
    /// The source service withdrew a read the scanner was waiting on (an
    /// exhausted pause, a revoked or unavailable budget grant). The storage
    /// was not at fault, so this is contention, like a scheduler preemption.
    SourceInterrupted(String),
    /// The storage itself failed a read (an I/O error, or the object ended
    /// early). The scanner saw truncated input, so its result is not a
    /// verdict on the content, but rereading may fail the same way.
    SourceReadFailed(String),
    /// The scanner read the whole selected input cleanly and refused its
    /// content for a reason in [`CONTENT_REFUSALS`], and the source and the
    /// scanner were still current afterwards. Rereading the same bytes with
    /// the same scanner reaches the same refusal, so this is a verdict for
    /// that probe revision and scanner digest, not a transient failure.
    Refused(String),
    /// The scanner, its aggregate or its prerequisites failed for a reason
    /// that is not a verdict on the content: a launch error, a signal or
    /// deadline, an allocation or I/O setup refusal, or a changed source.
    Failed(String),
}

impl std::fmt::Display for TitleScanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::SourceInterrupted(reason)
            | Self::SourceReadFailed(reason)
            | Self::Refused(reason)
            | Self::Failed(reason) => f.write_str(reason),
        }
    }
}

/// The `scan_title` refusals that judge the selected video's bytes: its
/// configuration, its bitstream, its demuxed packets, and whether its
/// coverage and endpoint can be proven complete. Each is reached only after
/// reads that succeeded, and depends on nothing but those bytes, so the same
/// file and scanner refuse the same way on every attempt.
///
/// Refusals left out are about the environment, not the content: the source
/// capability, I/O and demux setup, allocation, usage, the RPU timeline
/// sidecar, `source open`, `complete demux EOF` (a direct read's I/O error
/// surfaces there) and `aggregate output`. Two more classes are left out:
/// `corrupt demux packet` is set by libavformat on a short sample read, which
/// a scanner-side loopback failure causes without the bridge seeing one; and
/// `selected stream exists` and `selected HEVC video` judge the stream index
/// the daemon chose, which neither the probe revision nor the scanner digest
/// covers. They, and any reason a newer scanner adds, keep the charged retry.
pub(super) const CONTENT_REFUSALS: &[&str] = &[
    "a PPS lets slices withhold pictures from output",
    "bounded access-unit NAL count",
    "complete NAL length",
    "NAL inside its access unit",
    "first slice in a picture missing",
    "slice names an unknown PPS",
    "two first slices in one picture",
    "pictures discarded at a new sequence",
    "title begins at a random access point",
    "observed complete display-frame timing",
    "bounded title display-frame count",
    "length-prefixed HEVC with a version-1 configuration",
    "complete configuration array",
    "complete configuration NAL length",
    "configuration NAL inside its record",
    "bounded picture size",
    "complete declared frame coverage",
    "contiguous decoded title coverage",
    "observed declared video origin",
    "bounded declared video end",
    "complete selected video duration",
    "selected video duration tag",
    "complete selected video duration tag",
    "complete declared Matroska segment",
    "declared Matroska segment duration",
    "Matroska segment tail reached",
    "independent complete selected-video endpoint unavailable",
];

// Planned-census refusals about the held video. Sidecar, allocation and
// argument failures still retry, like their ordinary scanner counterparts.
const M7_CONTENT_REFUSALS: &[&str] = &[
    "supported M7 census raster",
    "M7 census requires four-byte hvcC access units",
    "declared M7 source Dolby Vision configuration",
    "declared M7 Profile 7 dual-layer source",
    "bounded positive M7 selected video packet size",
    "one admitted display picture per M7 selected video packet",
    "unique M7 title presentation time",
    "fresh parsed FEL RPU for the M7 source census",
    "bounded M7 census frame count",
    "one fresh same-access-unit BL, EL and RPU in the M7 selected track",
    "bounded M7 selected video packet extent",
    "complete M7 census interval",
    "exact M7 census interval start",
    "M7 coded picture matches sorted title clock",
    "complete M7 source presentation ordinal coverage",
    "exact M7 census interval end",
];

/// `scan_title`'s `need()` prints this prefix, then its reason, and exits 1.
const REFUSAL_PREFIX: &str = "DV title scan refused: ";

/// The content refusal a scanner that exited 1 reported, if its last refusal
/// line names one exactly.
fn content_refusal(
    output: &plurx_core::process::bounded::Output,
    additional: &'static [&'static str],
) -> Option<&'static str> {
    if output.status.code() != Some(1) {
        return None;
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let line = stderr.lines().rev().find_map(|line| {
        line.find(REFUSAL_PREFIX)
            .map(|at| line[at + REFUSAL_PREFIX.len()..].trim())
    })?;
    CONTENT_REFUSALS
        .iter()
        .chain(additional)
        .copied()
        .find(|reason| *reason == line)
}

impl From<String> for TitleScanError {
    fn from(reason: String) -> Self {
        Self::Failed(reason)
    }
}

impl From<&str> for TitleScanError {
    fn from(reason: &str) -> Self {
        Self::Failed(reason.to_owned())
    }
}

/// What the source bridge observed while the scanner read through it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SourceRead {
    /// Every served read succeeded, or there was no bridge.
    Clean,
    /// A served read failed for a service reason: budget, grant or pause.
    Interrupted,
    /// A served read failed in the storage itself.
    StorageFailed,
}

#[cfg(unix)]
pub(super) fn source_read(input: Option<&SourceInput>) -> SourceRead {
    match input {
        Some(input) if input.source_physical_read_failed() => SourceRead::StorageFailed,
        Some(input) if input.source_read_failed() => SourceRead::Interrupted,
        _ => SourceRead::Clean,
    }
}

/// Bounded stderr carried into a failure reason: the final bytes, where a
/// scanner prints its fatal error, on one line, with the bridge's private
/// capability URL redacted.
const STDERR_TAIL_BYTES: usize = 512;

pub(super) fn stderr_tail(stderr: &[u8]) -> String {
    let start = stderr.len().saturating_sub(STDERR_TAIL_BYTES);
    let line = String::from_utf8_lossy(&stderr[start..])
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    plurx_core::process::redact_loopback_capabilities(&line)
}

/// Classify the scanner's exit before its aggregate is trusted. A failed
/// source read outranks every scanner outcome, including an apparent
/// success: an aggregate computed over truncated input is never published.
/// Over clean reads, a refusal naming a [`CONTENT_REFUSALS`] reason is a
/// verdict; every other non-zero exit, signal or launch error is not.
pub(super) fn scanner_verdict(
    output: std::io::Result<plurx_core::process::bounded::Output>,
    read: SourceRead,
) -> Result<Vec<u8>, TitleScanError> {
    scanner_verdict_with_refusals(output, read, &[])
}

fn scanner_verdict_with_refusals(
    output: std::io::Result<plurx_core::process::bounded::Output>,
    read: SourceRead,
    additional: &'static [&'static str],
) -> Result<Vec<u8>, TitleScanError> {
    let describe = |output: &std::io::Result<plurx_core::process::bounded::Output>| match output {
        Ok(output) => {
            let tail = stderr_tail(&output.stderr);
            if tail.is_empty() {
                output.status.to_string()
            } else {
                format!("{}; stderr: {tail}", output.status)
            }
        }
        Err(error) => error.to_string(),
    };
    match read {
        SourceRead::StorageFailed => Err(TitleScanError::SourceReadFailed(format!(
            "source storage read failed during title scan ({})",
            describe(&output)
        ))),
        SourceRead::Interrupted => Err(TitleScanError::SourceInterrupted(format!(
            "source service interrupted the title scan ({})",
            describe(&output)
        ))),
        SourceRead::Clean => match output {
            Ok(output) if output.status.success() => Ok(output.stdout),
            Ok(output) if content_refusal(&output, additional).is_some() => {
                Err(TitleScanError::Refused(format!(
                    "complete-title DV scan refused ({})",
                    describe(&Ok(output))
                )))
            }
            failed => Err(TitleScanError::Failed(format!(
                "complete-title DV scan failed ({})",
                describe(&failed)
            ))),
        },
    }
}

use std::{path::Path, time::Duration};

mod m7_census;
pub(super) use m7_census::{M7WindowRange, VerifiedSourceCensus};

/// Launch from the held source or its budgeted bridge under one owned child.
pub(crate) async fn launch_scanner(
    scanner: &Path,
    index: &str,
    held: &std::fs::File,
    input: Option<&SourceInput>,
    runtime_cache: &Path,
    wall_time: Duration,
    work: plurx_core::process::ChildWork,
) -> std::io::Result<plurx_core::process::bounded::Output> {
    launch_scanner_with_args(
        scanner,
        index,
        held,
        input,
        runtime_cache,
        wall_time,
        work,
        &[],
    )
    .await
}

#[expect(
    clippy::too_many_arguments,
    reason = "scanner process, source and owner controls"
)]
async fn launch_scanner_with_args(
    scanner: &Path,
    index: &str,
    held: &std::fs::File,
    input: Option<&SourceInput>,
    runtime_cache: &Path,
    wall_time: Duration,
    work: plurx_core::process::ChildWork,
    args: &[String],
) -> std::io::Result<plurx_core::process::bounded::Output> {
    use crate::producer_spawn::{ChildStdio, ChildStdios, Descriptors};

    let mut command = tokio::process::Command::new(scanner);
    command.current_dir(runtime_cache);
    let descriptor = if cfg!(target_os = "linux") {
        "/proc/self/fd/3"
    } else {
        "/dev/fd/3"
    };
    command
        .args([input.map_or(descriptor, SourceInput::url), index])
        .args(args);
    let manifest = Descriptors::from_files(input.is_none().then_some(held), None, None, false)
        .prepare(
            &mut command,
            ChildStdios {
                stdin: ChildStdio::Null,
                stdout: ChildStdio::Piped,
                stderr: ChildStdio::Piped,
            },
        )?;
    let output = plurx_core::process::bounded::output_command_clean_env_with_descriptors(
        &mut command,
        wall_time,
        64 * 1024,
        work,
        manifest,
    );
    if input.is_some() {
        plurx_core::process::source_lifetime::mediated(output).await
    } else {
        output.await
    }
}

#[cfg(unix)]
pub(super) async fn scan(
    file: &MediaFile,
    document: &str,
    tools: &ToolSet,
    runtime_cache: &Path,
) -> Result<DvTitleStats, TitleScanError> {
    scan_owned(file, document, tools, runtime_cache, None)
        .await
        .map(|(stats, _)| stats)
}

/// Select the planned windows before the whole scan. Their actual source
/// ordinals and AU hashes are settled by that same scanner at complete EOF.
pub(super) async fn scan_with_m7_census(
    file: &MediaFile,
    source: &crate::fragment_index_cluster::SourceFence,
    document: &str,
    tools: &ToolSet,
    runtime_cache: &Path,
    ranges: &[M7WindowRange],
) -> Result<(DvTitleStats, VerifiedSourceCensus), TitleScanError> {
    let (stats, census) =
        scan_owned(file, document, tools, runtime_cache, Some((source, ranges))).await?;
    Ok((stats, census.ok_or("planned M7 census was not returned")?))
}

async fn scan_owned(
    file: &MediaFile,
    document: &str,
    tools: &ToolSet,
    runtime_cache: &Path,
    census: Option<(
        &crate::fragment_index_cluster::SourceFence,
        &[M7WindowRange],
    )>,
) -> Result<(DvTitleStats, Option<VerifiedSourceCensus>), TitleScanError> {
    let ranges = census.map(|(_, ranges)| ranges);
    let args = ranges.map(m7_census::arguments).transpose()?;
    let census_dir = ranges
        .map(|_| tempfile::tempdir_in(runtime_cache))
        .transpose()
        .map_err(|error| error.to_string())?;
    let expected = census.map(|(source, _)| source.object_version());
    let source = crate::fragment_index_cluster::open_source_playback_fence(file, expected).await?;
    let document: serde_json::Value = serde_json::from_str(document).map_err(|e| e.to_string())?;
    let index = rpu_stream_index(&document).ok_or("unknown selected video stream")?;
    if !tools.is_current().await {
        return Err("DV scanner identity changed".into());
    }
    let budget = crate::background_jobs::source_budget();
    if ranges.is_some() && budget.is_none() {
        return Err("planned M7 census requires an owned title source budget".into());
    }
    let input = match budget {
        Some(budget) => Some(
            crate::source_input::SourceInput::open_background_held(
                crate::fragment_index_cluster::SourceFence::clone_held(
                    &source.handle,
                    source.object_version(),
                )?,
                crate::source_input::file_range::file_content_type(&file.path),
                budget,
            )
            .await?,
        ),
        None => None,
    };
    let work = plurx_core::process::ChildWork::background("complete-title Dolby Vision scan");
    let index_text = index.to_string();
    let wall_time = Duration::from_secs(6 * 60 * 60);
    let output = if let (Some(args), Some(census_dir)) = (args.as_ref(), census_dir.as_ref()) {
        launch_scanner_with_args(
            &tools.scanner,
            &index_text,
            &source.handle,
            input.as_ref(),
            census_dir.path(),
            wall_time,
            work,
            args,
        )
        .await
    } else {
        launch_scanner(
            &tools.scanner,
            &index_text,
            &source.handle,
            input.as_ref(),
            runtime_cache,
            wall_time,
            work,
        )
        .await
    };
    let read = source_read(input.as_ref());
    if let Some(input) = input {
        input
            .close_and_wait()
            .await
            .map_err(|error| format!("joining title source input: {error}"))?;
    }
    let verdict = if ranges.is_some() {
        scanner_verdict_with_refusals(output, read, M7_CONTENT_REFUSALS)
    } else {
        scanner_verdict(output, read)
    };
    // An aggregate and a content refusal are both judgements of these bytes
    // by this scanner: trust either only while both are still current.
    if matches!(verdict, Ok(_) | Err(TitleScanError::Refused(_))) {
        if !tools.is_current().await {
            return Err("DV scanner identity changed".into());
        }
        if !source.unchanged().await
            || crate::fragment_index_cluster::open_source_playback_fence(
                file,
                Some(source.object_version()),
            )
            .await
            .is_err()
        {
            return Err("source changed during title scan".into());
        }
    }
    let stdout = verdict?;
    let stats: DvTitleStats =
        serde_json::from_slice(&stdout).map_err(|e| format!("invalid DV aggregate: {e}"))?;
    if stats.eligibility() == TitleEligibility::InvalidAggregate || !stats.complete {
        return Err("incomplete or inconsistent DV aggregate".into());
    }
    let census = census_dir
        .zip(ranges)
        .map(|(dir, ranges)| {
            m7_census::read(
                &dir.path().join(m7_census::OUTPUT),
                &source,
                tools,
                index,
                stats.decoded_frames,
                ranges,
            )
        })
        .transpose()?;
    Ok((stats, census))
}

/// Physical controls start from an ordinary probe and use the same durable
/// demand, installed-scanner binding, attempt heartbeat and publication fence
/// as the title worker. An ordinary upsert must continue invalidating aggregates.
#[cfg(all(test, target_os = "linux"))]
pub(crate) async fn publish_title_for_control(
    transcode: &crate::transcode::TranscodeManager,
    store: &std::sync::Arc<dyn plurx_core::store::Store>,
    file: &MediaFile,
) -> Result<DvTitleStats, String> {
    let tools = ToolSet::capture()
        .await?
        .ok_or("title scanner unavailable")?;
    publish_title_with_tools_for_control(transcode, store, file, tools).await
}

/// Lifecycle controls supply a scoped, artifact-hashed scanner executable.
/// The admitted durable job, held-source checks and publication fence remain
/// identical; this does not qualify the installed physical scanner.
#[cfg(all(test, target_os = "linux"))]
pub(crate) async fn publish_title_with_tools_for_control(
    transcode: &crate::transcode::TranscodeManager,
    store: &std::sync::Arc<dyn plurx_core::store::Store>,
    file: &MediaFile,
    tools: std::sync::Arc<ToolSet>,
) -> Result<DvTitleStats, String> {
    use plurx_core::store::{
        background_jobs::{ClaimJob, EnqueueJob, EnqueueOutcome, JobKind, JobPayload, JobRequest},
        dv_title_jobs::TitleOutput,
    };
    use sha2::{Digest, Sha256};
    use std::sync::Arc;
    use tokio_util::sync::CancellationToken;

    let admission = Arc::new(
        transcode
            .admit_dv_title(false)
            .await
            .ok_or("title probe admission unavailable")?,
    );
    let scanner = tools.title_scanner_digest();
    let source = crate::fragment_index_cluster::open_source_playback_fence(file, None).await?;
    let mut demand = store
        .dv_title_demand_for_file(
            &scanner,
            crate::dv_tools::TITLE_SCANNER_GENERATION,
            file.id,
            crate::source_probe::now_ms(),
        )
        .await
        .map_err(|e| e.to_string())?
        .ok_or("ordinary probe created no current title demand")?;
    if demand.source_size != file.size || demand.source_mtime != file.mtime {
        return Err("title control source does not match ordinary probe demand".into());
    }
    demand.probe_revision = store
        .bind_dv_title_demand(
            demand.probe_revision,
            &scanner,
            crate::dv_tools::TITLE_SCANNER_GENERATION,
            crate::source_probe::now_ms(),
        )
        .await
        .map_err(|e| e.to_string())?
        .ok_or("title demand changed before scanner binding")?;
    let identity = hex::encode(Sha256::digest(
        serde_json::to_vec(&(
            "dv-title-v1",
            demand.file_id,
            demand.probe_revision,
            &scanner,
        ))
        .map_err(|e| e.to_string())?,
    ));
    let now = super::now_ms();
    let outcome = store
        .enqueue_job(EnqueueJob {
            id: uuid::Uuid::new_v4().to_string(),
            payload: JobPayload::DvTitleScan {
                file_id: file.id,
                source_size: file.size,
                source_mtime: file.mtime,
                probe_revision: demand.probe_revision,
                scanner_digest: scanner.clone(),
            },
            dedupe_key: format!("dv-title:{identity}"),
            priority: 0,
            not_before_ms: now,
            now_ms: now,
            request: JobRequest {
                scope: "dv-title".into(),
                request_id: identity.clone(),
                request_digest: identity,
                consumer_kind: "dv_title_scan".into(),
                consumer_ref: file.id.to_string(),
                target_node_id: None,
                deadline_ms: None,
                retain_identity: false,
            },
        })
        .await
        .map_err(|e| e.to_string())?;
    let job_id = match outcome {
        EnqueueOutcome::Accepted { job_id, .. }
        | EnqueueOutcome::Existing {
            job_id,
            cancelled: false,
            ..
        } => job_id,
        _ => return Err("title control enqueue refused".into()),
    };
    let candidate = store
        .background_job(&job_id)
        .await
        .map_err(|e| e.to_string())?
        .ok_or("enqueued title job unavailable")?;
    let now = super::now_ms();
    let (job, deadline) = crate::background_jobs::claim_with_resolution(
        store.as_ref(),
        &candidate,
        ClaimJob {
            job_id,
            expected_revision: candidate.revision,
            node_id: "title-control".into(),
            boot_id: uuid::Uuid::new_v4().to_string(),
            claim_id: uuid::Uuid::new_v4().to_string(),
            kind: JobKind::DvTitleScan,
            payload_version: 1,
            now_ms: now,
            dispatched_at_ms: now,
        },
    )
    .await
    .map_err(|e| e.to_string())?
    .ok_or("title control claim refused")?;
    let active = crate::background_jobs::ActiveBackgroundJob::start(
        Arc::clone(store),
        Arc::new(plurx_core::cluster::coordination::UnclusteredJobAuthority),
        job.token.ok_or("claimed title job has no token")?,
        deadline,
        JobKind::DvTitleScan,
    )
    .await
    .map_err(|e| e.to_string())?;
    let fence = active.fence();
    let result = async {
        let source_version = crate::fragment_index_cluster::inspect_source(file)
            .await
            .ok();
        let stats = super::run_source_admitted_probe(
            transcode,
            &admission,
            &fence.loss_token(),
            &CancellationToken::new(),
            None,
            &fence,
            || async {
                source_version.is_some()
                    && tools.is_current().await
                    && crate::fragment_index_cluster::inspect_source(file)
                        .await
                        .ok()
                        == source_version
            },
            scan(
                file,
                &demand.probe_json,
                &tools,
                transcode.runtime_cache_dir(),
            ),
        )
        .await
        .map_err(|error| error.to_string())?;
        if !tools.is_current().await
            || !source.unchanged().await
            || source.reopen(file).await.is_err()
        {
            return Err("title scanner or source changed before control publication".into());
        }
        let publication = fence
            .publish_dv_title(
                TitleOutput {
                    file_id: file.id,
                    probe_revision: demand.probe_revision,
                    source_size: demand.source_size,
                    source_mtime: demand.source_mtime,
                    scanner_digest: scanner,
                    stats,
                },
                None,
            )
            .await
            .map_err(|e| e.to_string())?;
        use plurx_core::store::background_jobs::JobPublishOutcome;
        if !matches!(
            publication,
            JobPublishOutcome::Published { .. } | JobPublishOutcome::AlreadyPublished { .. }
        ) {
            return Err("title control publication fenced".into());
        }
        let stored = store
            .get_file_probe_json(file.id)
            .await
            .map_err(|e| e.to_string())?
            .ok_or("published title probe unavailable")?;
        let published =
            DvTitleStats::from_probe_json(&stored).ok_or("published title facts unavailable")?;
        if published != stats {
            return Err("published title facts changed".into());
        }
        Ok(published)
    }
    .await;
    active.finish().await;
    result
}

#[cfg(any(unix, test))]
fn selected_video_stream(document: &serde_json::Value) -> Option<&serde_json::Value> {
    plurx_core::scan::dv_layers::picture_stream(document)
}

pub(super) fn selected_video_index(document: &serde_json::Value) -> Option<u8> {
    u8::try_from(selected_video_stream(document)?.get("index")?.as_u64()?).ok()
}

/// The stream whose access units carry the title's RPUs: the selected picture,
/// or the enhancement track beside it when the source keeps the layers apart.
/// Both present the same pictures at the same times, so a complete read of
/// either covers the title.
pub(super) fn rpu_stream_index(document: &serde_json::Value) -> Option<u8> {
    let stream = plurx_core::scan::dv_layers::rpu_stream(document)?;
    u8::try_from(stream.get("index")?.as_u64()?).ok()
}

/// The selected video stream's displayed width and height as probed: ffprobe
/// reports the picture after any HEVC conformance-window crop, the raster
/// Level 5 offsets count from.
pub(super) fn selected_video_frame(
    document: &serde_json::Value,
) -> Option<plurx_core::scan::dv_active_area::Frame> {
    let stream = selected_video_stream(document)?;
    let dimension = |key: &str| u32::try_from(stream.get(key)?.as_u64()?).ok();
    Some(plurx_core::scan::dv_active_area::Frame {
        width: dimension("width")?,
        height: dimension("height")?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn title_scan_selects_the_catalogue_video_not_an_attached_cover() {
        let document = serde_json::json!({"streams":[
            {"index":0,"codec_type":"video","disposition":{"attached_pic":1}},
            {"index":1,"codec_type":"audio"},{"index":2,"codec_type":"video"},{"index":3,"codec_type":"video"}
        ]});
        assert_eq!(selected_video_index(&document), Some(2));
        assert_eq!(rpu_stream_index(&document), Some(2));
        assert_eq!(selected_video_frame(&document), None);
        let sized = serde_json::json!({"streams":[
            {"index":0,"codec_type":"video","disposition":{"attached_pic":1},"width":600,"height":800},
            {"index":1,"codec_type":"video","width":3840,"height":2160}
        ]});
        assert_eq!(
            selected_video_frame(&sized),
            Some(plurx_core::scan::dv_active_area::Frame {
                width: 3840,
                height: 2160
            })
        );
        assert_eq!(
            selected_video_index(&serde_json::json!({"streams":[]})),
            None
        );
    }

    #[cfg(unix)]
    #[test]
    fn only_census_content_refusals_are_terminal_over_clean_reads() {
        use std::os::unix::process::ExitStatusExt;
        let output = |status: i32, reason: &str| {
            Ok(plurx_core::process::bounded::Output {
                status: std::process::ExitStatus::from_raw(status),
                stdout: Vec::new(),
                stderr: format!("DV title scan refused: {reason}\n").into_bytes(),
            })
        };
        let interval = "exact M7 census interval end";
        let classify = |status, reason, read| {
            scanner_verdict_with_refusals(output(status, reason), read, M7_CONTENT_REFUSALS)
        };
        assert!(matches!(
            classify(256, interval, SourceRead::Clean),
            Err(TitleScanError::Refused(_))
        ));
        assert!(matches!(
            classify(256, interval, SourceRead::StorageFailed),
            Err(TitleScanError::SourceReadFailed(_))
        ));
        assert!(matches!(
            classify(9, interval, SourceRead::Clean),
            Err(TitleScanError::Failed(_))
        ));
        assert!(matches!(
            classify(256, "exclusive M7 census file", SourceRead::Clean),
            Err(TitleScanError::Failed(_))
        ));
        assert!(matches!(
            scanner_verdict(output(256, interval), SourceRead::Clean),
            Err(TitleScanError::Failed(_))
        ));
    }
}

#[cfg(test)]
mod scanner_launch_tests {
    use super::*;
    use plurx_core::process::source_lifetime as lifetime;
    use std::os::unix::fs::PermissionsExt;

    #[tokio::test]
    async fn managed_title_scanner_reads_the_broker_with_a_bound_manifest() {
        const CHILD: &str = "PLURX_TITLE_SCANNER_MANIFEST_CHILD";
        if std::env::var_os(CHILD).is_none() {
            let output = tokio::process::Command::new(std::env::current_exe().expect("test image"))
                .args([
                    "--exact",
                    concat!(
                        module_path!(),
                        "::managed_title_scanner_reads_the_broker_with_a_bound_manifest"
                    )
                    .split_once("::")
                    .expect("test module path includes its crate name")
                    .1,
                    "--nocapture",
                ])
                .env(CHILD, "1")
                .kill_on_drop(true)
                .output()
                .await
                .expect("isolated source-policy test");
            assert!(
                output.status.success()
                    && String::from_utf8_lossy(&output.stdout).contains("1 passed"),
                "{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            );
            return;
        }

        let root = crate::test_tempdir().expect("scanner fixture");
        let runtime = root.path().join("runtime");
        let tools = root.path().join("tools");
        std::fs::create_dir(&runtime).expect("managed runtime cwd");
        std::fs::create_dir(&tools).expect("managed tool root");
        let scanner = tools.join("scan_title");
        std::fs::write(
            &scanner,
            r#"#!/bin/sh
set -eu
test "$(pwd -P)" = "$(cd "${0%/*}/../runtime" && pwd -P)"
test "$2" = 0
test ! -e /dev/fd/3
exec /usr/bin/curl --noproxy '*' -fsS "$1"
"#,
        )
        .expect("write scanner fixture");
        std::fs::set_permissions(&scanner, std::fs::Permissions::from_mode(0o700))
            .expect("executable scanner fixture");
        let body = b"scanner source fixture\n".repeat(4096);
        let path = root.path().join("original.mkv");
        std::fs::write(&path, &body).expect("write source");
        let held = std::fs::File::open(&path).expect("hold source");

        let (_store, _id, active) = crate::background_jobs::tests::active().await;
        lifetime::set_daemon_roots(std::slice::from_ref(&runtime), &[tools])
            .expect("source-policy roots");
        // The child process is isolated, so these counters start at this test.
        let before = lifetime::launch_snapshot();
        let input = SourceInput::open_background_held(
            crate::fragment_index_cluster::SourceFence::clone_current_held(&held).expect("source"),
            "application/octet-stream",
            active.fence().source_budget(),
        )
        .await
        .expect("budgeted broker");
        let output = launch_scanner(
            &scanner,
            "0",
            &held,
            Some(&input),
            &runtime,
            Duration::from_secs(10),
            plurx_core::process::ChildWork::background("scanner manifest regression"),
        )
        .await
        .expect("bounded managed scanner");
        assert_eq!(input.observation().source_bytes, body.len() as u64);
        input.close_and_wait().await.expect("join broker");
        active.finish().await;
        assert!(output.status.success(), "{:?}", output.stderr);
        assert_eq!(output.stdout, body[..64 * 1024]);
        // The scanner declares brokered access; the fixture cannot grant
        // broker confinement, so the launch is counted unverified, not verified.
        let after = lifetime::launch_snapshot();
        assert_eq!(
            after.unverified,
            before.unverified + 1,
            "one declared, unverified launch"
        );
        assert_eq!(after.unknown, before.unknown + 1);
        assert_eq!(
            after.verified, before.verified,
            "the fixture cannot grant confinement"
        );
    }
}
