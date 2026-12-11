//! Content-addressed fragment-index blobs, source attestation, and peer hydration.

use std::collections::HashMap;
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::time::Duration;

use plurx_core::domain::MediaFile;
use plurx_core::error::StoreError;
use plurx_core::segplan::FragmentIndex;
use plurx_core::store::{
    cluster_fragment_index_blob_sha256, cluster_fragment_index_pipeline_digest,
    decode_cluster_fragment_index_blob, ClusterFragmentIndexArtifact, ClusterFragmentIndexLocation,
    FragmentIndexSourceObservation, Store, MAX_CLUSTER_FRAGMENT_INDEX_BLOB_BYTES,
};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncSeekExt};

use futures_util::StreamExt;

use plurxd_base::{admitted_work, store_result};
use plurxd_cluster::cluster::{
    calls::{race_holders, PeerAuthMode, PeerTransport},
    Directory, Purpose,
};

mod source_digest;

/// The durable claim operations needed to retain and reference a source checkpoint.
#[async_trait::async_trait]
pub(crate) trait CheckpointLease: Sync {
    async fn checkpoint(&self, checkpoint: serde_json::Value) -> Result<bool, StoreError>;
    async fn live(&self) -> bool;
    async fn source_checkpoint_artifacts(&self, node_id: &str) -> Result<Vec<String>, StoreError>;
}

pub(crate) const PEER_PATH_PREFIX: &str = "/internal/media/fragment-index/";
const PEER_DEADLINE: Duration = plurx_core::cluster::timing::holders::FRAGMENT_INDEX_PEER_DEADLINE;
const HASH_CHUNK: usize = 256 * 1024;
/// How far a whole-file digest reads between checkpoints a later attempt may
/// resume from. At the ~105 MB/s a NAS mount gives, that is under a second of
/// rereading after a preemption.
#[cfg(not(test))]
const FULL_DIGEST_CHECKPOINT_BYTES: u64 = 64 * 1024 * 1024;
#[cfg(test)]
const FULL_DIGEST_CHECKPOINT_BYTES: u64 = 4 * 1024 * 1024;
/// Only a handful of HEVC sources are ever part-way through attestation on one
/// node, so this bound is never reached in practice; it keeps the table from
/// growing without limit if sources keep changing under their attempts.
const FULL_DIGEST_CHECKPOINT_LIMIT: usize = 16;

/// One sampled extent. A megabyte is long enough that the seek in front of it
/// is amortised on a NAS rather than dominating the read.
pub(crate) const SAMPLE_EXTENT_BYTES: u64 = 1 << 20;
/// How many extents a sampled digest covers: head, tail, and 62 interior.
pub(crate) const SAMPLE_EXTENTS: u64 = 64;
/// At or below this size the whole file is read, because sampling a file
/// smaller than the sample buys nothing.
pub(crate) const SAMPLE_WHOLE_FILE_LIMIT: u64 = SAMPLE_EXTENTS * SAMPLE_EXTENT_BYTES;
/// Interior offsets land on filesystem block boundaries; NFS and SMB both
/// prefer it. The tail is exact and unaligned on purpose.
const SAMPLE_ALIGN: u64 = 4096;
/// Domain separation inside the digest. A sampled digest can never equal a
/// whole-file SHA-256 of the same bytes, nor a sampled digest taken under a
/// different layout.
const SAMPLE_DOMAIN: &[u8] = b"plurx/source-attestation/sampled-v1\0";

/// The attestation regime, stamped onto every `object_version` this build
/// records and compares.
///
/// This is what actually makes a layout change migrate. A memo is matched by
/// `object_version` alone — the table has no column saying how its digest was
/// computed — so without this prefix, changing [`SAMPLE_DOMAIN`] would rehash
/// nothing on any node that already holds an observation, and two nodes could
/// hold different digests for the same file indefinitely. Different digests
/// mean different `cluster_fragment_index_key`s, which means the same file
/// gets built and stored twice and neither node can hydrate the other's
/// artifact. `object_version` never changes on a stable library, so nothing
/// would ever heal it.
///
/// Prefixing instead makes every pre-existing memo miss exactly once. The
/// node re-attests — two seconds now, rather than the forty-three minutes
/// that made this change necessary — and the upsert replaces the row. Move
/// this token whenever [`SAMPLE_DOMAIN`] or the extent layout moves.
#[cfg(any(windows, test))]
const ATTESTATION_REGIME: &str = "s1";

/// The byte ranges a sampled digest covers, ascending, as `(offset, len)`.
///
/// The head extent is at zero and the tail extent ends exactly at `size`,
/// because truncation and appending both show up precisely there. Interior
/// offsets are spread evenly and then rounded down to a block boundary; the
/// step is at least one extent wide, so rounding cannot make two extents
/// overlap or reorder.
pub(crate) fn sampled_extents(size: u64) -> Vec<(u64, u64)> {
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
pub(crate) fn attestation_read_bytes(size: u64) -> u64 {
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
async fn sampled_source_digest(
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

pub(crate) struct AttestedSource {
    pub(crate) handle: std::fs::File,
    pub(crate) observation: FragmentIndexSourceObservation,
}

pub(crate) enum SourceHandle {
    Legacy(std::fs::File),
    #[cfg(unix)]
    #[expect(
        dead_code,
        reason = "The held-source cluster-index handoff is not wired to the finite direct-source lease yet. Preserve the move-only original lease variant; reopening by path cannot replace its native ownership."
    )]
    Retained(plurx_core::adaptive_resources::runtime::RetainedSourceLease),
}

impl Deref for SourceHandle {
    type Target = std::fs::File;

    fn deref(&self) -> &Self::Target {
        match self {
            Self::Legacy(file) => file,
            #[cfg(unix)]
            Self::Retained(lease) => lease.file(),
        }
    }
}

impl From<std::fs::File> for SourceHandle {
    fn from(file: std::fs::File) -> Self {
        Self::Legacy(file)
    }
}

impl AsRef<std::fs::File> for SourceHandle {
    fn as_ref(&self) -> &std::fs::File {
        self
    }
}

impl Read for SourceHandle {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let mut file = self.as_ref();
        Read::read(&mut file, buffer)
    }
}

impl Seek for SourceHandle {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        let mut file = self.as_ref();
        Seek::seek(&mut file, position)
    }
}

impl Read for &SourceHandle {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let mut file = (**self).as_ref();
        Read::read(&mut file, buffer)
    }
}

impl Seek for &SourceHandle {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        let mut file = (**self).as_ref();
        Seek::seek(&mut file, position)
    }
}

pub(crate) struct SourceFence {
    pub(crate) handle: SourceHandle,
    object_version: String,
}

impl SourceFence {
    #[cfg(unix)]
    #[expect(
        dead_code,
        reason = "The cluster-index reader still enters through legacy source fences; the retained-source handoff is not connected. Preserve its exact original-lease identity guard rather than substitute a path reopen."
    )]
    pub(crate) fn from_retained(
        lease: plurx_core::adaptive_resources::runtime::RetainedSourceLease,
        expected_object_version: &str,
    ) -> Result<Self, String> {
        let metadata = lease
            .file()
            .metadata()
            .map_err(|error| format!("stating retained source descriptor: {error}"))?;
        let object_version =
            plurx_core::source_identity::SourceIdentity::from_metadata(&metadata).render_s1();
        if object_version != expected_object_version {
            return Err("retained source changed after cluster index resolution".to_owned());
        }
        Ok(Self {
            handle: SourceHandle::Retained(lease),
            object_version,
        })
    }

    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "Current finite/adaptive consumers are Linux-only; preserve this requested-capacity projection and portable metadata API for other platform callers."
        )
    )]
    pub(crate) fn requested_heap_bytes(&self) -> usize {
        self.object_version.capacity()
    }

    /// Preserve an existing descriptor capability when a probe has no separate
    /// attestation argument. Parent callers still enforce their original key.
    pub(crate) fn clone_current_held(source: &std::fs::File) -> Result<Self, String> {
        #[cfg(unix)]
        let version = object_version(
            &plurx_core::media_io::fstat(source)
                .map_err(|error| format!("checking held source: {error}"))?,
        )?;
        #[cfg(windows)]
        let version = windows_object_version(source)?;
        Self::clone_held(source, &version)
    }

    /// Duplicate a held descriptor for the daemon-owned AVIO bridge. The
    /// bridge uses positioned reads, so no shared seek cursor is advanced.
    pub(crate) fn clone_held(
        source: &std::fs::File,
        expected_version: &str,
    ) -> Result<Self, String> {
        let handle = source
            .try_clone()
            .map_err(|error| format!("duplicating held source: {error}"))?;
        #[cfg(unix)]
        let version = object_version(
            &plurx_core::media_io::fstat(&handle)
                .map_err(|error| format!("checking held source: {error}"))?,
        )?;
        #[cfg(windows)]
        let version = windows_object_version(&handle)?;
        if version != local_object_version(expected_version) {
            return Err("held source identity changed before AVIO input".into());
        }
        Ok(Self {
            handle: SourceHandle::Legacy(handle),
            object_version: version,
        })
    }

    pub(crate) fn object_version(&self) -> &str {
        &self.object_version
    }

    /// A second demuxer needs an independent file description: on macOS,
    /// opening /dev/fd/N duplicates its seek offset, unlike Linux procfs.
    /// Reopen by name only after checking the complete held object identity.
    pub(crate) async fn reopen(&self, file: &MediaFile) -> Result<Self, String> {
        match &self.handle {
            SourceHandle::Legacy(_) => open_source_fence(file, Some(&self.object_version)).await,
            #[cfg(unix)]
            SourceHandle::Retained(_) => Err(
                "retained source requires a predeclared independent finite source copy".to_owned(),
            ),
        }
    }

    /// [`Self::reopen`], saying whether its failure can pass.
    pub(crate) async fn reopen_classified(
        &self,
        file: &MediaFile,
    ) -> Result<Self, SourceFenceError> {
        open_source_fence_classified(file, Some(&self.object_version)).await
    }

    /// Whether the held source is still the object this fence attested.
    /// See [`Self::drift`].
    pub(crate) async fn unchanged(&self) -> bool {
        self.drift().await.is_none()
    }

    /// What moved under this fence, in the operator's terms, or `None` if
    /// nothing did.
    ///
    /// `unchanged` returning a bare `false` was not enough to act on. It is
    /// the answer to three different situations — the source really was
    /// rewritten, the source's inode metadata moved without its bytes changing
    /// (a second link, or a name unlinked), or the `fstat` itself failed — and
    /// they need opposite responses. The failure it produces says "source
    /// changed before fragment publication", which is a confident sentence
    /// about a thing that may not have happened, and there was no way from
    /// outside to tell which case a refusal came from.
    ///
    /// Naming the component makes the refusal a diagnosis. Sizes and times
    /// come from the same `fstat` the object version is built from, so this
    /// adds no syscall to the hot path beyond the one already there.
    ///
    /// That `fstat` revalidates against the media server on NFS, so it runs
    /// on the bounded media pool (`media_io::blocking`): a hung mount parks
    /// one of its 64 threads and only this caller waits. Once the slot is
    /// held, the descriptor is duplicated for the call (`dup` is local to the
    /// kernel and never reaches the server) so the fence itself stays with
    /// the caller, and a queued check holds no extra descriptor.
    pub(crate) async fn drift(&self) -> Option<String> {
        let slot = plurx_core::media_io::slot().await;
        let handle = match self.handle.try_clone() {
            Ok(handle) => handle,
            Err(error) => {
                return Some(format!(
                    "the source descriptor could not be duplicated: {error}"
                ));
            }
        };
        let current = slot
            .run(move || current_object_version(&handle))
            .await
            .unwrap_or_else(|error| Err(format!("the source check did not run: {error}")));
        self.compare(current)
    }

    /// [`Self::unchanged`] for code that cannot await.
    pub(crate) fn unchanged_in_place(&self) -> bool {
        self.drift_in_place().is_none()
    }

    /// [`Self::drift`] for code that cannot await: synchronous decision code
    /// and work already on the blocking pool. On a runtime worker the `fstat`
    /// runs through `media_io::in_place`, which hands the worker's scheduler
    /// to another thread while the call is parked, but holds a thread outside
    /// the media pool's bound. Use [`Self::drift`] wherever the caller can
    /// await.
    pub(crate) fn drift_in_place(&self) -> Option<String> {
        let handle = &self.handle;
        self.compare(plurx_core::media_io::in_place(|| {
            current_object_version(handle)
        }))
    }

    fn compare(&self, current: Result<String, String>) -> Option<String> {
        let current = match current {
            Ok(version) => version,
            Err(error) => return Some(error),
        };
        if current == self.object_version {
            return None;
        }
        Some(describe_object_version_drift(
            &self.object_version,
            &current,
        ))
    }
}

