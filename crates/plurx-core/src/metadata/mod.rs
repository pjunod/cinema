//! Metadata enrichment.
//!
//! Matches scanned items against a provider (TMDB in Phase 1; AniDB/AniList
//! join in Phase 2) and writes titles, overviews, IDs, and cached artwork
//! back through the store. Provider responses and artwork are cached locally
//! so a library keeps working offline once enriched (REQ-META-4).

pub mod anilist;
pub mod book;
pub mod budget;
pub mod classification;
pub mod genres;
pub mod local;
pub mod omdb;
pub mod ratings;
pub mod title_logo;
pub mod tmdb;

use std::collections::{BTreeMap, HashSet};
#[cfg(unix)]
use std::ffi::CString;
#[cfg(unix)]
use std::fs::File;
use std::io::Write;
#[cfg(unix)]
use std::os::fd::{FromRawFd, RawFd};
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::StreamExt;
use sha2::{Digest, Sha256};

pub use anilist::AniListClient;
pub use omdb::OmdbClient;
pub use tmdb::TmdbClient;

use crate::domain::{ArtworkAttempt, ItemKind, MetadataPatch};
use crate::store::{ArtworkRepairFence, PublicationStore, Store};

pub(crate) const PROVIDER_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
pub(crate) const PROVIDER_READ_TIMEOUT: Duration = Duration::from_secs(10);
pub(crate) const PROVIDER_TOTAL_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const PROVIDER_CALL_BUDGET: Duration = Duration::from_secs(60);
pub(crate) const ITEM_ENRICH_DEADLINE: Duration = Duration::from_secs(120);
pub(crate) const PROVIDER_JSON_MAX_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug, Clone, Copy, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Provider {
    Tmdb,
    AniList,
}

impl Provider {
    const ALL: [Self; 2] = [Self::Tmdb, Self::AniList];

    const fn index(self) -> usize {
        match self {
            Self::Tmdb => 0,
            Self::AniList => 1,
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Tmdb => "tmdb",
            Self::AniList => "anilist",
        }
    }
}

#[derive(Clone, Copy)]
pub(crate) enum ProviderOutcome {
    Ok,
    Status,
    Timeout,
    BodyBound,
    Error,
}

impl ProviderOutcome {
    const ALL: [Self; 5] = [
        Self::Ok,
        Self::Status,
        Self::Timeout,
        Self::BodyBound,
        Self::Error,
    ];

    const fn index(self) -> usize {
        match self {
            Self::Ok => 0,
            Self::Status => 1,
            Self::Timeout => 2,
            Self::BodyBound => 3,
            Self::Error => 4,
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Status => "status",
            Self::Timeout => "timeout",
            Self::BodyBound => "body_bound",
            Self::Error => "error",
        }
    }
}

static PROVIDER_REQUESTS: [AtomicU64; 10] = [const { AtomicU64::new(0) }; 10];
static ENRICH_ITEM_DEADLINES: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static CLIENT_BUILD_WARNING_LOGGED: AtomicBool = AtomicBool::new(false);

pub(crate) fn record_provider_request(provider: Provider, outcome: ProviderOutcome) {
    PROVIDER_REQUESTS[provider.index() * ProviderOutcome::ALL.len() + outcome.index()]
        .fetch_add(1, Ordering::Relaxed);
}

fn record_item_deadline(provider: Provider) {
    ENRICH_ITEM_DEADLINES[provider.index()].fetch_add(1, Ordering::Relaxed);
}

pub(crate) fn provider_outcome(error: &crate::error::MetadataError) -> ProviderOutcome {
    match error {
        crate::error::MetadataError::Status(_) => ProviderOutcome::Status,
        crate::error::MetadataError::Timeout(_) => ProviderOutcome::Timeout,
        crate::error::MetadataError::BodyBound(_) => ProviderOutcome::BodyBound,
        crate::error::MetadataError::Http(_)
        | crate::error::MetadataError::Parse(_)
        | crate::error::MetadataError::NotConfigured
        // Never recorded: no request was made (`record_provider_result`).
        | crate::error::MetadataError::Unavailable => ProviderOutcome::Error,
    }
}

/// Count one provider call's outcome, unless the call was never sent.
pub(crate) fn record_provider_result<T>(
    provider: Provider,
    result: &Result<T, crate::error::MetadataError>,
) {
    match result {
        Ok(_) => record_provider_request(provider, ProviderOutcome::Ok),
        Err(crate::error::MetadataError::Unavailable) => {}
        Err(error) => record_provider_request(provider, provider_outcome(error)),
    }
}

/// Whether one provider host is still worth asking in this pass.
///
/// A client is built per enrichment pass, and this lives in the client, so
/// it lasts exactly one pass and the next pass starts healthy — the
/// scheduled scan and the artwork retry sweep are the retry; there is no
/// timer here. It trips on the first call whose *transport* failed (refused,
/// connect or read timeout) after the call's own retry loop had spent its
/// attempts; an HTTP status, a parse failure or a rate-limit wait never
/// trips it, because each of those is a provider that answered.
///
/// Before this, a blackholed TMDB cost every title the full call budget —
/// three 5 s connect timeouts plus backoff, about 16.5 s — serially, so a
/// 2,000-title library would sit in "enriching" for about nine hours to learn one
/// fact (LAB2-EVIDENCE-2026-10-11 §5, C-02).
#[derive(Debug, Default)]
pub(crate) struct HostHealth(std::sync::OnceLock<String>);

impl HostHealth {
    /// `Err(Unavailable)` once the host has failed in this pass.
    pub(crate) fn check(&self) -> Result<(), crate::error::MetadataError> {
        match self.0.get() {
            Some(_) => Err(crate::error::MetadataError::Unavailable),
            None => Ok(()),
        }
    }

    /// Convert a transport error, tripping the host if it says the provider
    /// is unreachable rather than that one exchange went wrong.
    pub(crate) fn failed(&self, error: reqwest::Error) -> crate::error::MetadataError {
        let unreachable = error.is_connect() || error.is_timeout();
        let error = request_error(error);
        if unreachable {
            let _ = self.0.set(error.to_string());
        }
        error
    }

    /// The failure that tripped the host, URL already stripped.
    pub(crate) fn cause(&self) -> Option<&str> {
        self.0.get().map(String::as_str)
    }
}

pub(crate) fn provider_client(
    provider: Provider,
    builder: reqwest::ClientBuilder,
) -> reqwest::Client {
    builder.build().unwrap_or_else(|error| {
        if !CLIENT_BUILD_WARNING_LOGGED.swap(true, Ordering::Relaxed) {
            tracing::warn!(
                provider = provider.label(),
                error = %error,
                "provider client could not apply deadlines; using the default client"
            );
        }
        reqwest::Client::new()
    })
}

/// A transport failure as a `MetadataError`, with the request URL removed.
///
/// reqwest's `Display` for an error names the full URL, and TMDB's v3
/// credential is a query parameter, so every TMDB timeout used to write the
/// API key into the ERROR log and the enrichment report's problem lines
/// (LAB2-EVIDENCE-2026-10-11 N1). The URL tells an operator nothing the line
/// does not already say — the provider and the title are on it — so it never
/// leaves the client layer, for any provider.
pub(crate) fn request_error(error: reqwest::Error) -> crate::error::MetadataError {
    let error = error.without_url();
    if error.is_timeout() {
        crate::error::MetadataError::Timeout(error.to_string())
    } else {
        crate::error::MetadataError::Http(error.to_string())
    }
}

