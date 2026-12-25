//! A growing copy range owned by a local user's own playback.
//!
//! This is the range half of a local VOD session: the same census, mux,
//! verified kernel, storage and read bank the shared (Source) range runs,
//! opened and paid for the way a local playback opens and pays for its
//! source today.
//!
//! - **Input admission.** A range registers one foreground custody, keyed by
//!   the local playback: the session is the request's lifetime, as it is for
//!   a rolling local session, and the policy is `Rolling`. The head census
//!   reads through an Input lent that custody; the primary generation's
//!   Input takes it over once the census has joined its own. The store holds
//!   one `foreground_source_owners` row for the range from its start to its
//!   end, written once, as a rolling start's is: the playback's one read is
//!   charged once.
//! - **Pressure.** The read bank tells the source domain about its viewer by
//!   the rolling rule (`rolling_source_observation`): watermarks from the
//!   demand's rate, lead from its estimated position, and a viewer fresh
//!   while its last accepted demand is at most 5 s old and its startup is
//!   not protected, whatever it renders. A paused or buffering viewer that
//!   is still reporting lifts pressure while the range is held, as it does
//!   for a rolling session.
//! - **No copy admission.** A local copy takes no encoder-pool permit today,
//!   neither as a rolling session nor as a plan-verified VOD rendition, and
//!   a local range takes none either. A permit here could queue or refuse a
//!   local copy start that never queues today, and would hold background
//!   work back for a pipeline that was not counted against it yesterday.
//!   Shared playback takes one because a remote grant's work is charged to
//!   the origin's governor; a local user's own copy never was.
//! - **No lease, no loop, no timer of its own.** The range is live for as
//!   long as the session that owns it says so. The session's accepted
//!   control exchanges reach [`LocalCopyRange::observe_control`], its
//!   existing maintenance reaches [`LocalCopyRange::refresh`], and its
//!   retirement reaches [`LocalCopyRange::settle`], which joins the child,
//!   every pipe task and the Input before it removes the payload. A range
//!   dropped unsettled is retired: its run task still reaps the child and
//!   closes the Input, and only its files are left, for the next boot.
//! - **Serving half.** [`LocalCopyRange::snapshot`] is one coherent view of
//!   what the range can serve (playlist, the committed segments behind it,
//!   init, origin, completion and the bytes it holds in the playback
//!   cache), all read under one lock; [`LocalCopyRange::wait_admitted`]
//!   answers a start by A1-N's one rule. A second range of a session whose
//!   settlement is removing its directory is refused
//!   `copy_range_session_settling`.
//!
//! No session attaches a range yet, so nothing here is served.
use super::{
    run_source_census, spawn_source_generation, CopyClockCensus, CopyGenerationOwner,
    CopyRangeFiles, CopyRangeOwner, CopyRangeProduction, ObservedCopyMux,
};
use crate::{
    copy_analysis::{CopyRecipe, LocalPlaybackOwner},
    copy_normalization::CopyNormalizationContract,
    fragment_index_cluster::SourceFence,
    prodrun::ProducerSlot,
    source_custody::{SourceCustody, SourceIdentity, SourceRequest},
    source_generation::SourceRenditionOwners,
    source_input::SourceInput,
};
use plurx_core::{
    domain::MediaFile,
    store::{background_jobs_resources::ForegroundSourcePolicy, Store},
};
use std::{
    path::{Path, PathBuf},
    sync::Arc,
    time::Instant,
};
use tokio_util::sync::CancellationToken;

/// The foreground source request a local range registers its one custody
/// under. Its lifetime is the session, its incarnation is this range's own
/// and its policy is `Rolling`: the keys a rolling local session of the same
/// file registers, so the source domain sees the playback it has always
/// seen.
pub fn local_range_source_request(
    identity: &SourceIdentity,
    store: Arc<dyn Store>,
    file: &MediaFile,
    session: &str,
) -> SourceRequest {
    identity.request(
        store,
        file,
        session,
        uuid::Uuid::new_v4(),
        ForegroundSourcePolicy::Rolling,
    )
}

/// The producer attempt a local range's one custody row names.
const RANGE_ATTEMPT: &str = "local-copy-range";