/// The awaitable source checks for a fence that may not be held, so
/// Close the worker's final parent descriptor before publishing a settlement.
/// Child and pipe joins have already completed; returned evidence is data only.
pub(crate) fn close_source_before_settlement(
    source: crate::fragment_index_cluster::SourceFence,
    record: impl FnOnce(bool),
) {
    #[cfg(all(test, unix))]
    let fd = {
        use std::os::fd::AsRawFd;
        source.handle.as_raw_fd()
    };
    drop(source);
    #[cfg(all(test, unix))]
    let closed = unsafe { libc::fcntl(fd, libc::F_GETFD) } == -1;
    #[cfg(not(all(test, unix)))]
    let closed = true;
    record(closed);
}

/// `Option` call sites read like the `is_some_and`/`is_none_or` they replace
/// while still awaiting [`SourceFence::unchanged`] on the media pool.
pub(crate) trait HeldSource {
    /// Held, and still the attested object.
    async fn held_unchanged(self) -> bool;
    /// Not held, or no longer the attested object.
    async fn missing_or_changed(self) -> bool;
    /// Held, and no longer the attested object.
    async fn held_and_changed(self) -> bool;
    /// Held, unchanged, and attested at exactly `version`.
    async fn held_unchanged_as(self, version: &str) -> bool;
    /// What moved under a held fence; `None` when nothing did or none is held.
    async fn held_drift(self) -> Option<String>;
}

impl HeldSource for Option<&SourceFence> {
    async fn held_unchanged(self) -> bool {
        match self {
            Some(source) => source.unchanged().await,
            None => false,
        }
    }

    async fn missing_or_changed(self) -> bool {
        !self.held_unchanged().await
    }

    async fn held_and_changed(self) -> bool {
        match self {
            Some(source) => !source.unchanged().await,
            None => false,
        }
    }

    async fn held_unchanged_as(self, version: &str) -> bool {
        match self {
            Some(source) => source.object_version() == version && source.unchanged().await,
            None => false,
        }
    }

    async fn held_drift(self) -> Option<String> {
        match self {
            Some(source) => source.drift().await,
            None => None,
        }
    }
}

/// The object version of a held descriptor, for [`SourceFence::drift`]. It
/// makes the media call directly; callers put it on the media pool or run it
/// in place.
fn current_object_version(handle: &std::fs::File) -> Result<String, String> {
    #[cfg(unix)]
    {
        // A fence whose own descriptor cannot be stated is not evidence that
        // the source changed. It is refused just the same, because publishing
        // against a source nothing can vouch for is worse, but it is refused
        // under its own name.
        let metadata = handle
            .metadata()
            .map_err(|error| format!("the source descriptor could not be stated: {error}"))?;
        object_version(&metadata)
            .map_err(|error| format!("the source identity could not be read: {error}"))
    }
    #[cfg(windows)]
    {
        windows_object_version(handle)
            .map_err(|error| format!("the source identity could not be read: {error}"))
    }
}

/// The difference between two object versions, field by field.
///
/// Written out rather than printing both strings because the fields are what
/// carry the meaning: `size` moving means the bytes changed, `mtime` moving
/// means they were written, `ctime` moving *alone* means only the inode's
/// metadata moved — a permission change, or a link added or removed — which is
/// a source that did not change at all. An operator reading "ctime" and
/// nothing else knows to look for whatever is relinking the file rather than
/// for whatever is rewriting it.
fn describe_object_version_drift(before: &str, after: &str) -> String {
    const FIELDS: [&str; 8] = [
        "regime",
        "dev",
        "ino",
        "size",
        "mtime",
        "mtime_nsec",
        "ctime",
        "ctime_nsec",
    ];
    let before_parts: Vec<&str> = before.split(':').collect();
    let after_parts: Vec<&str> = after.split(':').collect();
    if before_parts.len() != after_parts.len() {
        return format!("source identity is a different shape: {before} became {after}");
    }
    let moved: Vec<String> = before_parts
        .iter()
        .zip(after_parts.iter())
        .enumerate()
        .filter(|(_, (was, now))| was != now)
        .map(|(index, (was, now))| {
            let field = FIELDS.get(index).copied().unwrap_or("field");
            format!("{field} {was} -> {now}")
        })
        .collect();
    if moved.is_empty() {
        // Unreachable for two strings that compared unequal, and stated rather
        // than unwrapped so a future field-count change cannot turn into a
        // silent "nothing moved" on a refusal.
        return format!("source identity differs but no field does: {before} vs {after}");
    }
    moved.join(", ")
}

/// Why a source fence could not be opened.
///
/// A fence answers two different questions, and their failures mean opposite
/// things. Whether the object is still the one admitted: a size, mtime,
/// object-version or length mismatch, a missing file, or a link where a file
/// was named are all proof it is not, and no retry can change that. Whether
/// it could be read just now: a failed open, stat or blocking task says
/// nothing about the object, and the next attempt may succeed.
#[derive(Debug)]
pub(crate) enum SourceFenceError {
    /// The object is not the one admitted, or is gone.
    Changed(String),
    /// The object could not be read this time.
    Unreachable(String),
}
impl SourceFenceError {
    pub(crate) fn is_transient(&self) -> bool {
        matches!(self, Self::Unreachable(_))
    }
    fn from_open(context: String, error: &std::io::Error) -> Self {
        #[cfg(unix)]
        let link = error.raw_os_error() == Some(libc::ELOOP);
        #[cfg(not(unix))]
        let link = false;
        if error.kind() == std::io::ErrorKind::NotFound || link {
            Self::Changed(context)
        } else {
            Self::Unreachable(context)
        }
    }
}
/// The I/O error the next fence open of a path meets, for a test that needs
/// an object the fence cannot read just now. A mode change cannot stand in:
/// it moves the file's ctime, and a privileged test runner reads through it.
#[cfg(test)]
static OPEN_FAULTS: std::sync::Mutex<Vec<(PathBuf, i32)>> = std::sync::Mutex::new(Vec::new());
#[cfg(test)]
pub(crate) struct OpenFaultForTest(PathBuf);
#[cfg(test)]
impl OpenFaultForTest {
    /// Every fence open of `path` fails with OS error `errno` until dropped.
    pub(crate) fn new(path: &Path, errno: i32) -> Self {
        OPEN_FAULTS
            .lock()
            .expect("open faults")
            .push((path.to_path_buf(), errno));
        Self(path.to_path_buf())
    }
}
#[cfg(test)]
impl Drop for OpenFaultForTest {
    fn drop(&mut self) {
        OPEN_FAULTS
            .lock()
            .expect("open faults")
            .retain(|(path, _)| path != &self.0);
    }
}
/// A fence open's own result, or the fault a test injected for its path.
fn opened<T>(path: &Path, result: std::io::Result<T>) -> std::io::Result<T> {
    #[cfg(test)]
    if let Some((_, errno)) = OPEN_FAULTS
        .lock()
        .expect("open faults")
        .iter()
        .find(|(faulted, _)| faulted == path)
    {
        return Err(std::io::Error::from_raw_os_error(*errno));
    }
    #[cfg(not(test))]
    let _ = path;
    result
}

impl std::fmt::Display for SourceFenceError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Changed(reason) | Self::Unreachable(reason) => formatter.write_str(reason),
        }
    }
}
impl From<SourceFenceError> for String {
    fn from(error: SourceFenceError) -> Self {
        error.to_string()
    }
}

pub(crate) async fn open_source_fence(
    file: &MediaFile,
    expected_object_version: Option<&str>,
) -> Result<SourceFence, String> {
    open_source_fence_classified(file, expected_object_version)
        .await
        .map_err(String::from)
}

/// [`open_source_fence`], saying whether its failure can pass.
pub(crate) async fn open_source_fence_classified(
    file: &MediaFile,
    expected_object_version: Option<&str>,
) -> Result<SourceFence, SourceFenceError> {
    // Observe the existing legacy open/fstat as one original retained job.
    // Its File AND metadata remain in that job/result carrier if this waiter
    // disappears. Known results disarm only this private observation.
    let mut observation = SourceOpenObservation {
        keeper: plurx_core::process::bounded::original_keeper(),
        native_result_observed: false,
    };
    let path = file.path.clone();
    #[cfg(test)]
    let after_open = PLAYBACK_OPEN_AFTER_OPEN
        .try_with(std::sync::Arc::clone)
        .ok();
    #[cfg(test)]
    let after_metadata = LEGACY_OPEN_AFTER_METADATA
        .try_with(std::sync::Arc::clone)
        .ok();
    // The open and its fstat reach the media server, so the admitted job
    // holds a media I/O slot for them (media_io; A-0A22BF6A).
    let media_slot = plurx_core::media_io::slot().await;
    let native_result = admitted_work::spawn_blocking(move || {
        let _media_slot = media_slot;
        // Unix legacy reopening intentionally follows links. Playback's
        // separate no-follow policy must not replace this existing policy.
        #[cfg(unix)]
        let source = opened(&path, std::fs::File::open(&path)).map_err(|error| {
            SourceFenceError::from_open(format!("opening {}: {error}", path.display()), &error)
        })?;
        #[cfg(windows)]
        let source = opened(
            &path,
            plurx_core::fs_secure::open_read_nofollow_blocking(&path),
        )
        .map_err(|error| {
            SourceFenceError::from_open(format!("opening {}: {error}", path.display()), &error)
        })?;
        #[cfg(test)]
        if let Some(after_open) = after_open {
            after_open(&source);
        }
        let metadata = source.metadata().map_err(|error| {
            #[cfg(unix)]
            let context = format!("fstat {}: {error}", path.display());
            #[cfg(windows)]
            let context = format!("stating {}: {error}", path.display());
            SourceFenceError::Unreachable(context)
        })?;
        #[cfg(test)]
        if let Some(after_metadata) = after_metadata {
            after_metadata(&source, &metadata);
        }
        Ok::<_, SourceFenceError>((source, metadata))
    })
    .await
    .map_err(|error| {
        SourceFenceError::Unreachable(format!("opening source task failed: {error}"))
    })?;
    observation.native_result_observed = true;
    let (source, metadata) = native_result?;
    #[cfg(unix)]
    {
        let object_version = object_version(&metadata).map_err(SourceFenceError::Changed)?;
        if let Some(expected) = expected_object_version {
            scanner_identity_matches(&metadata, file).map_err(SourceFenceError::Changed)?;
            if expected != object_version {
                return Err(SourceFenceError::Changed(
                    "source changed after cluster index resolution".to_owned(),
                ));
            }
        }
        Ok(SourceFence {
            handle: source.into(),
            object_version,
        })
    }
    #[cfg(windows)]
    {
        scanner_identity_matches(&metadata, file).map_err(SourceFenceError::Changed)?;
        let object_version =
            windows_object_version(&source).map_err(SourceFenceError::Unreachable)?;
        if expected_object_version.is_some_and(|expected| expected != object_version) {
            return Err(SourceFenceError::Changed(
                "source changed after cluster index resolution".to_owned(),
            ));
        }
        Ok(SourceFence {
            handle: source.into(),
            object_version,
        })
    }
}

