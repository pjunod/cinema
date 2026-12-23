//! The immutable ready proof for an independently materializable soundtrack.
use super::soundtrack_receipt;
use plurx_core::{
    fmp4::{FragmentReader, Init, Segment, Unit},
    fs_secure::SecureDirectory,
    segplan::{FragmentIndex, SegmentPlan},
    store::{background_jobs::JobState, CopyIndexV3Artifact, Store},
    transcode::truehd::{PreparedTrueHdTimeline, TrueHdCutBounds, TrueHdIntervalDigestMismatch},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    io::{self, BufReader, Read},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use tokio_util::sync::CancellationToken;

pub(super) fn root(runtime_cache: &Path) -> PathBuf {
    runtime_cache.join("split-truehd")
}

fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

pub(super) fn manifest_digest<'a>(demand: &str, result: &'a str) -> io::Result<&'a str> {
    let (found, manifest) = result
        .strip_prefix("thd1:")
        .and_then(|value| value.split_once(':'))
        .ok_or_else(|| invalid("invalid split TrueHD completion witness"))?;
    if found != demand || !digest(demand) || !digest(manifest) {
        return Err(invalid("completion belongs to another split TrueHD demand"));
    }
    Ok(manifest)
}

/// Remove only an invalid, unpinned derived copy. Return true when it is
/// gone and a deterministic rebuild can install the same proof digest.
pub(super) async fn discard_corrupt(runtime: &Path, key: &str, result: &str) -> io::Result<bool> {
    let digest = manifest_digest(key, result)?;
    let parent = root(runtime).join("results");
    let path = parent.join(digest);
    let _eviction = match crate::playback_cache::begin_eviction(&path) {
        Ok(eviction) => eviction,
        Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(false),
        Err(error) => return Err(error),
    };
    let directory = match SecureDirectory::open(&path).await {
        Ok(directory) => directory,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
        Err(error) => return Err(error),
    };
    match ReadyTrueHdReader::open(directory, key, result).await {
        Ok(_) => Ok(false),
        Err(error)
            if matches!(
                error.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::InvalidData
            ) =>
        {
            SecureDirectory::open(&parent)
                .await?
                .remove_child_tree(digest, 12, 2)
                .await?;
            Ok(true)
        }
        Err(error) => Err(error),
    }
}

pub fn register_playback_cache(
    budget: &Arc<crate::playback_cache::PlaybackCacheBudget>,
    runtime_cache: &Path,
    store: Arc<dyn Store>,
    node: String,
) {
    budget.register(Arc::new(TrueHdCacheOwner {
        root: root(runtime_cache),
        store,
        node,
    }));
}

struct TrueHdCacheOwner {
    root: PathBuf,
    store: Arc<dyn Store>,
    node: String,
}

fn stage_name(name: &str) -> bool {
    name.strip_prefix(".stage-")
        .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
}