/// Everything a local VOD session hands over to start its range.
pub struct LocalCopyRangeStart<'a> {
    pub store: Arc<dyn Store>,
    pub identity: &'a SourceIdentity,
    pub file: Arc<MediaFile>,
    pub recipe: CopyRecipe,
    pub analysis: Option<Arc<crate::copy_analysis::CopyAnalysisRegistry>>,
    /// A copy-memory charge already acquired by the caller within its startup budget.
    /// The range transfers it to its mux without waiting for a second charge.
    pub memory: Arc<crate::admission::CopyMemoryPermit>,
    /// Where the playback starts, in film seconds.
    pub start_seconds: f64,
    /// The local VOD session the range is the rendition of.
    pub session: &'a str,
    pub owner: LocalPlaybackOwner,
    /// The session rendition's dispatch ledger, with no Source viewer.
    pub ledger: Arc<SourceRenditionOwners>,
    pub work_dir: &'a Path,
    pub observation_root: &'a Path,
    pub runtime_cache: &'a Path,
    pub catalog_namespace: String,
    pub node_id: &'a str,
    /// The session's startup deadline, which bounds the head census.
    pub deadline: Instant,
    /// Cancelled when the session retires while the range is starting.
    pub stop: &'a CancellationToken,
}

/// A range between its head census and its primary generation: its one
/// custody, the object it holds and what the census established of it.
struct LocalRangeHead {
    custody: Arc<SourceCustody>,
    source: SourceFence,
    census: Arc<CopyClockCensus>,
}

/// A range's files while its start has not handed them to a production. A
/// start abandoned there (its future dropped) removes them on the runtime;
/// a start that fails removes them itself and awaits it.
struct UnstartedFiles(Option<CopyRangeFiles>);
impl UnstartedFiles {
    async fn retire(mut self) {
        if let Some(mut files) = self.0.take() {
            if let Err(error) = files.retire_payload().await {
                tracing::warn!(%error, "an unstarted local copy range's files were not removed");
            }
        }
    }
    fn into_files(mut self) -> CopyRangeFiles {
        self.0.take().expect("unstarted range files")
    }
}
impl Drop for UnstartedFiles {
    fn drop(&mut self) {
        let Some(mut files) = self.0.take() else {
            return;
        };
        // Nothing was produced into them and nothing else holds them.
        match tokio::runtime::Handle::try_current() {
            Ok(runtime) => {
                runtime.spawn(async move {
                    if let Err(error) = files.retire_payload().await {
                        tracing::warn!(
                            %error,
                            "an abandoned local copy range's files were not removed"
                        );
                    }
                });
            }
            // No runtime is left to remove them: the next boot does.
            Err(_) => drop(files),
        }
    }
}

/// One coherent view of what a local range can serve (contract §5.1): the
/// playlist and the committed segments that back it, the init, the media
/// origin and completion, observed together under the range's one files
/// lock, so a playlist never names a segment its snapshot does not hold.
/// Committed segments are immutable, so a name in a snapshot stays valid
/// for the range's life; a later snapshot only appends to them.
#[cfg_attr(
    not(test),
    allow(dead_code, reason = "no local VOD session attaches a range yet")
)]
pub struct LocalRangeSnapshot {
    /// The EVENT media playlist at the fixed 16-second target; `ENDLIST`
    /// only once the range committed its end.
    pub playlist: Vec<u8>,
    pub segments: Vec<super::storage::StoredCopySegment>,
    /// The AV init is committed.
    pub init: bool,
    /// Where the range's first segment starts on the title, once known.
    pub media_origin_ms: Option<i64>,
    pub complete: bool,
    /// What the range holds in the playback cache, for its session's line
    /// in Activity.
    pub payload_bytes: u64,
    /// Not retired, not failed and over an unchanged object, read after the
    /// rest: a snapshot of a range that ended says so.
    pub live: bool,
}

/// An opened committed object and its playback-cache hold for the response.
#[cfg_attr(
    not(test),
    allow(dead_code, reason = "no rolling session serves a local range yet")
)]
pub struct LocalRangeObject {
    pub file: tokio::fs::File,
    pub len: u64,
    pub cache_pin: Option<crate::playback_cache::CachePin>,
}

/// A started local range. Retained by its session until [`Self::settle`].
pub struct LocalCopyRange {
    production: Arc<CopyRangeProduction>,
    source: SourceFence,
    file: Arc<MediaFile>,
}