// This observes only whether the original opener returned its native result.
// Its absence is uncertainty, never a no-acquisition or physical-close fact.
struct SourceOpenObservation {
    keeper: Option<std::sync::Arc<dyn plurx_core::process::bounded::OriginalWorkKeeper>>,
    native_result_observed: bool,
}
impl Drop for SourceOpenObservation {
    fn drop(&mut self) {
        if self.native_result_observed {
            return;
        }
        let Some(keeper) = &self.keeper else {
            return;
        };
        keeper.retain_uncertainty(
            plurx_core::process::bounded::OriginalWorkUncertainty::CollectorDropped,
        );
        tracing::debug!("original source opener result unobserved; cleanup remains unknown");
    }
}

#[cfg(test)]
type PlaybackOpenAfterOpen = std::sync::Arc<dyn Fn(&std::fs::File) + Send + Sync>;
#[cfg(test)]
type LegacyOpenAfterMetadata =
    std::sync::Arc<dyn Fn(&std::fs::File, &std::fs::Metadata) + Send + Sync>;
#[cfg(test)]
tokio::task_local! {
    // Per-call fixture gate AFTER the actual native open, inside the SAME
    // blocking job. No production hook/frame field or replacement opener.
    static PLAYBACK_OPEN_AFTER_OPEN: PlaybackOpenAfterOpen;
    // Distinct fixture phase after the SAME worker's actual fstat. It can
    // gate a real returning File/Metadata result, never certify its disposal.
    static LEGACY_OPEN_AFTER_METADATA: LegacyOpenAfterMetadata;
}

/// Source playback always checks the scanner facts and refuses link traversal.
/// The held descriptor, rather than reopening an unchecked pathname, feeds
/// the media process. Local opening policy remains on open_source_fence.
pub(crate) async fn open_source_playback_fence(
    file: &MediaFile,
    expected_object_version: Option<&str>,
) -> Result<SourceFence, String> {
    open_source_playback_fence_classified(file, expected_object_version)
        .await
        .map_err(String::from)
}

/// [`open_source_playback_fence`], saying whether its failure can pass.
pub(crate) async fn open_source_playback_fence_classified(
    file: &MediaFile,
    expected_object_version: Option<&str>,
) -> Result<SourceFence, SourceFenceError> {
    open_source_playback_fence_with_queue_deadline(file, expected_object_version, None).await
}

pub(crate) async fn open_source_playback_fence_with_queue_deadline(
    file: &MediaFile,
    expected_object_version: Option<&str>,
    queue_deadline: Option<tokio::time::Instant>,
) -> Result<SourceFence, SourceFenceError> {
    // Install observation BEFORE the existing job starts. A deadline/Stop can
    // discard its JoinHandle but cannot release the same admitted keeper from
    // its actual queued input, worker, or unclaimed File result.
    let mut observation = SourceOpenObservation {
        keeper: plurx_core::process::bounded::original_keeper(),
        native_result_observed: false,
    };
    let path = file.path.clone();
    #[cfg(test)]
    let after_open = PLAYBACK_OPEN_AFTER_OPEN
        .try_with(std::sync::Arc::clone)
        .ok();
    // The open reaches the media server, so the admitted job holds a media
    // I/O slot for it (media_io; A-0A22BF6A). The slot is taken before the
    // job so a queued open holds no blocking thread.
    let media_slot = match queue_deadline {
        Some(deadline) => {
            match tokio::time::timeout_at(deadline, plurx_core::media_io::slot()).await {
                Ok(slot) => slot,
                Err(_) => {
                    // The queued caller expired before launching the native job.
                    observation.native_result_observed = true;
                    return Err(SourceFenceError::Unreachable(
                        "Source file open queue deadline elapsed".into(),
                    ));
                }
            }
        }
        None => plurx_core::media_io::slot().await,
    };
    let native_result = admitted_work::spawn_blocking(move || {
        let _media_slot = media_slot;
        let source = opened(
            &path,
            plurx_core::fs_secure::open_read_nofollow_blocking(&path),
        )?;
        #[cfg(test)]
        if let Some(after_open) = after_open {
            after_open(&source);
        }
        Ok::<_, std::io::Error>(source)
    })
    .await
    .map_err(|_| SourceFenceError::Unreachable("Source file open task failed".to_owned()))?;
    // Disarm ONLY this lost-result observation. Neither a known native error
    // nor a returned File proves FD closure or clears any prior Unknown.
    observation.native_result_observed = true;
    let source = native_result.map_err(|error| {
        SourceFenceError::from_open(
            "Source file cannot be opened without following links".to_owned(),
            &error,
        )
    })?;
    let metadata = plurx_core::media_io::fstat(&source)
        .map_err(|_| SourceFenceError::Unreachable("Source file cannot be stated".to_owned()))?;
    if !metadata.is_file() || file.size < 0 {
        return Err(SourceFenceError::Changed(
            "Source file is not a bounded regular media object".to_owned(),
        ));
    }
    scanner_identity_matches(&metadata, file).map_err(SourceFenceError::Changed)?;
    #[cfg(unix)]
    let object_version = object_version(&metadata).map_err(SourceFenceError::Changed)?;
    #[cfg(windows)]
    let object_version = windows_object_version(&source).map_err(SourceFenceError::Unreachable)?;
    if expected_object_version.is_some_and(|expected| expected != object_version) {
        return Err(SourceFenceError::Changed(
            "Source file changed after its owned observation".to_owned(),
        ));
    }
    Ok(SourceFence {
        handle: source.into(),
        object_version,
    })
}

pub(crate) fn register_playback_cache(
    budget: &std::sync::Arc<crate::playback_cache::PlaybackCacheBudget>,
    runtime_root: &Path,
    store: std::sync::Arc<dyn Store>,
    node: String,
) {
    budget.register(std::sync::Arc::new(FragmentCacheOwner {
        root: cache_root(runtime_root),
        store,
        node,
    }));
}

struct FragmentCacheOwner {
    root: PathBuf,
    store: std::sync::Arc<dyn Store>,
    node: String,
}

#[async_trait::async_trait]
impl crate::playback_cache::CacheOwner for FragmentCacheOwner {
    async fn candidates(&self) -> std::io::Result<Vec<crate::playback_cache::CacheCandidate>> {
        let mut prefixes = match tokio::fs::read_dir(&self.root).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut candidates = Vec::new();
        while let Some(prefix) = prefixes.next_entry().await? {
            let metadata = tokio::fs::symlink_metadata(prefix.path()).await?;
            if !metadata.is_dir() {
                continue;
            }
            let mut files = tokio::fs::read_dir(prefix.path()).await?;
            while let Some(file) = files.next_entry().await? {
                let metadata = tokio::fs::symlink_metadata(file.path()).await?;
                if !metadata.is_file() {
                    continue;
                }
                let name = file.file_name();
                let name = name.to_string_lossy();
                let is_index = name.strip_suffix(".idx").is_some_and(valid_digest);
                let stale_temporary = name.ends_with(".tmp")
                    && metadata.modified()?.elapsed().unwrap_or_default()
                        >= Duration::from_secs(60 * 60);
                if !is_index && !stale_temporary {
                    continue;
                }
                candidates.push(crate::playback_cache::CacheCandidate {
                    path: file.path(),
                    last_used: metadata.accessed().or_else(|_| metadata.modified())?,
                });
            }
        }
        Ok(candidates)
    }

