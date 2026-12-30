//! Durable, node-local preparation using the common source job resources.
use super::{
    soundtrack_receipt,
    truehd_artifact::{self as artifact, SplitTrueHdDemand},
};
use crate::{
    background_jobs::{ActiveBackgroundJob, JobFence},
    copyrange::truehd::TrueHdDemux,
    fragment_admission::FragmentAdmission,
    source_input::SourceInput,
    transcode::TranscodeManager,
};
use plurx_core::{
    cluster::coordination::ClusterJobAuthority,
    domain::MediaFile,
    error::StoreError,
    fs_secure::SecureDirectory,
    store::{
        background_jobs::{
            BackgroundJob, CandidateQuery, ClaimJob, EnqueueJob, JobKind, JobPayload, JobRequest,
            JobSettlement, JobState,
        },
        Store,
    },
    transcode::truehd::TrueHdCutBounds,
};
use sha2::{Digest, Sha256};
use std::{io, path::Path, sync::Arc, time::Duration};

const KIND: JobKind = JobKind::SplitTrueHdPrepare;
/// How often a check that queues for its node's slot renews its want.
const ASK_AGAIN: Duration =
    Duration::from_millis(plurx_core::store::reader_turns::WANT_REFRESH_MS as u64);
const PROOF_ALLOWANCE: u64 = 8 * 1024 * 1024;
/// This source cannot be split. Asking again would only read it again.
const SOURCE_REFUSED: &str = "split_truehd_source_refused";
/// The same verdict from a server that misread the packet clock of nearly
/// every Matroska source. It proves nothing, so the title is tried once more.
const SOURCE_MISREAD: &str = "split_truehd_source_invalid";

/// A viewer may adopt a ready exact proof. A cold newly issued layout can
/// queue preparation while it serves its ordinary PCM/AAC-compatible path.
pub(crate) async fn soundtrack_ready(
    store: &dyn Store,
    runtime: &Path,
    node: &str,
    file: &MediaFile,
    demand: SplitTrueHdDemand,
    issued: Option<&str>,
) -> io::Result<Option<(String, artifact::ReadyTrueHdReader)>> {
    if demand.video.file_id != file.id {
        return Err(invalid("split TrueHD demand refers to a different title"));
    }
    let key = demand.key()?;
    let prior = store
        .latest_soundtrack_job(
            plurx_core::store::background_jobs::SoundtrackProof::TrueHd,
            &key,
            node,
        )
        .await
        .map_err(io::Error::other)?;
    if let Some(result) = issued {
        // Retained layouts must reproduce their original witness. Loss of a
        // local copy can queue the same preparation, never select a newer witness.
        match artifact::ReadyTrueHdReader::open_cached(runtime, &key, result).await {
            Ok(reader) => return Ok(Some((result.to_owned(), reader))),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(None),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::InvalidData
                ) =>
            {
                if !artifact::discard_corrupt(runtime, &key, result).await? {
                    return Ok(None);
                }
            }
            Err(error) => return Err(error),
        }
    }
    // The row of a completed job can leave the queue long before its result
    // leaves the cache; its receipt still names that result.
    let completed = match prior.as_ref() {
        Some(job) if job.state == JobState::Succeeded => job.result_ref.clone(),
        Some(_) => None,
        None => usable_receipt(soundtrack_receipt::read(runtime, &key).await, &key, issued),
    };
    if let Some(result) = completed {
        if issued.is_some_and(|expected| result != expected) {
            return Ok(None);
        }
        match artifact::ReadyTrueHdReader::open_cached(runtime, &key, &result).await {
            Ok(reader) => return Ok(Some((result, reader))),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(None),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::InvalidData
                ) =>
            {
                if !artifact::discard_corrupt(runtime, &key, &result).await? {
                    return Ok(None);
                }
            }
            Err(error) => return Err(error),
        }
    }
    if let Some(job) = prior.as_ref() {
        match job.state {
            JobState::Succeeded => {}
            JobState::Cancelled => {}
            JobState::Failed if job.last_error_code.as_deref() == Some(SOURCE_MISREAD) => {}
            JobState::Failed
                if matches!(
                    job.last_error_code.as_deref(),
                    Some("split_truehd_prepare_failed" | "attempt_limit")
                ) && job
                    .attempt_errors
                    .split(',')
                    .any(|code| code == "split_truehd_prepare_failed")
                    && crate::clock::clock_ms().saturating_sub(job.updated_at_ms) >= 30_000 => {}
            _ => return Ok(None),
        }
    }
    let old = prior.as_ref().map_or("", |job| job.id.as_str());
    let request_key = hex::encode(Sha256::digest(format!("split-truehd:{key}:{node}:{old}")));
    let parent = SecureDirectory::open(runtime).await?;
    let root = parent.create_child_directory("split-truehd").await?;
    let requests = root.create_child_directory("requests").await?;
    let request_path = artifact::root(runtime).join("requests").join(&key);
    let _seed_pin = crate::playback_cache::pin(&request_path)?;
    if SplitTrueHdDemand::reopen(&requests, &key)
        .await
        .map_or(true, |existing| {
            existing.video.blob_sha256 != demand.video.blob_sha256
        })
    {
        let reserve =
            crate::playback_cache::reserve_without_eviction(&request_path, PROOF_ALLOWANCE).await?;
        demand.persist(&requests).await?;
        if let Some(reserve) = reserve {
            reserve.commit(requests.child_metadata(&key).await?.identity.size);
        }
    }
    // The latest row speaks for the title, so a retry must follow the one it
    // replaces also when the clock has stepped back.
    let now = prior.as_ref().map_or(0, |job| job.created_at_ms + 1);
    let now = crate::clock::clock_ms().max(now);
    store
        .enqueue_job(EnqueueJob {
            id: uuid::Uuid::new_v4().to_string(),
            payload: JobPayload::SplitTrueHdPrepare {
                file_id: file.id,
                source_size: file.size,
                source_mtime: file.mtime,
                source_object_version: demand.source_object_version,
                demand_key: key.clone(),
                target_node_id: node.into(),
            },
            dedupe_key: plurx_core::store::background_jobs::split_truehd_job_key(&key, node),
            priority: 1,
            not_before_ms: now,
            now_ms: now,
            request: JobRequest {
                scope: "split-truehd".into(),
                request_id: request_key.clone(),
                request_digest: request_key,
                consumer_kind: "split-truehd".into(),
                consumer_ref: key,
                target_node_id: Some(node.into()),
                deadline_ms: None,
                retain_identity: false,
            },
        })
        .await
        .map_err(io::Error::other)?;
    crate::background_work::wake_fragment_analysis();
    Ok(None)
}