struct LocalRangeSettlement {
    playback: Result<(), String>,
    retirement: Result<(), String>,
}

impl LocalCopyRange {
    /// Run the head census and start the primary generation, both under the
    /// local playback's one foreground custody. Every refusal is the
    /// engine's own typed one; the caller serves that start another way. A
    /// range whose start was stopped once its generation ran is returned
    /// retired, to be settled as any range is.
    pub async fn start(start: LocalCopyRangeStart<'_>) -> Result<Arc<Self>, String> {
        let head = Self::census(&start).await?;
        Self::primary(start, head).await
    }

    /// Register the range's one custody and run the head census through an
    /// Input lent it. The census joins that Input and its readers before it
    /// returns; the custody and its one row stay.
    async fn census(start: &LocalCopyRangeStart<'_>) -> Result<LocalRangeHead, String> {
        let file = &start.file;
        let source = crate::fragment_index_cluster::open_source_playback_fence(file, None).await?;
        let custody = Arc::new(
            local_range_source_request(
                start.identity,
                Arc::clone(&start.store),
                file,
                start.session,
            )
            .object_version(source.object_version())
            .register(RANGE_ATTEMPT)
            .await?,
        );
        let input =
            SourceInput::open_foreground_lent(&custody, source.reopen(file).await?, &file.path)
                .await?;
        let dispatch = match start.ledger.begin_generation() {
            Ok(dispatch) => dispatch,
            Err(error) => {
                let _ = input.close_and_wait().await;
                return Err(error.into());
            }
        };
        let census = Arc::new(
            run_source_census(
                input,
                source.object_version().to_owned(),
                file,
                start.recipe.video,
                CopyGenerationOwner::Local {
                    owners: &start.ledger,
                    dispatch,
                    viewer: &start.owner,
                    memory: &start.memory,
                },
                Arc::new(ProducerSlot::new()),
                start.runtime_cache,
                Some(start.deadline),
                start.stop,
            )
            .await?,
        );
        if census.format_start.is_none() {
            return Err("copy_clock_unknown".into());
        }
        // Every later generation reads this same held object; a census of a
        // different witness cannot establish its clock or normalization.
        if census.source_object_version != source.object_version() {
            return Err("copy_source_changed".into());
        }
        Ok(LocalRangeHead {
            custody,
            source,
            census,
        })
    }

