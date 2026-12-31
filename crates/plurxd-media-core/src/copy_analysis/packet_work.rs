//! Long-form source audio proof. Only a completed job can authorize a cache read.
//! The worker owns all original reads. The request owns only its verified hashes.
use super::{
    packet_peers::{self, witness},
    soundtrack_receipt,
    truehd_artifact::root,
};
use crate::{
    background_jobs::JobFence, playback_cache, source_input::SourceInput,
    transcode::TranscodeManager,
};
use plurx_core::{
    domain::MediaFile,
    fs_secure::SecureDirectory,
    store::{
        background_jobs::{
            BackgroundJob, EnqueueJob, JobPayload, JobRequest, JobSettlement, JobState,
            SoundtrackProof,
        },
        Store,
    },
    transcode::audio_packets::{SourceAudioCensus, SourceAudioPacketEvidence},
};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    io,
    path::Path,
    sync::{Arc, Weak},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

const LIMIT: u64 = 32 * 1024 * 1024;
const PROOF: SoundtrackProof = SoundtrackProof::Packets;
const PACKET_FIELDS: &str =
    "packet=stream_index,pts,dts,duration,size,flags,data_hash:packet_side_data=side_data_type";

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Contract {
    pub stream: u32,
    pub ordinal: i64,
    pub codec: String,
    pub channels: u16,
    pub rate: u32,
    pub time_base: String,
    pub origin: i64,
    pub ticks: u32,
    pub clock_reporter: String,
    pub scanner: String,
}
fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid soundtrack packet proof",
    )
}
/// The source object without its device number. That number belongs to a
/// mount, not to the file: a remount or a reboot renumbers it, and a proof
/// keyed by it is lost although the file never changed. The inode, size and
/// both nanosecond timestamps still name the object. The worker compares the
/// full version around its read.
fn object(version: &str) -> String {
    plurx_core::source_identity::SourceIdentity::parse_s1(version).map_or_else(
        || version.to_owned(),
        |source| plurx_core::source_identity::SourceIdentity { dev: 0, ..source }.render_s1(),
    )
}
fn key(file: &MediaFile, version: &str, contract: &str) -> io::Result<String> {
    Ok(hex::encode(Sha256::digest(serde_json::to_vec(&(
        "audio-packets-v2",
        file.id,
        file.size,
        file.mtime,
        object(version),
        contract,
    ))?)))
}
fn unpack(bytes: &[u8]) -> Option<SourceAudioPacketEvidence> {
    let (clock, body) = bytes.split_at_checked(4)?;
    if body.is_empty() || !body.len().is_multiple_of(36) || bytes.len() > LIMIT as usize {
        return None;
    }
    let packets = body
        .chunks_exact(36)
        .map(|b| {
            Some((
                b[..32].try_into().ok()?,
                u32::from_le_bytes(b[32..].try_into().ok()?),
            ))
        })
        .collect::<Option<Vec<_>>>()?;
    Some(SourceAudioPacketEvidence {
        packets,
        clock_tolerance: u32::from_le_bytes(clock.try_into().ok()?),
    })
}
async fn read(runtime: &Path, key: &str, result: &str) -> io::Result<SourceAudioPacketEvidence> {
    read_verified(runtime, key, result, |_, bytes| unpack(&bytes)).await
}
/// A completed proof's bytes in this node's cache, once they match their
/// witness, as `take` wants them.
async fn read_verified<T: Send + 'static>(
    runtime: &Path,
    key: &str,
    result: &str,
    take: fn(String, Vec<u8>) -> Option<T>,
) -> io::Result<T> {
    let digest = result
        .strip_prefix(&format!("pkt1:{key}:"))
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or_else(invalid)?;
    let path = root(runtime).join("packets");
    let _pin = playback_cache::pin(&path.join(digest))?;
    let bytes = SecureDirectory::open(&path)
        .await?
        .read_bounded_child(digest, LIMIT)
        .await?;
    let key = key.to_owned();
    let digest = digest.to_owned();
    tokio::task::spawn_blocking(move || {
        if witness(&key, &bytes) != digest {
            return Err(invalid());
        }
        take(digest, bytes).ok_or_else(invalid)
    })
    .await
    .map_err(io::Error::other)?
}
/// The proof this node can hand another member for `demand`.
pub(super) async fn stored(runtime: &Path, demand: &str) -> Option<(String, Vec<u8>)> {
    let result = soundtrack_receipt::read(runtime, demand).await?;
    let pair = |digest, bytes| Some((digest, bytes));
    read_verified(runtime, demand, &result, pair).await.ok()
}