/// A receipt stands in for a missing row only when it names a result of this
/// demand, and the one an issued layout was sealed to. Any other receipt is
/// ignored, so it cannot keep the preparation from being queued again.
fn usable_receipt(receipt: Option<String>, key: &str, issued: Option<&str>) -> Option<String> {
    receipt.filter(|result| {
        artifact::manifest_digest(key, result).is_ok()
            && issued.is_none_or(|expected| result == expected)
    })
}

/// The listing leaves out checks no reader is free for, so without this the
/// other work on a full disk would never know that one waits. Ask on each
/// such disk for one check this node may run, and say whether any waits.
///
/// A check belongs to one node, so it asks also while that node is busy: the
/// work in its way may be what holds the reader. It asks only while the
/// reader is taken, so a node that then cannot use it holds it for at most
/// one want.
pub(crate) async fn want_soundtrack_reader(
    store: &dyn Store,
    authority: &dyn ClusterJobAuthority,
    node: &str,
) -> Result<bool, StoreError> {
    let mut asked = std::collections::BTreeMap::new();
    for kind in [KIND, JobKind::AudioPacketPrepare] {
        if !authority.may_execute_job(kind).await {
            continue;
        }
        for wait in store
            .jobs_waiting_for_reader(
                kind,
                node,
                crate::clock::clock_ms(),
                // The oldest supported check will do, so no place is kept.
                &std::collections::BTreeMap::new(),
            )
            .await?
        {
            if wait.job.supported_payload().is_ok() {
                asked.entry(wait.key).or_insert(wait.job.id);
            }
        }
    }
    let jobs = asked
        .into_values()
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    crate::background_jobs::want_reader(store, node, &jobs).await;
    Ok(!jobs.is_empty())
}