#[async_trait::async_trait]
impl crate::playback_cache::CacheOwner for TrueHdCacheOwner {
    async fn candidates(&self) -> io::Result<Vec<crate::playback_cache::CacheCandidate>> {
        let mut candidates = Vec::new();
        for (directory, seed) in [
            ("results", false),
            ("requests", true),
            ("packets", false),
            (soundtrack_receipt::DIRECTORY, false),
        ] {
            let mut entries = match tokio::fs::read_dir(self.root.join(directory)).await {
                Ok(entries) => entries,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            while let Some(entry) = entries.next_entry().await? {
                let name = entry.file_name();
                let Some(name) = name.to_str() else { continue };
                let metadata = match tokio::fs::symlink_metadata(entry.path()).await {
                    Ok(metadata) => metadata,
                    Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(error),
                };
                let stale_stage = stage_name(name)
                    && metadata.modified()?.elapsed().unwrap_or_default()
                        >= std::time::Duration::from_secs(3600);
                let used = if (seed || directory != "results")
                    && metadata.is_file()
                    && (digest(name) || stale_stage)
                {
                    metadata
                } else if directory == "results"
                    && metadata.is_dir()
                    && (digest(name) || stale_stage)
                {
                    tokio::fs::symlink_metadata(entry.path().join(READY))
                        .await
                        .unwrap_or(metadata)
                } else {
                    continue;
                };
                candidates.push(crate::playback_cache::CacheCandidate {
                    path: entry.path(),
                    last_used: used.accessed().or_else(|_| used.modified())?,
                });
            }
        }
        Ok(candidates)
    }

    async fn evict(&self, entry: &crate::playback_cache::CacheCandidate) -> io::Result<bool> {
        let (Some(parent), Some(name)) = (
            entry.path.parent(),
            entry.path.file_name().and_then(|name| name.to_str()),
        ) else {
            return Ok(false);
        };
        let flat = parent == self.root.join("packets")
            || parent == self.root.join(soundtrack_receipt::DIRECTORY);
        let result = if flat && (digest(name) || stage_name(name)) {
            SecureDirectory::open(parent)
                .await?
                .unlink_child(name)
                .await
        } else if parent == self.root.join("requests") && digest(name) {
            // While a job can still run, this seed is its only plan witness.
            let state = self
                .store
                .latest_soundtrack_job(
                    plurx_core::store::background_jobs::SoundtrackProof::TrueHd,
                    name,
                    &self.node,
                )
                .await
                .map_err(io::Error::other)?
                .map(|job| job.state);
            if matches!(
                state,
                Some(JobState::Queued | JobState::Running | JobState::Cancelling)
            ) {
                return Ok(false);
            }
            SecureDirectory::open(parent)
                .await?
                .unlink_child(name)
                .await
        } else if parent == self.root.join("results") && (digest(name) || stage_name(name)) {
            SecureDirectory::open(parent)
                .await?
                .remove_child_tree(name, 12, 2)
                .await
        } else {
            return Ok(false);
        };
        match result {
            Ok(()) => Ok(true),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }
}

const READY: &str = "ready.json";
const INIT: &str = "init.mp4";
const SPOOL: &str = "soundtrack.thd";
const MAX_PROOF_BYTES: usize = 4 * 1024 * 1024;

pub(super) async fn stage_bytes(stage: &SecureDirectory) -> io::Result<u64> {
    let mut total = 0;
    for name in [READY, INIT, SPOOL] {
        let entry = stage.child_metadata(name).await?;
        if !entry.is_file {
            return Err(invalid("split TrueHD stage contains a non-regular child"));
        }
        total += entry.identity.size;
    }
    Ok(total)
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.to_owned())
}

/// Stable identity for a demand. A different source revision, selected
/// soundtrack, video cut plan or writer contract needs its own proof.
pub(crate) fn demand_key(
    source_object_version: &str,
    source_index: u32,
    video_stream_index: u32,
    video: &CopyIndexV3Artifact,
    plan: &SegmentPlan,
) -> io::Result<String> {
    video.validate().map_err(io::Error::other)?;
    let plan = serde_json::to_vec(plan)?;
    let mut hash = Sha256::new();
    for value in [
        b"split-truehd-prepare-v2".as_slice(),
        source_object_version.as_bytes(),
        video.contract_key.as_bytes(),
        video.output_contract_sha256.as_bytes(),
        video.init_contract_sha256.as_bytes(),
        video.source_sha256.as_bytes(),
        &source_index.to_be_bytes(),
        &video_stream_index.to_be_bytes(),
        &plan,
    ] {
        hash.update((value.len() as u64).to_be_bytes());
        hash.update(value);
    }
    Ok(hex::encode(hash.finalize()))
}

/// The background request carries the exact demand key. Its typed payload
/// is recorded first so a restarted worker can reopen the same plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SplitTrueHdDemand {
    pub(crate) source_object_version: String,
    pub(crate) source_index: u32,
    pub(crate) video_stream_index: u32,
    pub(crate) video: CopyIndexV3Artifact,
    pub(crate) plan: SegmentPlan,
}