pub(crate) async fn bounded_json_response(
    response: reqwest::Response,
) -> Result<Vec<u8>, crate::error::MetadataError> {
    if response
        .content_length()
        .is_some_and(|length| length > PROVIDER_JSON_MAX_BYTES)
    {
        return Err(crate::error::MetadataError::BodyBound(
            PROVIDER_JSON_MAX_BYTES,
        ));
    }
    let mut body = response.bytes_stream();
    let mut bytes = Vec::new();
    while let Some(chunk) = budget::cancellable(body.next()).await? {
        let chunk = chunk.map_err(request_error)?;
        if bytes.len().saturating_add(chunk.len()) > PROVIDER_JSON_MAX_BYTES as usize {
            return Err(crate::error::MetadataError::BodyBound(
                PROVIDER_JSON_MAX_BYTES,
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

/// Render fixed-cardinality metadata-provider request and item-deadline metrics.
pub fn prometheus_provider_requests() -> String {
    use std::fmt::Write;

    let mut out = String::from(
        "# HELP plurx_provider_requests_total Metadata-provider calls by bounded outcome.\n\
         # TYPE plurx_provider_requests_total counter\n",
    );
    for provider in Provider::ALL {
        for outcome in ProviderOutcome::ALL {
            let count = PROVIDER_REQUESTS
                [provider.index() * ProviderOutcome::ALL.len() + outcome.index()]
            .load(Ordering::Relaxed);
            let _ = writeln!(
                out,
                "plurx_provider_requests_total{{provider=\"{}\",outcome=\"{}\"}} {count}",
                provider.label(),
                outcome.label()
            );
        }
    }
    out.push_str(
        "# HELP plurx_enrich_item_deadlines_total Enrichment items stopped by their total deadline.\n\
         # TYPE plurx_enrich_item_deadlines_total counter\n",
    );
    for provider in Provider::ALL {
        let count = ENRICH_ITEM_DEADLINES[provider.index()].load(Ordering::Relaxed);
        let _ = writeln!(
            out,
            "plurx_enrich_item_deadlines_total{{provider=\"{}\"}} {count}",
            provider.label()
        );
    }
    out
}

/// Poster width bucket — small enough to be snappy in a grid, sharp on TV.
const POSTER_SIZE: &str = "w500";
// Backdrops and episode stills become full-width television heroes. The old
// w1280/w300 cache buckets were visibly upscaled there, especially the w300
// episode art. These files are downloaded once and then served locally, so
// keeping TMDB's source resolution is the right tradeoff for large screens.
const BACKDROP_SIZE: &str = "original";
const STILL_SIZE: &str = "original";

/// One ceiling shared by every artwork producer, clustered replication, and
/// the serving path. Publishing bytes a voter can never serve creates a
/// permanent repair loop, so producer limits are part of the storage format.
pub const MAX_ARTWORK_BYTES: u64 = 15 * 1024 * 1024;

/// Select the exact already-published artwork generation that these bytes can
/// safely recreate. Legacy unversioned names remain repairable, while newer
/// fenced publications authenticate the same 64-bit digest prefix used by
/// [`PublicationStore::scoped_artwork_filename`].
pub(crate) fn matching_materialized_artwork_filename(
    legacy_filename: &str,
    bytes: &[u8],
    expected: &[String],
) -> Option<String> {
    let path = Path::new(legacy_filename);
    let stem = path.file_stem()?.to_str()?;
    let digest = hex::encode(Sha256::digest(bytes));
    let versioned = match path.extension().and_then(|value| value.to_str()) {
        Some(extension) => format!("{stem}-c{}.{}", &digest[..16], extension),
        None => format!("{stem}-c{}", &digest[..16]),
    };
    if expected.iter().any(|candidate| candidate == &versioned) {
        Some(versioned)
    } else if expected
        .iter()
        .any(|candidate| candidate == legacy_filename)
    {
        Some(legacy_filename.to_owned())
    } else {
        None
    }
}

pub(crate) async fn bounded_artwork_response(
    response: reqwest::Response,
) -> Result<Vec<u8>, crate::error::MetadataError> {
    if response
        .content_length()
        .is_some_and(|length| length > MAX_ARTWORK_BYTES)
    {
        return Err(crate::error::MetadataError::BodyBound(MAX_ARTWORK_BYTES));
    }
    let mut body = response.bytes_stream();
    let mut bytes = Vec::new();
    while let Some(chunk) = budget::cancellable(body.next()).await? {
        let chunk = chunk.map_err(request_error)?;
        if bytes.len().saturating_add(chunk.len()) > MAX_ARTWORK_BYTES as usize {
            return Err(crate::error::MetadataError::BodyBound(MAX_ARTWORK_BYTES));
        }
        bytes.extend_from_slice(&chunk);
    }
    if bytes.is_empty() {
        return Err(crate::error::MetadataError::Parse(
            "artwork response was empty".to_owned(),
        ));
    }
    Ok(bytes)
}

/// Cap on the problem lines one pass records, mirroring `ScanReport`'s: past
/// it only a trailing summary is added. A refresh of a library whose provider
/// is down would otherwise put one line per title into an HTTP response.
const MAX_PROBLEMS: usize = 40;

/// Removes an unpublished artwork file even when the writing future is
/// cancelled. The synchronous unlink is intentional: `Drop` cannot await,
/// and leaving a partial file is worse than a tiny best-effort filesystem
/// call during cancellation.
#[cfg(unix)]
struct UnpublishedArtwork {
    directory_fd: RawFd,
    name: CString,
    published: bool,
}

#[cfg(unix)]
impl UnpublishedArtwork {
    fn new(directory_fd: RawFd, name: CString) -> Self {
        Self {
            directory_fd,
            name,
            published: false,
        }
    }

    fn published(&mut self) {
        self.published = true;
    }
}

#[cfg(unix)]
impl Drop for UnpublishedArtwork {
    fn drop(&mut self) {
        if !self.published {
            unsafe {
                libc::unlinkat(self.directory_fd, self.name.as_ptr(), 0);
            }
        }
    }
}

#[cfg(windows)]
struct UnpublishedArtwork {
    directory: crate::fs_secure::SecureDirectory,
    name: String,
    published: bool,
}

#[cfg(windows)]
impl UnpublishedArtwork {
    fn new(directory: crate::fs_secure::SecureDirectory, name: String) -> Self {
        Self {
            directory,
            name,
            published: false,
        }
    }

    fn published(&mut self) {
        self.published = true;
    }
}

#[cfg(windows)]
impl Drop for UnpublishedArtwork {
    fn drop(&mut self) {
        if !self.published {
            let _ = self.directory.unlink_child_blocking(&self.name);
        }
    }
}

#[derive(Default)]
struct ArtworkPublicationState {
    cancelled: bool,
    finished: bool,
}

/// Marks an in-flight blocking publication cancelled. The blocking worker
/// owns the temporary-file guard and checks this state while holding the same
/// lock used for rename, so cancellation and publication have a defined
/// order: either cancellation wins and the temp is removed, or the complete
/// rename wins before cancellation returns.
struct CancelArtworkPublication(Arc<std::sync::Mutex<ArtworkPublicationState>>);

impl Drop for CancelArtworkPublication {
    fn drop(&mut self) {
        let mut state = self.0.lock().unwrap_or_else(|error| error.into_inner());
        if !state.finished {
            state.cancelled = true;
        }
    }
}

static ARTWORK_PUBLICATIONS: std::sync::OnceLock<std::sync::Mutex<HashSet<PathBuf>>> =
    std::sync::OnceLock::new();

struct ArtworkPublicationSlot(PathBuf);

impl ArtworkPublicationSlot {
    fn claim(target: &Path) -> std::io::Result<Self> {
        let target = target.to_path_buf();
        let mut active = ARTWORK_PUBLICATIONS
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if !active.insert(target.clone()) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WouldBlock,
                "artwork publication is already in flight",
            ));
        }
        Ok(Self(target))
    }
}

impl Drop for ArtworkPublicationSlot {
    fn drop(&mut self) {
        ARTWORK_PUBLICATIONS
            .get_or_init(Default::default)
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .remove(&self.0);
    }
}

/// Exclusive process-local right to publish one final artwork path. It can be
/// held across the replicated metadata write so an older materializer cannot
/// win the path between catalogue publication and byte publication.
#[doc(hidden)]
pub struct ArtworkPublicationReservation {
    target: PathBuf,
    _slot: ArtworkPublicationSlot,
}

#[doc(hidden)]
pub fn reserve_artwork_publication(
    target: PathBuf,
) -> std::io::Result<ArtworkPublicationReservation> {
    let slot = ArtworkPublicationSlot::claim(&target)?;
    Ok(ArtworkPublicationReservation {
        target,
        _slot: slot,
    })
}

type BeforeArtworkPublish = Option<Box<dyn FnOnce() + Send + 'static>>;

async fn publish_artwork_with_reservation(
    reservation: ArtworkPublicationReservation,
    bytes: Vec<u8>,
    before_publish: BeforeArtworkPublish,
) -> std::io::Result<()> {
    let state = Arc::new(std::sync::Mutex::new(ArtworkPublicationState::default()));
    let cancellation = CancelArtworkPublication(Arc::clone(&state));
    let parent = reservation.target.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "artwork path has no parent directory",
        )
    })?;
    let filename = reservation
        .target
        .file_name()
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "artwork path has no filename",
            )
        })?
        .to_owned();
    let directory = crate::fs_secure::SecureDirectory::open(parent).await?;
    let result = tokio::task::spawn_blocking(move || {
        let ArtworkPublicationReservation {
            target: _,
            _slot: slot,
        } = reservation;
        let _slot = slot;
        #[cfg(unix)]
        {
            let filename = CString::new(filename.as_bytes()).map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "artwork filename contains a NUL byte",
                )
            })?;
            let temporary = CString::new(format!(
                ".{}.{}.tmp",
                filename.to_string_lossy(),
                uuid::Uuid::new_v4().simple()
            ))
            .map_err(|_| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "temporary artwork filename contains a NUL byte",
                )
            })?;
            let raw = unsafe {
                libc::openat(
                    directory.raw_fd(),
                    temporary.as_ptr(),
                    libc::O_WRONLY
                        | libc::O_CREAT
                        | libc::O_EXCL
                        | libc::O_NOFOLLOW
                        | libc::O_CLOEXEC,
                    0o600,
                )
            };
            if raw < 0 {
                return Err(std::io::Error::last_os_error());
            }
            let mut unpublished = UnpublishedArtwork::new(directory.raw_fd(), temporary);
            let mut temporary_file = unsafe { File::from_raw_fd(raw) };
            temporary_file.write_all(&bytes)?;
            temporary_file.sync_all()?;
            if let Some(before_publish) = before_publish {
                before_publish();
            }

            let mut publication = state.lock().unwrap_or_else(|error| error.into_inner());
            if publication.cancelled {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Interrupted,
                    "artwork publication was cancelled",
                ));
            }
            if unsafe {
                libc::renameat(
                    directory.raw_fd(),
                    unpublished.name.as_ptr(),
                    directory.raw_fd(),
                    filename.as_ptr(),
                )
            } != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            unpublished.published();
            if unsafe { libc::fsync(directory.raw_fd()) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
            publication.finished = true;
            Ok(())
        }
        #[cfg(windows)]
        {
            let filename = filename.to_str().ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "artwork filename is not valid Unicode",
                )
            })?;
            let temporary = format!(".{}.{}.tmp", filename, uuid::Uuid::new_v4().simple());
            let mut unpublished = UnpublishedArtwork::new(directory.clone(), temporary.clone());
            let mut temporary_file = directory.create_new_write_child_blocking(&temporary)?;
            temporary_file.write_all(&bytes)?;
            temporary_file.sync_all()?;
            if let Some(before_publish) = before_publish {
                before_publish();
            }

            let mut publication = state.lock().unwrap_or_else(|error| error.into_inner());
            if publication.cancelled {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::Interrupted,
                    "artwork publication was cancelled",
                ));
            }
            directory.rename_child_blocking(&temporary, filename)?;
            unpublished.published();
            publication.finished = true;
            Ok(())
        }
    })
    .await;
    drop(cancellation);
    match result {
        Ok(result) => result,
        Err(error) => Err(std::io::Error::other(format!(
            "artwork publication worker failed: {error}"
        ))),
    }
}

async fn publish_artwork_with(
    target: PathBuf,
    bytes: Vec<u8>,
    before_publish: BeforeArtworkPublish,
) -> std::io::Result<()> {
    let reservation = reserve_artwork_publication(target)?;
    publish_artwork_with_reservation(reservation, bytes, before_publish).await
}

/// Publish artwork through a same-directory temporary file so readers see
/// either the old complete image or the new complete image, never a partial
/// provider response. This is shared by TMDB and Books artwork.
#[doc(hidden)]
pub async fn write_artwork_atomically(target: &Path, bytes: &[u8]) -> std::io::Result<()> {
    publish_artwork_with(target.to_path_buf(), bytes.to_vec(), None).await
}

#[doc(hidden)]
pub async fn write_artwork_atomically_reserved(
    reservation: ArtworkPublicationReservation,
    bytes: &[u8],
) -> std::io::Result<()> {
    publish_artwork_with_reservation(reservation, bytes.to_vec(), None).await
}

/// Remove an unreferenced final file while retaining its publication slot and
/// the already-open parent capability. A pathname swap after validation can
/// therefore neither redirect the unlink nor race a later publisher.
#[doc(hidden)]
pub async fn remove_artwork_reserved(
    reservation: ArtworkPublicationReservation,
) -> std::io::Result<()> {
    let parent = reservation.target.parent().ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "artwork path has no parent directory",
        )
    })?;
    let filename = reservation
        .target
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "artwork path has no filename",
            )
        })?
        .to_owned();
    let directory = crate::fs_secure::SecureDirectory::open(parent).await?;
    let ArtworkPublicationReservation {
        target: _,
        _slot: slot,
    } = reservation;
    let _slot = slot;
    directory.unlink_child(&filename).await
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct EnrichReport {
    pub matched: usize,
    pub unmatched: usize,
    pub episodes_matched: usize,
    pub errors: usize,
    /// Human-readable problems, under the same contract
    /// `ScanReport::problems` carries: an `errors` count with nothing to click
    /// on is a dead end for whoever has to fix the library.
    ///
    /// It also carries failures that belong to no single title — chiefly
    /// "TMDB's genre vocabulary could not be fetched", which leaves every show
    /// in the pass without genres while every other field lands perfectly.
    /// Absent a line here that is invisible: the counts all read as success
    /// and the genre facets are simply, silently, empty.
    pub problems: Vec<String>,
    /// Titles this pass did not look up because their provider had already
    /// failed to answer in transport (see [`HostHealth`]). They are left
    /// exactly as they were, so the next scan selects them again.
    pub deferred: usize,
    /// The one line per unreachable provider host, also in `problems`. Kept
    /// apart so a scan can carry it into its own problems list, which is the
    /// one the operator sees after the run (`ScanReport` is what persists).
    pub provider_unavailable: Vec<String>,
}

impl EnrichReport {
    /// One problem per provider host that stopped being asked partway
    /// through the pass — however many titles that left behind — rather than
    /// one per title. Counted as an error: the pass really did fail to do
    /// what it was asked, and a green report would hide an outage.
    fn note_unreachable(&mut self, provider: &str, api: Option<&str>, images: Option<&str>) {
        let mut lines = Vec::new();
        if let Some(cause) = api {
            let n = self.deferred;
            let (titles, verb) = if n == 1 {
                ("title", "stays")
            } else {
                ("titles", "stay")
            };
            lines.push(format!(
                "{provider} could not be reached ({cause}), so this pass stopped asking it; \
                 {n} {titles} {verb} queued and the next scan retries them"
            ));
        }
        if let Some(cause) = images {
            lines.push(format!(
                "{provider}'s image server could not be reached ({cause}), so this pass \
                 stopped downloading from it; the missing artwork is retried by the next \
                 artwork sweep"
            ));
        }
        for line in lines {
            self.errors += 1;
            tracing::error!(provider, deferred = self.deferred, problem = %line, "metadata provider unreachable");
            self.note(line.clone());
            self.provider_unavailable.push(line);
        }
    }

    /// Record a problem, capped. Use this for anything that also bumps
    /// `errors` — never push directly, or the cap stops holding.
    fn note(&mut self, problem: String) {
        match self.problems.len().cmp(&MAX_PROBLEMS) {
            std::cmp::Ordering::Less => self.problems.push(problem),
            std::cmp::Ordering::Equal => self.problems.push(
                "…and more not listed — see the server log (Settings → System) \
                 for every one"
                    .to_owned(),
            ),
            std::cmp::Ordering::Greater => {}
        }
    }
}

/// A provider's genres as a patch field: `None` when it named none.
///
/// `Some(vec![])` is a *clear* to `apply_metadata`, and a provider that simply
/// has no genres for a title must not wipe a list an earlier, better-informed
/// pass stored. Same add-or-replace rule every other patch field follows.
fn genre_patch(genres: Vec<String>) -> Option<Vec<String>> {
    (!genres.is_empty()).then_some(genres)
}

/// Enrich every movie/show still lacking a TMDB id in the given library (or
/// all libraries when `None`). Artwork is written under `artwork_dir`; the
/// stored paths are relative filenames the API serves from that directory.
///
/// `only` restricts the pass to specific item ids — a targeted scan enriching
/// what it just placed, or the retry sweep re-fetching one poster. `None` is
/// the whole library, exactly as before.
pub async fn enrich_library(
    store: &dyn Store,
    tmdb: &TmdbClient,
    artwork_dir: &Path,
    library_id: Option<i64>,
    force: bool,
    only: Option<&[i64]>,
) -> EnrichReport {
    enrich_library_with_publication(
        &PublicationStore::unfenced(store),
        tmdb,
        artwork_dir,
        library_id,
        force,
        only,
    )
    .await
}

pub async fn enrich_library_with_publication(
    store: &PublicationStore<'_>,
    tmdb: &TmdbClient,
    artwork_dir: &Path,
    library_id: Option<i64>,
    force: bool,
    only: Option<&[i64]>,
) -> EnrichReport {
    enrich_library_for_targets_with_publication(
        store,
        tmdb,
        artwork_dir,
        library_id,
        force,
        only,
        only,
        None,
    )
    .await
}