/// Censuses this process proved while starting a playback. A start that
/// issues a source copy seals the layout to its proof, so every later attach
/// of that layout has to prove the same packets again. Keeping the proof
/// makes that a lookup instead of a second race against the probe window.
/// A durable job's file stays the authority across a restart.
#[derive(Default)]
pub(crate) struct ProvenPackets {
    proofs: std::sync::Mutex<Vec<(String, Arc<SourceAudioPacketEvidence>)>>,
    /// Requests proving one track take turns, so a recovering player's
    /// parallel requests read the source once instead of competing for it.
    turns: std::sync::Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>,
}

impl ProvenPackets {
    /// All retained proofs together; the least recently used goes first.
    /// This is also what one title's soundtracks may hold between them.
    const MAX_BYTES: usize = 64 * 1024 * 1024;

    fn turn(&self, key: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut turns = self
            .turns
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        turns.retain(|_, turn| turn.strong_count() > 0);
        if let Some(turn) = turns.get(key).and_then(Weak::upgrade) {
            return turn;
        }
        let turn = Arc::new(tokio::sync::Mutex::new(()));
        turns.insert(key.to_owned(), Arc::downgrade(&turn));
        turn
    }

    fn bytes(evidence: &SourceAudioPacketEvidence) -> usize {
        evidence.packets.len() * std::mem::size_of::<([u8; 32], u32)>()
    }

    fn get(&self, key: &str) -> Option<Arc<SourceAudioPacketEvidence>> {
        let mut proven = self
            .proofs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let at = proven.iter().position(|(found, _)| found == key)?;
        let entry = proven.remove(at);
        let evidence = Arc::clone(&entry.1);
        proven.push(entry);
        Some(evidence)
    }

    fn put(&self, key: String, evidence: Arc<SourceAudioPacketEvidence>) {
        let mut proven = self
            .proofs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        proven.retain(|(found, _)| *found != key);
        proven.push((key, evidence));
        let mut held: usize = proven.iter().map(|(_, proof)| Self::bytes(proof)).sum();
        while held > Self::MAX_BYTES {
            held -= Self::bytes(&proven.remove(0).1);
        }
    }
}

enum Status {
    Missing,
    Pending,
    Verified(SourceAudioPacketEvidence),
}

/// Only verified evidence replaces the bounded probe, either proven earlier
/// by this process or prepared by a completed job: a queued or failed job
/// never does, so a track the probe can census still proves
/// itself and an issued layout stays exact. On a miss, if the probe has not
/// finished by an advisory share of the stage deadline, queue the durable
/// read while the request still has time (a caller that gives up at its own
/// deadline still leaves it behind). Durable reads and writes share that
/// deadline; a slow store or cache falls back instead of extending startup.
/// Never detach a foreground reader.
///
/// `window` is what the caller can wait: short when it can deliver another
/// form, its request's deadline when an issued layout depends on the proof.
/// `probe` starts only when its turn comes and receives the time left.
pub(crate) async fn foreground<P>(
    manager: &TranscodeManager,
    store: &dyn Store,
    file: &MediaFile,
    version: &str,
    request: Contract,
    window: Duration,
    probe: impl FnOnce(Duration) -> P,
) -> Option<Arc<SourceAudioPacketEvidence>>
where
    P: std::future::Future<Output = Result<Vec<u8>, crate::ffmpeg::HeldPacketProbeError>>,
{
    // The scanner is not part of this process's key: the hashes describe the
    // source bytes, and only a proof that outlives the process can meet a
    // different scanner.
    let proven = serde_json::to_string(&request)
        .ok()
        .and_then(|contract| key(file, version, &contract).ok())?;
    if let Some(found) = manager.proven_packets.get(&proven) {
        return Some(found);
    }
    let deadline = crate::media_pool::create_stage_deadline(window);
    let turn = manager.proven_packets.turn(&proven);
    let _turn = tokio::time::timeout_at(deadline, turn.lock()).await.ok()?;
    if let Some(found) = manager.proven_packets.get(&proven) {
        return Some(found);
    }
    let found = prove(
        manager, store, file, version, request, deadline, window, probe,
    )
    .await?;
    let found = Arc::new(found);
    manager.proven_packets.put(proven, Arc::clone(&found));
    Some(found)
}