impl SplitTrueHdDemand {
    pub(crate) fn key(&self) -> io::Result<String> {
        demand_key(
            &self.source_object_version,
            self.source_index,
            self.video_stream_index,
            &self.video,
            &self.plan,
        )
    }

    pub(crate) async fn persist(&self, requests: &SecureDirectory) -> io::Result<String> {
        let key = self.key()?;
        let body = serde_json::to_vec(self)?;
        if body.len() > MAX_PROOF_BYTES {
            return Err(invalid("split TrueHD demand exceeds its metadata bound"));
        }
        requests.atomic_write_child(&key, &body).await?;
        Ok(key)
    }

    pub(crate) async fn reopen(requests: &SecureDirectory, key: &str) -> io::Result<Self> {
        let body = requests
            .read_bounded_child(key, MAX_PROOF_BYTES as u64)
            .await?;
        let demand: Self = serde_json::from_slice(&body)?;
        if demand.key()? != key {
            return Err(invalid(
                "split TrueHD demand differs from the queued source and plan",
            ));
        }
        Ok(demand)
    }
}

/// Finish one private cache stage while the exact caller-owned job lease
/// and stage reservation are still live. The caller installs the sealed
/// stage and then uses the returned witness in the job's fenced success.
pub(crate) async fn prepare_stage(
    stage: &SecureDirectory,
    demux: crate::copyrange::truehd::TrueHdDemux<'_>,
    input: crate::source_input::SourceInput,
    demand: SplitTrueHdDemand,
    video_index: FragmentIndex,
    bounds: TrueHdCutBounds,
) -> io::Result<String> {
    let stop = demux.stop.clone();
    let key = match demand.key() {
        Ok(key)
            if demand.source_index == demux.audio_index
                && demand.video_stream_index == demux.video_stream_index
                && demand.source_object_version == demux.source_object_version =>
        {
            key
        }
        _ => {
            let _ = input.close_and_wait().await;
            return Err(invalid(
                "split TrueHD demux differs from its queued source and track",
            ));
        }
    };
    let writer = match stage.create_write_child(SPOOL).await {
        Ok(writer) => writer,
        Err(error) => {
            let _ = input.close_and_wait().await;
            return Err(error);
        }
    };
    let receipt = demux.extract(input, writer).await?;
    let spool = stage.open_read_child(SPOOL).await?.into_std().await;
    if spool.metadata()?.len() != receipt.bytes {
        return Err(invalid("split TrueHD spool changed before verification"));
    }
    let scan_stop = stop.clone();
    let init = receipt.init;
    let timeline = tokio::task::spawn_blocking(move || {
        let reader = CheckedRead {
            file: BufReader::new(spool),
            stop: scan_stop,
        };
        let timeline = PreparedTrueHdTimeline::from_held_spool(
            reader,
            &receipt.framecrc_head,
            &video_index,
            &demand.plan,
            receipt.video_head,
            bounds,
        )?;
        timeline.verify_packet_clock(receipt.packet_clock)?;
        timeline.plan_on_unshifted_video(&demand.plan)?;
        Ok::<_, io::Error>(timeline)
    })
    .await
    .map_err(io::Error::other)??;
    ReadyTrueHd::seal(stage, key, timeline, &init, &stop).await
}

struct CheckedRead {
    file: BufReader<std::fs::File>,
    stop: CancellationToken,
}