    /// Make the range's files and start its primary generation through an
    /// Input that takes the custody over.
    async fn primary(
        start: LocalCopyRangeStart<'_>,
        head: LocalRangeHead,
    ) -> Result<Arc<Self>, String> {
        let LocalCopyRangeStart {
            file,
            recipe,
            analysis,
            memory,
            start_seconds,
            session,
            owner,
            ledger,
            work_dir,
            observation_root,
            runtime_cache,
            catalog_namespace,
            node_id,
            stop,
            ..
        } = start;
        let LocalRangeHead {
            custody,
            source,
            census,
        } = head;
        let video = recipe.video;
        let contract = Arc::new(
            CopyNormalizationContract::from_head(
                &file,
                video,
                &census.raw_canonical_init,
                &census.raw_canonical_fragment,
            )
            .map_err(|error| error.to_string())?,
        );
        let observation_source = crate::copy_analysis::source_for_copy(
            &catalog_namespace,
            &file,
            &crate::fragindex::identity_for(&file, video).argv_fingerprint,
            source.object_version(),
            node_id,
        )
        .map_err(|error| error.to_string())?;
        let mux = ObservedCopyMux::new(
            Arc::clone(&contract),
            census.first_dts,
            0,
            recipe.tracks(&file),
            video,
            matches!(file.video_codec.as_deref(), Some("hevc" | "h265")),
            Arc::clone(&memory),
        )?;
        let args = recipe.args(&file, start_seconds)?;
        let files = UnstartedFiles(Some(
            CopyRangeFiles::create(
                work_dir,
                observation_root,
                catalog_namespace,
                observation_source,
                CopyRangeOwner::Local {
                    session: session.to_owned(),
                    viewer: owner.clone(),
                },
                uuid::Uuid::new_v4(),
                1,
                census.first_dts,
                0,
                contract.init_contract_sha256().to_owned(),
                contract.promotion().clone(),
            )
            .await?,
        ));
        // The census Input and every reader are joined, so the custody is
        // the range's alone again. Reopen independently against the exact
        // object before the primary operation gets a URL.
        let primary = async {
            if stop.is_cancelled() {
                return Err("copy_range_cancelled".to_owned());
            }
            let custody =
                Arc::try_unwrap(custody).map_err(|_| "copy_source_custody_shared".to_owned())?;
            let input = SourceInput::open_foreground_with_custody(
                custody,
                source.reopen(&file).await?,
                &file.path,
            )
            .await?;
            let seek_bootstrap =
                match input.seal_seek_bootstrap_limit(super::SOURCE_SEEK_BOOTSTRAP_BYTES) {
                    Ok(handle) => handle,
                    Err(error) => {
                        let _ = input.close_and_wait().await;
                        return Err(error);
                    }
                };
            let dispatch = match ledger.begin_generation() {
                Ok(dispatch) => dispatch,
                Err(error) => {
                    let _ = input.close_and_wait().await;
                    return Err(error.to_owned());
                }
            };
            let observer = input.observer();
            let running = spawn_source_generation(
                input,
                &file.path,
                &args,
                runtime_cache,
                CopyGenerationOwner::Local {
                    owners: &ledger,
                    dispatch,
                    viewer: &owner,
                    memory: &memory,
                },
                Arc::new(ProducerSlot::new()),
            )
            .await?;
            Ok((running, observer, seek_bootstrap))
        }
        .await;
        let (running, observer, seek_bootstrap) = match primary {
            Ok(started) => started,
            Err(error) => {
                // Nothing was produced: leave no payload or manifest behind.
                files.retire().await;
                return Err(error);
            }
        };
        let production = CopyRangeProduction::start(
            files.into_files(),
            running,
            mux,
            census,
            0,
            observer,
            (start_seconds * 1000.0).round().max(0.0) as i64,
            crate::transcode::rolling_source_watermarks(1.0),
            seek_bootstrap,
            super::production::ReadBankRule::Rolling,
            analysis.map(|registry| {
                super::production::LocalRangeObservation::new(
                    registry,
                    Arc::clone(&file),
                    recipe,
                    owner,
                )
            }),
        );
        let range = Arc::new(Self {
            production,
            source,
            file,
        });
        // A session that retired while its range started still owns what
        // started: stopped here, the range is settled as any range is.
        if stop.is_cancelled() {
            range.retire();
        }
        Ok(range)
    }

    /// Live until retired or failed, and only over the object it started on.
    pub async fn is_live(&self) -> bool {
        self.production.is_live() && self.source.unchanged().await
    }

    /// The path, independently reopened and checked against this range's
    /// held object, so a replacement cannot authorize bytes cut from the old
    /// one.
    pub async fn physical_fence(&self) -> Result<SourceFence, String> {
        if !self.production.is_live() {
            return Err("copy_range_retired".into());
        }
        let fence = self.source.reopen(&self.file).await?;
        if !self.production.is_live() {
            return Err("copy_range_retired".into());
        }
        Ok(fence)
    }

    /// One newly accepted control exchange of the owning session: where the
    /// viewer is, or is seeking to, and at what rate, and whether the
    /// session's startup is protected from a time hold (its lease's
    /// `startup.protects_from_time_hold()`). The read bank holds or refills
    /// the source against it and presses as a rolling session does.
    #[cfg(test)]
    pub async fn observe_control(
        &self,
        demand: crate::playback_control::PlaybackDemandSnapshot,
        startup_protected: bool,
    ) -> Result<(), String> {
        self.observe_control_at(demand, startup_protected, Instant::now())
            .await
    }

    pub async fn observe_control_at(
        &self,
        demand: crate::playback_control::PlaybackDemandSnapshot,
        startup_protected: bool,
        observed_at: Instant,
    ) -> Result<(), String> {
        self.production
            .observe_rolling_demand(demand, startup_protected, observed_at)
            .await
    }

    /// Re-read the bank against the last accepted demand as it has aged and
    /// the session's startup protection now stands. The session's existing
    /// maintenance calls this; the range keeps no clock.
    pub async fn refresh(&self, startup_protected: bool) -> Result<(), String> {
        self.production
            .refresh_rolling_read_bank(startup_protected)
            .await
    }

