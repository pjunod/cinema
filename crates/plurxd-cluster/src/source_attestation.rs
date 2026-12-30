//! Source-attestation digests behind content-addressed fragment indexes:
//! the sampled digest, the resumable whole-file digest with its in-memory and
//! durable checkpoints, and the copy pipeline's recipe identity.
//!
//! Moved unchanged out of plurxd's `fragment_index_cluster` (effort
//! E-C93C62BED1, slice 5). Nothing here depends on the daemon. plurxd keeps the
//! source fences, attestation of a held file, the local blob cache and peer
//! hydration, and re-exports these items at their old paths. A durable
//! checkpoint is retained under a [`CheckpointLease`], which plurxd-admission implements
//! for its background-job fence. Log events keep their former
//! `plurxd::fragment_index_cluster` targets, so `PLURX_LOG` filters behave as
//! before.

use std::io::SeekFrom;
use std::path::Path;

use plurx_core::domain::MediaFile;
use plurx_core::error::StoreError;
use plurx_core::store::cluster_fragment_index_pipeline_digest;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

pub mod source_digest;

/// The durable claim operations needed to retain and reference a source checkpoint.
#[async_trait::async_trait]
pub trait CheckpointLease: Sync {
    async fn checkpoint(&self, checkpoint: serde_json::Value) -> Result<bool, StoreError>;
    async fn live(&self) -> bool;
    async fn source_checkpoint_artifacts(&self, node_id: &str) -> Result<Vec<String>, StoreError>;
}

pub const HASH_CHUNK: usize = 256 * 1024;

/// Only a handful of HEVC sources are ever part-way through attestation on one
/// node, so this bound is never reached in practice; it keeps the table from
/// growing without limit if sources keep changing under their attempts.
const FULL_DIGEST_CHECKPOINT_LIMIT: usize = 16;

/// One sampled extent. A megabyte is long enough that the seek in front of it
/// is amortised on a NAS rather than dominating the read.
pub const SAMPLE_EXTENT_BYTES: u64 = 1 << 20;
/// How many extents a sampled digest covers: head, tail, and 62 interior.
pub const SAMPLE_EXTENTS: u64 = 64;
/// At or below this size the whole file is read, because sampling a file
/// smaller than the sample buys nothing.
pub const SAMPLE_WHOLE_FILE_LIMIT: u64 = SAMPLE_EXTENTS * SAMPLE_EXTENT_BYTES;
/// Interior offsets land on filesystem block boundaries; NFS and SMB both
/// prefer it. The tail is exact and unaligned on purpose.
const SAMPLE_ALIGN: u64 = 4096;
/// Domain separation inside the digest. A sampled digest can never equal a
/// whole-file SHA-256 of the same bytes, nor a sampled digest taken under a
/// different layout.
const SAMPLE_DOMAIN: &[u8] = b"plurx/source-attestation/sampled-v1\0";

/// The byte ranges a sampled digest covers, ascending, as `(offset, len)`.
///
/// The head extent is at zero and the tail extent ends exactly at `size`,
/// because truncation and appending both show up precisely there. Interior
/// offsets are spread evenly and then rounded down to a block boundary; the
/// step is at least one extent wide, so rounding cannot make two extents
/// overlap or reorder.
pub fn sampled_extents(size: u64) -> Vec<(u64, u64)> {
    if size <= SAMPLE_WHOLE_FILE_LIMIT {
        return if size == 0 {
            Vec::new()
        } else {
            vec![(0, size)]
        };
    }
    let last = size - SAMPLE_EXTENT_BYTES;
    let step = last / (SAMPLE_EXTENTS - 1);
    (0..SAMPLE_EXTENTS)
        .map(|index| {
            let offset = if index == SAMPLE_EXTENTS - 1 {
                last
            } else {
                step.saturating_mul(index) / SAMPLE_ALIGN * SAMPLE_ALIGN
            };
            (offset, SAMPLE_EXTENT_BYTES)
        })
        .collect()
}

/// How many bytes attesting a source of this size will actually read.
///
/// The verify stage's progress bar and ETA are denominated in this rather
/// than the file's own size: a 43 GB source reads 64 MiB, and a bar against
/// the file would sit at a tenth of a percent while quoting twenty minutes
/// for an operation that finishes in two seconds.
#[must_use]
pub fn attestation_read_bytes(size: u64) -> u64 {
    sampled_extents(size).iter().map(|(_, len)| len).sum()
}