#[allow(clippy::too_many_arguments)]
async fn prove<P>(
    manager: &TranscodeManager,
    store: &dyn Store,
    file: &MediaFile,
    version: &str,
    mut request: Contract,
    deadline: tokio::time::Instant,
    window: Duration,
    probe: impl FnOnce(Duration) -> P,
) -> Option<SourceAudioPacketEvidence>
where
    P: std::future::Future<Output = Result<Vec<u8>, crate::ffmpeg::HeldPacketProbeError>>,
{
    use crate::ffmpeg::{ffprobe_bin, EncodedExecutable, HeldPacketProbeError};
    use crate::media_pool::advisory_share;
    let mut queue = false;
    if manager.cache_location().is_some() {
        // 250 ms of a fresh start's two seconds. An issued layout can wait
        // longer for a slow store, but not hold up the read it may still need.
        let share = (window / 8).min(Duration::from_secs(2));
        let found = tokio::time::timeout_at(advisory_share(deadline, share), async {
            let scanner = EncodedExecutable::capture_program(&ffprobe_bin())
                .await
                .ok()?;
            request.scanner = scanner.digest;
            lookup(manager, store, file, version, &request, false)
                .await
                .ok()
        })
        .await
        .ok()
        .flatten();
        match found {
            Some(Status::Verified(found)) => return Some(found),
            Some(Status::Missing) => queue = true,
            Some(Status::Pending) | None => {}
        }
    }
    // Asked before the probe, not beside it: a probe that has started is never
    // abandoned for a peer's answer. A miss costs one round trip, a silent
    // peer at most this share of the window.
    let share = (window / 4).min(Duration::from_secs(2));
    let asked = peer_proof(
        manager,
        file,
        version,
        &request,
        advisory_share(deadline, share),
    );
    if let Some(found) = asked.await {
        return Some(found);
    }
    let submit = || async {
        // A finished probe never waits longer than this for the durable write.
        let limit = deadline.min(tokio::time::Instant::now() + Duration::from_secs(3));
        match tokio::time::timeout_at(limit, lookup(manager, store, file, version, &request, true))
            .await
        {
            Ok(Ok(Status::Verified(found))) => Some(found),
            _ => None,
        }
    };
    let probe = probe(deadline.saturating_duration_since(tokio::time::Instant::now()));
    let bytes = if queue {
        tokio::pin!(probe);
        let queue_at = advisory_share(deadline, Duration::from_millis(350));
        tokio::select! {
            biased;
            result = &mut probe => result,
            () = tokio::time::sleep_until(queue_at) => {
                // The durable write runs beside the probe and is never dropped
                // half way because the probe finished first.
                queue = false;
                let (result, prepared) = tokio::join!(&mut probe, submit());
                match (result, prepared) {
                    (Err(_), Some(found)) => return Some(found),
                    (result, _) => result,
                }
            }
        }
    } else {
        probe.await
    };
    match bytes {
        Ok(bytes) => plurx_core::transcode::audio_packets::source_audio_packet_evidence(
            &bytes,
            request.stream,
            &request.time_base,
            request.origin,
            request.ticks,
            request.rate,
        ),
        Err(HeldPacketProbeError::Timeout | HeldPacketProbeError::OutputLimit) if queue => {
            submit().await
        }
        Err(_) => None,
    }
}
/// A proof another member already made of the same file.
async fn peer_proof(
    manager: &TranscodeManager,
    file: &MediaFile,
    version: &str,
    request: &Contract,
    deadline: tokio::time::Instant,
) -> Option<SourceAudioPacketEvidence> {
    // Without the scanner's identity the key could not match a finished one.
    if request.scanner.is_empty() {
        return None;
    }
    let (calls, directory) = manager.cluster_peers()?;
    let (_, node) = manager.cache_location()?;
    let demand = key(file, version, &serde_json::to_string(request).ok()?).ok()?;
    let limit = LIMIT as usize;
    packet_peers::fetch(calls, directory, node, &demand, limit, deadline, unpack).await
}

