//! Descriptor-bound source identity and local open policies.

use plurx_core::domain::MediaFile;
use plurxd_base::admitted_work;
use std::io::{self, Read, Seek, SeekFrom};
use std::ops::Deref;
use std::path::Path;
#[cfg(test)]
use std::path::PathBuf;

/// The attestation regime, stamped onto every `object_version` this build
/// records and compares.
///
/// This is what actually makes a layout change migrate. A memo is matched by
/// `object_version` alone — the table has no column saying how its digest was
/// computed — so without this prefix, changing the fragment-index sample domain would rehash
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
/// this token whenever the fragment-index sample domain or extent layout moves.
#[cfg(any(windows, test))]
pub(crate) const ATTESTATION_REGIME: &str = "s1";

pub(crate) const FULL_COPY_PREFIX: &str = "hevc-full-v1:";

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
pub(crate) fn describe_object_version_drift(before: &str, after: &str) -> String {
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
        tracing::debug!(
            target: "plurxd::fragment_index_cluster",
            "original source opener result unobserved; cleanup remains unknown"
        );
    }
}

#[cfg(test)]
pub(crate) type PlaybackOpenAfterOpen = std::sync::Arc<dyn Fn(&std::fs::File) + Send + Sync>;
#[cfg(test)]
pub(crate) type LegacyOpenAfterMetadata =
    std::sync::Arc<dyn Fn(&std::fs::File, &std::fs::Metadata) + Send + Sync>;
#[cfg(test)]
tokio::task_local! {
    // Per-call fixture gate AFTER the actual native open, inside the SAME
    // blocking job. No production hook/frame field or replacement opener.
    pub(crate) static PLAYBACK_OPEN_AFTER_OPEN: PlaybackOpenAfterOpen;
    // Distinct fixture phase after the SAME worker's actual fstat. It can
    // gate a real returning File/Metadata result, never certify its disposal.
    pub(crate) static LEGACY_OPEN_AFTER_METADATA: LegacyOpenAfterMetadata;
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

pub(crate) fn local_object_version(version: &str) -> &str {
    version.strip_prefix(FULL_COPY_PREFIX).unwrap_or(version)
}

pub(crate) fn scanner_identity_matches(
    metadata: &std::fs::Metadata,
    file: &MediaFile,
) -> Result<(), String> {
    if !plurx_core::source_identity::SourceIdentity::scanner_matches(
        metadata, file.size, file.mtime,
    ) {
        return Err("source no longer matches the scanner's size/mtime identity".to_owned());
    }
    Ok(())
}

#[cfg(unix)]
pub(crate) fn object_version(metadata: &std::fs::Metadata) -> Result<String, String> {
    crate::availability::StatObject::from_metadata(metadata)
        .map(|object| stat_object_version(&object))
        .ok_or_else(|| "this platform's stat names no source object".to_owned())
}

/// The one rendering of a stat-named source object, shared by the attesting
/// paths and item detail's observation-based lookup.
pub(crate) fn stat_object_version(object: &crate::availability::StatObject) -> String {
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

#[cfg(windows)]
pub(crate) fn windows_object_version(file: &std::fs::File) -> Result<String, String> {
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

pub(crate) fn unix_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis().min(i64::MAX as u128) as i64)
        .unwrap_or(0)
}