/// Hash a bounded sample of a source rather than every byte of it.
///
/// The layout itself is hashed before any content: the domain token, the
/// file's size, the extent width, the extent count, and then each extent's
/// offset and length ahead of its bytes. Two files that happen to read the
/// same bytes under different layouts therefore cannot collide, and a file
/// that grew changes digest even when every extent it kept is identical.
///
/// A short read is a hard error. The `after` identity re-check would catch a
/// size change anyway, but a digest computed over fewer bytes than it claims
/// must never be recorded as if it covered them.
pub async fn sampled_source_digest(
    source: &mut tokio::fs::File,
    size: u64,
    path: &Path,
    progress: &(dyn Fn(u64) + Sync),
) -> Result<String, String> {
    let extents = sampled_extents(size);
    let mut digest = Sha256::new();
    digest.update(SAMPLE_DOMAIN);
    digest.update(size.to_be_bytes());
    digest.update(SAMPLE_EXTENT_BYTES.to_be_bytes());
    digest.update(
        u32::try_from(extents.len())
            .unwrap_or(u32::MAX)
            .to_be_bytes(),
    );
    let budget = crate::source_budget::current();
    let mut buffer = vec![0_u8; HASH_CHUNK];
    let mut read_total = 0_u64;
    for (offset, len) in extents {
        digest.update(offset.to_be_bytes());
        digest.update(len.to_be_bytes());
        source
            .seek(SeekFrom::Start(offset))
            .await
            .map_err(|error| format!("seeking {}: {error}", path.display()))?;
        let mut remaining = len;
        while remaining > 0 {
            plurx_core::process::bounded::check_cancellation()
                .map_err(|error| error.to_string())?;
            let mut want = usize::try_from(remaining.min(HASH_CHUNK as u64)).unwrap_or(HASH_CHUNK);
            if let Some(budget) = &budget {
                want = budget.allowance(want).await?;
            }
            let read = source
                .read(&mut buffer[..want])
                .await
                .map_err(|error| format!("hashing {}: {error}", path.display()))?;
            if read == 0 {
                return Err("source ended before its attested size".to_owned());
            }
            digest.update(&buffer[..read]);
            remaining -= read as u64;
            read_total += read as u64;
        }
        progress(read_total);
    }
    Ok(hex::encode(digest.finalize()))
}

/// The object a whole-file digest is being computed for. A checkpoint is
/// only ever resumed by an attempt whose freshly observed key is identical.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FullDigestKey {
    pub node_id: String,
    pub file_id: i64,
    /// The full-regime `object_version` (device, inode, size, mtime and ctime
    /// to the nanosecond) taken before the checkpointed bytes were read.
    pub object_version: String,
    pub size: u64,
}

/// How far a whole-file HEVC digest had got when its attempt was dropped.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct FullDigestCheckpoint {
    key: FullDigestKey,
    offset: u64,
    digest: source_digest::Continuation,
}

/// Progress of whole-file digests whose attempts were preempted.
///
/// A background attestation stops whenever this node starts playback that is
/// not waiting on it, and the attempt's future is simply dropped. Before this
/// table the next attempt began again at byte 0, so a source that takes longer
/// to read than the gap between two playbacks never finished. File 5208, a
/// 79.5 GB remux at ~105 MB/s (12.6 minutes), was preempted 53 times without
/// once completing, and every play of it fell back to rolling HLS.
///
/// Resuming does not weaken what is attested. Every byte is still hashed, in
/// order, into one SHA-256 state. A checkpoint is accepted only by an attempt
/// whose own `object_version`, taken when it opens the file and checked again
/// after its last byte, equals the version the checkpointing attempt saw when
/// it opened the file. Any write in between moves ctime, so the resume is
/// refused. That is the same premise an uninterrupted read relies on between
/// its first and last byte.
///
/// A finished digest is kept as a checkpoint at the end of the file. The
/// caller can still discard the result after the hash completes: playback
/// may preempt it before it is recorded, or the claim may be lost. The retry
/// then reruns both identity checks and skips the read. Once the result is
/// recorded, the source memo serves later attempts and the entry ages out of
/// the bound. Production mirrors these states into versioned durable node
/// artifacts before recording their exact job-fenced references.
#[derive(Default)]
struct FullDigestCheckpoints {
    entries: Vec<FullDigestCheckpoint>,
}