/// How long a failed preparation stays settled before a playback may queue
/// it again. A source that cannot be read inside the worker's wall limit
/// would fail the same way, so it waits a day rather than rereading the
/// whole file every hour; an invalid source never re-arms for this key.
fn rearm_after(error_code: Option<&str>) -> i64 {
    match error_code {
        Some(SOURCE_INVALID) => i64::MAX,
        Some(TIMED_OUT) => 24 * 3_600_000,
        _ => 3_600_000,
    }
}
const TIMED_OUT: &str = "audio_packet_prepare_timed_out";
const SOURCE_INVALID: &str = "audio_packet_source_invalid";
const SUPERSEDED: &str = "audio_packet_superseded";

/// Why a preparation ends without another attempt. Only an error that carries
/// one of these does: an error of the same kind from the cache, the store or
/// the child is that attempt's and is retried.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ended {
    /// The whole-file census outlived the worker's wall limit; another attempt
    /// over the same storage would only reread the file again.
    WallLimit,
    /// The census read the whole track of an unchanged file and its packets
    /// cannot be proven: a verdict about the file.
    Unprovable,
    /// The job names a file, a server or a scanner that is no longer the one
    /// here, so nothing will ask for its result. It says nothing about the
    /// file, and a playback that needs the proof asks under a current key.
    Superseded,
}
impl std::fmt::Display for Ended {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::WallLimit => "packet census exceeded the worker wall limit",
            Self::Unprovable => "the soundtrack's packets cannot be proven",
            Self::Superseded => "the packet census was asked of another source or scanner",
        })
    }
}
impl std::error::Error for Ended {}
impl Ended {
    fn of(error: &io::Error) -> Option<Self> {
        error.get_ref()?.downcast_ref::<Self>().copied()
    }
}
fn unprovable() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, Ended::Unprovable)
}
fn superseded() -> io::Error {
    io::Error::other(Ended::Superseded)
}
/// How the worker settles a preparation that must not run again; `None` when
/// another attempt can end differently.
pub(super) fn final_settlement(error: &io::Error) -> Option<JobSettlement> {
    Some(match Ended::of(error)? {
        Ended::WallLimit => JobSettlement::Fail {
            error_code: TIMED_OUT.into(),
        },
        Ended::Unprovable => JobSettlement::Fail {
            error_code: SOURCE_INVALID.into(),
        },
        Ended::Superseded => JobSettlement::Stop {
            error_code: SUPERSEDED.into(),
        },
    })
}