    async fn evict(
        &self,
        candidate: &crate::playback_cache::CacheCandidate,
    ) -> std::io::Result<bool> {
        if candidate.path.parent().and_then(Path::parent) != Some(self.root.as_path()) {
            return Ok(false);
        }
        let Some(name) = candidate.path.file_name().and_then(|name| name.to_str()) else {
            return Ok(false);
        };
        let key = name.strip_suffix(".idx").filter(|key| valid_digest(key));
        if key.is_none() && !name.ends_with(".tmp") {
            return Ok(false);
        }
        match tokio::fs::remove_file(&candidate.path).await {
            Ok(()) => {
                if let Some(key) = key {
                    // The global artifact remains valid on other holders;
                    // only this node's disposable local copy is retired.
                    self.store
                        .forget_cluster_fragment_index_location(key, &self.node)
                        .await
                        .map_err(std::io::Error::other)?;
                }
                Ok(true)
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(error) => Err(error),
        }
    }
}

/// Keeps the common playback pin alive for a streamed peer response.
pub(crate) struct PinnedFragmentBlob {
    file: tokio::fs::File,
    _pin: Option<crate::playback_cache::CachePin>,
}

impl tokio::io::AsyncRead for PinnedFragmentBlob {
    fn poll_read(
        mut self: std::pin::Pin<&mut Self>,
        context: &mut std::task::Context<'_>,
        buffer: &mut tokio::io::ReadBuf<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::pin::Pin::new(&mut self.file).poll_read(context, buffer)
    }
}
impl tokio::io::AsyncSeek for PinnedFragmentBlob {
    fn start_seek(mut self: std::pin::Pin<&mut Self>, position: SeekFrom) -> std::io::Result<()> {
        std::pin::Pin::new(&mut self.file).start_seek(position)
    }
    fn poll_complete(
        mut self: std::pin::Pin<&mut Self>,
        context: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<u64>> {
        std::pin::Pin::new(&mut self.file).poll_complete(context)
    }
}

pub(crate) fn cache_root(cache_dir: &Path) -> PathBuf {
    cache_dir.join("fragment-index-v2")
}

pub(crate) fn cache_path(root: &Path, cache_key: &str) -> Option<PathBuf> {
    valid_digest(cache_key).then(|| root.join(&cache_key[..2]).join(format!("{cache_key}.idx")))
}

pub(crate) async fn remove_local_blob(root: &Path, cache_key: &str) -> bool {
    let Some(path) = cache_path(root, cache_key) else {
        return false;
    };
    let Ok(_eviction) = crate::playback_cache::begin_eviction(&path) else {
        return false;
    };
    match tokio::fs::remove_file(path).await {
        Ok(()) => true,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
        Err(error) => {
            tracing::warn!(cache_key, %error, "removing retired fragment-index blob");
            false
        }
    }
}

/// Reconcile one cursor-bounded cache-prefix page with the authoritative
/// catalog. The returned cursor advances through all 256 digest prefixes and
/// within a busy prefix, so valid entries at the head cannot permanently hide
/// later orphans. Any catalog read failure aborts the sweep and preserves the
/// current candidate.
pub(crate) async fn sweep_local_orphans(
    store: &dyn Store,
    root: &Path,
    cursor: Option<&str>,
    limit: usize,
) -> Result<(usize, String), String> {
    const STAGING_GRACE: Duration = Duration::from_secs(60 * 60);

    let (prefix, after) = cursor
        .and_then(|cursor| cursor.split_once('/'))
        .and_then(|(prefix, after)| {
            u8::from_str_radix(prefix, 16)
                .ok()
                .map(|prefix| (prefix, after))
        })
        .unwrap_or((0, ""));
    let directory = root.join(format!("{prefix:02x}"));
    let mut files = match tokio::fs::read_dir(&directory).await {
        Ok(files) => files,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok((0, format!("{:02x}/", prefix.wrapping_add(1))));
        }
        Err(error) => return Err(format!("list {}: {error}", directory.display())),
    };
    let mut candidates = Vec::new();
    while let Some(file) = files
        .next_entry()
        .await
        .map_err(|error| format!("walk {}: {error}", directory.display()))?
    {
        if !file
            .file_type()
            .await
            .map_err(|error| error.to_string())?
            .is_file()
        {
            continue;
        }
        let Some(name) = file.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let is_index = name.strip_suffix(".idx").is_some_and(valid_digest);
        if name.as_str() > after && (is_index || name.ends_with(".tmp")) {
            candidates.push((name, file.path()));
        }
    }
    candidates.sort_unstable_by(|left, right| left.0.cmp(&right.0));
    let page_len = limit.max(1).min(candidates.len());
    let exhausted = page_len == candidates.len();
    let mut removed = 0_usize;
    let mut last = after.to_owned();
    for (name, path) in candidates.into_iter().take(page_len) {
        last = name.clone();
        let Ok(_eviction) = crate::playback_cache::begin_eviction(&path) else {
            continue;
        };
        if let Some(cache_key) = name.strip_suffix(".idx") {
            if store
                .cluster_fragment_index_artifact(cache_key)
                .await
                .map_err(|error| error.to_string())?
                .is_none()
                && match tokio::fs::remove_file(&path).await {
                    Ok(()) => true,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                    Err(error) => {
                        return Err(format!("remove {}: {error}", path.display()));
                    }
                }
            {
                removed += 1;
            }
        } else if name.ends_with(".tmp") {
            let stale = tokio::fs::metadata(&path)
                .await
                .ok()
                .and_then(|metadata| metadata.modified().ok())
                .and_then(|modified| modified.elapsed().ok())
                .is_some_and(|age| age >= STAGING_GRACE);
            if stale {
                match tokio::fs::remove_file(&path).await {
                    Ok(()) => removed += 1,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                    Err(error) => return Err(format!("remove {}: {error}", path.display())),
                }
            }
        }
    }
    let next = if exhausted {
        format!("{:02x}/", prefix.wrapping_add(1))
    } else {
        format!("{prefix:02x}/{last}")
    };
    Ok((removed, next))
}

/// Open and cryptographically verify the exact descriptor that will be
/// streamed to a peer. Cache publication uses rename, so seeking this handle
/// back to zero keeps the response bound to the inode that was attested even
/// if another generation is installed at the pathname concurrently.
pub(crate) async fn open_verified_local_blob(
    root: &Path,
    artifact: &ClusterFragmentIndexArtifact,
) -> Result<Option<PinnedFragmentBlob>, String> {
    let Some(path) = cache_path(root, &artifact.cache_key) else {
        return Err("invalid fragment-index cache key".to_owned());
    };
    open_verified_blob_at(&path, artifact.bytes, &artifact.blob_sha256).await
}

/// The descriptor verification shared by every content-addressed index blob:
/// the exact catalogued size and SHA-256, read through the handle returned.
pub(crate) async fn open_verified_blob_at(
    path: &Path,
    bytes: i64,
    blob_sha256: &str,
) -> Result<Option<PinnedFragmentBlob>, String> {
    let pin = crate::playback_cache::pin(path).map_err(|error| error.to_string())?;
    let mut file = match plurx_core::fs_secure::open_read_nofollow(path).await {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("open {}: {error}", path.display())),
    };
    let expected = u64::try_from(bytes)
        .ok()
        .filter(|bytes| *bytes <= MAX_CLUSTER_FRAGMENT_INDEX_BLOB_BYTES as u64)
        .ok_or_else(|| "fragment-index catalog has an invalid blob size".to_owned())?;
    let metadata = file
        .metadata()
        .await
        .map_err(|error| format!("fstat {}: {error}", path.display()))?;
    if metadata.len() != expected {
        return Err(format!(
            "fragment-index blob size is {}, expected {expected}",
            metadata.len()
        ));
    }
    let mut digest = Sha256::new();
    let mut seen = 0_u64;
    let mut buffer = vec![0_u8; HASH_CHUNK];
    loop {
        plurx_core::process::bounded::check_cancellation().map_err(|error| error.to_string())?;
        let remaining = expected.saturating_add(1).saturating_sub(seen);
        if remaining == 0 {
            return Err("fragment-index blob grew beyond its manifest".into());
        }
        let limit = remaining.min(buffer.len() as u64) as usize;
        let read = file
            .read(&mut buffer[..limit])
            .await
            .map_err(|error| format!("verify {}: {error}", path.display()))?;
        if read == 0 {
            break;
        }
        seen = seen.saturating_add(read as u64);
        digest.update(&buffer[..read]);
    }
    if seen != expected || !hex::encode(digest.finalize()).eq_ignore_ascii_case(blob_sha256) {
        return Err("fragment-index blob checksum or size mismatch".to_owned());
    }
    file.seek(SeekFrom::Start(0))
        .await
        .map_err(|error| format!("rewind {}: {error}", path.display()))?;
    Ok(Some(PinnedFragmentBlob { file, _pin: pin }))
}

pub(crate) async fn read_local_blob(
    root: &Path,
    artifact: &ClusterFragmentIndexArtifact,
) -> Result<Option<Vec<u8>>, String> {
    let Some(path) = cache_path(root, &artifact.cache_key) else {
        return Err("invalid fragment-index cache key".to_owned());
    };
    let _pin = crate::playback_cache::pin(&path).map_err(|error| error.to_string())?;
    let metadata = match tokio::fs::metadata(&path).await {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("stat {}: {error}", path.display())),
    };
    let expected = usize::try_from(artifact.bytes)
        .ok()
        .filter(|bytes| *bytes <= MAX_CLUSTER_FRAGMENT_INDEX_BLOB_BYTES)
        .ok_or_else(|| "fragment-index catalog has an invalid blob size".to_owned())?;
    if metadata.len() != expected as u64 {
        return Err(format!(
            "fragment-index blob size is {}, expected {expected}",
            metadata.len()
        ));
    }
    let blob = tokio::fs::read(&path)
        .await
        .map_err(|error| format!("read {}: {error}", path.display()))?;
    validate_blob(&blob, artifact)?;
    Ok(Some(blob))
}

pub(crate) async fn install_local_blob(
    root: &Path,
    artifact: &ClusterFragmentIndexArtifact,
    blob: &[u8],
) -> Result<(), String> {
    validate_blob(blob, artifact)?;
    let Some(path) = cache_path(root, &artifact.cache_key) else {
        return Err("invalid fragment-index cache key".to_owned());
    };
    let parent = path
        .parent()
        .ok_or_else(|| "fragment-index cache path has no parent".to_owned())?;
    if let Ok(Some(existing)) = read_local_blob(root, artifact).await {
        if existing == blob {
            return Ok(());
        }
    }
    let reservation = crate::playback_cache::reserve(parent, blob.len() as u64)
        .await
        .map_err(|error| format!("fragment-index disk budget: {error}"))?;
    tokio::fs::create_dir_all(parent)
        .await
        .map_err(|error| format!("create {}: {error}", parent.display()))?;
    let staging = parent.join(format!(
        ".{}.{}.tmp",
        artifact.cache_key,
        uuid::Uuid::new_v4()
    ));
    let mut options = tokio::fs::OpenOptions::new();
    options.create_new(true).write(true);
    let mut file = options
        .open(&staging)
        .await
        .map_err(|error| format!("create {}: {error}", staging.display()))?;
    use tokio::io::AsyncWriteExt;
    if let Err(error) = file.write_all(blob).await {
        let _ = tokio::fs::remove_file(&staging).await;
        return Err(format!("write {}: {error}", staging.display()));
    }
    if let Err(error) = file.sync_all().await {
        let _ = tokio::fs::remove_file(&staging).await;
        return Err(format!("sync {}: {error}", staging.display()));
    }
    drop(file);
    if tokio::fs::rename(&staging, &path).await.is_err() {
        if read_local_blob(root, artifact).await?.is_some() {
            let _ = tokio::fs::remove_file(&staging).await;
            return Ok(());
        }
        let _ = tokio::fs::remove_file(&path).await;
        tokio::fs::rename(&staging, &path)
            .await
            .map_err(|error| format!("publish {}: {error}", path.display()))?;
    }
    if let Some(reservation) = reservation {
        reservation.commit(blob.len() as u64);
    }
    Ok(())
}