impl Read for CheckedRead {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.stop.is_cancelled() {
            return Err(io::Error::other("split TrueHD scan cancelled"));
        }
        self.file.read(buffer)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ReadyTrueHd {
    demand_key: String,
    spool_bytes: u64,
    init_sha256: [u8; 32],
    timeline: PreparedTrueHdTimeline,
}

impl ReadyTrueHd {
    /// Run on a private staging directory whose writer and source custody
    /// have joined. The caller commits the returned result under its live
    /// job claim before a serving reader may use the proof.
    pub(crate) async fn seal(
        stage: &SecureDirectory,
        demand_key: String,
        timeline: PreparedTrueHdTimeline,
        init: &[u8],
        stop: &CancellationToken,
    ) -> io::Result<String> {
        timeline.verify_init(&parse_init(init)?)?;
        let spool = stage.open_read_child(SPOOL).await?.metadata().await?;
        let spool_end = timeline
            .intervals()
            .last()
            .and_then(|last| last.first_byte.checked_add(last.byte_len));
        if !spool.is_file() || spool_end != Some(spool.len()) {
            return Err(invalid("TrueHD spool changed before sealing"));
        }
        let manifest = Self {
            demand_key,
            spool_bytes: spool.len(),
            init_sha256: Sha256::digest(init).into(),
            timeline,
        };
        let bytes = serde_json::to_vec(&manifest)?;
        if bytes.len() > MAX_PROOF_BYTES || init.is_empty() || init.len() > MAX_PROOF_BYTES {
            return Err(invalid("TrueHD ready proof exceeds its bounded metadata"));
        }
        let stop_init = stop.clone();
        stage
            .atomic_write_child_cooperative(INIT, init, move || !stop_init.is_cancelled())
            .await?;
        let stop = stop.clone();
        stage
            .atomic_write_child_cooperative(READY, &bytes, move || !stop.is_cancelled())
            .await?;
        Ok(format!(
            "thd1:{}:{}",
            manifest.demand_key,
            hex::encode(Sha256::digest(bytes)),
        ))
    }

    /// Decode only an exact completed job result. Do not hash an entire
    /// title on viewer startup. The held interval reader verifies each range
    /// when that range is requested.
    pub(crate) async fn read(
        artifact: &SecureDirectory,
        expected_key: &str,
        completed_result: &str,
    ) -> io::Result<(PreparedTrueHdTimeline, Vec<u8>)> {
        let bytes = artifact
            .read_bounded_child(READY, MAX_PROOF_BYTES as u64)
            .await?;
        let digest = hex::encode(Sha256::digest(&bytes));
        if completed_result != format!("thd1:{expected_key}:{digest}") {
            return Err(invalid(
                "TrueHD proof does not match the completed job result",
            ));
        }
        let proof: Self = serde_json::from_slice(&bytes)?;
        if proof.demand_key != expected_key {
            return Err(invalid(
                "TrueHD proof belongs to another source or video plan",
            ));
        }
        let init = artifact
            .read_bounded_child(INIT, MAX_PROOF_BYTES as u64)
            .await?;
        let spool = artifact.open_read_child(SPOOL).await?.metadata().await?;
        if <[u8; 32]>::from(Sha256::digest(&init)) != proof.init_sha256
            || !spool.is_file()
            || spool.len() != proof.spool_bytes
        {
            return Err(invalid("TrueHD prepared files differ from their witness"));
        }
        Ok((proof.timeline, init))
    }
}

fn parse_init(bytes: &[u8]) -> io::Result<Init> {
    let mut parser = FragmentReader::new();
    parser.push(bytes);
    let Some(Unit::Init(init)) = parser
        .next_unit()
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?
    else {
        return Err(invalid("split TrueHD proof has no fMP4 init"));
    };
    if parser.buffered() != 0 {
        return Err(invalid("split TrueHD init contains trailing media"));
    }
    Ok(init)
}

enum ReadyTrueHdReaderState {
    Ready(Option<Arc<crate::playback_cache::CachePin>>),
    Invalidated,
}

/// A verified snapshot. The attached rendition retains the cache pin until
/// the reader is invalidated or dropped. Each request opens its own cursor.
pub(crate) struct ReadyTrueHdReader {
    directory: SecureDirectory,
    init: Init,
    timeline: PreparedTrueHdTimeline,
    state: Mutex<ReadyTrueHdReaderState>,
}

impl ReadyTrueHdReader {
    pub(crate) async fn open(
        directory: SecureDirectory,
        expected_key: &str,
        completed_result: &str,
    ) -> io::Result<Self> {
        let (timeline, bytes) =
            ReadyTrueHd::read(&directory, expected_key, completed_result).await?;
        let init = parse_init(&bytes)?;
        timeline.verify_init(&init)?;
        Ok(Self {
            directory,
            init,
            timeline,
            state: Mutex::new(ReadyTrueHdReaderState::Ready(None)),
        })
    }