/// Enrich a targeted TMDB tree while keeping provider-routing ancestors
/// separate from the rows the caller actually asked to repair.
///
/// `routes` is handed to the store so a season or episode can enter TMDB
/// through its show. `repairs` is the original requested set. A show present
/// only in `routes` contributes its stable TMDB id and is otherwise left
/// untouched: routing one blank episode must not rewrite a healthy show's
/// title or download its poster and backdrop again.
pub async fn enrich_library_for_targets(
    store: &dyn Store,
    tmdb: &TmdbClient,
    artwork_dir: &Path,
    library_id: Option<i64>,
    force: bool,
    routes: Option<&[i64]>,
    repairs: Option<&[i64]>,
) -> EnrichReport {
    enrich_library_for_targets_with_publication(
        &PublicationStore::unfenced(store),
        tmdb,
        artwork_dir,
        library_id,
        force,
        routes,
        repairs,
        None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub async fn enrich_library_for_targets_with_publication(
    store: &PublicationStore<'_>,
    tmdb: &TmdbClient,
    artwork_dir: &Path,
    library_id: Option<i64>,
    force: bool,
    routes: Option<&[i64]>,
    repairs: Option<&[i64]>,
    repair_fence: Option<&ArtworkRepairFence>,
) -> EnrichReport {
    enrich_library_for_targets_inner(
        store,
        tmdb,
        artwork_dir,
        library_id,
        force,
        routes,
        repairs,
        repair_fence,
        ITEM_ENRICH_DEADLINE,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn enrich_library_for_targets_inner(
    store: &PublicationStore<'_>,
    tmdb: &TmdbClient,
    artwork_dir: &Path,
    library_id: Option<i64>,
    force: bool,
    routes: Option<&[i64]>,
    repairs: Option<&[i64]>,
    repair_fence: Option<&ArtworkRepairFence>,
    item_deadline: Duration,
) -> EnrichReport {
    let mut report = EnrichReport::default();
    if let Err(e) = tokio::fs::create_dir_all(artwork_dir).await {
        tracing::error!(dir = %artwork_dir.display(), error = %e, "cannot create artwork dir");
        report.errors += 1;
        report.note(format!("cannot create `{}`: {e}", artwork_dir.display()));
        return report;
    }

    let items = match store
        .items_needing_metadata(library_id, force, routes)
        .await
    {
        Ok(items) => items,
        Err(e) => {
            tracing::error!(error = %e, "listing items needing metadata");
            report.errors += 1;
            report.note(format!("cannot list items needing metadata: {e}"));
            return report;
        }
    };

    for item in items {
        if crate::process::bounded::check_cancellation().is_err() {
            break;
        }
        // Not asked: TMDB already failed in transport in this pass. The item
        // is untouched, so the next scan selects it again.
        if tmdb.unreachable().is_some() {
            report.deferred += 1;
            continue;
        }
        let deadline_title = match item.year {
            Some(year) => format!("{} ({year})", item.title),
            None => item.title.clone(),
        };
        let item_work = async {
            let route_only = repairs.is_some_and(|ids| !ids.contains(&item.id));
            if route_only {
                if item.kind == ItemKind::Show {
                    // An enriched parent already has the provider identity needed
                    // to reach its seasons. Avoid even the show-details request:
                    // the ancestor is a route, not a refresh target.
                    let show_tmdb_id = if let Some(id) = item.tmdb_id {
                        Some(id)
                    } else {
                        let known = known_id(tmdb, &item).await;
                        match show_lookup(tmdb, &item, known).await {
                            Ok(Some(m)) => {
                                // The ancestor is route-only, but the identity we
                                // just resolved is durable routing state. Keeping
                                // it avoids paying for (and risking) the same title
                                // search on every child retry without refreshing
                                // any of the healthy show metadata.
                                let tmdb_id = m.tmdb_id;
                                if repair_fence.is_none() {
                                    apply(
                                        store,
                                        item.id,
                                        MetadataPatch {
                                            tmdb_id: Some(tmdb_id),
                                            ..Default::default()
                                        },
                                        &mut report,
                                        None,
                                    )
                                    .await;
                                }
                                Some(tmdb_id)
                            }
                            Ok(None) => {
                                report.unmatched += 1;
                                None
                            }
                            Err(_) if tmdb.unreachable().is_some() => {
                                report.deferred += 1;
                                None
                            }
                            Err(e) => {
                                tracing::error!(title = %item.title, error = %e, "show route lookup failed");
                                report.errors += 1;
                                report.note(format!(
                                    "`{}`: show route lookup failed: {e}",
                                    item.title
                                ));
                                None
                            }
                        }
                    };
                    if let Some(show_tmdb_id) = show_tmdb_id {
                        let _ = enrich_episodes(
                            store,
                            tmdb,
                            artwork_dir,
                            item.id,
                            show_tmdb_id,
                            repairs,
                            &mut report,
                            repair_fence,
                        )
                        .await;
                    }
                }
                return;
            }

            // An id, if one is already known, before any search. This is the
            // whole point: `"Heat (1995) Directors Cut Remux"` is a title a
            // search can get wrong, and a wrong match does not stay local — it
            // propagates into Trakt sync, which matches on TMDB id. When the
            // caller told us the id, guessing is strictly worse than obeying.
            let known = known_id(tmdb, &item).await;
            match item.kind {
                ItemKind::Movie => match movie_lookup(tmdb, &item, known).await {
                    Ok(Some(m)) => {
                        let poster = cache_image(
                            store,
                            tmdb,
                            artwork_dir,
                            item.id,
                            "poster",
                            m.poster_path.as_deref(),
                            POSTER_SIZE,
                        )
                        .await;
                        let backdrop = cache_image(
                            store,
                            tmdb,
                            artwork_dir,
                            item.id,
                            "backdrop",
                            m.backdrop_path.as_deref(),
                            BACKDROP_SIZE,
                        )
                        .await;
                        let patch = MetadataPatch {
                            title: Some(m.title),
                            year: m.year,
                            overview: m.overview,
                            tmdb_id: Some(m.tmdb_id),
                            imdb_id: m.imdb_id,
                            air_date: m.air_date,
                            runtime_ms: m.runtime_ms,
                            // `enriched: true` is still right — the provider DID
                            // answer, and the title and ids it gave are worth
                            // keeping. What used to be wrong was that this was the
                            // only thing recorded: a poster that failed to download
                            // left no trace at all, so the item read as finished.
                            // `artwork` is that trace.
                            artwork: poster.attempt.clone(),
                            poster_path: poster.file,
                            backdrop_path: backdrop.file,
                            // Free: the details call this lookup already made
                            // carries them. No branch, no second request.
                            genres: genre_patch(m.genres),
                            enriched: true,
                            ..Default::default()
                        };
                        if apply(store, item.id, patch, &mut report, repair_fence).await {
                            report.matched += 1;
                        }
                    }
                    Ok(None) => report.unmatched += 1,
                    // The failure that made TMDB unreachable, or a call not
                    // sent because of it: one line at the end says so.
                    Err(_) if tmdb.unreachable().is_some() => report.deferred += 1,
                    Err(e) => {
                        tracing::error!(title = %item.title, error = %e, "movie lookup failed");
                        report.errors += 1;
                        report.note(format!("`{}`: movie lookup failed: {e}", item.title));
                    }
                },
                ItemKind::Show => match show_lookup(tmdb, &item, known).await {
                    Ok(Some(m)) => {
                        let show_tmdb_id = m.tmdb_id;
                        let poster = cache_image(
                            store,
                            tmdb,
                            artwork_dir,
                            item.id,
                            "poster",
                            m.poster_path.as_deref(),
                            POSTER_SIZE,
                        )
                        .await;
                        let backdrop = cache_image(
                            store,
                            tmdb,
                            artwork_dir,
                            item.id,
                            "backdrop",
                            m.backdrop_path.as_deref(),
                            BACKDROP_SIZE,
                        )
                        .await;
                        let patch = MetadataPatch {
                            title: Some(m.title),
                            year: m.year,
                            overview: m.overview,
                            tmdb_id: Some(m.tmdb_id),
                            air_date: m.air_date,
                            artwork: poster.attempt.clone(),
                            poster_path: poster.file,
                            backdrop_path: backdrop.file,
                            // A show matched by id got these from its details
                            // body; one matched by search got them from the
                            // once-per-run genre vocabulary. Either way this is
                            // the only place either lands.
                            genres: genre_patch(m.genres),
                            // The show leaves the ordinary enrichment queue
                            // only after every local season below has had its
                            // provider pass. A deadline during that traversal
                            // must keep this partially written parent retryable.
                            enriched: false,
                            ..Default::default()
                        };
                        if !apply(store, item.id, patch, &mut report, repair_fence).await {
                            return;
                        }
                        if enrich_episodes(
                            store,
                            tmdb,
                            artwork_dir,
                            item.id,
                            show_tmdb_id,
                            repairs,
                            &mut report,
                            repair_fence,
                        )
                        .await
                            && apply(
                                store,
                                item.id,
                                MetadataPatch {
                                    enriched: true,
                                    ..Default::default()
                                },
                                &mut report,
                                repair_fence,
                            )
                            .await
                        {
                            report.matched += 1;
                        }
                    }
                    Ok(None) => report.unmatched += 1,
                    Err(_) if tmdb.unreachable().is_some() => report.deferred += 1,
                    Err(e) => {
                        tracing::error!(title = %item.title, error = %e, "show lookup failed");
                        report.errors += 1;
                        report.note(format!("`{}`: show lookup failed: {e}", item.title));
                    }
                },
                _ => {}
            }
        };
        if tokio::time::timeout(item_deadline, item_work)
            .await
            .is_err()
        {
            record_item_deadline(Provider::Tmdb);
            report.errors += 1;
            tracing::error!(title = %deadline_title, "tmdb item enrichment deadline exceeded");
            report.note(format!(
                "enrichment deadline exceeded for `{deadline_title}`; will retry on the next scan"
            ));
        }
    }

    report.note_unreachable("TMDB", tmdb.unreachable(), tmdb.images_unreachable());

    // Once, at the end, not once per show. The vocabulary is fetched a single
    // time, so it fails a single time, and every title matched by search
    // afterwards is affected identically — a line per title would be forty
    // copies of one fact. Counted as an error too: the pass really did fail
    // to record something it was asked to record, and a green report with
    // empty genre facets is exactly the invisible failure this forbids.
    if tmdb.genre_index_failed() {
        report.errors += 1;
        report.note(
            "TMDB's genre list could not be fetched, so shows matched by title \
             in this pass were stored without genres — re-run the refresh once \
             TMDB is reachable"
                .to_owned(),
        );
    }

    tracing::info!(
        matched = report.matched,
        unmatched = report.unmatched,
        episodes = report.episodes_matched,
        errors = report.errors,
        "metadata enrichment complete"
    );
    report
}

/// The TMDB id already attached to this item, directly or via its IMDb id.
///
/// `None` means nobody has told us what this is, so a title search is the
/// only thing left to try. An IMDb lookup that *fails* also lands here — a
/// dead network is not a reason to leave the item unenriched forever, and
/// the search path is exactly the fallback it should get.
async fn known_id(tmdb: &TmdbClient, item: &crate::domain::Item) -> Option<i64> {
    if let Some(id) = item.tmdb_id {
        return Some(id);
    }
    let imdb = item.imdb_id.as_deref()?;
    match tmdb.id_for_imdb(imdb, item.kind == ItemKind::Show).await {
        Ok(id) => id,
        Err(e) => {
            tracing::warn!(imdb, error = %e, "imdb → tmdb lookup failed; falling back to search");
            None
        }
    }
}

/// Resolve a movie: by id when one is known, by title otherwise.
///
/// A by-id fetch never returns `Ok(None)` — an id either resolves or errors,
/// and "TMDB does not have id 999999" is an error worth seeing rather than a
/// silent unmatched.
async fn movie_lookup(
    tmdb: &TmdbClient,
    item: &crate::domain::Item,
    known: Option<i64>,
) -> Result<Option<tmdb::Match>, crate::error::MetadataError> {
    match known {
        Some(id) => tmdb.movie_by_id(id).await.map(Some),
        None => tmdb.find_movie(&item.title, item.year).await,
    }
}

/// Resolve a show, as [`movie_lookup`] does for movies.
async fn show_lookup(
    tmdb: &TmdbClient,
    item: &crate::domain::Item,
    known: Option<i64>,
) -> Result<Option<tmdb::Match>, crate::error::MetadataError> {
    match known {
        Some(id) => tmdb.show_by_id(id).await.map(Some),
        None => tmdb.find_show(&item.title, item.year).await,
    }
}

/// Enrich anime shows in a library from AniList (REQ-META-3). Only show items
/// are matched (episodes keep their absolute numbering); artwork is downloaded
/// from AniList's absolute image URLs. All failures are non-fatal.
pub async fn enrich_anime_library(
    store: &dyn Store,
    client: &AniListClient,
    artwork_dir: &Path,
    library_id: i64,
    force: bool,
    only: Option<&[i64]>,
) -> EnrichReport {
    enrich_anime_library_with_publication(
        &PublicationStore::unfenced(store),
        client,
        artwork_dir,
        library_id,
        force,
        only,
        None,
    )
    .await
}

pub async fn enrich_anime_library_with_publication(
    store: &PublicationStore<'_>,
    client: &AniListClient,
    artwork_dir: &Path,
    library_id: i64,
    force: bool,
    only: Option<&[i64]>,
    repair_fence: Option<&ArtworkRepairFence>,
) -> EnrichReport {
    enrich_anime_library_inner(
        store,
        client,
        artwork_dir,
        library_id,
        force,
        only,
        repair_fence,
        ITEM_ENRICH_DEADLINE,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn enrich_anime_library_inner(
    store: &PublicationStore<'_>,
    client: &AniListClient,
    artwork_dir: &Path,
    library_id: i64,
    force: bool,
    only: Option<&[i64]>,
    repair_fence: Option<&ArtworkRepairFence>,
    item_deadline: Duration,
) -> EnrichReport {
    let mut report = EnrichReport::default();
    if let Err(e) = tokio::fs::create_dir_all(artwork_dir).await {
        tracing::error!(dir = %artwork_dir.display(), error = %e, "cannot create artwork dir");
        report.errors += 1;
        report.note(format!("cannot create `{}`: {e}", artwork_dir.display()));
        return report;
    }
    let items = match store
        .items_needing_metadata(Some(library_id), force, only)
        .await
    {
        Ok(items) => items,
        Err(e) => {
            tracing::error!(error = %e, "listing anime needing metadata");
            report.errors += 1;
            report.note(format!("cannot list anime needing metadata: {e}"));
            return report;
        }
    };

    for item in items {
        if crate::process::bounded::check_cancellation().is_err() {
            break;
        }
        if item.kind != ItemKind::Show {
            continue;
        }
        if client.unreachable().is_some() {
            report.deferred += 1;
            continue;
        }
        let deadline_title = match item.year {
            Some(year) => format!("{} ({year})", item.title),
            None => item.title.clone(),
        };
        let item_work = async {
            match client.find_anime(&item.title).await {
                Ok(Some(m)) => {
                    let poster = download_url(
                        store,
                        client,
                        artwork_dir,
                        item.id,
                        "poster",
                        m.cover_url.as_deref(),
                    )
                    .await;
                    let backdrop = download_url(
                        store,
                        client,
                        artwork_dir,
                        item.id,
                        "backdrop",
                        m.banner_url.as_deref(),
                    )
                    .await;
                    let patch = MetadataPatch {
                        title: Some(m.title),
                        year: m.year,
                        overview: m.overview,
                        artwork: poster.attempt.clone(),
                        poster_path: poster.file,
                        backdrop_path: backdrop.file,
                        // AniList's own vocabulary, and free — `genres` is one
                        // more field on the search query that already runs.
                        genres: genre_patch(m.genres),
                        // AniList never yields a TMDB id, so before `metadata_at`
                        // existed an anime show was re-matched on every single
                        // scan — the id-is-the-marker rule had no id to read.
                        enriched: true,
                        ..Default::default()
                    };
                    if apply(store, item.id, patch, &mut report, repair_fence).await {
                        report.matched += 1;
                    }
                }
                Ok(None) => report.unmatched += 1,
                Err(_) if client.unreachable().is_some() => report.deferred += 1,
                Err(e) => {
                    tracing::error!(title = %item.title, error = %e, "anilist lookup failed");
                    report.errors += 1;
                    report.note(format!("`{}`: anilist lookup failed: {e}", item.title));
                }
            }
        };
        if tokio::time::timeout(item_deadline, item_work)
            .await
            .is_err()
        {
            record_item_deadline(Provider::AniList);
            report.errors += 1;
            tracing::error!(title = %deadline_title, "anilist item enrichment deadline exceeded");
            report.note(format!(
                "enrichment deadline exceeded for `{deadline_title}`; will retry on the next scan"
            ));
        }
    }
    report.note_unreachable("AniList", client.unreachable(), client.images_unreachable());
    tracing::info!(
        matched = report.matched,
        unmatched = report.unmatched,
        errors = report.errors,
        "anime enrichment complete"
    );
    report
}

/// Download an image from an absolute URL (AniList) into the artwork cache.
async fn download_url(
    store: &PublicationStore<'_>,
    client: &AniListClient,
    artwork_dir: &Path,
    item_id: i64,
    kind: &str,
    url: Option<&str>,
) -> Artwork {
    let Some(url) = url else {
        return Artwork::unavailable();
    };
    let bytes = match client.download_image(url).await {
        Ok(b) => b,
        // Never reached the provider: record no attempt, so the item stays
        // eligible for the next retry sweep instead of a day's backoff.
        Err(crate::error::MetadataError::Unavailable) => return Artwork::default(),
        Err(e) => {
            tracing::warn!(item_id, kind, error = %e, "anime artwork download failed");
            return Artwork::failed(format!("download: {e}"));
        }
    };
    write_artwork(store, artwork_dir, item_id, kind, &bytes).await
}

/// One artwork slot after an attempt: the file to store, and the attempt to
/// record. They are separate because the interesting case has a file of
/// `None` and an attempt of `Failed` — which is precisely the state that used
/// to be unrepresentable, and so went unrepaired.
#[derive(Debug, Clone, Default)]
struct Artwork {
    file: Option<String>,
    attempt: Option<ArtworkAttempt>,
}

impl Artwork {
    /// We chose not to fetch (the item already has this image). Records
    /// nothing: the attempt columns describe fetches, and a deliberate skip
    /// would otherwise overwrite the record of the last real one.
    fn skipped() -> Self {
        Artwork::default()
    }

    /// The provider answered and named no image at all.
    ///
    /// Recorded as a failure, not as silence, and the distinction earns its
    /// keep in the retry sweep: an item with no poster and no attempt stamp
    /// is eligible on *every* cycle, so a film TMDB simply has no art for
    /// would be re-fetched forever. Stamping it puts it on the same daily
    /// backoff as everything else.
    fn unavailable() -> Self {
        Artwork::failed("the provider has no image for this".to_owned())
    }

    fn stored(filename: String) -> Self {
        Artwork {
            file: Some(filename),
            attempt: Some(ArtworkAttempt::Stored),
        }
    }

    fn failed(why: String) -> Self {
        Artwork {
            file: None,
            attempt: Some(ArtworkAttempt::Failed(why)),
        }
    }
}

/// Write downloaded bytes into the artwork cache under the conventional name.
async fn write_artwork(
    store: &PublicationStore<'_>,
    artwork_dir: &Path,
    item_id: i64,
    kind: &str,
    bytes: &[u8],
) -> Artwork {
    if bytes.is_empty() || bytes.len() as u64 > MAX_ARTWORK_BYTES {
        return Artwork::failed(format!(
            "artwork is outside the 1..={MAX_ARTWORK_BYTES} byte storage bound"
        ));
    }
    let filename = match store
        .scoped_artwork_filename(&format!("{item_id}-{kind}.jpg"), bytes)
        .await
    {
        Ok(filename) => filename,
        Err(error) => return Artwork::failed(format!("publication fence: {error}")),
    };
    let dest: PathBuf = artwork_dir.join(&filename);
    let write = crate::fs_secure::atomic_write_child(artwork_dir, &filename, bytes).await;
    if let Err(e) = write {
        tracing::warn!(path = %dest.display(), error = %e, "writing artwork");
        // A full or read-only artwork directory is as much a reason to come
        // back as a failed download, and from the item's side it is the same
        // failure: the provider had an image and we do not.
        return Artwork::failed(format!("write: {e}"));
    }
    Artwork::stored(filename)
}

/// Fetch each season once and patch this show's episodes by episode number.
#[allow(clippy::too_many_arguments)]
async fn enrich_episodes(
    store: &PublicationStore<'_>,
    tmdb: &TmdbClient,
    artwork_dir: &Path,
    show_id: i64,
    show_tmdb_id: i64,
    only: Option<&[i64]>,
    report: &mut EnrichReport,
    repair_fence: Option<&ArtworkRepairFence>,
) -> bool {
    let episodes = match store.episodes_for_show(show_id).await {
        Ok(eps) => eps,
        Err(e) => {
            tracing::error!(error = %e, "listing episodes");
            report.errors += 1;
            report.note(format!("cannot list episodes of item {show_id}: {e}"));
            return false;
        }
    };
    // The season items themselves get the season's own poster + overview --
    // a seasons grid of blank cards is what this prevents. Build this map
    // before filtering episodes because a retry may explicitly target a
    // season whose episode stills are already healthy.
    let season_items: std::collections::HashMap<i32, crate::domain::Item> =
        match store.get_item_children(show_id).await {
            Ok(items) => items,
            Err(e) => {
                tracing::error!(error = %e, "listing seasons");
                report.errors += 1;
                report.note(format!("cannot list seasons of item {show_id}: {e}"));
                return false;
            }
        }
        .into_iter()
        .filter(|s| s.kind == ItemKind::Season)
        .filter_map(|s| s.season_number.map(|n| (n, s)))
        .collect();
    // Group local episodes by season so each season is fetched exactly once.
    let mut by_season: BTreeMap<i32, Vec<crate::domain::Item>> = BTreeMap::new();
    for ep in episodes {
        // A targeted import walks through its already-enriched show to reach
        // new children. Keep that forced ancestor from turning one episode
        // notification into a re-download of every still in every season.
        if only.is_some_and(|ids| !ids.contains(&ep.id)) {
            continue;
        }
        // Unknown is not season zero. Routing a malformed episode to TMDB's
        // Specials endpoint can overwrite it with an unrelated special that
        // happens to share the episode number.
        let Some(season_number) = ep.season_number else {
            tracing::warn!(
                item_id = ep.id,
                "episode has no season number; skipping TMDB artwork"
            );
            continue;
        };
        by_season.entry(season_number).or_default().push(ep);
    }
    // A season can be the missing card even when every episode still exists.
    // Keep an empty bucket for an explicitly requested season so its TMDB
    // detail (and poster) is fetched without needlessly re-downloading a child
    // still just to reach the endpoint.
    if let Some(ids) = only {
        for (season_number, season) in &season_items {
            if ids.contains(&season.id) {
                by_season.entry(*season_number).or_default();
            }
        }
    }

    let mut complete = true;
    for (season_number, locals) in by_season {
        if crate::process::bounded::check_cancellation().is_err() {
            return false;
        }
        let remote = match tmdb.season_detail(show_tmdb_id, season_number).await {
            Ok(detail) => detail,
            // The pass-level line covers it; the show stays retryable.
            Err(_) if tmdb.unreachable().is_some() => {
                complete = false;
                continue;
            }
            Err(e) => {
                tracing::error!(season = season_number, error = %e, "season fetch failed");
                report.errors += 1;
                report.note(format!("season {season_number} fetch failed: {e}"));
                complete = false;
                continue;
            }
        };
        if let Some(season_item) = season_items
            .get(&season_number)
            .filter(|season| repair_fence.is_none_or(|fence| fence.item_id == season.id))
        {
            // Skip the artwork download when the season is already enriched.
            // When TMDB offers no poster, `cache_image(None)` deliberately
            // stamps that outcome so this season observes the daily backoff
            // instead of being selected by every half-hour sweep forever.
            let needs_art = season_item.poster_path.is_none();
            let poster = if needs_art {
                cache_image(
                    store,
                    tmdb,
                    artwork_dir,
                    season_item.id,
                    "poster",
                    remote.poster_path.as_deref(),
                    POSTER_SIZE,
                )
                .await
            } else {
                Artwork::skipped()
            };
            let patch = MetadataPatch {
                overview: remote
                    .overview
                    .clone()
                    .filter(|_| season_item.overview.is_none()),
                air_date: remote.air_date.clone(),
                artwork: poster.attempt.clone(),
                poster_path: poster.file,
                ..Default::default()
            };
            if !patch.is_empty() && !apply(store, season_item.id, patch, report, repair_fence).await
            {
                complete = false;
            }
        }
        for ep in locals {
            let Some(meta) = remote
                .episodes
                .iter()
                .find(|r| Some(r.episode_number) == ep.episode_number)
            else {
                // The season request succeeded, so this is a real provider
                // outcome rather than a network/key/store failure. Record it
                // here, where that distinction is known, so the retry sweep
                // can back it off without fabricating an artwork attempt for
                // paths that never reached TMDB.
                if ep.poster_path.is_none()
                    && !apply(
                        store,
                        ep.id,
                        MetadataPatch {
                            artwork: Some(ArtworkAttempt::Failed(
                                "the provider has no matching episode".to_owned(),
                            )),
                            ..Default::default()
                        },
                        report,
                        repair_fence,
                    )
                    .await
                {
                    complete = false;
                }
                continue;
            };
            let still = cache_image(
                store,
                tmdb,
                artwork_dir,
                ep.id,
                "poster",
                meta.still_path.as_deref(),
                STILL_SIZE,
            )
            .await;
            let patch = MetadataPatch {
                title: meta.title.clone(),
                overview: meta.overview.clone(),
                air_date: meta.air_date.clone(),
                runtime_ms: meta.runtime_ms,
                artwork: still.attempt.clone(),
                poster_path: still.file,
                ..Default::default()
            };
            if apply(store, ep.id, patch, report, repair_fence).await {
                report.episodes_matched += 1;
            } else {
                complete = false;
            }
        }
    }
    complete
}

async fn apply(
    store: &PublicationStore<'_>,
    item_id: i64,
    patch: MetadataPatch,
    report: &mut EnrichReport,
    repair_fence: Option<&ArtworkRepairFence>,
) -> bool {
    if repair_fence.is_some_and(|fence| fence.item_id != item_id) {
        tracing::error!(
            item_id,
            fence_item_id = repair_fence.map(|fence| fence.item_id),
            "refusing metadata write under another item's artwork fence"
        );
        report.errors += 1;
        report.note(format!(
            "cannot store metadata for item {item_id}: artwork fence names another item"
        ));
        return false;
    }
    let result = if let Some(fence) = repair_fence {
        store
            .apply_metadata_if_artwork_repair_current(item_id, &patch, fence)
            .await
    } else {
        store.apply_metadata(item_id, &patch).await.map(|()| true)
    };
    match result {
        Ok(applied) => applied,
        Err(e) => {
            tracing::error!(item_id, error = %e, "applying metadata");
            report.errors += 1;
            report.note(format!("cannot store metadata for item {item_id}: {e}"));
            false
        }
    }
}

/// Download and cache one image, reporting both the file and the attempt.
/// Failures stay non-fatal — they are now merely recorded rather than lost.
async fn cache_image(
    store: &PublicationStore<'_>,
    tmdb: &TmdbClient,
    artwork_dir: &Path,
    item_id: i64,
    kind: &str,
    tmdb_path: Option<&str>,
    size: &str,
) -> Artwork {
    let Some(tmdb_path) = tmdb_path else {
        return Artwork::unavailable();
    };
    let bytes = match tmdb.download_image(tmdb_path, size).await {
        Ok(b) => b,
        // Never reached TMDB: no attempt recorded, as in `download_url`.
        Err(crate::error::MetadataError::Unavailable) => return Artwork::default(),
        Err(e) => {
            tracing::warn!(item_id, kind, error = %e, "artwork download failed");
            return Artwork::failed(format!("download: {e}"));
        }
    };
    write_artwork(store, artwork_dir, item_id, kind, &bytes).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{ItemKind, LibraryKind, MetadataPatch, NewItem, NewLibrary};
    use crate::store::{LibraryStore, MediaStore, SqliteStore};
    use serde_json::json;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    fn canonical_tempdir() -> tempfile::TempDir {
        let root = std::fs::canonicalize(std::env::temp_dir())
            .expect("canonical system temporary directory");
        tempfile::tempdir_in(root).expect("temporary directory")
    }

    #[test]
    fn television_hero_art_keeps_source_resolution() {
        assert_eq!(BACKDROP_SIZE, "original");
        assert_eq!(STILL_SIZE, "original");
    }

    #[test]
    fn provider_metrics_expose_only_the_fixed_contract_labels() {
        let metrics = prometheus_provider_requests();
        for provider in ["tmdb", "anilist"] {
            for outcome in ["ok", "status", "timeout", "body_bound", "error"] {
                assert!(metrics.contains(&format!("provider=\"{provider}\",outcome=\"{outcome}\"")));
            }
            assert!(metrics.contains(&format!("provider=\"{provider}\"}}")));
        }
    }

    async fn serve(app: axum::Router) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("addr");
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        format!("http://{addr}")
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancellation_during_blocking_publication_leaves_no_output() {
        let artwork = canonical_tempdir();
        let target = artwork.path().join("42-poster.jpg");
        let (started_tx, started_rx) = std::sync::mpsc::sync_channel(1);
        let release = Arc::new(std::sync::Barrier::new(2));
        let task_release = Arc::clone(&release);
        let task_target = target.clone();
        let task = tokio::spawn(async move {
            publish_artwork_with(
                task_target,
                b"partial".to_vec(),
                Some(Box::new(move || {
                    started_tx.send(()).expect("signal start");
                    task_release.wait();
                })),
            )
            .await
        });

        tokio::task::spawn_blocking(move || started_rx.recv())
            .await
            .expect("start waiter")
            .expect("publication started");
        task.abort();
        let _ = task.await;
        let competing = write_artwork_atomically(&target, b"newer").await;
        let competing_kind = competing.as_ref().err().map(std::io::Error::kind);
        release.wait();
        for _ in 0..100 {
            if std::fs::read_dir(artwork.path())
                .expect("read artwork")
                .next()
                .is_none()
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }

        assert_eq!(competing_kind, Some(std::io::ErrorKind::WouldBlock));

        assert!(!target.exists(), "a partial image must never be published");
        let entries = std::fs::read_dir(artwork.path())
            .expect("read artwork")
            .collect::<Result<Vec<_>, _>>()
            .expect("entries");
        assert!(entries.is_empty(), "temporary output must be reaped");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn artwork_publication_stays_bound_to_the_open_parent_directory() {
        use std::os::unix::fs::symlink;

        let root = canonical_tempdir();
        let artwork = root.path().join("artwork");
        let held = root.path().join("held-artwork");
        let redirected = root.path().join("redirected-artwork");
        std::fs::create_dir(&artwork).expect("artwork directory");
        std::fs::create_dir(&redirected).expect("redirected directory");
        let target = artwork.join("42-poster.jpg");
        let swap_artwork = artwork.clone();
        let swap_held = held.clone();
        let swap_redirected = redirected.clone();

        publish_artwork_with(
            target,
            b"capability-bound artwork".to_vec(),
            Some(Box::new(move || {
                std::fs::rename(&swap_artwork, &swap_held).expect("swap parent directory");
                symlink(&swap_redirected, &swap_artwork).expect("redirect pathname");
            })),
        )
        .await
        .expect("publish through held directory capability");

        assert_eq!(
            std::fs::read(held.join("42-poster.jpg")).expect("held publication"),
            b"capability-bound artwork"
        );
        assert!(
            !redirected.join("42-poster.jpg").exists(),
            "a parent pathname replacement must not redirect publication"
        );
    }

    /// A TMDB mock covering the movie + show + season calls, with any image
    /// path answered by a few bytes so the artwork cache exercises its writes.
    fn tmdb_mock() -> axum::Router {
        use axum::routing::get;
        use axum::Json;
        axum::Router::new()
            .route(
                "/search/movie",
                get(|| async {
                    Json(json!({ "results": [
                        { "id": 603, "title": "The Matrix", "release_date": "1999-03-30",
                          "overview": "Truth.", "poster_path": "/mp.jpg", "backdrop_path": "/mb.jpg" }
                    ]}))
                }),
            )
            .route(
                "/movie/603",
                get(|| async { Json(json!({ "runtime": 136, "imdb_id": "tt0133093" })) }),
            )
            .route(
                "/search/tv",
                get(|| async {
                    Json(json!({ "results": [
                        { "id": 42, "name": "Severance", "first_air_date": "2022-02-18",
                          "poster_path": "/sp.jpg" }
                    ]}))
                }),
            )
            .route(
                "/tv/42/season/1",
                get(|| async {
                    Json(json!({
                        "poster_path": "/season.jpg", "overview": "S1", "air_date": "2022-02-18",
                        "episodes": [
                            { "episode_number": 1, "name": "Good News", "runtime": 57,
                              "still_path": "/e1.jpg" }
                        ]
                    }))
                }),
            )
            .fallback(get(|| async { vec![0u8, 1, 2, 3] }))
    }

    #[tokio::test]
    async fn enrich_library_matches_movie_show_and_episode() {
        let store = SqliteStore::open_in_memory().expect("open");
        let lib = store
            .create_library(&NewLibrary {
                name: "L".into(),
                kind: LibraryKind::Movies,
                paths: vec![],
                anime: false,
            })
            .await
            .expect("lib");
        let movie = store
            .insert_item(&NewItem {
                library_id: lib.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: "matrix".into(),
                year: Some(1999),
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("movie");
        let show = store
            .insert_item(&NewItem {
                library_id: lib.id,
                kind: ItemKind::Show,
                parent_id: None,
                title: "severance".into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("show");
        let season = store
            .insert_item(&NewItem {
                library_id: lib.id,
                kind: ItemKind::Season,
                parent_id: Some(show),
                title: "S1".into(),
                year: None,
                season_number: Some(1),
                episode_number: None,
            })
            .await
            .expect("season");
        store
            .insert_item(&NewItem {
                library_id: lib.id,
                kind: ItemKind::Episode,
                parent_id: Some(season),
                title: "e1".into(),
                year: None,
                season_number: Some(1),
                episode_number: Some(1),
            })
            .await
            .expect("ep");

        let base = serve(tmdb_mock()).await;
        let tmdb = TmdbClient::new("k").with_base(&base, &base);
        let art = canonical_tempdir();

        let report = enrich_library(&store, &tmdb, art.path(), Some(lib.id), false, None).await;
        assert_eq!(report.matched, 2, "movie + show");
        assert_eq!(report.episodes_matched, 1);
        assert_eq!(report.errors, 0);

        // The store actually took the patch.
        let m = store.get_item(movie).await.expect("get").expect("item");
        assert_eq!(m.tmdb_id, Some(603));
        assert_eq!(m.title, "The Matrix");
        assert!(m.poster_path.is_some());
        let s = store.get_item(show).await.expect("get").expect("item");
        assert_eq!(s.tmdb_id, Some(42));

        // A second run has nothing left needing metadata.
        let again = enrich_library(&store, &tmdb, art.path(), Some(lib.id), false, None).await;
        assert_eq!(again.matched, 0);
    }

    #[tokio::test(start_paused = true)]
    async fn an_item_that_exceeds_its_deadline_is_retryable_and_the_loop_continues() {
        use axum::routing::get;
        use axum::Json;

        let store = SqliteStore::open_in_memory().expect("open");
        let lib = store
            .create_library(&NewLibrary {
                name: "Deadline".into(),
                kind: LibraryKind::Movies,
                paths: vec![],
                anime: false,
            })
            .await
            .expect("library");
        let slow = store
            .insert_item(&NewItem {
                library_id: lib.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: "Slow".into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("slow item");
        let quick = store
            .insert_item(&NewItem {
                library_id: lib.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: "Quick".into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("quick item");
        for (item, tmdb_id) in [(slow, 1), (quick, 2)] {
            store
                .apply_metadata(
                    item,
                    &MetadataPatch {
                        tmdb_id: Some(tmdb_id),
                        ..Default::default()
                    },
                )
                .await
                .expect("seed provider id");
        }

        let slow_entered = Arc::new(tokio::sync::Notify::new());
        let mock_slow_entered = Arc::clone(&slow_entered);
        let base = serve(
            axum::Router::new()
                .route(
                    "/movie/1",
                    get(move || {
                        let slow_entered = Arc::clone(&mock_slow_entered);
                        async move {
                            slow_entered.notify_one();
                            std::future::pending::<Json<serde_json::Value>>().await
                        }
                    }),
                )
                .route(
                    "/movie/2",
                    get(|| async {
                        Json(json!({
                            "id": 2,
                            "title": "Quick enriched",
                            "release_date": "2026-09-20",
                            "runtime": 90
                        }))
                    }),
                ),
        )
        .await;
        let tmdb = TmdbClient::new("k").with_base(&base, &base);
        let artwork = canonical_tempdir();
        let publisher = PublicationStore::unfenced(&store);

        // Real socket scheduling must not consume Quick's 50 ms item budget.
        // Keep virtual time fixed while I/O progresses, and exceed Slow's
        // unchanged deadline only after its pending mock request is observed.
        // All three futures belong to this select and drop together on return
        // or unwind: there is no detached clock task or producer owner.
        let advance_slow = async {
            slow_entered.notified().await;
            tokio::time::advance(Duration::from_millis(51)).await;
            std::future::pending::<()>().await;
        };
        let hold_clock = async {
            let started = std::time::Instant::now();
            loop {
                assert!(
                    started.elapsed() < Duration::from_secs(30),
                    "mock socket I/O exceeded the test's wall-clock watchdog"
                );
                tokio::task::yield_now().await;
            }
        };
        let report = tokio::select! {
            report = enrich_library_for_targets_inner(
                &publisher,
                &tmdb,
                artwork.path(),
                Some(lib.id),
                false,
                None,
                None,
                None,
                Duration::from_millis(50),
            ) => report,
            () = advance_slow => unreachable!("clock advance stays pending until enrichment ends"),
            () = hold_clock => unreachable!("clock guard ends only by dropping with enrichment"),
        };

        assert_eq!(report.errors, 1);
        assert_eq!(report.matched, 1, "the item after the timeout still runs");
        assert!(report.problems.iter().any(|problem| {
            problem.contains("deadline exceeded for `Slow`")
                && problem.contains("will retry on the next scan")
        }));
        let retryable = store
            .items_needing_metadata(Some(lib.id), false, None)
            .await
            .expect("retry candidates");
        assert!(retryable.iter().any(|item| item.id == slow));
        assert!(!retryable.iter().any(|item| item.id == quick));
    }

    #[tokio::test]
    async fn a_show_deadline_after_one_season_keeps_the_parent_retryable() {
        use axum::routing::get;
        use axum::Json;

        let store = SqliteStore::open_in_memory().expect("open");
        let lib = store
            .create_library(&NewLibrary {
                name: "Deadline TV".into(),
                kind: LibraryKind::Shows,
                paths: vec![],
                anime: false,
            })
            .await
            .expect("library");
        let show = store
            .insert_item(&NewItem {
                library_id: lib.id,
                kind: ItemKind::Show,
                parent_id: None,
                title: "Partial Show".into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("show");
        store
            .apply_metadata(
                show,
                &MetadataPatch {
                    tmdb_id: Some(42),
                    ..Default::default()
                },
            )
            .await
            .expect("seed show id");
        let mut episodes = Vec::new();
        for season_number in 1..=2 {
            let season = store
                .insert_item(&NewItem {
                    library_id: lib.id,
                    kind: ItemKind::Season,
                    parent_id: Some(show),
                    title: format!("Season {season_number}"),
                    year: None,
                    season_number: Some(season_number),
                    episode_number: None,
                })
                .await
                .expect("season");
            episodes.push(
                store
                    .insert_item(&NewItem {
                        library_id: lib.id,
                        kind: ItemKind::Episode,
                        parent_id: Some(season),
                        title: format!("Pending {season_number}"),
                        year: None,
                        season_number: Some(season_number),
                        episode_number: Some(1),
                    })
                    .await
                    .expect("episode"),
            );
        }

        // Far more than a loaded machine needs to store the first season, and
        // less than the client's own request timeout.
        const ITEM_DEADLINE: Duration = Duration::from_secs(8);
        let season_two_hits = Arc::new(AtomicUsize::new(0));
        let season_two_handler_hits = Arc::clone(&season_two_hits);
        let base = serve(
            axum::Router::new()
                .route(
                    "/tv/42",
                    get(|| async {
                        Json(json!({
                            "id": 42,
                            "name": "Partial Show enriched",
                            "first_air_date": "2020-01-01"
                        }))
                    }),
                )
                .route(
                    "/tv/42/season/1",
                    get(|| async {
                        Json(json!({
                            "overview": "first season",
                            "episodes": [{
                                "episode_number": 1,
                                "name": "First complete",
                                "runtime": 40
                            }]
                        }))
                    }),
                )
                .route(
                    "/tv/42/season/2",
                    get(move || {
                        let hits = Arc::clone(&season_two_handler_hits);
                        async move {
                            if hits.fetch_add(1, Ordering::SeqCst) == 0 {
                                // The deadline passes at this request, not at a
                                // point on the clock the first season may miss.
                                tokio::time::pause();
                                tokio::time::advance(ITEM_DEADLINE).await;
                                tokio::time::resume();
                                std::future::pending::<()>().await;
                            }
                            Json(json!({
                                "overview": "second season",
                                "episodes": [{
                                    "episode_number": 1,
                                    "name": "Second complete",
                                    "runtime": 45
                                }]
                            }))
                        }
                    }),
                ),
        )
        .await;
        let tmdb = TmdbClient::new("k").with_base(&base, &base);
        let artwork = canonical_tempdir();
        let publisher = PublicationStore::unfenced(&store);

        let first = enrich_library_for_targets_inner(
            &publisher,
            &tmdb,
            artwork.path(),
            Some(lib.id),
            false,
            None,
            None,
            None,
            ITEM_DEADLINE,
        )
        .await;
        assert_eq!(
            season_two_hits.load(Ordering::SeqCst),
            1,
            "the second season's request ended the first pass"
        );
        assert_eq!(first.errors, 1);
        assert_eq!(first.matched, 0);
        assert_eq!(
            store
                .get_item(episodes[0])
                .await
                .expect("first episode read")
                .expect("first episode")
                .title,
            "First complete"
        );
        assert_eq!(
            store
                .get_item(episodes[1])
                .await
                .expect("second episode read")
                .expect("second episode")
                .title,
            "Pending 2"
        );
        assert!(
            store
                .items_needing_metadata(Some(lib.id), false, None)
                .await
                .expect("retry candidates")
                .iter()
                .any(|item| item.id == show),
            "partial child enrichment must not stamp the parent complete"
        );

        let second = enrich_library_for_targets_inner(
            &publisher,
            &tmdb,
            artwork.path(),
            Some(lib.id),
            false,
            None,
            None,
            None,
            ITEM_DEADLINE,
        )
        .await;
        assert_eq!(second.errors, 0, "ordinary retry completes: {second:?}");
        assert_eq!(second.matched, 1);
        assert_eq!(
            store
                .get_item(episodes[1])
                .await
                .expect("retried episode read")
                .expect("retried episode")
                .title,
            "Second complete"
        );
        assert!(
            store
                .items_needing_metadata(Some(lib.id), false, None)
                .await
                .expect("completed candidates")
                .iter()
                .all(|item| item.id != show),
            "the parent is stamped only after every season completes"
        );
    }

    /// A healthy show can be only the route to one blank season. If that show
    /// was enriched from local data and has no provider id yet, the one title
    /// search needed to route this pass must persist its result without
    /// refreshing the show's artwork or descriptive metadata.
    #[tokio::test]
    async fn route_only_show_persists_a_resolved_tmdb_id() {
        let store = SqliteStore::open_in_memory().expect("open");
        let lib = store
            .create_library(&NewLibrary {
                name: "TV".into(),
                kind: LibraryKind::Shows,
                paths: vec![],
                anime: false,
            })
            .await
            .expect("lib");
        let show = store
            .insert_item(&NewItem {
                library_id: lib.id,
                kind: ItemKind::Show,
                parent_id: None,
                title: "Severance".into(),
                year: Some(2022),
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("show");
        let season = store
            .insert_item(&NewItem {
                library_id: lib.id,
                kind: ItemKind::Season,
                parent_id: Some(show),
                title: "Season 1".into(),
                year: None,
                season_number: Some(1),
                episode_number: None,
            })
            .await
            .expect("season");
        store
            .apply_metadata(
                show,
                &MetadataPatch {
                    poster_path: Some("local-show.jpg".into()),
                    backdrop_path: Some("local-backdrop.jpg".into()),
                    overview: Some("Keep this copy".into()),
                    enriched: true,
                    artwork: Some(ArtworkAttempt::Stored),
                    ..Default::default()
                },
            )
            .await
            .expect("seed show");

        let base = serve(tmdb_mock()).await;
        let tmdb = TmdbClient::new("k").with_base(&base, &base);
        let art = canonical_tempdir();
        let report = enrich_library_for_targets(
            &store,
            &tmdb,
            art.path(),
            Some(lib.id),
            true,
            Some(&[show, season]),
            Some(&[season]),
        )
        .await;
        assert_eq!(report.errors, 0);
        let show = store.get_item(show).await.expect("get").expect("show");
        assert_eq!(show.tmdb_id, Some(42));
        assert_eq!(show.poster_path.as_deref(), Some("local-show.jpg"));
        assert_eq!(show.backdrop_path.as_deref(), Some("local-backdrop.jpg"));
        assert_eq!(show.overview.as_deref(), Some("Keep this copy"));
    }

    /// LAB2 N1 at the surface an operator reads: a pass whose provider cannot
    /// be reached reports the failure without the key that was in the URL.
    #[tokio::test]
    async fn an_unreachable_provider_keeps_the_api_key_out_of_the_report() {
        const KEY: &str = "n1fixture0123456789abcdefabcdef0";
        let (store, lib, _) = one_movie("Clip scan2 003").await;
        let tmdb = TmdbClient::new(KEY).with_base("http://127.0.0.1:1", "http://127.0.0.1:1");
        let artwork = canonical_tempdir();

        let report = enrich_library(&store, &tmdb, artwork.path(), Some(lib), false, None).await;

        assert!(report.errors >= 1, "{report:?}");
        assert!(!report.problems.is_empty(), "{report:?}");
        let rendered = serde_json::to_string(&report).expect("report serializes");
        assert!(!rendered.contains(KEY), "{rendered}");
        assert!(!rendered.contains("api_key"), "{rendered}");
    }

    /// A movie library holding `Title 1` … `Title n`.
    async fn numbered_movies(n: usize) -> (SqliteStore, i64, Vec<i64>) {
        let store = SqliteStore::open_in_memory().expect("open");
        let lib = store
            .create_library(&NewLibrary {
                name: "Outage".into(),
                kind: LibraryKind::Movies,
                paths: vec![],
                anime: false,
            })
            .await
            .expect("lib");
        let mut ids = Vec::new();
        for i in 1..=n {
            ids.push(
                store
                    .insert_item(&NewItem {
                        library_id: lib.id,
                        kind: ItemKind::Movie,
                        parent_id: None,
                        title: format!("Title {i}"),
                        year: None,
                        season_number: None,
                        episode_number: None,
                    })
                    .await
                    .expect("movie"),
            );
        }
        (store, lib.id, ids)
    }

    /// TMDB answering `Title n` as id `n`, with a poster when asked to.
    fn numbered_movie_mock(posters: bool) -> axum::Router {
        use axum::extract::RawQuery;
        use axum::routing::get;
        use axum::Json;
        axum::Router::new()
            .route(
                "/search/movie",
                get(move |RawQuery(query): RawQuery| async move {
                    let n: i64 = query
                        .unwrap_or_default()
                        .split('&')
                        .find_map(|pair| pair.strip_prefix("query=Title+"))
                        .and_then(|n| n.parse().ok())
                        .unwrap_or(0);
                    let poster = posters.then(|| format!("/p{n}.jpg"));
                    Json(json!({ "results": [
                        { "id": n, "title": format!("Title {n}"), "poster_path": poster }
                    ]}))
                }),
            )
            .route("/movie/{id}", get(|| async { Json(json!({})) }))
    }

    /// A host that accepts every request and never answers, counting them.
    fn hanging_counter(hits: Arc<AtomicUsize>) -> axum::Router {
        axum::Router::new().fallback(move || {
            let hits = Arc::clone(&hits);
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                std::future::pending::<String>().await
            }
        })
    }

    fn short_deadline_client(ms: u64) -> reqwest::Client {
        reqwest::Client::builder()
            .connect_timeout(Duration::from_millis(ms))
            .read_timeout(Duration::from_millis(ms))
            .timeout(Duration::from_millis(ms))
            .build()
            .expect("short-deadline client")
    }

    /// LAB2 C-02: with TMDB blackholed, every title paid the full call budget
    /// (~16.5 s) serially and no failure reached the scan's problems. One
    /// call's retries now decide it for the whole pass: N titles cost one
    /// call's attempts, the pass reports one line, and every title stays
    /// queued — and a pass with TMDB back enriches them all.
    #[tokio::test]
    async fn an_unreachable_provider_is_asked_once_per_pass_and_retried_on_the_next() {
        const TITLES: usize = 6;
        let (store, lib, ids) = numbered_movies(TITLES).await;
        let hits = Arc::new(AtomicUsize::new(0));
        let dead = serve(hanging_counter(Arc::clone(&hits))).await;
        let artwork = canonical_tempdir();

        let tmdb = TmdbClient::new("k")
            .with_base(&dead, &dead)
            .with_http(short_deadline_client(50));
        let report = enrich_library(&store, &tmdb, artwork.path(), Some(lib), false, None).await;

        assert_eq!(
            hits.load(Ordering::SeqCst),
            tmdb::MAX_ATTEMPTS as usize,
            "one call's attempts for the whole pass, not one call per title"
        );
        assert_eq!(report.deferred, TITLES, "{report:?}");
        assert_eq!(report.matched, 0);
        assert_eq!(report.errors, 1, "{report:?}");
        assert_eq!(report.problems.len(), 1, "{:?}", report.problems);
        assert_eq!(report.provider_unavailable, report.problems);
        let line = &report.problems[0];
        assert!(
            line.contains("TMDB could not be reached")
                && line.contains("timed out")
                && line.contains(&format!("{TITLES} titles stay queued")),
            "{line}"
        );
        let queued = store
            .items_needing_metadata(Some(lib), false, None)
            .await
            .expect("retry candidates");
        for id in &ids {
            assert!(queued.iter().any(|item| item.id == *id), "{id} retryable");
        }

        // The next pass builds a new client, so it starts healthy.
        let live = serve(numbered_movie_mock(false)).await;
        let tmdb = TmdbClient::new("k").with_base(&live, &live);
        let report = enrich_library(&store, &tmdb, artwork.path(), Some(lib), false, None).await;
        assert_eq!(report.matched, TITLES, "{report:?}");
        assert_eq!(report.errors, 0, "{report:?}");
        assert!(report.provider_unavailable.is_empty());
        assert!(store
            .items_needing_metadata(Some(lib), false, None)
            .await
            .expect("retry candidates")
            .is_empty());
    }

    /// The image CDN is a different host: when only it is down, titles still
    /// match, one download's attempts settle it, and the downloads that were
    /// never sent record no attempt — so the retry sweep picks those posters
    /// up on its next cycle instead of after a day's backoff.
    #[tokio::test]
    async fn an_unreachable_image_server_stops_downloads_but_not_matching() {
        const TITLES: usize = 4;
        let (store, lib, ids) = numbered_movies(TITLES).await;
        let hits = Arc::new(AtomicUsize::new(0));
        let dead = serve(hanging_counter(Arc::clone(&hits))).await;
        let live = serve(numbered_movie_mock(true)).await;
        let artwork = canonical_tempdir();
        let tmdb = TmdbClient::new("k")
            .with_base(&live, &dead)
            // Long enough that the live mock always answers in time.
            .with_http(short_deadline_client(1_000));

        let report = enrich_library(&store, &tmdb, artwork.path(), Some(lib), false, None).await;

        assert_eq!(hits.load(Ordering::SeqCst), tmdb::MAX_ATTEMPTS as usize);
        assert_eq!(report.matched, TITLES, "{report:?}");
        assert_eq!(report.deferred, 0);
        assert_eq!(report.provider_unavailable.len(), 1, "{report:?}");
        assert!(report.provider_unavailable[0].contains("image server could not be reached"));
        let first = store.get_item(ids[0]).await.expect("get").expect("first");
        assert!(first.poster_path.is_none());
        let rest = store.get_item(ids[1]).await.expect("get").expect("second");
        assert!(rest.poster_path.is_none());
        assert!(
            rest.artwork_attempted_at.is_none() && rest.artwork_error.is_none(),
            "a download never sent records no attempt: {rest:?}"
        );
    }

    /// AniList defers the pass only after its bounded transport retry fails.
    #[tokio::test]
    async fn an_unreachable_anilist_is_reported_once_and_its_shows_stay_queued() {
        let store = SqliteStore::open_in_memory().expect("open");
        let lib = store
            .create_library(&NewLibrary {
                name: "Anime".into(),
                kind: LibraryKind::Shows,
                paths: vec![],
                anime: true,
            })
            .await
            .expect("lib");
        for title in ["One", "Two", "Three"] {
            store
                .insert_item(&NewItem {
                    library_id: lib.id,
                    kind: ItemKind::Show,
                    parent_id: None,
                    title: title.into(),
                    year: None,
                    season_number: None,
                    episode_number: None,
                })
                .await
                .expect("show");
        }
        let client = AniListClient::new().with_base("http://127.0.0.1:1");
        let artwork = canonical_tempdir();

        let report =
            enrich_anime_library(&store, &client, artwork.path(), lib.id, false, None).await;

        assert_eq!(report.deferred, 3, "{report:?}");
        assert_eq!(report.errors, 1, "{report:?}");
        assert_eq!(report.problems.len(), 1, "{:?}", report.problems);
        assert!(report.problems[0].contains("AniList could not be reached"));
        assert_eq!(
            store
                .items_needing_metadata(Some(lib.id), false, None)
                .await
                .expect("retry candidates")
                .len(),
            3
        );
    }

    /// A movie library with one movie in it, titled however you like.
    async fn one_movie(title: &str) -> (SqliteStore, i64, i64) {
        let store = SqliteStore::open_in_memory().expect("open");
        let lib = store
            .create_library(&NewLibrary {
                name: "L".into(),
                kind: LibraryKind::Movies,
                paths: vec![],
                anime: false,
            })
            .await
            .expect("lib");
        let movie = store
            .insert_item(&NewItem {
                library_id: lib.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: title.into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("movie");
        (store, lib.id, movie)
    }

    /// TMDB with `/movie/949` answering as Heat, and both search endpoints
    /// counting their callers so a test can assert they were never used.
    fn counting_mock(searches: Arc<AtomicUsize>) -> axum::Router {
        use axum::routing::get;
        use axum::Json;
        let movie_hits = searches.clone();
        let tv_hits = searches.clone();
        axum::Router::new()
            .route(
                "/movie/949",
                get(|| async {
                    Json(json!({
                        "id": 949, "title": "Heat", "release_date": "1995-12-15",
                        "overview": "A crew of professionals.", "imdb_id": "tt0113277",
                        "runtime": 170, "poster_path": "/heat.jpg"
                    }))
                }),
            )
            .route(
                "/find/tt0113277",
                get(|| async { Json(json!({ "movie_results": [{ "id": 949 }] })) }),
            )
            .route(
                "/search/movie",
                get(move || {
                    let hits = movie_hits.clone();
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        Json(json!({ "results": [] }))
                    }
                }),
            )
            .route(
                "/search/tv",
                get(move || {
                    let hits = tv_hits.clone();
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        Json(json!({ "results": [] }))
                    }
                }),
            )
            .fallback(get(|| async { vec![0u8, 1, 2, 3] }))
    }

    /// TMDB with genres on both sides of the split: a movie's details body
    /// carries them outright, a TV *search* result carries only ids. Every
    /// endpoint counts its callers, because the cost is the whole point of
    /// the design and an assertion is the only thing that keeps it true.
    #[allow(clippy::type_complexity)]
    fn genre_counting_mock() -> (axum::Router, Vec<(&'static str, Arc<AtomicUsize>)>) {
        use axum::routing::get;
        use axum::Json;
        let counters: Vec<(&'static str, Arc<AtomicUsize>)> = [
            "search/movie",
            "movie/details",
            "search/tv",
            "genre/tv/list",
            "genre/movie/list",
        ]
        .into_iter()
        .map(|k| (k, Arc::new(AtomicUsize::new(0))))
        .collect();
        let c = |name: &str| -> Arc<AtomicUsize> {
            counters
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| v.clone())
                .expect("counter")
        };
        let (search_movie, movie_details) = (c("search/movie"), c("movie/details"));
        let (search_tv, tv_list, movie_list) =
            (c("search/tv"), c("genre/tv/list"), c("genre/movie/list"));
        let router = axum::Router::new()
            .route(
                "/search/movie",
                get(move || {
                    let hits = search_movie.clone();
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        // Search results name genres by id only — for movies
                        // this is never read, because the details call below
                        // has the names and is made anyway.
                        Json(json!({ "results": [
                            { "id": 603, "title": "The Matrix", "release_date": "1999-03-30",
                              "genre_ids": [28, 878], "poster_path": "/mp.jpg" }
                        ]}))
                    }
                }),
            )
            .route(
                "/movie/603",
                get(move || {
                    let hits = movie_details.clone();
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        Json(json!({
                            "runtime": 136, "imdb_id": "tt0133093",
                            "genres": [{ "id": 28, "name": "Action" },
                                       { "id": 878, "name": "Science Fiction" }]
                        }))
                    }
                }),
            )
            .route(
                "/search/tv",
                get(move || {
                    let hits = search_tv.clone();
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        Json(json!({ "results": [
                            { "id": 42, "name": "Severance", "first_air_date": "2022-02-18",
                              "genre_ids": [18, 9648], "poster_path": "/sp.jpg" }
                        ]}))
                    }
                }),
            )
            .route(
                "/genre/tv/list",
                get(move || {
                    let hits = tv_list.clone();
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        Json(json!({ "genres": [{ "id": 18, "name": "Drama" },
                                                { "id": 9648, "name": "Mystery" }]}))
                    }
                }),
            )
            .route(
                "/genre/movie/list",
                get(move || {
                    let hits = movie_list.clone();
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        Json(json!({ "genres": [] }))
                    }
                }),
            )
            .fallback(get(|| async { vec![0u8, 1, 2, 3] }));
        (router, counters)
    }

    /// S3's cost contract, asserted rather than assumed: a movie's genres are
    /// free and a library of shows costs ONE extra request between all of
    /// them.
    ///
    /// The failure this forbids is the obvious implementation — resolving a
    /// show's `genre_ids` with a `/tv/{id}` details call — which is correct,
    /// invisible in any single test, and doubles the request count of every
    /// TV refresh forever.
    #[tokio::test]
    async fn genres_cost_a_movie_nothing_and_a_whole_run_of_shows_one_call() {
        let store = SqliteStore::open_in_memory().expect("open");
        let lib = store
            .create_library(&NewLibrary {
                name: "L".into(),
                kind: LibraryKind::Movies,
                paths: vec![],
                anime: false,
            })
            .await
            .expect("lib");
        let mut movies = Vec::new();
        let mut shows = Vec::new();
        for n in 0..2 {
            movies.push(
                store
                    .insert_item(&NewItem {
                        library_id: lib.id,
                        kind: ItemKind::Movie,
                        parent_id: None,
                        title: format!("matrix {n}"),
                        year: Some(1999),
                        season_number: None,
                        episode_number: None,
                    })
                    .await
                    .expect("movie"),
            );
            shows.push(
                store
                    .insert_item(&NewItem {
                        library_id: lib.id,
                        kind: ItemKind::Show,
                        parent_id: None,
                        title: format!("severance {n}"),
                        year: None,
                        season_number: None,
                        episode_number: None,
                    })
                    .await
                    .expect("show"),
            );
        }

        let (mock, counters) = genre_counting_mock();
        let count = |name: &str| -> usize {
            counters
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| v.load(Ordering::SeqCst))
                .expect("counter")
        };
        let base = serve(mock).await;
        let tmdb = TmdbClient::new("k").with_base(&base, &base);
        let art = canonical_tempdir();

        let report = enrich_library(&store, &tmdb, art.path(), Some(lib.id), false, None).await;
        assert_eq!(report.matched, 4, "two movies and two shows");
        assert_eq!(report.errors, 0, "problems: {:?}", report.problems);

        for id in &movies {
            let m = store.get_item(*id).await.expect("get").expect("movie");
            assert_eq!(
                m.genres,
                vec!["Action".to_owned(), "Science Fiction".to_owned()],
                "a movie's genres come out of the details call it already makes"
            );
        }
        for id in &shows {
            let s = store.get_item(*id).await.expect("get").expect("show");
            assert_eq!(
                s.genres,
                vec!["Drama".to_owned(), "Mystery".to_owned()],
                "a show's genre ids resolve against the cached vocabulary"
            );
        }

        // The cost accounting. Two movies: one search + one details each, and
        // not one request more than before genres existed.
        assert_eq!(count("search/movie"), 2);
        assert_eq!(count("movie/details"), 2);
        assert_eq!(
            count("genre/movie/list"),
            0,
            "a movie must never trigger a vocabulary fetch — its details \
             response already names its genres"
        );
        // Two shows: one search each, and ONE list call shared between them.
        assert_eq!(count("search/tv"), 2);
        assert_eq!(
            count("genre/tv/list"),
            1,
            "the TV vocabulary is fetched once per run, not once per show"
        );
    }

    /// A vocabulary fetch that fails must not be silent, must not be retried
    /// per title, and must not fail the titles themselves. All three, because
    /// each was a plausible way to build it.
    #[tokio::test]
    async fn a_missing_genre_vocabulary_is_reported_once_and_costs_one_request() {
        use axum::routing::get;
        use axum::Json;
        let store = SqliteStore::open_in_memory().expect("open");
        let lib = store
            .create_library(&NewLibrary {
                name: "L".into(),
                kind: LibraryKind::Shows,
                paths: vec![],
                anime: false,
            })
            .await
            .expect("lib");
        for n in 0..3 {
            store
                .insert_item(&NewItem {
                    library_id: lib.id,
                    kind: ItemKind::Show,
                    parent_id: None,
                    title: format!("severance {n}"),
                    year: None,
                    season_number: None,
                    episode_number: None,
                })
                .await
                .expect("show");
        }
        let attempts = Arc::new(AtomicUsize::new(0));
        let list_hits = attempts.clone();
        let app = axum::Router::new()
            .route(
                "/search/tv",
                get(|| async {
                    Json(json!({ "results": [
                        { "id": 42, "name": "Severance", "first_air_date": "2022-02-18",
                          "genre_ids": [18], "poster_path": "/sp.jpg" }
                    ]}))
                }),
            )
            .route(
                "/genre/tv/list",
                get(move || {
                    let hits = list_hits.clone();
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        axum::http::StatusCode::NOT_FOUND
                    }
                }),
            )
            .fallback(get(|| async { vec![0u8, 1, 2, 3] }));
        let base = serve(app).await;
        let tmdb = TmdbClient::new("k").with_base(&base, &base);
        let art = canonical_tempdir();

        let report = enrich_library(&store, &tmdb, art.path(), Some(lib.id), false, None).await;
        assert_eq!(
            report.matched, 3,
            "every show still matched and got a poster"
        );
        assert_eq!(
            attempts.load(Ordering::SeqCst),
            1,
            "a failed vocabulary fetch is cached as empty — three shows must \
             not mean three attempts"
        );
        assert_eq!(
            report.errors, 1,
            "the pass really did fail to record something it was asked to"
        );
        assert_eq!(
            report.problems.len(),
            1,
            "one line for one failure, not one per show: {:?}",
            report.problems
        );
        assert!(
            report.problems[0].contains("genre list"),
            "the problem must say what went wrong: {:?}",
            report.problems
        );
    }

    /// The P4 acceptance case: a title a search would plausibly get wrong,
    /// plus the id the caller already knew. The id must win outright.
    #[tokio::test]
    async fn a_known_tmdb_id_is_used_directly_and_the_search_is_never_called() {
        let (store, lib, movie) = one_movie("Heat (1995) Directors Cut Remux").await;
        // Exactly what a Curator scan request leaves behind: an id, nothing else.
        store
            .apply_metadata(
                movie,
                &MetadataPatch {
                    tmdb_id: Some(949),
                    ..Default::default()
                },
            )
            .await
            .expect("ids");

        let searches = Arc::new(AtomicUsize::new(0));
        let base = serve(counting_mock(searches.clone())).await;
        let tmdb = TmdbClient::new("k").with_base(&base, &base);
        let art = canonical_tempdir();

        let report = enrich_library(&store, &tmdb, art.path(), Some(lib), false, None).await;
        assert_eq!(report.matched, 1, "the id-carrying item was enriched");
        assert_eq!(report.errors, 0);
        assert_eq!(
            searches.load(Ordering::SeqCst),
            0,
            "an item that names its own id must never be searched for"
        );

        let m = store.get_item(movie).await.expect("get").expect("item");
        assert_eq!(
            m.title, "Heat",
            "the id's canonical title, not the filename"
        );
        assert_eq!(m.year, Some(1995));
        assert_eq!(m.imdb_id.as_deref(), Some("tt0113277"));
        assert!(m.poster_path.is_some());

        // And now it is done: a second pass has nothing to do.
        let again = enrich_library(&store, &tmdb, art.path(), Some(lib), false, None).await;
        assert_eq!(again.matched, 0);
        assert_eq!(searches.load(Ordering::SeqCst), 0);
    }

    /// IMDb-only is the other half of the same case — Curator's movie side
    /// tracks IMDb ids, and one lookup beats a title search.
    #[tokio::test]
    async fn an_imdb_id_is_resolved_to_a_tmdb_id_rather_than_searched() {
        let (store, lib, movie) = one_movie("Heat.1995.Directors.Cut.2160p").await;
        store
            .apply_metadata(
                movie,
                &MetadataPatch {
                    imdb_id: Some("tt0113277".into()),
                    ..Default::default()
                },
            )
            .await
            .expect("ids");

        let searches = Arc::new(AtomicUsize::new(0));
        let base = serve(counting_mock(searches.clone())).await;
        let tmdb = TmdbClient::new("k").with_base(&base, &base);
        let art = canonical_tempdir();

        let report = enrich_library(&store, &tmdb, art.path(), Some(lib), false, None).await;
        assert_eq!(report.matched, 1);
        assert_eq!(searches.load(Ordering::SeqCst), 0);
        let m = store.get_item(movie).await.expect("get").expect("item");
        assert_eq!(m.title, "Heat");
        assert_eq!(m.tmdb_id, Some(949));
    }

    /// A forced refresh re-reads the stored id. It must not fall back to
    /// matching on the title again — `force` means "fetch it again", not
    /// "start over and possibly land somewhere else".
    #[tokio::test]
    async fn a_forced_refresh_refreshes_by_id_not_by_title() {
        let (store, lib, movie) = one_movie("Heat (1995) Directors Cut Remux").await;
        store
            .apply_metadata(
                movie,
                &MetadataPatch {
                    tmdb_id: Some(949),
                    enriched: true,
                    ..Default::default()
                },
            )
            .await
            .expect("ids");

        let searches = Arc::new(AtomicUsize::new(0));
        let base = serve(counting_mock(searches.clone())).await;
        let tmdb = TmdbClient::new("k").with_base(&base, &base);
        let art = canonical_tempdir();

        // Not due normally — already enriched.
        assert_eq!(
            enrich_library(&store, &tmdb, art.path(), Some(lib), false, None)
                .await
                .matched,
            0
        );
        // Forced: fetched again, still by id.
        let report = enrich_library(&store, &tmdb, art.path(), Some(lib), true, None).await;
        assert_eq!(report.matched, 1);
        assert_eq!(searches.load(Ordering::SeqCst), 0);
    }

    /// No id anywhere is still the ordinary case: search, as before.
    #[tokio::test]
    async fn an_item_with_no_id_at_all_still_falls_back_to_searching() {
        let (store, lib, movie) = one_movie("matrix").await;
        let searches = Arc::new(AtomicUsize::new(0));
        // The counting mock answers searches with nothing, so this also
        // pins down that an unmatched item is not counted as an error.
        let base = serve(counting_mock(searches.clone())).await;
        let tmdb = TmdbClient::new("k").with_base(&base, &base);
        let art = canonical_tempdir();

        let report = enrich_library(&store, &tmdb, art.path(), Some(lib), false, None).await;
        assert_eq!(searches.load(Ordering::SeqCst), 1, "the search ran");
        assert_eq!(report.unmatched, 1);
        assert_eq!(report.errors, 0);
        let m = store.get_item(movie).await.expect("get").expect("item");
        assert_eq!(m.title, "matrix", "left alone when nothing matched");
    }

    #[tokio::test]
    async fn enrich_anime_library_matches_shows() {
        use axum::routing::post;
        use axum::Json;
        let store = SqliteStore::open_in_memory().expect("open");
        let lib = store
            .create_library(&NewLibrary {
                name: "Anime".into(),
                kind: LibraryKind::Shows,
                paths: vec![],
                anime: true,
            })
            .await
            .expect("lib");
        let show = store
            .insert_item(&NewItem {
                library_id: lib.id,
                kind: ItemKind::Show,
                parent_id: None,
                title: "frieren".into(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("show");

        // No cover/banner → artwork download is skipped, match still lands.
        let app = axum::Router::new().route(
            "/",
            post(|| async {
                Json(json!({ "data": { "Media": {
                    "id": 154587, "title": { "english": "Frieren" }, "seasonYear": 2023
                }}}))
            }),
        );
        let base = serve(app).await;
        let client = AniListClient::new().with_base(&base);
        let art = canonical_tempdir();

        let report = enrich_anime_library(&store, &client, art.path(), lib.id, false, None).await;
        assert_eq!(report.matched, 1);
        let s = store.get_item(show).await.expect("get").expect("item");
        assert_eq!(s.title, "Frieren");
        assert_eq!(s.year, Some(2023));
    }

    /// TMDB answers the search and then refuses every image, the way a rate
    /// limit does halfway through a scan.
    fn image_refusing_mock(status: axum::http::StatusCode) -> axum::Router {
        use axum::routing::get;
        use axum::Json;
        axum::Router::new()
            .route(
                "/search/movie",
                get(|| async {
                    Json(json!({ "results": [
                        { "id": 603, "title": "The Matrix", "release_date": "1999-03-30",
                          "overview": "Truth.", "poster_path": "/mp.jpg" }
                    ]}))
                }),
            )
            .route(
                "/movie/603",
                get(|| async { Json(json!({ "runtime": 136 })) }),
            )
            .fallback(get(move || async move { status }))
    }

    /// The defect, stated as a test: an item whose poster download failed must
    /// still be *findable*. It used to be indistinguishable from an item TMDB
    /// has no art for — both were a null `poster_path` and a stamped
    /// `metadata_at` — so one transient failure meant a blank card forever.
    #[tokio::test]
    async fn a_failed_poster_download_leaves_the_item_eligible_for_retry() {
        let (store, lib, movie) = one_movie("matrix").await;
        // 404 on the image CDN: not retried (that is `download_image`'s job to
        // decide), so this is one clean failed attempt.
        let base = serve(image_refusing_mock(axum::http::StatusCode::NOT_FOUND)).await;
        let tmdb = TmdbClient::new("k").with_base(&base, &base);
        let art = canonical_tempdir();

        let report = enrich_library(&store, &tmdb, art.path(), Some(lib), false, None).await;
        assert_eq!(report.matched, 1, "the metadata itself still landed");

        let m = store.get_item(movie).await.expect("get").expect("item");
        assert_eq!(m.title, "The Matrix");
        assert!(m.poster_path.is_none(), "the image never arrived");
        assert!(
            m.artwork_attempted_at.is_some(),
            "the attempt has to be on the record — without it, 'no poster' \
             cannot be told from 'never tried', which is the whole bug"
        );
        assert!(m
            .artwork_error
            .as_deref()
            .is_some_and(|e| e.contains("404")));

        // And the sweep will therefore come back for it.
        let due = store
            .items_missing_artwork(Some(lib), 0, 100)
            .await
            .expect("sweep");
        assert_eq!(due.iter().map(|i| i.id).collect::<Vec<_>>(), [movie]);
        // But not immediately: the recorded attempt is what makes the backoff
        // possible, and a permanent 404 must not be re-fetched every cycle.
        assert!(store
            .items_missing_artwork(Some(lib), 3600, 100)
            .await
            .expect("backoff")
            .is_empty());
    }

    /// A provider that answers with no image at all is recorded too. Left
    /// unrecorded it would have no attempt stamp, hence no backoff, hence a
    /// re-fetch on every single sweep — a self-healing job turned into a
    /// rate-limit generator.
    #[tokio::test]
    async fn an_item_the_provider_has_no_art_for_is_also_stamped() {
        use axum::routing::get;
        use axum::Json;
        let (store, lib, movie) = one_movie("matrix").await;
        let app = axum::Router::new()
            .route(
                "/search/movie",
                get(|| async {
                    Json(json!({ "results": [
                        { "id": 603, "title": "The Matrix", "release_date": "1999-03-30" }
                    ]}))
                }),
            )
            .route(
                "/movie/603",
                get(|| async { Json(json!({ "runtime": 136 })) }),
            );
        let base = serve(app).await;
        let tmdb = TmdbClient::new("k").with_base(&base, &base);
        let art = canonical_tempdir();

        enrich_library(&store, &tmdb, art.path(), Some(lib), false, None).await;
        let m = store.get_item(movie).await.expect("get").expect("item");
        assert!(m.poster_path.is_none());
        assert!(m.artwork_attempted_at.is_some());
        assert!(store
            .items_missing_artwork(Some(lib), 3600, 100)
            .await
            .expect("backoff")
            .is_empty());
    }

    /// `only` is what keeps a targeted scan bounded. The library's other
    /// items must be left exactly as they were.
    #[tokio::test]
    async fn enrich_library_touches_only_the_ids_it_was_given() {
        let store = SqliteStore::open_in_memory().expect("open");
        let lib = store
            .create_library(&NewLibrary {
                name: "L".into(),
                kind: LibraryKind::Movies,
                paths: vec![],
                anime: false,
            })
            .await
            .expect("lib");
        let mut ids = Vec::new();
        for title in ["matrix", "matrix"] {
            ids.push(
                store
                    .insert_item(&NewItem {
                        library_id: lib.id,
                        kind: ItemKind::Movie,
                        parent_id: None,
                        title: title.into(),
                        year: Some(1999),
                        season_number: None,
                        episode_number: None,
                    })
                    .await
                    .expect("movie"),
            );
        }

        let base = serve(tmdb_mock()).await;
        let tmdb = TmdbClient::new("k").with_base(&base, &base);
        let art = canonical_tempdir();

        let report = enrich_library(
            &store,
            &tmdb,
            art.path(),
            Some(lib.id),
            false,
            Some(&ids[..1]),
        )
        .await;
        assert_eq!(report.matched, 1);
        let touched = store.get_item(ids[0]).await.expect("get").expect("item");
        let untouched = store.get_item(ids[1]).await.expect("get").expect("item");
        assert!(touched.poster_path.is_some());
        assert!(untouched.poster_path.is_none());
        assert_eq!(untouched.title, "matrix", "left for the next full pass");
    }
}