    pub async fn payload_directory(&self) -> PathBuf {
        self.production.files.lock().await.payload_path.clone()
    }

    /// One coherent view of what the range can serve now.
    pub async fn snapshot(&self) -> LocalRangeSnapshot {
        let files = self.production.files.lock().await;
        let snapshot = LocalRangeSnapshot {
            playlist: files.playlist(),
            segments: files.segments().to_vec(),
            init: files.canonical_init().is_some(),
            media_origin_ms: files.media_origin_ms(),
            complete: files.complete(),
            payload_bytes: files.payload_bytes(),
            live: false,
        };
        drop(files);
        LocalRangeSnapshot {
            live: self.is_live().await,
            ..snapshot
        }
    }

    /// Bytes in the committed payload held by the playback cache.
    pub async fn payload_bytes(&self) -> u64 {
        self.production.files.lock().await.payload_bytes()
    }

    /// Open an AV init or media object admitted by the committed inventory.
    /// The input witness is renewed after opening the immutable object.
    pub async fn open_committed_object(
        &self,
        name: &str,
    ) -> Result<Option<LocalRangeObject>, String> {
        if !self.production.is_live() {
            return Err("copy_range_retired".into());
        }
        let (directory, path, committed_bytes) = {
            let files = self.production.files.lock().await;
            let committed_bytes = if name == "init.mp4" && files.canonical_init().is_some() {
                None
            } else if let Some(segment) =
                files.segments().iter().find(|segment| segment.name == name)
            {
                Some(segment.bytes)
            } else {
                return Ok(None);
            };
            (
                files.payload.clone(),
                files.payload_path.join(name),
                committed_bytes,
            )
        };
        let unavailable = |_| "copy_range_object_unavailable".to_owned();
        let cache_pin = crate::playback_cache::pin(&path).map_err(unavailable)?;
        let file = directory.open_read_child(name).await.map_err(unavailable)?;
        let metadata = file.metadata().await.map_err(unavailable)?;
        if !metadata.is_file() || committed_bytes.is_some_and(|bytes| bytes != metadata.len()) {
            return Err("copy_range_object_changed".into());
        }
        self.physical_fence().await?;
        Ok(Some(LocalRangeObject {
            file,
            len: metadata.len(),
            cache_pin,
        }))
    }

    /// Wait until the range may answer a start's first playlist under
    /// A1-N's one rule ([`crate::transcode::copy_range_startup_window_ms`]):
    /// usable media committed forward of `requested_seconds`, at the
    /// viewer's `rate`, of three target durations for native, missing and
    /// unknown transports and one for exact `hlsjs`, or the range's whole
    /// end when it is shorter. Returns the range's media origin. Every
    /// failure is the engine's own typed refusal, the deadline included
    /// (`copy_range_start_deadline`); the session answers it another way.
    pub async fn wait_admitted(
        &self,
        transport: Option<&str>,
        requested_seconds: f64,
        rate: f64,
        deadline: Instant,
    ) -> Result<i64, String> {
        if !requested_seconds.is_finite() || !rate.is_finite() || rate <= 0.0 {
            return Err("copy_range_start_invalid".into());
        }
        self.production
            .wait_eligible(
                (requested_seconds * 1000.0)
                    .round()
                    .clamp(0.0, i64::MAX as f64) as i64,
                crate::transcode::copy_range_startup_window_ms(transport, rate),
                deadline,
            )
            .await
    }

    /// The range's own decode clock at its playlist's start, in 90 kHz ticks;
    /// `None` until the origin is known. Its output keeps the source's clock,
    /// so a seeked range starts at its landing, not at zero.
    pub fn output_zero_90khz(&self) -> Option<u64> {
        self.production.output_zero_90khz()
    }

    /// How long after the range's media origin its first picture is shown:
    /// a native player calls that picture zero, hls.js the origin.
    pub fn picture_lead_ms(&self) -> i64 {
        self.production.picture_lead_ms()
    }

    /// The session's accepted rendered report.
    pub async fn mark_rendered(
        &self,
    ) -> Result<Option<Arc<crate::copy_analysis::CopyRangeCheckpoint>>, String> {
        self.production.mark_rendered().await
    }

    /// Stop producing. The session calls this the moment it retires;
    /// [`Self::settle_for_rolling`] joins what it stopped.
    pub fn retire(&self) {
        self.production.retire();
    }