fn validate_blob(blob: &[u8], artifact: &ClusterFragmentIndexArtifact) -> Result<(), String> {
    if blob.len() > MAX_CLUSTER_FRAGMENT_INDEX_BLOB_BYTES
        || blob.len() != usize::try_from(artifact.bytes).unwrap_or(usize::MAX)
        || !cluster_fragment_index_blob_sha256(blob).eq_ignore_ascii_case(&artifact.blob_sha256)
    {
        return Err("fragment-index blob checksum or size mismatch".to_owned());
    }
    decode_cluster_fragment_index_blob(blob, &artifact.source_sha256, &artifact.pipeline_sha256)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

pub(crate) fn decode_artifact(
    blob: &[u8],
    artifact: &ClusterFragmentIndexArtifact,
) -> Result<FragmentIndex, String> {
    validate_blob(blob, artifact)?;
    decode_cluster_fragment_index_blob(blob, &artifact.source_sha256, &artifact.pipeline_sha256)
        .map_err(|error| error.to_string())
}

/// Prove that the file on this node's disk is the one the queue asked about,
/// and give the caller an open handle to it.
///
/// What this attests is *identity*: `object_version` — device, inode, size,
/// mtime and ctime to the nanosecond — is taken before the read and checked
/// again after it, and the scanner's own size and mtime are checked against
/// both. What the digest adds on top of that is change detection for a
/// rewrite that somehow preserved all of it, which is why it does not need to
/// cover every byte: it samples 64 megabyte-wide extents (the whole file
/// below 64 MiB), at a fixed cost regardless of how large the file is.
pub(crate) async fn attest_source(
    node_id: &str,
    file: &MediaFile,
    memo: Option<&FragmentIndexSourceObservation>,
    progress: &(dyn Fn(u64) + Sync),
) -> Result<AttestedSource, String> {
    attest_source_mode(node_id, file, memo, progress, false, None).await
}

/// Copy proofs may cross nodes only after every byte is attested. Keep this
/// regime separate from subtitle/sample observations and their memo keys.
#[cfg(test)]
pub(crate) async fn attest_copy_source(
    node_id: &str,
    file: &MediaFile,
    memo: Option<&FragmentIndexSourceObservation>,
    progress: &(dyn Fn(u64) + Sync),
) -> Result<AttestedSource, String> {
    attest_source_mode(node_id, file, memo, progress, is_hevc(file), None).await
}

/// Production whole-file attestation retains restart-safe continuation input
/// on durable node storage and references it under the current job fence.
pub(crate) async fn attest_copy_source_persistent(
    node_id: &str,
    file: &MediaFile,
    memo: Option<&FragmentIndexSourceObservation>,
    progress: &(dyn Fn(u64) + Sync),
    checkpoint_root: Option<&Path>,
    lease: &dyn CheckpointLease,
) -> Result<AttestedSource, String> {
    let Some(checkpoint_root) = checkpoint_root else {
        return attest_source_mode(node_id, file, memo, progress, is_hevc(file), None).await;
    };
    if !is_hevc(file) {
        return attest_source_mode(node_id, file, memo, progress, false, None).await;
    }
    let persistence = source_digest::CheckpointStorage::open(
        checkpoint_root,
        source_digest::CheckpointOwner::Job(lease),
    )
    .await?;
    attest_source_mode(node_id, file, memo, progress, true, Some(&persistence)).await
}

/// Analysis preparation precedes common fragment-job creation and therefore
/// retains its continuation reference under the existing analysis lease.
pub(crate) async fn attest_analysis_copy_source_persistent(
    node_id: &str,
    file: &MediaFile,
    memo: Option<&FragmentIndexSourceObservation>,
    progress: &(dyn Fn(u64) + Sync),
    checkpoint_root: Option<&Path>,
    store: &dyn Store,
    request: &plurx_core::store::AnalysisRequest,
) -> Result<AttestedSource, String> {
    let Some(checkpoint_root) = checkpoint_root else {
        return attest_source_mode(node_id, file, memo, progress, is_hevc(file), None).await;
    };
    if !is_hevc(file) {
        return attest_source_mode(node_id, file, memo, progress, false, None).await;
    }
    let persistence = source_digest::CheckpointStorage::open(
        checkpoint_root,
        source_digest::CheckpointOwner::Analysis { store, request },
    )
    .await?;
    attest_source_mode(node_id, file, memo, progress, true, Some(&persistence)).await
}

/// The v3 canonical index uses complete-byte attestation for every codec.
/// Reuse the existing resumable full-v1 regime; this is not a sampled digest.
pub(crate) async fn attest_coordination_source_full_persistent(
    node_id: &str,
    file: &MediaFile,
    progress: &(dyn Fn(u64) + Sync),
    checkpoint_root: Option<&Path>,
    store: &dyn Store,
    request: &plurx_core::store::AnalysisRequest,
) -> Result<AttestedSource, String> {
    let persistence = match checkpoint_root {
        Some(root) => Some(
            source_digest::CheckpointStorage::open(
                root,
                source_digest::CheckpointOwner::Analysis { store, request },
            )
            .await?,
        ),
        None => None,
    };
    attest_source_mode(node_id, file, None, progress, true, persistence.as_ref()).await
}

fn is_hevc(file: &MediaFile) -> bool {
    matches!(file.video_codec.as_deref(), Some("hevc" | "h265"))
}

pub(crate) const FULL_COPY_PREFIX: &str = "hevc-full-v1:";

/// The object-version spelling a full-file (not sampled) v2 receipt is stored
/// under; the v3 publication accepts exactly these receipts too.
pub(crate) fn full_copy_object_version(version: &str) -> String {
    format!("{FULL_COPY_PREFIX}{version}")
}

pub(crate) fn local_object_version(version: &str) -> &str {
    version.strip_prefix(FULL_COPY_PREFIX).unwrap_or(version)
}

pub(crate) async fn inspect_copy_source(file: &MediaFile) -> Result<String, String> {
    let version = inspect_source(file).await?;
    Ok(if is_hevc(file) {
        format!("{FULL_COPY_PREFIX}{version}")
    } else {
        version
    })
}

pub(crate) fn copy_attestation_read_bytes(file: &MediaFile) -> u64 {
    let size = file.size.max(0) as u64;
    if is_hevc(file) {
        size
    } else {
        attestation_read_bytes(size)
    }
}

/// The object a whole-file digest is being computed for. A checkpoint is
/// only ever resumed by an attempt whose freshly observed key is identical.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct FullDigestKey {
    node_id: String,
    file_id: i64,
    /// The full-regime `object_version` (device, inode, size, mtime and ctime
    /// to the nanosecond) taken before the checkpointed bytes were read.
    object_version: String,
    size: u64,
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

async fn full_source_digest(
    source: &mut tokio::fs::File,
    key: &FullDigestKey,
    progress: &(dyn Fn(u64) + Sync),
    persistence: Option<&source_digest::CheckpointStorage<'_>>,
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
    let mut next_checkpoint = offset.saturating_add(FULL_DIGEST_CHECKPOINT_BYTES);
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
                    tracing::debug!(file_id=key.file_id,%error,"source hash yield retained only its bounded memory continuation");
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
                            tracing::debug!(file_id=key.file_id,%error,"interrupted byte service retained bounded memory hash continuation");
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
            next_checkpoint = offset.saturating_add(FULL_DIGEST_CHECKPOINT_BYTES);
        }
    }
    Ok(hex::encode(digest.finalize()))
}

async fn attest_source_mode(
    node_id: &str,
    file: &MediaFile,
    memo: Option<&FragmentIndexSourceObservation>,
    progress: &(dyn Fn(u64) + Sync),
    full: bool,
    persistence: Option<&source_digest::CheckpointStorage<'_>>,
) -> Result<AttestedSource, String> {
    #[cfg(unix)]
    let mut source = tokio::fs::File::open(&file.path)
        .await
        .map_err(|error| format!("opening {}: {error}", file.path.display()))?;
    #[cfg(windows)]
    let source_handle = {
        let path = file.path.clone();
        tokio::task::spawn_blocking(move || {
            plurx_core::fs_secure::open_read_nofollow_blocking(&path)
        })
        .await
        .map_err(|error| format!("opening source task failed: {error}"))?
        .map_err(|error| format!("opening {}: {error}", file.path.display()))?
    };
    #[cfg(windows)]
    let mut source = tokio::fs::File::from_std(
        source_handle
            .try_clone()
            .map_err(|error| format!("cloning held source {}: {error}", file.path.display()))?,
    );
    let before = source
        .metadata()
        .await
        .map_err(|error| format!("fstat {}: {error}", file.path.display()))?;
    scanner_identity_matches(&before, file)?;
    #[cfg(unix)]
    let version = object_version(&before)?;
    #[cfg(windows)]
    let version = windows_object_version(&source_handle)?;
    let version = if full {
        format!("{FULL_COPY_PREFIX}{version}")
    } else {
        version
    };
    let source_sha256 = if let Some(memo) = memo.filter(|memo| {
        memo.node_id == node_id
            && memo.file_id == file.id
            && memo.object_version == version
            && memo.source_size == file.size
            && memo.source_mtime == file.mtime
            && valid_digest(&memo.source_sha256)
    }) {
        memo.source_sha256.clone()
    } else {
        let digest = if full {
            let key = FullDigestKey {
                node_id: node_id.to_owned(),
                file_id: file.id,
                object_version: version.clone(),
                size: before.len(),
            };
            full_source_digest(&mut source, &key, progress, persistence).await?
        } else {
            sampled_source_digest(&mut source, before.len(), &file.path, progress).await?
        };
        let after = source
            .metadata()
            .await
            .map_err(|error| format!("re-fstat {}: {error}", file.path.display()))?;
        scanner_identity_matches(&after, file)?;
        #[cfg(unix)]
        let after_version = object_version(&after)?;
        #[cfg(windows)]
        let after_version = windows_object_version(&source_handle)?;
        if after_version != local_object_version(&version) {
            return Err("source changed while its digest was read".to_owned());
        }
        digest
    };
    source
        .seek(SeekFrom::Start(0))
        .await
        .map_err(|error| format!("rewinding {}: {error}", file.path.display()))?;
    Ok(AttestedSource {
        #[cfg(unix)]
        handle: source.into_std().await,
        #[cfg(windows)]
        handle: source_handle,
        observation: FragmentIndexSourceObservation {
            node_id: node_id.to_owned(),
            file_id: file.id,
            object_version: version,
            source_size: file.size,
            source_mtime: file.mtime,
            source_sha256,
            observed_at_ms: unix_ms(),
        },
    })
}

pub(crate) async fn inspect_source(file: &MediaFile) -> Result<String, String> {
    #[cfg(unix)]
    {
        let metadata = tokio::fs::metadata(&file.path)
            .await
            .map_err(|error| format!("stat {}: {error}", file.path.display()))?;
        scanner_identity_matches(&metadata, file)?;
        object_version(&metadata)
    }
    #[cfg(windows)]
    {
        let path = file.path.clone();
        let source = tokio::task::spawn_blocking(move || {
            plurx_core::fs_secure::open_read_nofollow_blocking(&path)
        })
        .await
        .map_err(|error| format!("opening source task failed: {error}"))?
        .map_err(|error| format!("opening {}: {error}", file.path.display()))?;
        let metadata = source
            .metadata()
            .map_err(|error| format!("stating {}: {error}", file.path.display()))?;
        scanner_identity_matches(&metadata, file)?;
        windows_object_version(&source)
    }
}

pub(crate) fn source_still_matches(
    source: &std::fs::File,
    observation: &FragmentIndexSourceObservation,
) -> Result<bool, String> {
    let metadata = source
        .metadata()
        .map_err(|error| format!("re-fstat attested source: {error}"))?;
    #[cfg(unix)]
    let version = object_version(&metadata)?;
    #[cfg(windows)]
    let version = windows_object_version(source)?;
    Ok(metadata.len() == observation.source_size.max(0) as u64
        && version == local_object_version(&observation.object_version))
}

fn scanner_identity_matches(metadata: &std::fs::Metadata, file: &MediaFile) -> Result<(), String> {
    if !plurx_core::source_identity::SourceIdentity::scanner_matches(
        metadata, file.size, file.mtime,
    ) {
        return Err("source no longer matches the scanner's size/mtime identity".to_owned());
    }
    Ok(())
}

#[cfg(unix)]
fn object_version(metadata: &std::fs::Metadata) -> Result<String, String> {
    crate::availability::StatObject::from_metadata(metadata)
        .map(|object| stat_object_version(&object))
        .ok_or_else(|| "this platform's stat names no source object".to_owned())
}

/// The one rendering of a stat-named source object, shared by the attesting
/// paths and item detail's observation-based lookup.
fn stat_object_version(object: &crate::availability::StatObject) -> String {
    plurx_core::source_identity::SourceIdentity::from_fields(
        object.dev,
        object.ino,
        object.size,
        object.mtime,
        object.mtime_nsec,
        object.ctime,
        object.ctime_nsec,
    )
    .render_s1()
}

/// What [`inspect_copy_source`] would answer, from a stat the caller already
/// holds — item detail's bounded availability observation — so the detail
/// page never stats a source mount a second time, outside that deadline.
/// `None` when the stat no longer matches the scanner's size/mtime identity
/// (the same refusal `inspect_source` makes), or where an object is named by
/// an open handle rather than a stat (Windows).
pub(crate) fn copy_object_version_from_stat(
    file: &MediaFile,
    stat: &crate::availability::SourceStat,
) -> Option<String> {
    if stat.len != file.size.max(0) as u64 || stat.modified_secs != file.mtime {
        return None;
    }
    let version = stat_object_version(stat.object.as_ref()?);
    Some(if is_hevc(file) {
        format!("{FULL_COPY_PREFIX}{version}")
    } else {
        version
    })
}

#[cfg(windows)]
fn windows_object_version(file: &std::fs::File) -> Result<String, String> {
    let identity = plurx_core::fs_secure::std_file_identity(file)
        .map_err(|error| format!("reading Windows source FileIdInfo: {error}"))?;
    Ok(format!(
        "{ATTESTATION_REGIME}:{}:{}:{}:{}:{}:{}",
        identity.device,
        identity.inode,
        identity.inode_high,
        identity.size,
        identity.changed_seconds,
        identity.changed_nanoseconds
    ))
}