    pub(crate) async fn open_cached(
        runtime_cache: &Path,
        key: &str,
        result: &str,
    ) -> io::Result<Self> {
        let path = root(runtime_cache)
            .join("results")
            .join(manifest_digest(key, result)?);
        let pin = crate::playback_cache::pin(&path)?;
        let mut reader = Self::open(SecureDirectory::open(&path).await?, key, result).await?;
        *reader.state.get_mut().expect("TrueHD reader state") =
            ReadyTrueHdReaderState::Ready(pin.map(Arc::new));
        Ok(reader)
    }

    pub(crate) fn plan_on_unshifted_video(&self, video: &SegmentPlan) -> io::Result<SegmentPlan> {
        self.timeline.plan_on_unshifted_video(video)
    }

    pub(crate) fn init(&self) -> &Init {
        &self.init
    }

    pub(crate) async fn materialize(
        self: std::sync::Arc<Self>,
        index: u32,
        shared_shift_ticks: u64,
        max_segment_bytes: usize,
    ) -> io::Result<Segment> {
        let _pin = match &*self.state.lock().expect("TrueHD reader state") {
            ReadyTrueHdReaderState::Ready(pin) => pin.clone(),
            ReadyTrueHdReaderState::Invalidated => {
                return Err(invalid("TrueHD ready proof was invalidated"));
            }
        };
        let spool = self
            .directory
            .open_read_child(SPOOL)
            .await?
            .into_std()
            .await;
        let reader = Arc::clone(&self);
        let result = tokio::task::spawn_blocking(move || {
            reader.timeline.materialize(
                index,
                spool,
                &reader.init,
                shared_shift_ticks,
                max_segment_bytes,
            )
        })
        .await
        .map_err(io::Error::other)?;
        if result.as_ref().err().is_some_and(|error| {
            error
                .get_ref()
                .is_some_and(|cause| cause.is::<TrueHdIntervalDigestMismatch>())
        }) {
            // A held directory cannot revoke another instance of this proof.
            // Drop our persistent pin after removing the readiness fence.
            match self.directory.unlink_child(READY).await {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
            *self.state.lock().expect("TrueHD reader state") = ReadyTrueHdReaderState::Invalidated;
        }
        result
    }
}

#[cfg(test)]
mod receipt_tests {
    use super::*;
    use crate::playback_cache::CacheOwner;

    #[tokio::test]
    async fn the_playback_cache_can_reclaim_receipts() {
        let base = crate::test_tempdir().expect("receipt cache fixture");
        let key = "c".repeat(64);
        soundtrack_receipt::record(base.path(), &key, "thd1:result").await;
        let owner = TrueHdCacheOwner {
            root: root(base.path()),
            store: Arc::new(
                plurx_core::store::SqliteStore::open(&base.path().join("receipts.db"))
                    .expect("store"),
            ),
            node: "node".into(),
        };
        let found = owner.candidates().await.expect("cache candidates");
        assert_eq!(found.len(), 1);
        assert!(owner.evict(&found[0]).await.expect("evict receipt"));
        assert_eq!(soundtrack_receipt::read(base.path(), &key).await, None);
        assert!(owner.candidates().await.expect("candidates").is_empty());
    }
}