impl FullDigestCheckpoints {
    /// A copy of the checkpoint for exactly this object, if there is one.
    ///
    /// The entry stays in place: an attempt that is itself preempted before
    /// its first save must not take the earlier progress down with it. An
    /// entry for the same node and file under a different identity can never
    /// be resumed and is dropped.
    fn load(&mut self, key: &FullDigestKey) -> Option<FullDigestCheckpoint> {
        self.entries.retain(|entry| {
            entry.key == *key
                || entry.key.node_id != key.node_id
                || entry.key.file_id != key.file_id
        });
        self.entries
            .iter()
            .find(|entry| entry.key == *key)
            .filter(|entry| entry.offset <= key.size)
            .cloned()
    }

    fn save(&mut self, checkpoint: FullDigestCheckpoint) {
        // Two attempts at one identity at once each hold a valid state. Keep
        // the one that has read further.
        if self
            .entries
            .iter()
            .any(|entry| entry.key == checkpoint.key && entry.offset >= checkpoint.offset)
        {
            return;
        }
        self.entries.retain(|entry| {
            entry.key.node_id != checkpoint.key.node_id
                || entry.key.file_id != checkpoint.key.file_id
        });
        if self.entries.len() >= FULL_DIGEST_CHECKPOINT_LIMIT {
            self.entries.remove(0);
        }
        self.entries.push(checkpoint);
    }

    fn clear(&mut self, key: &FullDigestKey) {
        self.entries.retain(|entry| entry.key != *key);
    }
}

static FULL_DIGEST_CHECKPOINTS: std::sync::LazyLock<std::sync::Mutex<FullDigestCheckpoints>> =
    std::sync::LazyLock::new(Default::default);

fn full_digest_checkpoints() -> std::sync::MutexGuard<'static, FullDigestCheckpoints> {
    FULL_DIGEST_CHECKPOINTS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

pub async fn full_source_digest(
    source: &mut tokio::fs::File,
    key: &FullDigestKey,
    progress: &(dyn Fn(u64) + Sync),
    persistence: Option<&source_digest::CheckpointStorage<'_>>,
    checkpoint_bytes: u64,
) -> Result<String, String> {
    let size = key.size;
    if size > u64::MAX / 8 - source_digest::DOMAIN.len() as u64 - 8 - 128 {
        return Err("source exceeds SHA-256 length bound".into());
    }
    let memory = full_digest_checkpoints().load(key);
    let resume = match persistence {
        Some(persistence) => {
            let durable = persistence.load(key).await?;
            match (memory, durable) {
                (Some(memory), Some(durable)) => Some(if memory.offset >= durable.offset {
                    memory
                } else {
                    durable
                }),
                (memory, durable) => memory.or(durable),
            }
        }
        None => memory,
    };
    let (mut digest, mut offset) = match resume {
        Some(checkpoint) => {
            source
                .seek(SeekFrom::Start(checkpoint.offset))
                .await
                .map_err(|e| format!("resuming complete HEVC source digest: {e}"))?;
            tracing::info!(
                target: "plurxd::fragment_index_cluster",
                file_id = key.file_id,
                offset = checkpoint.offset,
                size,
                "resuming a preempted whole-file source attestation"
            );
            progress(checkpoint.offset);
            (checkpoint.digest, checkpoint.offset)
        }
        None => {
            let mut digest = source_digest::Continuation::new();
            digest.update(source_digest::DOMAIN);
            digest.update(&size.to_be_bytes());
            (digest, 0)
        }
    };
    let budget = crate::source_budget::current();
    let mut buffer = vec![0; HASH_CHUNK];
    let mut next_checkpoint = offset.saturating_add(checkpoint_bytes);
    while offset < size {
        if let Err(error) = plurx_core::process::bounded::check_cancellation() {
            // A finite sharing quantum can be smaller than the periodic save
            // interval. Preserve every settled byte at cooperative yield so
            // repeated grants still advance instead of rereading one prefix.
            let checkpoint = FullDigestCheckpoint {
                key: key.clone(),
                offset,
                digest: digest.clone(),
            };
            full_digest_checkpoints().save(checkpoint.clone());
            if let Some(persistence) = persistence {
                if let Err(error) = persistence.save(checkpoint).await {
                    tracing::debug!(target: "plurxd::fragment_index_cluster", file_id=key.file_id,%error,"source hash yield retained only its bounded memory continuation");
                }
            }
            return Err(error.to_string());
        }
        let mut want = (size - offset).min(HASH_CHUNK as u64) as usize;
        if let Some(budget) = &budget {
            want = match budget.allowance(want).await {
                Ok(want) => want,
                Err(error) => {
                    let checkpoint = FullDigestCheckpoint {
                        key: key.clone(),
                        offset,
                        digest: digest.clone(),
                    };
                    full_digest_checkpoints().save(checkpoint.clone());
                    if let Some(persistence) = persistence {
                        if let Err(error) = persistence.save(checkpoint).await {
                            tracing::debug!(target: "plurxd::fragment_index_cluster", file_id=key.file_id,%error,"interrupted byte service retained bounded memory hash continuation");
                        }
                    }
                    return Err(error);
                }
            };
        }
        let read = match source.read(&mut buffer[..want]).await {
            Ok(0) => {
                full_digest_checkpoints().clear(key);
                return Err("source ended before full attestation".into());
            }
            Ok(read) => read,
            // The bytes already hashed are still the bytes of this identity,
            // and the next attempt re-checks the identity before using them.
            // A transient NFS error must not throw away tens of gigabytes.
            Err(e) => return Err(format!("hashing complete HEVC source: {e}")),
        };
        digest.update(&buffer[..read]);
        offset += read as u64;
        progress(offset);
        if offset >= next_checkpoint || offset == size {
            let checkpoint = FullDigestCheckpoint {
                key: key.clone(),
                offset,
                digest: digest.clone(),
            };
            full_digest_checkpoints().save(checkpoint.clone());
            if let Some(persistence) = persistence {
                persistence.save(checkpoint).await?;
            }
            next_checkpoint = offset.saturating_add(checkpoint_bytes);
        }
    }
    Ok(hex::encode(digest.finalize()))
}