pub async fn work_one(
    store: Arc<dyn Store>,
    authority: Arc<dyn ClusterJobAuthority>,
    transcode: &TranscodeManager,
    node: &str,
) -> Result<(), StoreError> {
    if transcode.background_yield_reason().is_some() {
        return Ok(());
    }
    let candidates = || {
        store.job_candidates(CandidateQuery {
            node_id: node.into(),
            kinds: vec![KIND, JobKind::AudioPacketPrepare],
            after: None,
            now_ms: crate::clock::clock_ms(),
            limit: 16,
            admissible_only: true,
        })
    };
    let none_ready = candidates().await?.jobs.is_empty();
    let waits = want_soundtrack_reader(store.as_ref(), authority.as_ref(), node).await?;
    // With the slot free there is nothing to queue for until the reader is.
    if none_ready && (!waits || transcode.soundtrack_may_start()) {
        return Ok(());
    }
    // This node's slot and the reader may be held by the same job. Queue for
    // the slot and keep asking, so that its end hands both to the check.
    let admission = {
        let mut admission = std::pin::pin!(transcode.admit_split_truehd());
        loop {
            tokio::select! {
                biased;
                admission = &mut admission => break admission,
                () = tokio::time::sleep(ASK_AGAIN) => {
                    want_soundtrack_reader(store.as_ref(), authority.as_ref(), node).await?;
                }
            }
        }
    };
    let Some(admission) = admission else {
        return Ok(());
    };
    // The turn can take hours to come; claim what is waiting now.
    let candidates = candidates().await?;
    if candidates.jobs.is_empty() {
        // The reader went to other work meanwhile.
        want_soundtrack_reader(store.as_ref(), authority.as_ref(), node).await?;
        return Ok(());
    }
    static BOOT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    let boot = BOOT.get_or_init(|| uuid::Uuid::new_v4().to_string());
    for candidate in candidates.jobs {
        // A row this binary cannot read (a rollback or a mixed binary) is
        // claimed under its stored tag and settled by the attempt, as before,
        // so it cannot hold every soundtrack preparation on this node.
        let kind = match candidate.supported_payload() {
            Ok(payload) => payload.kind(),
            Err(_)
                if candidate.payload.get("kind").and_then(|kind| kind.as_str())
                    == Some("audio_packet_prepare") =>
            {
                JobKind::AudioPacketPrepare
            }
            Err(_) => KIND,
        };
        let packets = kind == JobKind::AudioPacketPrepare;
        if (!packets && kind != KIND) || !authority.may_execute_job(kind).await {
            continue;
        }
        let now = crate::clock::clock_ms();
        let Some((job, deadline)) = crate::background_jobs::claim_with_resolution(
            store.as_ref(),
            &candidate,
            ClaimJob {
                job_id: candidate.id.clone(),
                expected_revision: candidate.revision,
                node_id: node.into(),
                boot_id: boot.clone(),
                claim_id: uuid::Uuid::new_v4().to_string(),
                kind,
                payload_version: 1,
                now_ms: now,
                dispatched_at_ms: now,
            },
        )
        .await?
        else {
            continue;
        };
        let token = job.token.clone().ok_or_else(|| {
            StoreError::Task("claimed soundtrack preparation has no token".into())
        })?;
        let active = ActiveBackgroundJob::start(
            Arc::clone(&store),
            Arc::clone(&authority),
            token,
            deadline,
            kind,
        )
        .await?;
        let fence = active.fence();
        let admission = Arc::new(admission);
        let keeper: Arc<dyn plurx_core::process::bounded::OriginalWorkKeeper> = admission.clone();
        let result = plurx_core::process::bounded::with_original_work_keeper(
            keeper,
            prepare_with_pressure(store.as_ref(), &job, &fence, transcode, &admission),
        )
        .await;
        if let Err(error) = result {
            tracing::debug!(job_id = %job.id, %error, "soundtrack preparation did not publish");
            let now = crate::clock::clock_ms();
            let settlement = match error.kind() {
                io::ErrorKind::Interrupted => JobSettlement::Yield {
                    error_code: Some("foreground_preempted".into()),
                    checkpoint: None,
                    not_before_ms: now.saturating_add(5_000),
                },
                // The wall limit bounds one whole-file read; another attempt
                // over the same storage would only reread the file again.
                _ if packets && super::packet_work::exceeded_wall_limit(&error) => {
                    JobSettlement::Fail {
                        error_code: super::packet_work::TIMED_OUT.into(),
                    }
                }
                io::ErrorKind::InvalidData => JobSettlement::Fail {
                    error_code: (if packets {
                        "audio_packet_source_invalid"
                    } else {
                        SOURCE_REFUSED
                    })
                    .into(),
                },
                _ => JobSettlement::Retry {
                    error_code: (if packets {
                        "audio_packet_prepare_failed"
                    } else {
                        "split_truehd_prepare_failed"
                    })
                    .into(),
                    not_before_ms: now.saturating_add(30_000),
                },
            };
            let settled = fence.settle(settlement).await;
            active.finish().await;
            settled?;
        } else {
            active.finish().await;
        }
        break;
    }
    Ok(())
}