/// A source's identity as the subtitle-source store keys it: size and mtime
/// for every consumer, and `(dev, ino)` for the burn path.
///
/// Deliberately not [`SourceFence::object_version`], which also carries ctime.
/// A hardlink or `chmod` from an importer moves ctime without touching a
/// byte, and a store keyed on it would miss on that file for good while
/// nothing ever re-rode the pass that fills it. `(dev, ino)` is what rejects a
/// file replaced in place with a new inode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct SourceStamp {
    pub(crate) size: u64,
    /// Whole seconds, as the scanner records `files.mtime`.
    pub(crate) mtime: i64,
    #[serde(default)]
    pub(crate) dev: Option<u64>,
    #[serde(default)]
    pub(crate) ino: Option<u64>,
}

#[cfg(unix)]
pub(crate) fn source_stamp(metadata: &std::fs::Metadata) -> SourceStamp {
    use std::os::unix::fs::MetadataExt;
    SourceStamp {
        size: metadata.size(),
        mtime: metadata.mtime(),
        dev: Some(metadata.dev()),
        ino: Some(metadata.ino()),
    }
}

/// The Windows port has no `(dev, ino)` in `std::fs::Metadata`, so the store
/// falls back to size + mtime there, the overlay's rule.
#[cfg(not(unix))]
pub(crate) fn source_stamp(metadata: &std::fs::Metadata) -> SourceStamp {
    SourceStamp {
        size: metadata.len(),
        mtime: metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs().min(i64::MAX as u64) as i64)
            .unwrap_or(0),
        dev: None,
        ino: None,
    }
}