    /// The session's retirement: stop, join the child, every pipe task and
    /// the Input (which releases the foreground custody), then remove the
    /// payload, the manifests and the session's payload directory once it is
    /// empty. Returns how the range itself ended or, if it ended well, how
    /// its files went; a removal that fails beside a failed range is logged.
    #[cfg(test)]
    pub async fn settle(&self) -> Result<(), String> {
        let settlement = self.settle_payload().await?;
        match (settlement.playback, settlement.retirement) {
            (Ok(()), retired) => retired,
            (Err(error), Ok(())) => Err(error),
            (Err(error), Err(retirement)) => {
                tracing::warn!(
                    range_error = %error,
                    retirement_error = %retirement,
                    "a failed local copy range's files were not removed"
                );
                Err(error)
            }
        }
    }

    /// The rolling owner needs the physical settlement even if playback failed.
    pub async fn settle_for_rolling(&self) -> Result<(), String> {
        let settlement = self.settle_payload().await?;
        if let Err(error) = settlement.playback {
            tracing::warn!(%error, "the retired local copy range ended with an error");
        }
        settlement.retirement
    }

    async fn settle_payload(&self) -> Result<LocalRangeSettlement, String> {
        self.retire();
        let outcome = match self.production.wait_stopped().await {
            // A range its session retired was cancelled, not failed.
            Err(error) if error == "copy_range_cancelled" => Ok(()),
            Err(error) if error == "copy_range_settlement_unconfirmed" => return Err(error),
            outcome => outcome,
        };
        let (retired, owner_directory) = {
            let mut files = self.production.files.lock().await;
            self.production.transfer_checkpoint(&files).await;
            (
                files.retire_payload().await,
                files.payload_path.parent().map(Path::to_owned),
            )
        };
        if let (Ok(()), Some(directory)) = (&retired, owner_directory) {
            remove_empty_owner_directory(&directory).await;
        }
        Ok(LocalRangeSettlement {
            playback: outcome,
            retirement: retired,
        })
    }
}

/// A local range dropped unsettled stops: its run task reaps the child and
/// closes the Input, which releases the custody. Its files stay for the
/// next boot.
impl Drop for LocalCopyRange {
    fn drop(&mut self) {
        self.production.retire();
    }
}

/// Remove `local-copy-ranges/<session>` once its last range is gone. A
/// directory another range of the session has a child in stays.
async fn remove_empty_owner_directory(directory: &Path) {
    let (Some(parent), Some(name)) = (
        directory.parent(),
        directory.file_name().and_then(|name| name.to_str()),
    ) else {
        return;
    };
    match plurx_core::fs_secure::remove_empty_directory_child(parent, name).await {
        Ok(()) => {}
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::DirectoryNotEmpty
            ) => {}
        Err(error) => {
            tracing::warn!(%error, "a local copy range's session directory was not removed");
        }
    }
}

/// The manifest directories of copy ranges under the data directory: the
/// shared (Source) owner's and the local owner's.
const RANGE_MANIFESTS: [&str; 2] = ["observations", "local-observations"];

/// Remove the checkpoint manifests copy ranges of a previous process left
/// under the data directory, for both owners.
///
/// A range lives and dies with its process. Nothing constructs one but
/// `CopyRangeFiles::create`, nothing reads a checkpoint manifest back, and
/// its payload is in the transcode scratch every boot clears, so no range
/// is ever resumed: after a restart every manifest directory is an orphan
/// of a range that is gone. Orderly retirement removes a range's own; a
/// killed process removes nothing, and this is what does. Called once at
/// boot, beside that scratch clear and under the same daemon lock, before
/// anything can create a range, so a live range's manifests are never here
/// to be taken. Both directories are attempted; the first failure is
/// returned.
pub fn reap_range_manifests(data_dir: &Path) -> std::io::Result<()> {
    let mut outcome = Ok(());
    for owner in RANGE_MANIFESTS {
        let manifests = data_dir.join("copy-ranges").join(owner);
        let reaped = match plurx_core::fs_secure::clear_scratch_blocking(&manifests) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            result => result,
        };
        if outcome.is_ok() {
            outcome = reaped;
        }
    }
    outcome
}

#[cfg(test)]
#[path = "local_tests.rs"]
mod tests;