async fn lookup(
    manager: &TranscodeManager,
    store: &dyn Store,
    file: &MediaFile,
    version: &str,
    request: &Contract,
    enqueue: bool,
) -> io::Result<Status> {
    let Some((_, node)) = manager.cache_location() else {
        return Ok(Status::Missing);
    };
    let contract = serde_json::to_string(request)?;
    let demand = key(file, version, &contract)?;
    // A completed job's own receipt needs no store read, and outlives its row.
    if let Some(result) = soundtrack_receipt::read(manager.runtime_cache_dir(), &demand).await {
        if let Ok(found) = read(manager.runtime_cache_dir(), &demand, &result).await {
            return Ok(Status::Verified(found));
        }
    }
    let prior = store
        .latest_soundtrack_job(PROOF, &demand, node)
        .await
        .map_err(io::Error::other)?;
    let now = crate::clock::clock_ms();
    if let Some(job) = &prior {
        match job.state {
            JobState::Succeeded => {
                let result = job.result_ref.as_deref().ok_or_else(invalid)?;
                match read(manager.runtime_cache_dir(), &demand, result).await {
                    Ok(found) => return Ok(Status::Verified(found)),
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::NotFound | io::ErrorKind::InvalidData
                        ) => {}
                    Err(e) => return Err(e),
                }
            }
            // One stopped as superseded waits as a failure does: a key that
            // stays out of step would otherwise be queued at every play.
            JobState::Cancelled if job.last_error_code.as_deref() != Some(SUPERSEDED) => {}
            JobState::Cancelled | JobState::Failed
                if now.saturating_sub(job.updated_at_ms)
                    >= rearm_after(job.last_error_code.as_deref()) => {}
            _ => return Ok(Status::Pending),
        }
    }
    if !enqueue {
        return Ok(Status::Missing);
    }
    let old = prior.as_ref().map_or("", |j| j.id.as_str());
    let request_id = hex::encode(Sha256::digest(format!(
        "audio-packets:{demand}:{node}:{old}"
    )));
    store
        .enqueue_job(EnqueueJob {
            id: uuid::Uuid::new_v4().to_string(),
            payload: JobPayload::AudioPacketPrepare {
                file_id: file.id,
                source_size: file.size,
                source_mtime: file.mtime,
                source_object_version: version.into(),
                contract,
                demand_key: demand.clone(),
                target_node_id: node.into(),
            },
            dedupe_key: PROOF.key(&demand, node),
            priority: 1,
            not_before_ms: now,
            now_ms: now,
            request: JobRequest {
                scope: "audio-packets".into(),
                request_id: request_id.clone(),
                request_digest: request_id,
                consumer_kind: "audio-packets".into(),
                consumer_ref: demand,
                target_node_id: Some(node.into()),
                deadline_ms: None,
                retain_identity: false,
            },
        })
        .await
        .map_err(io::Error::other)?;
    crate::background_work::wake_fragment_analysis();
    Ok(Status::Pending)
}