/// The offset of the in-memory whole-file checkpoint for exactly this object,
/// as the next attempt would load it. plurxd's attestation tests reach the
/// table only through the attempts they preempt.
#[cfg(feature = "test-support")]
pub fn checkpointed_offset_for_test(key: &FullDigestKey) -> Option<u64> {
    full_digest_checkpoints()
        .load(key)
        .map(|checkpoint| checkpoint.offset)
}

pub fn pipeline_digest(
    file: &MediaFile,
    engine_sha256: &str,
    video: plurx_core::transcode::CopyVideoOptions,
) -> String {
    pipeline_digest_for_transform(
        file,
        engine_sha256,
        video,
        output_transform_identity(file, video),
    )
}

fn pipeline_digest_for_transform(
    file: &MediaFile,
    engine_sha256: &str,
    video: plurx_core::transcode::CopyVideoOptions,
    transform: Option<&str>,
) -> String {
    let mut args = plurx_core::transcode::copy_index_pipe_args(file, video);
    if video.dolby_vision_refit().is_none() && video.hdr10plus_generated().is_none() {
        args.push(format!(
            "{{plurx-copy-landing-clock:{}}}",
            plurx_core::segplan::COPY_LANDING_CLOCK_REVISION
        ));
    }
    if matches!(file.video_codec.as_deref(), Some("hevc" | "h265")) {
        args.push(format!(
            "{{plurx-hdr10-index:{}}}",
            plurx_core::fmp4::HDR10_INDEX_METADATA_REVISION
        ));
        args.push(format!(
            "{{plurx-hevc-proof:{}}}",
            plurx_core::hevc_configuration::REVISION
        ));
        if video.retains_hevc_parameter_sets() {
            args.push(format!(
                "{{plurx-hevc-entry-sets:{}}}",
                plurx_core::hevc_configuration::ENTRY_SETS_REVISION
            ));
        }
    }
    if let Some(input) = args
        .windows(2)
        .position(|window| window[0] == "-i")
        .map(|index| index + 1)
    {
        args[input] = "{attested-source-fd}".to_owned();
    }
    // The conversion is a Rust transform after FFmpeg, so it is absent from
    // the executable argv above.  Bind its revision into the same canonical
    // recipe vector before hashing; otherwise a changed converter could reuse
    // old fragment sizes and init metadata under a still-valid engine digest.
    if let (true, Some(transform)) = (video.converts_dolby_vision(), transform) {
        args.push(format!("{{plurx-output-transform:{transform}}}"));
        if let Some(digest) = video.dolby_vision_refit() {
            args.push(format!("{{plurx-dv-refit-digest:{}}}", hex::encode(digest)));
            args.push("{plurx-dv-refit-cadence:1}".into());
        }
    }
    if let Some(digest) = video.hdr10plus_generated() {
        args.push(format!(
            "{{plurx-output-transform:{}}}",
            HDR10PLUS_GENERATED_TRANSFORM_REVISION
        ));
        args.push(format!(
            "{{plurx-hdr10plus-generated:{}}}",
            hex::encode(digest)
        ));
    }
    cluster_fragment_index_pipeline_digest(engine_sha256, &args)
        .expect("the engine probe always returns a SHA-256 digest")
}