pub(crate) fn pipeline_digest(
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
/// FFmpeg never sees this stage: [`crate::dvpipe::Converter`] rewrites the
/// muxer's fragments after the child emits them.  The recipe identity must
/// nevertheless move whenever that rewrite changes produced bytes, or a new
/// binary could consume an index built for the previous transform.  Keep the
/// token scoped to converting copies so ordinary stripped and preserved
/// artifacts retain their existing identities.
const DV_CONVERSION_TRANSFORM_REVISION: &str = "dv-p7-to-p81-rpu-v1";

const DV_REFIT_TRANSFORM_REVISION: &str = "dv-p7-to-p81-rpu-v4";

/// The post-muxer transform that writes generated HDR10+ into a stripped
/// copy's samples. Bound into the identity with the scan's digest.
pub(crate) const HDR10PLUS_GENERATED_TRANSFORM_REVISION: &str = "hdr10plus-generated-sei-v1";

pub(crate) fn output_transform_identity(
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

pub(crate) async fn hydrate(
    store: &dyn Store,
    calls: Option<&PeerTransport>,
    directory: Option<&Directory>,
    node_id: &str,
    root: &Path,
    artifact: &ClusterFragmentIndexArtifact,
) -> Result<Option<FragmentIndex>, String> {
    hydrate_inner(store, calls, directory, node_id, root, artifact, true).await
}

pub(crate) async fn hydrate_for_job(
    store: &dyn Store,
    calls: Option<&PeerTransport>,
    directory: Option<&Directory>,
    node_id: &str,
    root: &Path,
    artifact: &ClusterFragmentIndexArtifact,
) -> Result<Option<FragmentIndex>, String> {
    hydrate_inner(store, calls, directory, node_id, root, artifact, false).await
}

async fn hydrate_inner(
    store: &dyn Store,
    calls: Option<&PeerTransport>,
    directory: Option<&Directory>,
    node_id: &str,
    root: &Path,
    artifact: &ClusterFragmentIndexArtifact,
    publish: bool,
) -> Result<Option<FragmentIndex>, String> {
    let publication_path = cache_path(root, &artifact.cache_key)
        .ok_or_else(|| "invalid fragment-index cache key".to_owned())?;
    let _publication_pin = crate::playback_cache::pin(&publication_path)
        .map_err(|error| format!("fragment-index publication is busy: {error}"))?;
    match read_local_blob(root, artifact).await {
        Ok(Some(blob)) => {
            let index = decode_artifact(&blob, artifact)?;
            if publish {
                publish_location(store, node_id, artifact).await?;
            }
            return Ok(Some(index));
        }
        Ok(None) => {}
        Err(error) => {
            tracing::warn!(
                cache_key = artifact.cache_key,
                %error,
                "discarding a corrupt local fragment-index blob"
            );
            if let Some(path) = cache_path(root, &artifact.cache_key) {
                let _ = tokio::fs::remove_file(path).await;
            }
            // Best-effort: deleting the corrupt blob already prevents reuse;
            // reconciliation can retire the stale catalogue location.
            store_result::observe(
                store_result::Operation::ForgetCorruptLocalIndex,
                store_result::Discard::BestEffort,
                store
                    .forget_cluster_fragment_index_location(&artifact.cache_key, node_id)
                    .await,
            );
        }
    }
    let (Some(calls), Some(directory)) = (calls, directory) else {
        return Ok(None);
    };
    let peers = directory
        .peers(Purpose::MediaWorkers)
        .await
        .map_err(|error| format!("listing fragment-index peers: {error}"))?
        .reachable()
        .filter(|peer| peer.node_id != node_id)
        .filter_map(|peer| {
            peer.http_base
                .clone()
                .map(|base| (peer.node_id.clone(), (base, peer.reachable)))
        })
        .collect::<HashMap<_, _>>();
    let mut locations = store
        .cluster_fragment_index_locations(&artifact.cache_key)
        .await
        .map_err(|error| error.to_string())?;
    let transport = calls;
    let path = format!("{PEER_PATH_PREFIX}{}", artifact.cache_key);
    locations.sort_by_cached_key(|location| {
        peers.get(&location.node_id).map_or(1, |(base, _)| {
            transport.preference(&location.node_id, base, PEER_DEADLINE)
        })
    });
    let deadline = tokio::time::Instant::now() + PEER_DEADLINE;
    let requests = locations.into_iter().filter_map(|location| {
        let (base, _) = peers.get(&location.node_id)?;
        let path = &path;
        Some(async move {
            let response = transport
                .request(
                    &location.node_id,
                    base,
                    reqwest::Method::GET,
                    path,
                    Vec::new(),
                    deadline,
                    MAX_CLUSTER_FRAGMENT_INDEX_BLOB_BYTES,
                    PeerAuthMode::ExactRequest,
                )
                .await;
            let Ok(response) = response else { return None };
            let forget = if response.status == reqwest::StatusCode::NOT_FOUND {
                Some(store_result::Operation::ForgetMissingPeerIndex)
            } else if response.status.is_success()
                && validate_blob(&response.body, artifact).is_err()
            {
                Some(store_result::Operation::ForgetCorruptPeerIndex)
            } else {
                None
            };
            if let Some(operation) = forget {
                // Cleanup belongs to this candidate's future: a slow Store
                // cannot hold up a different, already valid holder.
                store_result::observe(
                    operation,
                    store_result::Discard::BestEffort,
                    store
                        .forget_cluster_fragment_index_location(
                            &artifact.cache_key,
                            &location.node_id,
                        )
                        .await,
                );
                return None;
            }
            response.status.is_success().then_some(response.body)
        })
    });
    let responses = race_holders(requests, deadline);
    futures_util::pin_mut!(responses);
    while let Some(candidate) = responses.next().await {
        let Some(body) = candidate else { continue };
        install_local_blob(root, artifact, &body).await?;
        if publish {
            publish_location(store, node_id, artifact).await?;
        }
        return decode_artifact(&body, artifact).map(Some);
    }
    Ok(None)
}

pub(crate) async fn publish_location(
    store: &dyn Store,
    node_id: &str,
    artifact: &ClusterFragmentIndexArtifact,
) -> Result<(), String> {
    let now = unix_ms();
    store
        .put_cluster_fragment_index_location(&ClusterFragmentIndexLocation {
            cache_key: artifact.cache_key.clone(),
            node_id: node_id.to_owned(),
            bytes: artifact.bytes,
            verified_at_ms: now,
            last_seen_at_ms: now,
        })
        .await
        .map_err(|error| error.to_string())
}

fn valid_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(crate) fn unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    mod legacy_opener;
    #[cfg(unix)]
    mod timed_opener;

    /// An awaited source check runs on the bounded media pool, not on the
    /// runtime worker that awaits it (A-0A22BF6A).
    ///
    /// Every media slot held is the state a hung mount leaves the pool in:
    /// each slot's thread parked in the kernel. An awaited `unchanged()` must
    /// then queue behind the bound and run only once a slot comes back. Run
    /// in place it would hold another thread outside the bound instead, so
    /// the in-place check completing at the same moment is what shows this
    /// test can tell the two paths apart.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_awaited_source_check_queues_on_the_media_bound() {
        use std::time::Duration;
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("source.mkv");
        std::fs::write(&path, b"source bytes").expect("source");
        let fence = std::sync::Arc::new(
            super::SourceFence::clone_current_held(&std::fs::File::open(&path).expect("open"))
                .expect("fence"),
        );

        let held = plurx_core::media_io::hold_every_slot().await;
        let awaited = tokio::spawn({
            let fence = std::sync::Arc::clone(&fence);
            async move { fence.unchanged().await }
        });
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert!(
            plurx_core::media_io::observation().1 >= 1,
            "the awaited check never reached the media semaphore"
        );
        assert!(
            !awaited.is_finished(),
            "the awaited check ran without a media slot"
        );
        assert!(
            fence.unchanged_in_place(),
            "the in-place check runs outside the bound"
        );

        drop(held);
        let unchanged = tokio::time::timeout(Duration::from_secs(5), awaited)
            .await
            .expect("the check runs once a slot is free")
            .expect("check task");
        assert!(unchanged, "an untouched source is unchanged");
    }
    /// The refusal has to say which component moved, because the three things
    /// it covers need opposite responses and the sentence in front of it —
    /// "source changed" — is only true for one of them.
    ///
    /// A `ctime` that moves alone is the case worth naming: the bytes, the
    /// size and the modification time are all still exactly what was attested,
    /// and what actually happened is that a name was added to or removed from
    /// the inode. Reported as "source changed" that sends an operator looking
    /// for whatever is rewriting a file nothing is writing to.
    #[test]
    fn a_refusal_names_the_component_that_moved() {
        let before = "s1:66:1234:5000:1700:0:1700:0";

        let relinked = "s1:66:1234:5000:1700:0:1900:5";
        assert_eq!(
            super::describe_object_version_drift(before, relinked),
            "ctime 1700 -> 1900, ctime_nsec 0 -> 5",
            "only the inode metadata moved, and only that is reported"
        );

        let rewritten = "s1:66:1234:6000:1900:0:1900:0";
        assert_eq!(
            super::describe_object_version_drift(before, rewritten),
            "size 5000 -> 6000, mtime 1700 -> 1900, ctime 1700 -> 1900",
            "a source that really was rewritten reads as one"
        );

        let replaced = "s1:66:9999:5000:1700:0:1700:0";
        assert_eq!(
            super::describe_object_version_drift(before, replaced),
            "ino 1234 -> 9999",
            "a different file under the same name is an inode change, not a write"
        );

        let regime = "s2:66:1234:5000:1700:0:1700:0";
        assert_eq!(
            super::describe_object_version_drift(before, regime),
            "regime s1 -> s2",
            "an attestation-layout migration is not a source change either"
        );

        // A shape change would otherwise index the wrong field names onto the
        // wrong values, which is worse than saying nothing.
        assert_eq!(
            super::describe_object_version_drift(before, "s1:66:1234"),
            "source identity is a different shape: s1:66:1234:5000:1700:0:1700:0 became s1:66:1234",
        );
    }

    use super::*;

    #[test]
    fn cache_path_accepts_only_a_digest() {
        let root = Path::new("/cache");
        let key = "a".repeat(64);
        assert_eq!(
            cache_path(root, &key),
            Some(root.join("aa").join(format!("{key}.idx")))
        );
        assert!(cache_path(root, "../escape").is_none());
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

    #[tokio::test]
    async fn orphan_sweep_cursor_advances_past_a_full_head_page() {
        let store = plurx_core::store::SqliteStore::open_in_memory().expect("store");
        let cache = tempfile::tempdir().expect("cache");
        let root = cache.path();
        let prefix = root.join("00");
        tokio::fs::create_dir_all(&prefix)
            .await
            .expect("prefix directory");
        for sequence in 0_u64..257 {
            let key = format!("00{sequence:062x}");
            tokio::fs::write(prefix.join(format!("{key}.idx")), b"orphan")
                .await
                .expect("orphan");
        }

        let (first_removed, cursor) = sweep_local_orphans(&store, root, None, 256)
            .await
            .expect("first page");
        assert_eq!(first_removed, 256);
        assert!(cursor.starts_with("00/"));
        let (second_removed, cursor) = sweep_local_orphans(&store, root, Some(&cursor), 256)
            .await
            .expect("second page");
        assert_eq!(second_removed, 1);
        assert_eq!(cursor, "01/");
    }

    // ---- fence failures ------------------------------------------------

    /// Only an object that could not be read just now passes. A missing
    /// file, a link where a file was named, a size or mtime that no longer
    /// matches the scan, or an object version other than the one held are
    /// all proof the object is not the one admitted.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_fence_failure_passes_only_when_the_object_could_not_be_read() {
        let dir = tempfile::tempdir().expect("fence directory");
        let path = dir.path().join("source.mkv");
        std::fs::write(&path, filler(4096)).expect("source");
        let file = sampled_file(path.clone());
        let held = open_source_playback_fence_classified(&file, None)
            .await
            .expect("the scanned object");
        let changed = |result: Result<SourceFence, SourceFenceError>| match result {
            Err(error) => !error.is_transient(),
            Ok(_) => panic!("a fence over a different object opened"),
        };

        assert!(changed(
            open_source_playback_fence_classified(&file, Some("not-the-held-version")).await
        ));
        assert!(changed(
            open_source_fence_classified(&file, Some("not-the-held-version")).await
        ));
        let mut resized = file.clone();
        resized.size += 1;
        assert!(changed(
            open_source_playback_fence_classified(&resized, None).await
        ));
        let mut retimed = file.clone();
        retimed.mtime += 1;
        assert!(changed(held.reopen_classified(&retimed).await));
        let link = dir.path().join("link.mkv");
        std::os::unix::fs::symlink(&path, &link).expect("link");
        let mut linked = file.clone();
        linked.path = link;
        assert!(changed(
            open_source_playback_fence_classified(&linked, None).await
        ));
        let mut missing = file.clone();
        missing.path = dir.path().join("missing.mkv");
        assert!(changed(
            open_source_playback_fence_classified(&missing, None).await
        ));
        assert!(changed(held.reopen_classified(&missing).await));

        // The same object, unreadable just now (the I/O error an offline
        // share answers): a retry may succeed, and does once it reads again.
        let offline = OpenFaultForTest::new(&path, libc::EIO);
        let playback = open_source_playback_fence_classified(&file, Some(held.object_version()))
            .await
            .err()
            .expect("an unreadable object is not fenced");
        let reopened = held
            .reopen_classified(&file)
            .await
            .err()
            .expect("not reopened");
        drop(offline);
        assert!(playback.is_transient(), "{playback}");
        assert!(reopened.is_transient(), "{reopened}");
        assert!(
            open_source_playback_fence_classified(&file, Some(held.object_version()))
                .await
                .is_ok()
        );
        assert!(held.reopen_classified(&file).await.is_ok());
    }

    // ---- sampled source attestation -----------------------------------

    #[cfg(unix)]
    #[tokio::test]
    async fn encoded_source_bridge_rejects_another_object_with_matching_scan_facts() {
        let directory = crate::test_tempdir().expect("held source fixture");
        let original = directory.path().join("original.mkv");
        let replacement = directory.path().join("replacement.mkv");
        let modified = std::time::UNIX_EPOCH + Duration::from_secs(1_000_000);
        for (path, bytes) in [(&original, b"original"), (&replacement, b"replaced")] {
            std::fs::write(path, bytes).expect("fixture bytes");
            std::fs::File::open(path)
                .expect("fixture descriptor")
                .set_times(std::fs::FileTimes::new().set_modified(modified))
                .expect("identical scan mtime");
        }
        let original = sampled_file(original);
        let replacement = sampled_file(replacement);
        assert_eq!(
            (original.size, original.mtime),
            (replacement.size, replacement.mtime)
        );
        let held = open_source_playback_fence(&original, None)
            .await
            .expect("original observed source");
        let different = open_source_playback_fence(&replacement, None)
            .await
            .expect("legacy scan facts alone allow this object");
        assert_ne!(held.object_version(), different.object_version());
        let identity = crate::source_custody::SourceIdentity {
            node_id: "fixture-node".into(),
            boot_id: uuid::Uuid::new_v4(),
        };
        let request = identity.request(
            std::sync::Arc::new(
                plurx_core::store::SqliteStore::open_in_memory().expect("fixture store"),
            ),
            &replacement,
            "source-fixture",
            uuid::Uuid::new_v4(),
            plurx_core::store::background_jobs_resources::ForegroundSourcePolicy::Rolling,
        );
        let refusal = crate::source_input::SourceInput::open_versioned(
            request,
            "original-attempt",
            Some(held.object_version()),
        )
        .await
        .err()
        .expect("a bridge for the other object must refuse before it starts");
        assert_eq!(refusal, "Source file changed after its owned observation");
    }

    fn sampled_file(path: std::path::PathBuf) -> MediaFile {
        let metadata = std::fs::metadata(&path).expect("sample metadata");
        let mtime = metadata
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|duration| duration.as_secs().min(i64::MAX as u64) as i64)
            .unwrap_or(0);
        MediaFile {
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

    #[tokio::test]
    async fn source_hashes_use_the_ambient_allowance_without_a_job_lease() {
        struct WithholdBytes;
        #[async_trait::async_trait]
        impl crate::source_budget::SourceBudget for WithholdBytes {
            async fn allowance(&self, _: usize) -> Result<usize, String> {
                Err("test allowance withheld".into())
            }
        }

        let directory = tempfile::tempdir().expect("source allowance fixture");
        let path = directory.path().join("source.mkv");
        std::fs::write(&path, b"source bytes").expect("source");
        let file = sampled_file(path);
        let key = full_key("ambient-allowance", &file);
        let mut source = tokio::fs::File::open(&file.path)
            .await
            .expect("open source");

        crate::source_budget::scope(std::sync::Arc::new(WithholdBytes), async {
            let sampled = sampled_source_digest(&mut source, key.size, &file.path, &|_| {})
                .await
                .expect_err("sampled hash must consult the ambient allowance");
            assert_eq!(sampled, "test allowance withheld");
            let full = full_source_digest(&mut source, &key, &|_| {}, None)
                .await
                .expect_err("whole-file hash must consult the ambient allowance");
            assert_eq!(full, "test allowance withheld");
        })
        .await;

        assert!(crate::source_budget::current().is_none());
        full_source_digest(&mut source, &key, &|_| {}, None)
            .await
            .expect("unscoped whole-file hash");
        sampled_source_digest(&mut source, key.size, &file.path, &|_| {})
            .await
            .expect("unscoped sampled hash");
    }

    async fn digest_of(path: &Path) -> String {
        let mut source = tokio::fs::File::open(path).await.expect("open sample");
        let size = source.metadata().await.expect("stat sample").len();
        sampled_source_digest(&mut source, size, path, &|_| {})
            .await
            .expect("sampled digest")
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
    async fn hevc_full_attestation_observes_changes_outside_the_old_sample() {
        let dir = tempfile::tempdir().expect("HEVC regression fixture");
        let path = dir.path().join("copy-source.bin");
        let size = 70 * 1024 * 1024;
        tokio::fs::write(&path, filler(size))
            .await
            .expect("HEVC regression fixture");
        let file = sampled_file(path.clone());
        let sampled = attest_source("node", &file, None, &|_| {})
            .await
            .expect("HEVC regression fixture");
        let progress = std::sync::atomic::AtomicU64::new(0);
        let full = attest_copy_source("node", &file, Some(&sampled.observation), &|bytes| {
            progress.store(bytes, std::sync::atomic::Ordering::Relaxed);
        })
        .await
        .expect("HEVC regression fixture");
        assert_eq!(
            progress.load(std::sync::atomic::Ordering::Relaxed),
            size as u64
        );
        assert_eq!(copy_attestation_read_bytes(&file), size as u64);
        assert_ne!(
            full.observation.source_sha256,
            sampled.observation.source_sha256
        );
        assert_eq!(
            full.observation.object_version,
            inspect_copy_source(&file)
                .await
                .expect("HEVC regression fixture")
        );
        assert!(
            source_still_matches(&full.handle, &full.observation).expect("HEVC regression fixture")
        );
        // A memo in the full regime is reused without another whole-file read.
        let memo = attest_copy_source("node", &file, Some(&full.observation), &|_| {
            panic!("memo must avoid I/O")
        })
        .await
        .expect("HEVC regression fixture");
        assert_eq!(
            memo.observation.source_sha256,
            full.observation.source_sha256
        );
        let offset = sampled_extents(size as u64)[0].1;
        assert!(offset < sampled_extents(size as u64)[1].0);
        use tokio::io::AsyncWriteExt;
        let mut writer = tokio::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .await
            .expect("HEVC regression fixture");
        writer
            .seek(SeekFrom::Start(offset))
            .await
            .expect("HEVC regression fixture");
        writer
            .write_all(&[0xff])
            .await
            .expect("HEVC regression fixture");
        writer.flush().await.expect("HEVC regression fixture");
        let changed = sampled_file(path.clone());
        let sampled_after = attest_source("node", &changed, None, &|_| {})
            .await
            .expect("HEVC regression fixture");
        let full_after = attest_copy_source("node", &changed, None, &|_| {})
            .await
            .expect("HEVC regression fixture");
        assert_eq!(
            sampled_after.observation.source_sha256,
            sampled.observation.source_sha256
        );
        assert_ne!(
            full_after.observation.source_sha256,
            full.observation.source_sha256
        );
    }

    #[tokio::test]
    async fn attest_source_reports_progress_and_costs_a_fixed_read() {
        let dir = tempfile::tempdir().expect("sample dir");
        let path = dir.path().join("progress.bin");
        let size = 70 * 1024 * 1024;
        tokio::fs::write(&path, filler(size))
            .await
            .expect("write sample");
        let file = sampled_file(path);

        let seen = std::sync::Mutex::new(Vec::new());
        let attested = attest_source("progress-node", &file, None, &|bytes| {
            seen.lock().expect("progress lock").push(bytes);
        })
        .await
        .expect("attest sampled source");
        assert_eq!(attested.observation.source_sha256.len(), 64);

        let seen = seen.into_inner().expect("progress values");
        assert_eq!(
            seen.len() as u64,
            SAMPLE_EXTENTS,
            "one report per extent read"
        );
        assert!(
            seen.windows(2).all(|pair| pair[1] > pair[0]),
            "progress must be monotonic: {seen:?}"
        );
        assert_eq!(
            seen.last().copied(),
            Some(SAMPLE_WHOLE_FILE_LIMIT),
            "a 70 MiB source costs exactly the sample, not the file"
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

    #[tokio::test]
    async fn attest_source_refuses_a_source_that_shrank_under_it() {
        let dir = tempfile::tempdir().expect("sample dir");
        let path = dir.path().join("shrank.bin");
        let size = 70 * 1024 * 1024;
        tokio::fs::write(&path, filler(size))
            .await
            .expect("write sample");
        // The scanner's identity is taken while the file is whole, so the
        // attestation begins believing the file is 70 MiB.
        let file = sampled_file(path.clone());
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .expect("reopen for truncate")
            .set_len(4 * 1024 * 1024)
            .expect("truncate");

        let error = attest_source("short-node", &file, None, &|_| {})
            .await
            .err()
            .expect("a truncated source cannot be attested");
        assert_eq!(
            error,
            "source no longer matches the scanner's size/mtime identity"
        );
    }

    #[test]
    fn every_object_version_carries_the_attestation_regime() {
        // The memo table has no column saying how a digest was computed, so
        // the regime has to live in the key the memo is matched by. Without
        // it, a node holding a pre-sampling observation keeps a whole-file
        // digest forever, gets a different cache key from every other node,
        // and neither can hydrate the other's artifact.
        let dir = tempfile::tempdir().expect("version dir");
        let path = dir.path().join("versioned.bin");
        std::fs::write(&path, b"versioned").expect("write");
        #[cfg(unix)]
        let version =
            object_version(&std::fs::metadata(&path).expect("stat")).expect("object version");
        #[cfg(windows)]
        let version = windows_object_version(&std::fs::File::open(&path).expect("open"))
            .expect("object version");
        assert!(
            version.starts_with(&format!("{ATTESTATION_REGIME}:")),
            "object_version must be regime-scoped, got {version}"
        );
        assert_eq!(ATTESTATION_REGIME, "s1");
    }

    fn full_key(node_id: &str, file: &MediaFile) -> FullDigestKey {
        #[cfg(unix)]
        let version =
            object_version(&std::fs::metadata(&file.path).expect("stat")).expect("object version");
        #[cfg(windows)]
        let version = windows_object_version(&std::fs::File::open(&file.path).expect("open"))
            .expect("object version");
        FullDigestKey {
            node_id: node_id.to_owned(),
            file_id: file.id,
            object_version: format!("{FULL_COPY_PREFIX}{version}"),
            size: file.size as u64,
        }
    }

    /// Take what is left of the current poll's cooperative budget, so the
    /// next tokio resource this task polls parks it. Polling
    /// `consume_budget` with a waker that does nothing takes one unit each
    /// time and is pending once none is left; a poll with no budget (outside
    /// a runtime) never is, hence the bound.
    fn spend_cooperative_budget() {
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        for _ in 0..1024 {
            let unit = std::pin::pin!(tokio::task::consume_budget());
            if std::future::Future::poll(unit, &mut context).is_pending() {
                return;
            }
        }
        panic!("the attempt is polled without a cooperative budget; it cannot be parked");
    }

    /// Run a whole-file attestation and drop it once it has read `past` bytes,
    /// the way a playback preemption drops the attempt future.
    ///
    /// A dropped future stops at the await it is parked on, so the attempt
    /// has to park once after it reports `past`. Reading does not promise
    /// that: `tokio::fs::File` hands each read to a blocking thread, and when
    /// that thread finishes before the attempt polls it (one CPU, a loaded
    /// runner) the read is ready at once, the attempt hashes on to the end of
    /// the fixture inside a single poll, and there was nothing left to
    /// preempt. So the report spends the poll's cooperative budget: tokio
    /// then parks the attempt at its next blocking read whatever the thread
    /// did, and the biased select below sees `stop` first.
    async fn preempt_full_attestation(node_id: &str, file: &MediaFile, past: u64) {
        let stop = tokio::sync::Notify::new();
        let report = |bytes: u64| {
            if bytes >= past {
                stop.notify_one();
                spend_cooperative_budget();
            }
        };
        tokio::select! {
            biased;
            () = stop.notified() => {}
            result = attest_copy_source(node_id, file, None, &report) => panic!(
                "the attempt was meant to be preempted, but it finished: {:?}",
                result.map(|attested| attested.observation.source_sha256)
            ),
        }
    }

    /// Records the first progress report, which on a resumed attempt is the
    /// offset it resumed from.
    async fn first_progress_and_digest(node_id: &str, file: &MediaFile) -> (u64, String) {
        let first = std::sync::Mutex::new(None);
        let attested = attest_copy_source(node_id, file, None, &|bytes| {
            first.lock().expect("progress lock").get_or_insert(bytes);
        })
        .await
        .expect("whole-file attestation");
        let first = first
            .into_inner()
            .expect("progress values")
            .expect("at least one progress report");
        (first, attested.observation.source_sha256)
    }

    #[tokio::test]
    async fn cooperative_service_quanta_smaller_than_periodic_checkpoint_still_advance_hashing() {
        let directory = tempfile::tempdir().expect("service quantum fixture");
        let path = directory.path().join("finite-grants.bin");
        let bytes = filler(3 * HASH_CHUNK + 17);
        tokio::fs::write(&path, &bytes).await.expect("source");
        let file = sampled_file(path);
        let node = "bounded-service-quantum-node";
        let key = full_key(node, &file);
        for quantum in 1..=3 {
            let cancellation = tokio_util::sync::CancellationToken::new();
            let signal = cancellation.clone();
            let report = |offset| {
                if offset >= quantum * HASH_CHUNK as u64 {
                    signal.cancel();
                }
            };
            let result = plurx_core::process::bounded::cancellable(
                cancellation,
                attest_copy_source(node, &file, None, &report),
            )
            .await;
            assert!(result.is_err(), "the finite service grant yielded");
            let saved = full_digest_checkpoints()
                .load(&key)
                .expect("each settled quantum checkpoints");
            assert_eq!(saved.offset, quantum * HASH_CHUNK as u64);
            assert!(saved.offset < FULL_DIGEST_CHECKPOINT_BYTES);
        }
        let (from, digest) = first_progress_and_digest(node, &file).await;
        assert_eq!(from, 3 * HASH_CHUNK as u64);
        let mut expected = Sha256::new();
        expected.update(source_digest::DOMAIN);
        expected.update((bytes.len() as u64).to_be_bytes());
        expected.update(bytes);
        assert_eq!(digest, hex::encode(expected.finalize()));
    }

    /// The incident shape: a 79.5 GB source preempted every few minutes never
    /// finished, because each attempt began again at byte 0. A resumed
    /// attempt starts from the last checkpoint and still produces exactly the
    /// digest an uninterrupted read of every byte produces.
    #[tokio::test]
    async fn a_preempted_full_attestation_resumes_and_matches_an_uninterrupted_read() {
        let dir = tempfile::tempdir().expect("resume fixture");
        let path = dir.path().join("resume.bin");
        let size = 6 * FULL_DIGEST_CHECKPOINT_BYTES as usize + 1_234;
        tokio::fs::write(&path, filler(size))
            .await
            .expect("resume fixture");
        let file = sampled_file(path);
        let (from_zero, reference) =
            first_progress_and_digest("resume-reference-node", &file).await;
        assert!(
            from_zero <= HASH_CHUNK as u64,
            "a fresh attempt starts at 0"
        );

        let node = "resume-node";
        let past = 2 * FULL_DIGEST_CHECKPOINT_BYTES + HASH_CHUNK as u64;
        preempt_full_attestation(node, &file, past).await;
        let (resumed_from, resumed) = first_progress_and_digest(node, &file).await;
        assert!(
            resumed_from >= 2 * FULL_DIGEST_CHECKPOINT_BYTES && resumed_from < size as u64,
            "the second attempt resumes at the checkpoint, not byte 0: {resumed_from}"
        );
        assert_eq!(
            resumed, reference,
            "resuming must not change what the digest covers"
        );

        // The caller may still discard a finished digest (playback preempts it
        // before it is recorded). The retry re-checks identity and reads nothing.
        let (again_from, again) = first_progress_and_digest(node, &file).await;
        assert_eq!(
            again_from, size as u64,
            "a finished digest is resumed at the end of the file"
        );
        assert_eq!(again, reference);
    }

    /// Two preemptions in a row: the second attempt is dropped before it
    /// reaches a checkpoint of its own, and the third must still resume from
    /// the first attempt's progress rather than from 0.
    #[tokio::test]
    async fn an_attempt_preempted_before_its_first_checkpoint_keeps_the_earlier_one() {
        let dir = tempfile::tempdir().expect("resume fixture");
        let path = dir.path().join("twice.bin");
        let size = 6 * FULL_DIGEST_CHECKPOINT_BYTES as usize + 77;
        tokio::fs::write(&path, filler(size))
            .await
            .expect("resume fixture");
        let file = sampled_file(path);
        let node = "twice-node";
        preempt_full_attestation(node, &file, 2 * FULL_DIGEST_CHECKPOINT_BYTES + 1).await;
        // Resumes at >= 2 checkpoints and is dropped one chunk later, well
        // before 3 checkpoints.
        preempt_full_attestation(node, &file, 2 * FULL_DIGEST_CHECKPOINT_BYTES + 1).await;
        let (resumed_from, digest) = first_progress_and_digest(node, &file).await;
        assert!(
            resumed_from >= 2 * FULL_DIGEST_CHECKPOINT_BYTES,
            "the earlier progress survived the second preemption: {resumed_from}"
        );
        let (_, reference) = first_progress_and_digest("twice-reference-node", &file).await;
        assert_eq!(digest, reference);
    }

    /// A source rewritten between attempts has a different identity, so the
    /// checkpoint for the old bytes is refused and the new bytes are hashed
    /// from the start.
    #[tokio::test]
    async fn a_checkpoint_is_refused_once_the_source_identity_moves() {
        let dir = tempfile::tempdir().expect("resume fixture");
        let path = dir.path().join("rewritten.bin");
        let size = 6 * FULL_DIGEST_CHECKPOINT_BYTES as usize + 9;
        let original = filler(size);
        tokio::fs::write(&path, &original)
            .await
            .expect("resume fixture");
        let file = sampled_file(path.clone());
        let node = "rewrite-node";
        preempt_full_attestation(node, &file, 3 * FULL_DIGEST_CHECKPOINT_BYTES).await;
        let stale = full_key(node, &file);
        assert!(
            full_digest_checkpoints().load(&stale).is_some(),
            "the preempted attempt left a checkpoint"
        );

        // Same size, different bytes in the region the checkpoint already
        // covers. Only the identity can tell the attempt not to trust it.
        let mut rewritten = original;
        rewritten[17] ^= 0xff;
        tokio::fs::write(&path, &rewritten)
            .await
            .expect("rewrite fixture");
        let file = sampled_file(path);
        assert_ne!(full_key(node, &file), stale, "a rewrite moves the identity");

        let (resumed_from, digest) = first_progress_and_digest(node, &file).await;
        assert!(
            resumed_from <= HASH_CHUNK as u64,
            "the stale checkpoint must not be resumed: {resumed_from}"
        );
        let (_, reference) = first_progress_and_digest("rewrite-reference-node", &file).await;
        assert_eq!(digest, reference, "the new bytes are what is attested");
        assert!(
            full_digest_checkpoints().load(&stale).is_none(),
            "the unusable checkpoint is gone"
        );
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