// Compact JSON places one packet per line. A malformed or truncated document,
// including any unexpected side-data section, must fail as a unit.
fn pack(bytes: &[u8], contract: &Contract, stop: &CancellationToken) -> io::Result<Vec<u8>> {
    let mut lines = bytes
        .split(|b| *b == b'\n')
        .map(<[u8]>::trim_ascii)
        .filter(|l| !l.is_empty());
    if lines.next() != Some(b"{".as_slice()) || lines.next() != Some(b"\"packets\": [".as_slice()) {
        return Err(unprovable());
    }
    let mut clock = SourceAudioCensus::new(
        contract.stream,
        &contract.time_base,
        contract.origin,
        contract.ticks,
        contract.rate,
    )
    .ok_or_else(unprovable)?;
    let mut count = 0;
    loop {
        let line = lines.next().ok_or_else(unprovable)?;
        if stop.is_cancelled() {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let record = line.strip_suffix(b",").unwrap_or(line);
        count += 1;
        if count > (LIMIT - 4) / 36 {
            return Err(unprovable());
        }
        clock = clock.push_json(record).ok_or_else(unprovable)?;
        if record.len() == line.len() {
            break;
        }
    }
    if lines.next() != Some(b"]".as_slice())
        || lines.next() != Some(b"}".as_slice())
        || lines.next().is_some()
    {
        return Err(unprovable());
    }
    let evidence = clock.finish().ok_or_else(unprovable)?;
    let mut out = Vec::with_capacity(4 + 36 * evidence.packets.len());
    out.extend(evidence.clock_tolerance.to_le_bytes());
    for (hash, size) in evidence.packets {
        if !(1..=16384).contains(&size) {
            return Err(unprovable());
        }
        out.extend(hash);
        out.extend(size.to_le_bytes());
    }
    Ok(out)
}

async fn collect(
    input: SourceInput,
    request: Contract,
    reporter: &crate::ffmpeg::EncodedExecutable,
    version: &str,
    stop: &CancellationToken,
) -> io::Result<Vec<u8>> {
    let mut cmd = tokio::process::Command::new(&reporter.path);
    cmd.args([
        "-v",
        "error",
        "-print_format",
        "json=compact=1",
        "-select_streams",
        &request.stream.to_string(),
        "-show_packets",
        "-show_entries",
        PACKET_FIELDS,
        "-show_data_hash",
        "sha256",
    ])
    .arg(input.url())
    .stdin(std::process::Stdio::null())
    .stdout(std::process::Stdio::piped())
    .stderr(std::process::Stdio::piped())
    .kill_on_drop(true);
    let output = plurx_core::process::bounded::cancellable(
        stop.clone(),
        crate::ffmpeg::brokered_packet_probe_output(
            &mut cmd,
            Duration::from_secs(3600),
            160 * 1024 * 1024,
        ),
    )
    .await;
    let current =
        !input.source_read_failed() && input.source_object_version().as_deref() == Some(version);
    input.close_and_wait().await?;
    if stop.is_cancelled() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let output = output.map_err(|error| match error.kind() {
        io::ErrorKind::TimedOut => io::Error::new(io::ErrorKind::TimedOut, Ended::WallLimit),
        _ => error,
    })?;
    if !current || !output.status.success() || !output.stderr.is_empty() {
        return Err(io::Error::other("packet census incomplete"));
    }
    let stop = stop.clone();
    tokio::task::spawn_blocking(move || pack(&output.stdout, &request, &stop))
        .await
        .map_err(io::Error::other)?
}

pub(super) async fn prepare(
    store: &dyn Store,
    job: &BackgroundJob,
    fence: &JobFence,
    manager: &TranscodeManager,
    stop: &CancellationToken,
) -> io::Result<()> {
    let JobPayload::AudioPacketPrepare {
        file_id,
        source_size,
        source_mtime,
        source_object_version: version,
        demand_key: demand,
        contract,
        target_node_id,
    } = job.supported_payload().map_err(io::Error::other)?
    else {
        return Err(superseded());
    };
    let file = store
        .get_file(file_id)
        .await
        .map_err(io::Error::other)?
        .filter(|f| f.size == source_size && f.mtime == source_mtime)
        .ok_or_else(superseded)?;
    let req: Contract = serde_json::from_str(&contract).map_err(|_| superseded())?;
    if key(&file, &version, &contract)? != demand
        || manager.cache_location().map(|(_, n)| n) != Some(target_node_id.as_str())
        || !file.audio_streams.iter().any(|s| {
            s.index == req.ordinal
                && s.codec == req.codec
                && s.channels == Some(i64::from(req.channels))
                && s.sample_rate == Some(i64::from(req.rate))
        })
    {
        return Err(superseded());
    }
    let reporter = crate::ffmpeg::EncodedExecutable::capture_program(&crate::ffmpeg::ffprobe_bin())
        .await
        .map_err(io::Error::other)?;
    if reporter.digest != req.scanner {
        return Err(superseded());
    }
    let runtime = manager.runtime_cache_dir();
    let dir = SecureDirectory::open(runtime)
        .await?
        .create_child_directory("split-truehd")
        .await?
        .create_child_directory("packets")
        .await?;
    let path = root(runtime).join("packets");
    let reserve = playback_cache::reserve_without_eviction(&path, LIMIT).await?;
    if stop.is_cancelled() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    // The job may have been queued before a remount renumbered the device. The
    // key names the same object, so read it under the number it has now.
    let current = crate::fragment_index_cluster::inspect_source(&file)
        .await
        .map_err(io::Error::other)?;
    if object(&current) != object(&version) {
        return Err(io::Error::other("packet census source changed"));
    }
    let source = crate::fragment_index_cluster::open_source_fence(&file, Some(&current))
        .await
        .map_err(io::Error::other)?;
    let input = SourceInput::open_background_held(
        source,
        "application/octet-stream",
        fence.source_budget(),
    )
    .await
    .map_err(io::Error::other)?;
    let bytes = collect(input, req, &reporter, &current, stop).await;
    // Asked before a verdict too: another scanner may prove what this one,
    // replaced while it ran, did not.
    let judged = match &bytes {
        Ok(_) => true,
        Err(error) => Ended::of(error) == Some(Ended::Unprovable),
    };
    if judged && !reporter.is_current().await {
        return Err(superseded());
    }
    let bytes = bytes?;
    let digest = witness(&demand, &bytes);
    let after = crate::fragment_index_cluster::inspect_source(&file)
        .await
        .map_err(io::Error::other)?;
    if after != current {
        // A remount during the read is worth another attempt; a changed
        // source is not.
        return Err(if object(&after) == object(&current) {
            io::Error::other("packet census source was remounted")
        } else {
            superseded()
        });
    }
    if stop.is_cancelled() {
        return Err(io::ErrorKind::Interrupted.into());
    }
    let _pin = playback_cache::pin(&path.join(&digest))?;
    dir.atomic_write_child(&digest, &bytes).await?;
    if let Some(reserve) = reserve {
        reserve.commit(bytes.len() as u64);
    }
    if stop.is_cancelled()
        || !fence
            .publish_soundtrack(&version, &demand, &digest)
            .await
            .map_err(io::Error::other)?
    {
        return Err(io::ErrorKind::Interrupted.into());
    }
    soundtrack_receipt::record(runtime, &demand, &format!("pkt1:{demand}:{digest}")).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn contract() -> Contract {
        Contract {
            stream: 1,
            ordinal: 0,
            codec: "eac3".into(),
            channels: 6,
            rate: 48000,
            time_base: "1/1000".into(),
            origin: 0,
            ticks: 1536,
            clock_reporter: "clock".into(),
            scanner: "scanner".into(),
        }
    }
    #[test]
    fn proven_packets_keep_the_most_recently_used_within_their_allowance() {
        let third = ProvenPackets::MAX_BYTES / 3 / std::mem::size_of::<([u8; 32], u32)>();
        let proof = || {
            Arc::new(SourceAudioPacketEvidence {
                packets: vec![([7; 32], 512); third],
                clock_tolerance: 0,
            })
        };
        let proven = ProvenPackets::default();
        for key in ["a", "b", "c"] {
            proven.put(key.into(), proof());
        }
        assert!(proven.get("a").is_some());
        proven.put("d".into(), proof());
        assert!(proven.get("b").is_none(), "least recently used goes first");
        for key in ["a", "c", "d"] {
            assert!(proven.get(key).is_some(), "{key}");
        }
    }
    #[test]
    fn a_proof_key_follows_the_file_and_not_the_mount_it_was_read_through() {
        let file = MediaFile {
            audio_equivalence: Vec::new(),
            downloaded_subtitles: Vec::new(),
            id: 77,
            item_id: 1,
            path: "/media/title.mkv".into(),
            size: 4096,
            mtime: 1_700_000_000,
            duration_ms: Some(600_000),
            container: Some("mkv".into()),
            video_codec: Some("h264".into()),
            video_codec_tag: None,
            field_order: None,
            video_profile: None,
            width: Some(64),
            height: Some(64),
            bit_depth: Some(8),
            hdr: None,
            hdr_format: None,
            max_cll: None,
            max_fall: None,
            mastering_max_luminance: None,
            luminance_source: None,
            hdr10plus_authored: None,
            bitrate: None,
            audio_streams: vec![],
            subtitle_streams: vec![],
            scanned_at: 0,
            audio_offset_ms: 0,
            probed: true,
            dolby_vision: Default::default(),
        };
        let of = |version: &str| key(&file, version, "contract").expect("proof key");
        let proof = of("s1:71:42:4096:1700000000:5:1700000100:9");
        assert_eq!(proof, of("s1:66:42:4096:1700000000:5:1700000100:9"));
        for other in [
            "s1:71:43:4096:1700000000:5:1700000100:9",
            "s1:71:42:4097:1700000000:5:1700000100:9",
            "s1:71:42:4096:1700000001:5:1700000100:9",
            "s1:71:42:4096:1700000000:6:1700000100:9",
            "s1:71:42:4096:1700000000:5:1700000101:9",
            "s1:71:42:4096:1700000000:5:1700000100:8",
            "w1:volume:file",
        ] {
            assert_ne!(proof, of(other), "{other}");
        }
        // A version in another form still counts in full.
        assert_ne!(of("w1:volume:file"), of("w1:other:file"));
    }
    #[test]
    fn only_a_named_end_settles_a_preparation_for_good() {
        let wall = io::Error::new(io::ErrorKind::TimedOut, Ended::WallLimit);
        assert!(matches!(
            final_settlement(&wall),
            Some(JobSettlement::Fail { error_code }) if error_code == TIMED_OUT
        ));
        // Another scanner, server or file revision is not the file's fault.
        assert!(matches!(
            final_settlement(&superseded()),
            Some(JobSettlement::Stop { error_code }) if error_code == SUPERSEDED
        ));
        // The same kinds without the name are that attempt's own.
        for error in [
            io::ErrorKind::TimedOut.into(),
            io::Error::other("stall"),
            invalid(),
        ] {
            assert!(final_settlement(&error).is_none(), "{error:?}");
        }
    }
    #[test]
    fn failed_preparation_rearms_by_cause() {
        assert_eq!(rearm_after(Some(SOURCE_INVALID)), i64::MAX);
        assert_eq!(rearm_after(Some(SUPERSEDED)), 3_600_000);
        assert_eq!(rearm_after(Some(TIMED_OUT)), 24 * 3_600_000);
        assert_eq!(rearm_after(Some("audio_packet_prepare_failed")), 3_600_000);
        assert_eq!(rearm_after(None), 3_600_000);
    }
    #[test]
    fn packet_proof_rejects_discontinuity_edits_truncation_and_cancellation() {
        let make = |pts: u32, edit: bool| {
            let mut packet = serde_json::json!({"stream_index":1,"pts":pts,"dts":pts,"duration":32,"size":"512","flags":"K__","data_hash":format!("SHA256:{}","ab".repeat(32))});
            if edit {
                packet["side_data_list"] = serde_json::json!([{"side_data_type":"Skip Samples"}]);
            }
            packet
        };
        let document = |pts, edit| {
            format!(
                "{{\n \"packets\": [\n {},\n {}\n ]\n}}\n",
                make(0, false),
                make(pts, edit)
            )
        };
        let doc = document(32, false);
        let stop = CancellationToken::new();
        let check = |s: &str| pack(s.as_bytes(), &contract(), &stop);
        let bytes = check(&doc).expect("valid packet proof fixture");
        let expected = plurx_core::transcode::audio_packets::source_audio_packet_evidence(
            doc.as_bytes(),
            1,
            "1/1000",
            0,
            1536,
            48000,
        )
        .expect("valid packet proof fixture");
        let found = unpack(&bytes).expect("valid packet proof fixture");
        assert_eq!(found.packets, expected.packets);
        assert_eq!(found.clock_tolerance, expected.clock_tolerance);
        assert_ne!(witness("one", &bytes), witness("two", &bytes));
        assert!(unpack(&bytes[1..]).is_none());
        for unproven in [
            document(35, false),
            document(32, true),
            doc[..doc.len() - 2].to_owned(),
        ] {
            let error = check(&unproven).expect_err("no proof");
            assert!(matches!(
                final_settlement(&error),
                Some(JobSettlement::Fail { error_code }) if error_code == SOURCE_INVALID
            ));
        }
        stop.cancel();
        assert_eq!(
            check(&doc).expect_err("cancelled packet proof").kind(),
            io::ErrorKind::Interrupted
        );
    }
}