async fn prepare_with_pressure(
    store: &dyn Store,
    job: &BackgroundJob,
    fence: &JobFence,
    transcode: &TranscodeManager,
    admission: &FragmentAdmission,
) -> io::Result<()> {
    let lost = fence.loss_token();
    let started = std::time::Instant::now();
    if transcode.fragment_must_yield(admission)
        || !fence
            .source_may_continue()
            .await
            .map_err(io::Error::other)?
    {
        return Err(interrupted());
    }
    let stop = lost.child_token();
    let work = prepare_owned(store, job, fence, transcode, &stop);
    tokio::pin!(work);
    let pressure = async {
        let mut tick = tokio::time::interval(Duration::from_millis(300));
        loop {
            tick.tick().await;
            if transcode.soundtrack_must_yield(admission, started)
                || !fence.source_may_continue().await.unwrap_or(false)
            {
                return;
            }
        }
    };
    tokio::select! {
        result = &mut work => result,
        () = lost.cancelled() => {
            stop.cancel();
            let _ = work.await;
            Err(interrupted())
        }
        () = pressure => {
            stop.cancel();
            let _ = work.await;
            Err(interrupted())
        }
    }
}

fn interrupted() -> io::Error {
    io::Error::new(
        io::ErrorKind::Interrupted,
        "split TrueHD preparation yielded its source",
    )
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

async fn prepare_owned(
    store: &dyn Store,
    job: &BackgroundJob,
    fence: &JobFence,
    transcode: &TranscodeManager,
    stop: &tokio_util::sync::CancellationToken,
) -> io::Result<()> {
    if matches!(
        job.supported_payload().map_err(io::Error::other)?,
        JobPayload::AudioPacketPrepare { .. }
    ) {
        return super::packet_work::prepare(store, job, fence, transcode, stop).await;
    }
    let JobPayload::SplitTrueHdPrepare {
        file_id,
        source_size,
        source_mtime,
        source_object_version,
        demand_key,
        ..
    } = job.supported_payload().map_err(io::Error::other)?
    else {
        return Err(invalid("split TrueHD worker received a different job kind"));
    };
    let file = store
        .get_file(file_id)
        .await
        .map_err(io::Error::other)?
        .filter(|file| file.size == source_size && file.mtime == source_mtime)
        .ok_or_else(|| invalid("split TrueHD source revision expired"))?;
    let duration = file
        .duration_ms
        .and_then(|ms| u64::try_from(ms).ok())
        .filter(|&ms| ms > 0)
        .ok_or_else(|| invalid("split TrueHD source has no duration"))?;
    // 18 Mbit/s is TrueHD's maximum elementary stream rate; allow one
    // extra second at the bound and reserve proof metadata separately.
    let spool_limit = duration
        .saturating_add(1_000)
        .saturating_mul(2_250)
        .min(source_size as u64);
    let runtime = transcode.runtime_cache_dir();
    let parent = SecureDirectory::open(runtime).await?;
    let root = parent.create_child_directory("split-truehd").await?;
    let requests = root.create_child_directory("requests").await?;
    let results = root.create_child_directory("results").await?;
    let seed_path = artifact::root(runtime).join("requests").join(&demand_key);
    let _seed_pin = crate::playback_cache::pin(&seed_path)?;
    let demand = SplitTrueHdDemand::reopen(&requests, &demand_key).await?;
    if demand.video.file_id != file_id || demand.source_object_version != source_object_version {
        return Err(invalid("split TrueHD seed refers to a different source"));
    }
    let video_index = crate::copy_index_v3::read_local_soundtrack_index(runtime, &demand.video)
        .await
        .map_err(io::Error::other)?;
    let max_entry = demand
        .plan
        .entries
        .iter()
        .map(|entry| entry.duration_ticks)
        .max()
        .filter(|_| demand.plan.timescale > 0)
        .ok_or_else(|| invalid("empty split TrueHD video plan"))?;
    let max_ticks = u128::from(max_entry)
        .saturating_mul(48_000)
        .div_ceil(u128::from(demand.plan.timescale))
        .saturating_add(96_000);
    let max_ticks = u64::try_from(max_ticks).map_err(io::Error::other)?;
    let bounds = TrueHdCutBounds {
        max_delay_ticks: 48_000,
        max_interval_ticks: max_ticks,
        max_interval_bytes: max_ticks.saturating_mul(2_250_000).div_ceil(48_000),
    };
    let name = format!(".stage-{}", uuid::Uuid::new_v4());
    let stage_path = artifact::root(runtime).join("results").join(&name);
    let reserve = crate::playback_cache::reserve_without_eviction(
        &stage_path,
        spool_limit.saturating_add(PROOF_ALLOWANCE),
    )
    .await?;
    let _stage_pin = crate::playback_cache::pin(&stage_path)?;
    let stage = results.create_child_directory(&name).await?;
    let result = async {
        if stop.is_cancelled() {
            return Err(interrupted());
        }
        let source =
            crate::fragment_index_cluster::open_source_fence(&file, Some(&source_object_version))
                .await
                .map_err(io::Error::other)?;
        let input = SourceInput::open_background_held(
            source,
            "application/octet-stream",
            fence.source_budget(),
        )
        .await
        .map_err(io::Error::other)?;
        let demux = TrueHdDemux {
            fence,
            source_object_version: &source_object_version,
            source_path: &file.path,
            runtime_cache: runtime,
            audio_index: demand.source_index,
            video_stream_index: demand.video_stream_index,
            max_spool_bytes: spool_limit,
            stop,
        };
        let witness =
            artifact::prepare_stage(&stage, demux, input, demand, video_index, bounds).await?;
        if crate::fragment_index_cluster::inspect_source(&file)
            .await
            .map_err(io::Error::other)?
            != source_object_version
        {
            return Err(invalid("split TrueHD source changed during preparation"));
        }
        let actual_bytes = artifact::stage_bytes(&stage).await?;
        if stop.is_cancelled() {
            return Err(interrupted());
        }
        let digest = artifact::manifest_digest(&demand_key, &witness)?;
        let result_path = artifact::root(runtime).join("results").join(digest);
        let _result_pin = crate::playback_cache::pin(&result_path)?;
        if results.rename_child_noreplace(&name, digest).await? {
            if let Some(reserve) = reserve {
                reserve.commit(actual_bytes);
            }
        } else {
            artifact::ReadyTrueHdReader::open_cached(runtime, &demand_key, &witness).await?;
        }
        if !fence
            .publish_soundtrack(&source_object_version, &demand_key, digest)
            .await
            .map_err(io::Error::other)?
        {
            return Err(interrupted());
        }
        soundtrack_receipt::record(runtime, &demand_key, &witness).await;
        Ok(())
    }
    .await;
    if let Err(error) = results.remove_child_tree(&name, 12, 2).await {
        if error.kind() != io::ErrorKind::NotFound {
            tracing::warn!(%error, "split TrueHD staging cleanup deferred to cache sweep");
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::usable_receipt;

    #[test]
    fn a_receipt_replaces_a_missing_row_only_for_the_same_demand_and_witness() {
        let (key, other) = ("a".repeat(64), "b".repeat(64));
        let result = format!("thd1:{key}:{}", "c".repeat(64));
        let newer = format!("thd1:{key}:{}", "d".repeat(64));
        let usable = |receipt: &str, issued| usable_receipt(Some(receipt.into()), &key, issued);
        assert_eq!(usable(&result, None).as_deref(), Some(&*result));
        assert_eq!(usable(&result, Some(&result)).as_deref(), Some(&*result));
        assert_eq!(usable(&newer, Some(&result)), None);
        assert_eq!(usable("thd1:damaged", None), None);
        assert_eq!(usable_receipt(Some(result), &other, None), None);
        assert_eq!(usable_receipt(None, &key, None), None);
    }
}