/// Revision of the output-affecting Rust transform behind a converting copy.
///
/// FFmpeg never sees this stage: [`plurxd_base::dvpipe::Converter`] rewrites the
/// muxer's fragments after the child emits them.  The recipe identity must
/// nevertheless move whenever that rewrite changes produced bytes, or a new
/// binary could consume an index built for the previous transform.  Keep the
/// token scoped to converting copies so ordinary stripped and preserved
/// artifacts retain their existing identities.
const DV_CONVERSION_TRANSFORM_REVISION: &str = "dv-p7-to-p81-rpu-v1";

const DV_REFIT_TRANSFORM_REVISION: &str = "dv-p7-to-p81-rpu-v4";

/// The post-muxer transform that writes generated HDR10+ into a stripped
/// copy's samples. Bound into the identity with the scan's digest.
pub const HDR10PLUS_GENERATED_TRANSFORM_REVISION: &str = "hdr10plus-generated-sei-v1";

pub fn output_transform_identity(
    file: &MediaFile,
    video: plurx_core::transcode::CopyVideoOptions,
) -> Option<&'static str> {
    (video.converts_dolby_vision() && file.hdr.as_deref() == Some("dolby_vision")).then_some(
        if video.dolby_vision_refit().is_some() {
            DV_REFIT_TRANSFORM_REVISION
        } else {
            DV_CONVERSION_TRANSFORM_REVISION
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    // `sampled_file` and `filler` are copies of the fixtures plurxd's
    // `fragment_index_cluster` tests still use for its fence-bound suites.
    fn sampled_file(path: std::path::PathBuf) -> MediaFile {
        let metadata = std::fs::metadata(&path).expect("sample metadata");
        let mtime = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs().min(i64::MAX as u64) as i64)
            .unwrap_or(0);
        MediaFile {
            audio_equivalence: Vec::new(),
            downloaded_subtitles: Vec::new(),
            id: 41,
            item_id: 7,
            path,
            size: metadata.len() as i64,
            mtime,
            duration_ms: Some(1_000),
            container: Some("mkv".to_owned()),
            video_codec: Some("hevc".to_owned()),
            video_codec_tag: None,
            field_order: None,
            video_profile: Some("Main 10".to_owned()),
            width: Some(3840),
            height: Some(2160),
            bit_depth: Some(10),
            hdr: None,
            hdr_format: None,
            max_cll: None,
            max_fall: None,
            mastering_max_luminance: None,
            luminance_source: None,
            hdr10plus_authored: None,
            dolby_vision: plurx_core::domain::DolbyVisionFacts::default(),
            bitrate: None,
            audio_streams: vec![],
            subtitle_streams: vec![],
            scanned_at: 1,
            audio_offset_ms: 0,
            probed: true,
        }
    }

    /// Deterministic filler, so a flipped byte is the only difference between
    /// two files and not an artifact of how they were written.
    fn filler(size: usize) -> Vec<u8> {
        (0..size)
            .map(|index| (index.wrapping_mul(2_654_435_761) >> 13) as u8)
            .collect()
    }

    async fn digest_of(path: &Path) -> String {
        let mut source = tokio::fs::File::open(path).await.expect("open sample");
        let size = source.metadata().await.expect("stat sample").len();
        sampled_source_digest(&mut source, size, path, &|_| {})
            .await
            .expect("sampled digest")
    }

    /// The shared key is portable across host paths, exact across all three
    /// Dolby Vision recipes, and includes the Rust transform revision that is
    /// deliberately absent from FFmpeg's executable argv.
    #[test]
    fn pipeline_digest_is_portable_and_exact_for_dolby_vision_recipes() {
        let dir = tempfile::tempdir().expect("source dir");
        let path = dir.path().join("movie.mkv");
        std::fs::write(&path, b"source").expect("source");
        let mut file = sampled_file(path);
        file.hdr = Some("dolby_vision".to_owned());
        file.hdr_format = Some("Dolby Vision · Profile 7 (HDR10-compatible)".to_owned());
        file.dolby_vision.profile = Some(7);
        file.dolby_vision.level = Some(6);
        file.dolby_vision.bl_compat_id = Some(1);
        let engine = "a".repeat(64);

        let stripped = plurx_core::transcode::CopyVideoOptions::new(true, false);
        let preserved = plurx_core::transcode::CopyVideoOptions::new(true, true);
        let converted = preserved.with_dolby_vision_conversion(true);
        let keys =
            [stripped, preserved, converted].map(|video| pipeline_digest(&file, &engine, video));
        assert_eq!(
            keys.iter().collect::<std::collections::HashSet<_>>().len(),
            3
        );

        let mut relocated = file.clone();
        relocated.path = PathBuf::from("/a/different/host/mount/movie.mkv");
        assert_eq!(
            pipeline_digest(&file, &engine, converted),
            pipeline_digest(&relocated, &engine, converted),
            "the attested source digest, not a host-local path, supplies source identity"
        );

        let current = pipeline_digest(&file, &engine, converted);
        let next = pipeline_digest_for_transform(
            &file,
            &engine,
            converted,
            Some("dv-p7-to-p81-rpu-next-test-revision"),
        );
        assert_ne!(current, next);
        assert_eq!(
            pipeline_digest(&file, &engine, preserved),
            pipeline_digest_for_transform(
                &file,
                &engine,
                preserved,
                Some("dv-p7-to-p81-rpu-next-test-revision")
            ),
            "an unrelated conversion revision must not invalidate ordinary artifacts"
        );
    }

    #[test]
    fn sampled_extents_layout() {
        assert!(
            sampled_extents(0).is_empty(),
            "an empty file has no extents"
        );

        // At the limit the whole file is one extent; a single byte more and
        // the file is sampled.
        assert_eq!(
            sampled_extents(SAMPLE_WHOLE_FILE_LIMIT),
            vec![(0, SAMPLE_WHOLE_FILE_LIMIT)]
        );
        let size = SAMPLE_WHOLE_FILE_LIMIT + 1;
        let extents = sampled_extents(size);
        assert_eq!(extents.len() as u64, SAMPLE_EXTENTS);

        // A realistic file, where the interior offsets are far apart enough
        // for alignment to be visible.
        let size = 43_u64 * 1024 * 1024 * 1024;
        let extents = sampled_extents(size);
        assert_eq!(extents.len() as u64, SAMPLE_EXTENTS);
        assert_eq!(extents[0], (0, SAMPLE_EXTENT_BYTES), "the head is at zero");
        assert_eq!(
            extents[extents.len() - 1],
            (size - SAMPLE_EXTENT_BYTES, SAMPLE_EXTENT_BYTES),
            "the tail ends exactly at the end of the file"
        );
        let mut previous = None;
        for (index, (offset, len)) in extents.iter().copied().enumerate() {
            assert_eq!(len, SAMPLE_EXTENT_BYTES, "extent {index} is a full width");
            assert!(offset + len <= size, "extent {index} runs past the file");
            if index + 1 < extents.len() {
                assert_eq!(
                    offset % SAMPLE_ALIGN,
                    0,
                    "interior extent {index} is aligned"
                );
            }
            if let Some(previous) = previous {
                assert!(
                    offset >= previous + SAMPLE_EXTENT_BYTES,
                    "extent {index} overlaps its predecessor"
                );
            }
            previous = Some(offset);
        }
        // The whole point of the fixed count: a file three orders of
        // magnitude larger costs the same read.
        let total: u64 = extents.iter().map(|(_, len)| len).sum();
        assert_eq!(total, SAMPLE_WHOLE_FILE_LIMIT);
        assert_eq!(attestation_read_bytes(size), SAMPLE_WHOLE_FILE_LIMIT);
        assert_eq!(attestation_read_bytes(0), 0);
        assert_eq!(attestation_read_bytes(4_096), 4_096);
        assert_eq!(
            attestation_read_bytes(SAMPLE_WHOLE_FILE_LIMIT),
            SAMPLE_WHOLE_FILE_LIMIT
        );

        // Exhaustive over the awkward band, where `step` is closest to one
        // extent width and a rounded-down offset is most likely to collide
        // with its predecessor.
        for size in (SAMPLE_WHOLE_FILE_LIMIT + 1)..(SAMPLE_WHOLE_FILE_LIMIT + 8_192) {
            let extents = sampled_extents(size);
            assert_eq!(extents.len() as u64, SAMPLE_EXTENTS, "size {size}");
            for pair in extents.windows(2) {
                assert!(
                    pair[1].0 >= pair[0].0 + pair[0].1,
                    "size {size}: {:?} overlaps {:?}",
                    pair[1],
                    pair[0]
                );
            }
            let (offset, len) = extents[extents.len() - 1];
            assert_eq!(offset + len, size, "size {size}: the tail must end at EOF");
        }
        // And at the far end, where the arithmetic is widest.
        for size in [u64::MAX, u64::MAX - 1, 1 << 47, (1 << 47) + 4_097] {
            let extents = sampled_extents(size);
            assert_eq!(extents.len() as u64, SAMPLE_EXTENTS, "size {size}");
            assert!(extents
                .windows(2)
                .all(|pair| pair[1].0 >= pair[0].0 + pair[0].1));
            let (offset, len) = extents[extents.len() - 1];
            assert_eq!(offset + len, size, "size {size}");
        }
    }

    #[tokio::test]
    async fn sampled_digest_is_domain_separated() {
        let dir = tempfile::tempdir().expect("sample dir");
        let path = dir.path().join("sampled.bin");
        let size = 70 * 1024 * 1024;
        let bytes = filler(size);
        tokio::fs::write(&path, &bytes).await.expect("write sample");

        let sampled = digest_of(&path).await;
        assert_eq!(sampled.len(), 64, "the digest stays a sha256 by shape");
        assert!(sampled.chars().all(|c| c.is_ascii_hexdigit()));

        let whole = hex::encode(Sha256::digest(&bytes));
        assert_ne!(
            sampled, whole,
            "a sampled digest must never collide with a whole-file one"
        );

        // Nor with a bare hash of the same bytes in the same order: the
        // layout preamble is what separates them.
        let mut concatenated = Sha256::new();
        for (offset, len) in sampled_extents(size as u64) {
            let start = offset as usize;
            concatenated.update(&bytes[start..start + len as usize]);
        }
        assert_ne!(sampled, hex::encode(concatenated.finalize()));
    }

    #[tokio::test]
    async fn sampled_digest_sees_a_flip_in_any_extent() {
        let dir = tempfile::tempdir().expect("sample dir");
        let path = dir.path().join("flip.bin");
        let size = 70 * 1024 * 1024;
        let bytes = filler(size);
        tokio::fs::write(&path, &bytes).await.expect("write sample");
        let baseline = digest_of(&path).await;

        let extents = sampled_extents(size as u64);
        let interior = extents[extents.len() / 2].0 as usize;
        for (label, at) in [
            ("head", 0_usize),
            ("interior", interior + 7),
            ("tail", size - 1),
        ] {
            let mut flipped = bytes.clone();
            flipped[at] ^= 0x01;
            tokio::fs::write(&path, &flipped).await.expect("write flip");
            assert_ne!(
                digest_of(&path).await,
                baseline,
                "a flip in the {label} extent must change the digest"
            );
        }

        // The accepted trade, pinned so nobody "fixes" it by accident: a
        // change strictly between two sampled extents is not seen by the
        // digest. `object_version` is what actually guards this file, and it
        // moves on any write.
        let covered = extents
            .iter()
            .map(|(offset, len)| (*offset as usize, (offset + len) as usize))
            .collect::<Vec<_>>();
        let gap = covered
            .windows(2)
            .find_map(|pair| (pair[1].0 > pair[0].1 + 1).then(|| pair[0].1 + 1))
            .expect("a sampled 70 MiB file has gaps between its extents");
        let mut untouched = bytes.clone();
        untouched[gap] ^= 0x01;
        tokio::fs::write(&path, &untouched)
            .await
            .expect("write gap");
        assert_eq!(
            digest_of(&path).await,
            baseline,
            "a flip between extents is deliberately invisible to the digest"
        );
    }

    #[tokio::test]
    async fn sampled_digest_sees_growth() {
        let dir = tempfile::tempdir().expect("sample dir");
        let path = dir.path().join("grow.bin");
        let size = 70 * 1024 * 1024;
        let bytes = filler(size);
        tokio::fs::write(&path, &bytes).await.expect("write sample");
        let baseline = digest_of(&path).await;

        let mut grown = bytes.clone();
        grown.push(0x5a);
        tokio::fs::write(&path, &grown).await.expect("write grown");
        assert_ne!(
            digest_of(&path).await,
            baseline,
            "size is in the preamble, so a file that grew changes digest"
        );
    }

    #[tokio::test]
    async fn a_short_source_is_an_error_and_never_a_shorter_digest() {
        // The guard this covers is the one inside the digest: asked to cover
        // a size the file does not have, it must refuse rather than record a
        // digest over fewer bytes than it claims. Reached directly, because
        // `attest_source`'s own identity checks would refuse a truncated file
        // long before the read — which is right, and is why they cannot be
        // the coverage for this.
        let dir = tempfile::tempdir().expect("sample dir");
        let path = dir.path().join("short.bin");
        let real = 4 * 1024 * 1024;
        tokio::fs::write(&path, filler(real))
            .await
            .expect("write sample");
        let mut source = tokio::fs::File::open(&path).await.expect("open short");
        let claimed = 70 * 1024 * 1024;
        let error = sampled_source_digest(&mut source, claimed, &path, &|_| {})
            .await
            .expect_err("a source shorter than its claimed size cannot be digested");
        assert_eq!(error, "source ended before its attested size");
    }

    #[test]
    fn the_checkpoint_table_is_bounded_and_keeps_one_entry_per_file() {
        let key = |file_id: i64, version: &str| FullDigestKey {
            node_id: "bound-node".to_owned(),
            file_id,
            object_version: version.to_owned(),
            size: 100,
        };
        let checkpoint = |key: FullDigestKey, offset: u64| FullDigestCheckpoint {
            key,
            offset,
            digest: source_digest::Continuation::new(),
        };
        let mut table = FullDigestCheckpoints::default();
        table.save(checkpoint(key(1, "v1"), 10));
        table.save(checkpoint(key(1, "v1"), 20));
        assert_eq!(
            table.entries.len(),
            1,
            "a later save replaces the earlier one"
        );
        assert_eq!(
            table.load(&key(1, "v1")).map(|entry| entry.offset),
            Some(20)
        );
        table.save(checkpoint(key(1, "v1"), 15));
        assert_eq!(
            table.load(&key(1, "v1")).map(|entry| entry.offset),
            Some(20),
            "a slower concurrent attempt does not undo the faster one's progress"
        );

        table.save(checkpoint(key(1, "v2"), 5));
        assert_eq!(table.entries.len(), 1, "one file has one current identity");
        assert!(table.load(&key(1, "v1")).is_none());

        for file_id in 2..=(FULL_DIGEST_CHECKPOINT_LIMIT as i64 + 1) {
            table.save(checkpoint(key(file_id, "v1"), 1));
        }
        assert_eq!(table.entries.len(), FULL_DIGEST_CHECKPOINT_LIMIT);
        assert!(
            table.load(&key(1, "v2")).is_none(),
            "the oldest entry is the one evicted"
        );
    }

    #[test]
    fn the_written_entry_sets_rekey_only_copies_that_keep_their_sets() {
        let dir = tempfile::tempdir().expect("source directory");
        let path = dir.path().join("movie.mkv");
        std::fs::write(&path, b"source").expect("source");
        let file = sampled_file(path);
        let engine = "a".repeat(64);
        for retain in [false, true] {
            let video = plurx_core::transcode::CopyVideoOptions::new(true, false)
                .with_parameter_set_retention(retain);
            let mut unmarked = plurx_core::transcode::copy_index_pipe_args(&file, video);
            unmarked.extend([
                format!(
                    "{{plurx-copy-landing-clock:{}}}",
                    plurx_core::segplan::COPY_LANDING_CLOCK_REVISION
                ),
                format!(
                    "{{plurx-hdr10-index:{}}}",
                    plurx_core::fmp4::HDR10_INDEX_METADATA_REVISION
                ),
                format!(
                    "{{plurx-hevc-proof:{}}}",
                    plurx_core::hevc_configuration::REVISION
                ),
            ]);
            let input = unmarked
                .windows(2)
                .position(|pair| pair[0] == "-i")
                .expect("input")
                + 1;
            unmarked[input] = "{attested-source-fd}".into();
            let unmarked = cluster_fragment_index_pipeline_digest(&engine, &unmarked)
                .expect("unmarked digest");
            assert_eq!(pipeline_digest(&file, &engine, video) != unmarked, retain);
        }
    }

    #[test]
    fn hdr10_metadata_revision_invalidates_shared_copy_indexes() {
        let dir = tempfile::tempdir().expect("valid HDR fixture");
        let path = dir.path().join("movie.mkv");
        std::fs::write(&path, b"source").expect("valid HDR fixture");
        let file = sampled_file(path);
        let video = plurx_core::transcode::CopyVideoOptions::new(true, false);
        let engine = "a".repeat(64);
        let mut old_args = plurx_core::transcode::copy_index_pipe_args(&file, video);
        old_args.push(format!(
            "{{plurx-hevc-proof:{}}}",
            plurx_core::hevc_configuration::REVISION
        ));
        if let Some(input) = old_args
            .windows(2)
            .position(|w| w[0] == "-i")
            .map(|i| i + 1)
        {
            old_args[input] = "{attested-source-fd}".into();
        }
        let old =
            cluster_fragment_index_pipeline_digest(&engine, &old_args).expect("valid HDR fixture");
        assert_ne!(pipeline_digest(&file, &engine, video), old);
    }
}
