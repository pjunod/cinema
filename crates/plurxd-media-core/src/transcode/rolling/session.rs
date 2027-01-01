use super::*;
use std::path::Path;

/// Storage that supplies a rolling presentation.
pub(super) enum RollingBacking {
    Writer {
        directory: PathBuf,
    },
    Cached {
        directory: PathBuf,
        manifest: Option<Arc<plurx_core::transcode::manifest::GenerationManifest>>,
        location: Option<Box<CachedLocationIdentity>>,
        /// Pins the cache entry while a response can still use it.
        _reader: Option<crate::cachekeep::CacheReadGuard>,
    },
    #[cfg(unix)]
    LocalRange {
        directory: PathBuf,
        range: Arc<crate::copyrange::LocalCopyRange>,
        applied_demand: Mutex<Option<u64>>,
    },
}

pub(super) enum CachedObjectRead {
    Unverified,
    Missing,
    Verified(plurx_core::transcode::manifest::VerifiedObject),
    Corrupt,
}

pub struct BackingObject {
    pub file: tokio::fs::File,
    pub len: u64,
    pub(super) snapshot_lease: Option<plurx_core::transcode::manifest::VerifiedObjectLease>,
    pub(super) cache_pin: Option<crate::playback_cache::CachePin>,
}

impl RollingBacking {
    #[cfg(unix)]
    pub(super) async fn for_local_range(range: Arc<crate::copyrange::LocalCopyRange>) -> Self {
        let directory = range.payload_directory().await;
        Self::LocalRange {
            directory,
            range,
            applied_demand: Mutex::new(None),
        }
    }

    #[cfg(unix)]
    pub(super) fn local_range(&self) -> Option<&crate::copyrange::LocalCopyRange> {
        match self {
            Self::LocalRange { range, .. } => Some(range),
            _ => None,
        }
    }

    #[cfg(unix)]
    pub(super) async fn apply_local_range_flow(
        &self,
        lease: &crate::playback_control::RollingLeaseSnapshot,
    ) -> Option<Result<(), String>> {
        let Self::LocalRange {
            range,
            applied_demand,
            ..
        } = self
        else {
            return None;
        };
        let startup_protected = lease.startup.protects_from_time_hold();
        let mut applied_demand = applied_demand.lock().await;
        let result = match (lease.accepted_demand_sequence, lease.demand.as_ref()) {
            (Some(sequence), Some(demand)) if *applied_demand != Some(sequence) => {
                let now = Instant::now();
                let observed = now
                    .checked_sub(lease.demand_observation_age.unwrap_or_default())
                    .unwrap_or(now);
                let result = range
                    .observe_control_at(demand.clone(), startup_protected, observed)
                    .await;
                *applied_demand = Some(sequence);
                result
            }
            _ => range.refresh(startup_protected).await,
        };
        drop(applied_demand);
        if result.is_ok()
            && lease.startup.phase == crate::playback_control::RollingStartupPhase::Presented
        {
            return Some(range.mark_rendered().await.map(|_| ()));
        }
        Some(result)
    }

    pub(super) fn writer_directory(&self) -> Option<&Path> {
        match self {
            Self::Writer { directory } => Some(directory),
            _ => None,
        }
    }

    pub(super) async fn authenticate_object(
        &self,
        name: &str,
        shared_cache: Option<&crate::shared_cache::SharedCacheCoordinator>,
    ) -> Result<CachedObjectRead, SegmentOpenError> {
        let Self::Cached {
            directory,
            manifest: Some(manifest),
            location,
            ..
        } = self
        else {
            return Ok(CachedObjectRead::Unverified);
        };
        // Requests for unpublished names never invalidate a cache generation.
        if !manifest.contains_object(name) {
            return Ok(CachedObjectRead::Missing);
        }
        let verified = if location
            .as_ref()
            .is_some_and(|location| location.storage_class == "shared")
        {
            let shared_cache = shared_cache.ok_or(SegmentOpenError::Capacity)?;
            let manifest = Arc::clone(manifest);
            let directory = directory.clone();
            let name = name.to_owned();
            shared_cache
                .run_mount_io("shared_segment_read_timeout", async move {
                    Ok(manifest.open_verified_object(&directory, &name).await)
                })
                .await
                .map_err(|_| SegmentOpenError::Capacity)?
        } else {
            manifest.open_verified_object(directory, name).await
        };
        match verified {
            Ok(Some(opened)) => Ok(CachedObjectRead::Verified(opened)),
            Err(error) if error.is_capacity() => Err(SegmentOpenError::Capacity),
            Ok(None) | Err(_) => Ok(CachedObjectRead::Corrupt),
        }
    }

    pub(super) async fn open_object(
        &self,
        writer_path: &Path,
        name: &str,
        authenticated: Option<plurx_core::transcode::manifest::VerifiedObject>,
    ) -> std::io::Result<Option<BackingObject>> {
        #[cfg(unix)]
        if let Self::LocalRange { range, .. } = self {
            return range
                .open_committed_object(name)
                .await
                .map_err(std::io::Error::other)
                .map(|opened| {
                    opened.map(|opened| BackingObject {
                        file: opened.file,
                        len: opened.len,
                        snapshot_lease: None,
                        cache_pin: opened.cache_pin,
                    })
                });
        }
        if let Some(opened) = authenticated {
            return Ok(Some(BackingObject {
                file: opened.file,
                len: opened.bytes,
                snapshot_lease: Some(opened.lease),
                cache_pin: None,
            }));
        }
        if let Self::Cached { directory, .. } = self {
            return Ok(
                plurx_core::transcode::manifest::open_bounded_regular_object(directory, name)
                    .await
                    .ok()
                    .flatten()
                    .map(|(file, len)| BackingObject {
                        file,
                        len,
                        snapshot_lease: None,
                        cache_pin: None,
                    }),
            );
        }
        let Ok(file) = tokio::fs::File::open(writer_path).await else {
            return Ok(None);
        };
        let len = file.metadata().await?.len();
        Ok(Some(BackingObject {
            file,
            len,
            snapshot_lease: None,
            cache_pin: None,
        }))
    }
}

pub(super) enum BackingFlow {
    Applied,
    NotSignalled,
    RefillDeferred,
}

#[derive(Default)]
pub(super) enum CopyReaderTask {
    #[default]
    Empty,
    Pending(tokio::task::JoinHandle<()>),
    Joined,
    Failed,
}

pub(super) struct Session {
    /// Held across exact initial launch, forced recovery and original cleanup.
    /// Cached sessions carry no producer entitlement here.
    #[cfg(target_os = "linux")]
    pub(super) playback_lane: std::sync::Mutex<Option<crate::admission::ProtectedPlaybackLane>>,
    /// The last HDR10+ outcome this session's writer reported,
    /// `(carrying, generated)`: kept so the sent-stream description does not
    /// lose its answer when the writer finishes or restarts on a seek
    /// ([`crate::hdr10plus_rolling::outcome`] says nothing then).
    pub(super) hdr10plus_outcome: std::sync::Mutex<Option<(bool, bool)>>,
    pub(super) fallback_analysis_interest: std::sync::Mutex<
        Option<plurx_core::store::background_jobs_resources::PlaybackAnalysisSuspension>,
    >,
    pub(super) source_request: Option<crate::source_custody::SourceRequest>,
    pub(super) backing: RollingBacking,
    /// Process-local response incarnation. The bearer session id can be reused
    /// by a durable reattachment, while segment names and lengths can repeat
    /// across producer attempts. Strong HTTP validators therefore need this
    /// additional immutable coordinate.
    pub(super) response_incarnation: uuid::Uuid,
    pub(super) frozen_presentation: Option<FrozenHlsPresentation>,
    /// Actual held producer input and execution identity, never wire metadata.
    pub(super) rolling_provenance: Option<Arc<crate::rolling_provenance::RollingProduction>>,
    pub(super) rolling_collection: Option<Arc<crate::vodserve::retained::RollingCollection>>,
    pub(super) rolling_artifact: Option<Arc<crate::vodserve::retained::RollingArtifact>>,
    pub(super) copy_output_measurement: std::sync::Mutex<
        Option<Arc<std::sync::Mutex<crate::rolling_output::RollingOutputMeasurement>>>,
    >,
    /// The original copy stdout owner is installed before its task can poll.
    /// Retirement joins this task, not just the scratch writer barrier.
    pub(super) copy_reader_task: Mutex<CopyReaderTask>,
    #[cfg(target_os = "linux")]
    pub(super) core_copy:
        Mutex<Option<plurx_core::adaptive_resources::runtime::copy_vod::CopyVodOwner>>,
    #[cfg(target_os = "linux")]
    pub(super) core_copy_close:
        Mutex<Option<plurx_core::adaptive_resources::runtime::copy_vod::CopyCloseTicket>>,
    /// Same pre-R operator quota grant. Unexpected Session destruction holds
    /// its original pending grant; only the original terminal ticket settles it.
    #[cfg(target_os = "linux")]
    pub(super) core_copy_quota:
        std::sync::Mutex<Option<crate::playback_cache::FiniteCacheReservation>>,
    /// Bound selected-copy playlist parses and complete index snapshots to
    /// one original session operation at a time, including publication.
    #[cfg(target_os = "linux")]
    pub(super) core_copy_refresh_gate: Mutex<()>,
    /// The start chose the selected core copy role for this Session: its
    /// original output owner is `core_copy` and it holds no rolling scratch.
    /// Fixed at construction from the start's own decision. It is never
    /// inferred from an absent scratch permit, which a cached presentation
    /// also has.
    pub(super) selected_core_copy: bool,
    /// True for every rolling generation whose response publication is
    /// admitted by the actor. Producer recovery may still remain compatibility
    /// owned; response ownership does not imply prepublication retry policy.
    pub(super) actor_managed_response_publication: bool,
    /// Immutable scope bit for the one actor-managed prepublication process
    /// cut. The mutable projection below clears at actor acceptance, before the
    /// detached waiter can install its successor owner, so retirement uses this
    /// bit plus `first_media_handoff_applied` to close that handoff interval.
    pub(super) actor_managed_prepublication_process: bool,
    /// This bit is only a projection of the actor's exact first-media
    /// authorization. It begins true for every actor-managed producer cut and is
    /// cleared by that authorization, never by a compatibility observation.
    pub(super) actor_prepublication_producer: Arc<AtomicBool>,
    /// Serializes actor response authorization through the exact first-media
    /// ownership transfer. It is per Session, so one slow generation cannot
    /// block unrelated registry traffic.
    pub(super) response_publication_transition: Mutex<()>,
    /// Set only after the actor-owned published lifetime is active.
    /// Concurrent/cancelled response requests wait on this shared completion,
    /// not a request-local handoff future.
    pub(super) first_media_handoff_applied: AtomicBool,
    pub(super) first_media_handoff_notify: tokio::sync::Notify,
    /// Exactly one cancellation-safe task owns actor-managed prepublication
    /// reap and resource settlement, whether entered by failure or routine
    /// retirement. It remains true while an unconfirmed child keeps the
    /// Session and its admission resources retained for repair.
    pub(super) prepublication_cleanup_active: AtomicBool,
    /// Monotonic claim made only after actor Terminal admission is
    /// irreversible. Exactly one detached owner may then remove this exact
    /// Arc, confirm physical reap, and release admissions. Unique scratch is
    /// transferred afterward to its own retrying lifecycle owner.
    /// It deliberately remains set after convergence so a late reaper cannot
    /// recreate a second cleanup owner for the same generation.
    pub(super) retirement_cleanup_started: AtomicBool,
    /// Published only after registry removal, confirmed child reap, and
    /// admission release have all completed. Supersession
    /// followers use it to join an already-claimed exact cleanup owner.
    pub(super) retirement_cleanup_finished: AtomicBool,
    /// Exact shared physical-settlement receipt. The first cause wins; every
    /// admin, cache, prepublication, reaper, or supersession follower joins
    /// this same result rather than starting or mislabeling another cleanup.
    pub(super) retirement_settlement: std::sync::Mutex<Option<Arc<RollingRetirementSettlement>>>,
    /// Exact once-only claim for this Session's unique scratch directory.
    /// Both legacy prepublication fallback and universal retirement converge
    /// here; after the finite attempt budget, maintenance owns the orphan.
    pub(super) scratch_cleanup_started: AtomicBool,
    /// Weak registry ownership lets detached prepublication failure paths join
    /// manager retirement without forming Session -> registry -> Session.
    pub(super) retirement_context: Option<RollingRetirementContext>,
    /// Monotonic ownership latch for a cache generation that failed byte
    /// verification after it had already been admitted for serving. The first
    /// observer publishes the typed failure synchronously, then one detached
    /// owner invalidates the location and retires this exact Session. Keeping
    /// the latch set also lets the move-only response owner authenticate that
    /// failure after retirement removes the process-local registry entry.
    pub(super) cache_integrity_cleanup_started: AtomicBool,
    /// The ffmpeg producing this session's segments — `None` for a cache hit,
    /// where the segments already exist and there is nothing to run, watch,
    /// suspend or kill.
    pub(super) child: Mutex<Option<AttemptChild>>,
    /// Serializes an actor-authorized kill-to-successor interval with terminal,
    /// flow, retention, and response-path lifecycle work.
    pub(super) child_transition: Mutex<()>,
    /// True only while an actor-approved fallback deliberately replaces one
    /// live producer with another inside this same session. The predecessor's
    /// non-zero kill status belongs to the failed attempt, never its successor.
    pub(super) replacing_child: AtomicBool,
    /// Set synchronously by the actor's accepted-End callback and cleared only
    /// after the replicated terminal commit settles. The reaper observes it
    /// under `child_transition`, so no actor-to-continuation reply gap exists.
    pub(super) terminal_response_pending: Arc<AtomicBool>,
    /// One actor-installed terminal operation shared by the original request
    /// and every exact retry. It owns physical convergence, response
    /// projection and the durable acknowledgement receipt.
    pub(super) terminal_control: std::sync::Mutex<Option<RollingTerminalOperation>>,
    /// The session's test points (TRANSCODE-DECOMPOSITION-PLAN §3.9, M8), in
    /// every build. Production never fills the slot, so every point reads
    /// [`NoopSessionHooks`] (Decision D-M8-I).
    pub(super) hooks: crate::seam_hooks::HookSlot<dyn SessionHooks>,
    /// Exact bounded text-subtitle inode inherited by ffmpeg as `/dev/fd/5`.
    /// Keeping it for the session lifetime also lets a fallback child inherit
    /// the same bytes without reopening a replaceable pathname.
    pub(super) subtitle_handle: Option<std::fs::File>,
    /// Windows cannot hand stock ffmpeg a seekable kernel handle. Keep the
    /// authorized source and output directory alive so every initial or retry
    /// launch can revalidate its pathname against the exact held object.
    #[cfg(windows)]
    pub(super) source_handle: Option<std::fs::File>,
    #[cfg(windows)]
    pub(super) output_handle: Option<plurx_core::fs_secure::SecureDirectory>,
    /// The one owner of control sequencing, demand, media renewal, expiry, and
    /// retirement ordering for this rolling generation. Legacy clients begin
    /// in compatibility lease mode; the first accepted explicit exchange
    /// binds the full demand snapshot without creating a second liveness
    /// clock.
    pub(super) control: crate::playback_control::RollingControlHandle,
    /// Raw writer revisions are private staged inventory. Only the immutable
    /// snapshot in this actor-authorized clock may cross the HTTP boundary.
    pub(super) publication: Mutex<RollingPublicationClock>,
    pub(super) native_split: Option<Arc<crate::copyseg::NativeSplitInventory>>,
    pub(super) publication_worker_started: AtomicBool,
    /// One detached, cancellation-safe consumer applies every actor-owned
    /// producer-policy wake. HTTP response futures may disappear after the
    /// actor accepts a command; this worker must not disappear with them.
    pub(super) flow_worker_started: AtomicBool,
    // -- metadata for the activity page --
    pub(super) file_id: i64,
    pub(super) item_id: i64,
    pub(super) item_title: String,
    pub(super) user_name: String,
    /// The creating request's [`crate::delivery::client_label`], for the
    /// Activity row. Process-local: set once the HTTP create answers, never
    /// persisted, replicated or carried into a remote start.
    pub(super) client: std::sync::OnceLock<&'static str>,
    /// Namespaced immutable user id for clustered sessions, or the legacy
    /// username scope for process-local callers.
    pub(super) supersession_user: String,
    /// The player instance that owns this session — the supersession key.
    pub(super) playback_id: String,
    /// The durable identity this session reserves its recovery budget against.
    ///
    /// `None` for a cached serve and for a test fixture: neither has a
    /// producer, so neither can fault, so neither can spend a budget.
    pub(super) recovery: Option<SessionRecoveryIdentity>,
    /// Whether this session's height came from server Auto policy. A manual
    /// height is sticky across a stall reopen; only Auto sessions may move
    /// down the ladder without another viewer choice.
    pub(super) automatic: bool,
    /// The normalized delivery kind that created this session. A stall reopen
    /// bound to a manual session repeats this exact route instead of silently
    /// turning an Original/copy delivery into a transcode.
    pub(super) kind: SessionKind,
    pub(super) audio_delivery: Option<plurx_core::playback::audio::AudioDelivery>,
    /// The source soundtrack (0-based among the file's audio streams) this
    /// session's producer resolved, default included; `None` means it is not
    /// known, and the speaker sidecar is then unavailable. Speaker-sidecar
    /// eligibility reads it; delivery does not.
    pub(super) source_audio_index: Option<i64>,
    /// Whether `media_origin_seconds` is known exactly: a measured keyframe
    /// (copy), the requested start of an accurate transcode, or zero. A probe
    /// fallback to the requested start is not, and a sample-exact consumer
    /// (the speaker sidecar) refuses it.
    pub(super) media_origin_exact: bool,
    /// How long after the output's earliest packet the first picture is shown.
    /// A native HLS player calls that picture zero and hls.js that packet, so
    /// the playlist tells the web player this difference.
    pub(super) picture_lead_ms: i64,
    /// The lead FFmpeg's own HLS muxer left in a copy from the film's start,
    /// read once from its first segment. See [`Session::served_picture_lead_ms`].
    pub(super) muxer_picture_lead_ms: std::sync::OnceLock<i64>,
    /// The create's pinned source object version
    /// (`SessionRequest::speaker_atmos_source`), bound once after start by
    /// the request that owns this session. Unset means no speaker sidecar.
    pub(super) speaker_atmos_source: std::sync::OnceLock<String>,
    /// Re-encoding the picture, or only repackaging it. Immutable, unlike
    /// `encoder_label`: what this session *is* does not change when the
    /// encoder behind it does, and the activity page must not relabel a copy
    /// as a transcode because a fallback fired or a cache hit answered.
    pub(super) method: crate::delivery::Method,
    /// Where this session's timeline begins in the source, so a recovered
    /// (idempotent) create reports the same offset the first one did.
    pub(super) start_seconds: f64,
    /// Where the session's media *actually* begins in the source, which is
    /// not always what was asked for. A transcode seeks accurately and starts
    /// exactly at `start_seconds`; a copy session seeks with
    /// `-noaccurate_seek` and therefore begins at the keyframe before it, up
    /// to a full GOP earlier. This is the picture a native player shows at its
    /// local zero, and what clients add to their position. Subtitle cues are
    /// cut against the output's own zero instead: `HlsContext`'s origin.
    pub(super) media_origin_seconds: f64,
    /// RFC 6381 sample types present in the primary HLS rendition. A native
    /// subtitle master must advertise these; omitting or abbreviating the
    /// referenced formats makes AVPlayer reject an otherwise playable copy.
    /// The dynamic range this session's bytes actually carry. Recorded on the
    /// session, not recomputed from the request, because an idempotent
    /// recovery must report what the running encoder is producing rather than
    /// what a later reader would decide.
    pub(super) grade: OutputGrade,
    /// Backward-compatible enhancement carried by the video samples, such as
    /// Dolby Vision Profile 8.1 over an HDR10 HEVC base layer. Apple requires
    /// this outside CODECS so clients that only understand the base can still
    /// select the variant.
    pub(super) target_height: i64,
    /// The explicit CPU tone-map input and its bounded provenance. Absent for
    /// copy delivery and GPU graphs, which do not consume this CPU-chain fact.
    pub(super) tone_map_peak_nits: Option<u32>,
    pub(super) tone_map_peak_source: Option<&'static str>,
    /// HDR input delivered as SDR on whatever graph runs; see
    /// `SessionInfo::tone_mapped`.
    pub(super) tone_mapped: bool,
    /// The encoder actually running *now*. Mutable because the
    /// hardware->software fallback replaces the process inside one session,
    /// and an activity page still naming the hardware encoder after that is
    /// reporting a pipeline that no longer exists.
    pub(super) encoder_label: Mutex<&'static str>,
    pub(super) started_unix: i64,
    /// Set when the session can never produce output (hardware and software
    /// both failed to emit a first segment). Playlist/segment reads then fail
    /// fast so the player shows an error instead of waiting on a gray screen.
    pub(super) failed: Arc<AtomicBool>,
    /// *Why* [`Self::failed`] was set, recorded at the moment of the verdict.
    ///
    /// The flag alone is what made every terminal cause anonymous downstream:
    /// whoever failed the session knew the exit status or the stall detail,
    /// and the next playlist reader had only a bool. Written under the same
    /// action that sets the flag, so a later reader reports the first — and
    /// therefore the real — cause rather than whichever one it can still
    /// observe. A `std::sync::Mutex` because it is a one-line store read on a
    /// path that never awaits while holding it.
    pub(super) failure: std::sync::Mutex<Option<PlaylistError>>,
    /// True once the first playlist response is allowed out. Cached assets and
    /// copy sessions start true: VOD is already complete, and the copy
    /// segmenter owns its separate 12-second publication gate. A live
    /// transcode flips this exactly once when its small startup cushion exists.
    pub(super) playlist_published: AtomicBool,
    /// Highest segment index the client has fetched (-1 before the first).
    /// Kept for logs and for resolving the frontier against the index; the
    /// accounting itself works in media time.
    pub(super) high_segment: Arc<AtomicI64>,
    /// Exact producer attempt represented by the compatibility frontier
    /// atomics. The short synchronous gate makes an accepted predecessor EOF
    /// and a successor reset order without blocking response EOF on process
    /// transition I/O.
    pub(super) compatibility_attempt: Arc<std::sync::Mutex<u64>>,
    /// The client's DOWNLOAD frontier in session-relative ms: the end of the
    /// furthest segment served, from that segment's own `EXTINF`. Not the
    /// playhead — a client fetches its whole forward buffer ahead of the
    /// picture — and every name and log line here says so.
    pub(super) fetched_end_ms: Arc<AtomicI64>,
    /// What the playlist says is published, refreshed as segments complete.
    pub(super) segments: Mutex<SegmentIndex>,
    /// Published bytes past the client's frontier, cached from the last
    /// refresh. This is the PACING number: how much reserve the client has.
    /// It is not a disk number — retention keeps [`RETENTION_SECS`] of
    /// media *behind* the frontier too, and those bytes are just as much on
    /// the disk (review §2.7).
    pub(super) ahead_bytes: AtomicI64,
    /// Everything this session has on disk that retention has not deleted —
    /// ahead of the frontier and behind it alike. This is the BUDGET number:
    /// what the global scratch cap sums. The two used to be one figure, and
    /// the cap it produced was not a bound: several healthy sessions could
    /// exceed the documented ceiling by their whole retention windows.
    pub(super) live_bytes: Arc<AtomicI64>,
    /// Admission charged before the producer starts. The permit names this
    /// exact incarnation's entry in the scratch ledger and stays with it from
    /// provisional start through retirement; dropping it is a backstop, not
    /// the event that returns capacity. Cleanup releases the entry once the
    /// names are gone and every accepted read has closed.
    pub(super) scratch: Option<crate::scratch_ledger::ScratchPermit>,
    /// The retired object promise, shared with the cleanup owner so an exact
    /// same-viewer release can pull it in once and wake the sleeper.
    pub(super) retired_release: Arc<RetiredRelease>,
    /// How far past its measured bytes this producer stays authorized between
    /// flow evaluations. Zero for a session admitted with its whole ceiling,
    /// which has nothing to grow into.
    pub(super) scratch_envelope: i64,
    /// Where FFmpeg's HLS muxer writes for this session: every object it
    /// uploads passes the scratch grant before it reaches the disk
    /// ([`crate::scratch_put`]). `None` where no muxer attempt can run.
    pub(super) upload: Option<crate::scratch_put::PutSink>,
    /// Bytes renamed out of served segment paths but not yet physically
    /// unlinked. Hidden garbage still consumes the same scratch budget.
    pub(super) retention_garbage_bytes: Arc<AtomicI64>,
    /// One coalesced cleanup queue/owner per session. A slow NAS unlink cannot
    /// create an unbounded stack of detached filesystem workers.
    pub(super) retention_cleanup_queue: Arc<std::sync::Mutex<Vec<(PathBuf, i64)>>>,
    pub(super) retention_cleanup_active: Arc<AtomicBool>,
    /// Live encode telemetry (see [`Progress`]).
    pub(super) progress: Arc<Progress>,
    /// What kind of work this is, for the admission record (see
    /// [`crate::admission::Workload::class`]). Kept on the session because the
    /// speed that matters is measured while it runs, long after the file that
    /// described it went out of scope. Mutable because the hardware→software
    /// fallback replaces the encoder inside one session — speeds measured
    /// after that are software speeds, and recording them under the hardware
    /// class would poison the very measurements admission decides by.
    pub(super) class: std::sync::Mutex<String>,
    /// The hardware slot this session holds.
    ///
    /// Released two ways, on purpose. `release_hardware` hands it back the
    /// moment the session ends, which is what makes the cap *prompt*: actor
    /// and executor tasks can retain an `Arc` while physical cleanup settles,
    /// so waiting for the last reference would unnecessarily retain a slot.
    /// Dropping the session returns it too, which makes the cap *complete* —
    /// every way a session can end, including paths with no explicit branch.
    pub(super) hw_slot: std::sync::Mutex<Option<HwSlot>>,
    /// This session's reservation from the software CPU pool, when it runs
    /// (or fell back to) a software encoder. Held for the session's life and
    /// released the same two ways as the hardware slot, for the same two
    /// reasons: promptly via `release_software`, completely via drop.
    pub(super) sw_permit: std::sync::Mutex<Option<crate::admission::SwPermit>>,
    /// Additional CPU this session reserved *after* admission, when a recovery
    /// moved more of its pipeline onto the CPU. Held separately rather than
    /// replacing `sw_permit`, because replacing it drops the original — the
    /// session would pay for both and end up owning only the second.
    pub(super) sw_delta_permit: std::sync::Mutex<Option<crate::admission::SwPermit>>,
    /// Bytes of segment actually handed to this client, and how fast.
    ///
    /// The player cannot measure this for itself on every transport: native
    /// HLS (Safari's HEVC path) exposes no such number, and hls.js's estimator
    /// exists only when hls.js is the one fetching. The server serves every
    /// segment on every path, so it is the one place the answer always exists.
    pub(super) delivery: Meter,
    /// Media requests currently parked waiting for publication; see
    /// [`HttpWaitLedger`].
    pub(super) http_waits: HttpWaitLedger,
    /// Effective input pace for this session; 0 means unpaced.
    pub(super) readrate: f64,
    /// True while the child is SIGSTOPped for running too far ahead of the
    /// playhead. Everything that judges a session's health has to know: a
    /// suspended encoder makes no progress *on purpose*.
    pub(super) suspended: AtomicBool,
    /// When the current held interval began, for the resume event's duration.
    pub(super) suspended_at: Mutex<Option<SuspendedAt>>,
    /// Successful running→held transitions during this session. A counter,
    /// rather than only the current boolean, exposes flapping after it has
    /// already resumed.
    pub(super) suspend_count: AtomicU64,
    /// Fenced successor coordinates for URI and playlist continuity.
    pub(super) takeover: Option<SessionTakeoverStart>,
    /// The peer whose remote START created this session, set once when the
    /// START handler creates it (never by a replayed START).
    pub(super) placed_by: std::sync::OnceLock<String>,
    /// The first retained-prefix advance gets one operational log line. A
    /// playlist reload may observe that state hundreds of times; only the
    /// transition records retention starting to advance the visible window.
    pub(super) first_slide_logged: AtomicBool,
}

/// The points of a rolling [`Session`] that a race test can pause at, and the
/// one it records (TRANSCODE-DECOMPOSITION-PLAN §3.9, M8).
///
/// The session holds these in every build, so its layout and the await points
/// of the paths below are the same in the test and release binaries. A paused
/// hook's timing is still a test artefact: what this makes identical is the
/// struct and the set of await points, not scheduling. Every point hands back
/// a `'static` future, so a detached owner can take its point where it is
/// spawned and await it inside the task without holding the session. `Any` is
/// a supertrait only so a test can reach the test hooks behind the session.
pub(crate) trait SessionHooks: std::any::Any + Send + Sync {
    /// A path reader passed its first replacement-marker check and is about to
    /// sample the compatibility and actor attempts.
    fn before_path_owner_sample(&self) -> crate::seam_hooks::HookFuture<'static>;
    /// A playlist is about to be published for its exact attempt: a playlist
    /// response parsed the bytes it owns and is about to report them to the
    /// actor, or first-playlist publication passed its first deadline check and
    /// is about to check the deadline again and read the projected attempt.
    fn before_playlist_publication(&self) -> crate::seam_hooks::HookFuture<'static>;
    /// The actor authorized an exact producer install, before the child slot
    /// is re-checked under the final install fence.
    fn after_producer_install_authorized(&self) -> crate::seam_hooks::HookFuture<'static>;
    /// A refresh read its playlist, before it parses and merges the
    /// observation.
    fn after_refresh_playlist_read(&self) -> crate::seam_hooks::HookFuture<'static>;
    /// An activity read took the actor snapshot, before it reads the delivery
    /// frontier.
    fn after_activity_snapshot(&self) -> crate::seam_hooks::HookFuture<'static>;
    /// The actor accepted and ticketed a control command, before the response
    /// waits for its flow ticket.
    fn after_control_applied(&self) -> crate::seam_hooks::HookFuture<'static>;
    /// The flow worker applied producer policy, before it completes the flow
    /// ticket back to a waiting response.
    fn before_flow_completion(&self) -> crate::seam_hooks::HookFuture<'static>;
    /// The actor committed a response's media fetch, before the response
    /// reports the commit.
    fn after_media_committed(&self) -> crate::seam_hooks::HookFuture<'static>;
    /// The first-media waiter was accepted, before it publishes that the actor
    /// owns the transcode lifetime.
    fn before_first_media_owner_claim(&self) -> crate::seam_hooks::HookFuture<'static>;
    /// Rolling retirement began, before it takes the child transition.
    fn retirement_started(&self);
    /// Terminal handed exact cleanup to the detached owner, before the
    /// transition is released.
    fn after_retirement_cleanup_handoff(&self) -> crate::seam_hooks::HookFuture<'static>;
    /// The scratch cleanup owner is detached, before it touches the directory.
    fn before_scratch_cleanup(&self) -> crate::seam_hooks::HookFuture<'static>;
    /// The detached retention worker started, before it reads its pass and
    /// unlinks anything: an entry queued while this point is held is part of
    /// that pass.
    fn before_retention_unlink(&self) -> crate::seam_hooks::HookFuture<'static>;
    /// The detached retention worker finished its batch and cleared its
    /// active flag.
    fn after_retention_batch(&self) -> crate::seam_hooks::HookFuture<'static>;
}

/// What production installs: every point is already ready and nothing is
/// recorded.
pub(crate) struct NoopSessionHooks;

/// The init and first segment a writer playlist names, when they are plain
/// file names and its writer named no picture lead.
fn first_media_names(playlist: &str) -> Option<(&str, &str)> {
    if playlist.contains(plurx_core::fmp4::PICTURE_LEAD_TAG) {
        return None;
    }
    let init = playlist
        .lines()
        .find_map(|line| line.strip_prefix("#EXT-X-MAP:URI=\"")?.split('"').next())?;
    let segment = playlist
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty() && !line.starts_with('#'))?;
    [init, segment]
        .iter()
        .all(|name| !name.contains(['/', '\\']))
        .then_some((init, segment))
}

impl SessionHooks for NoopSessionHooks {
    fn before_path_owner_sample(&self) -> crate::seam_hooks::HookFuture<'static> {
        Box::pin(crate::seam_hooks::HookReady)
    }

    fn before_playlist_publication(&self) -> crate::seam_hooks::HookFuture<'static> {
        Box::pin(crate::seam_hooks::HookReady)
    }

    fn after_producer_install_authorized(&self) -> crate::seam_hooks::HookFuture<'static> {
        Box::pin(crate::seam_hooks::HookReady)
    }

    fn after_refresh_playlist_read(&self) -> crate::seam_hooks::HookFuture<'static> {
        Box::pin(crate::seam_hooks::HookReady)
    }

    fn after_activity_snapshot(&self) -> crate::seam_hooks::HookFuture<'static> {
        Box::pin(crate::seam_hooks::HookReady)
    }

    fn after_control_applied(&self) -> crate::seam_hooks::HookFuture<'static> {
        Box::pin(crate::seam_hooks::HookReady)
    }

    fn before_flow_completion(&self) -> crate::seam_hooks::HookFuture<'static> {
        Box::pin(crate::seam_hooks::HookReady)
    }

    fn after_media_committed(&self) -> crate::seam_hooks::HookFuture<'static> {
        Box::pin(crate::seam_hooks::HookReady)
    }

    fn before_first_media_owner_claim(&self) -> crate::seam_hooks::HookFuture<'static> {
        Box::pin(crate::seam_hooks::HookReady)
    }

    fn retirement_started(&self) {}

    fn after_retirement_cleanup_handoff(&self) -> crate::seam_hooks::HookFuture<'static> {
        Box::pin(crate::seam_hooks::HookReady)
    }

    fn before_scratch_cleanup(&self) -> crate::seam_hooks::HookFuture<'static> {
        Box::pin(crate::seam_hooks::HookReady)
    }

    fn before_retention_unlink(&self) -> crate::seam_hooks::HookFuture<'static> {
        Box::pin(crate::seam_hooks::HookReady)
    }

    fn after_retention_batch(&self) -> crate::seam_hooks::HookFuture<'static> {
        Box::pin(crate::seam_hooks::HookReady)
    }
}

/// The session's test hooks: one armable pause per point, the record of
/// retirement starting, and the pause of the test-only replacement driver.
#[cfg(any(test, feature = "test-support"))]
#[derive(Default)]
pub(crate) struct SessionTestHooks {
    pub(crate) path_owner_sample: crate::seam_hooks::PauseSlot,
    pub(crate) playlist_publication: crate::seam_hooks::PauseSlot,
    #[cfg(test)]
    pub(crate) replacement: crate::seam_hooks::PauseSlot,
    pub(crate) producer_install: crate::seam_hooks::PauseSlot,
    pub(crate) refresh_after_read: crate::seam_hooks::PauseSlot,
    pub(crate) activity_detail: crate::seam_hooks::PauseSlot,
    pub(crate) control_applied: crate::seam_hooks::PauseSlot,
    pub(crate) flow_completion: crate::seam_hooks::PauseSlot,
    pub(crate) media_committed: crate::seam_hooks::PauseSlot,
    pub(crate) first_media_owner_claim: crate::seam_hooks::PauseSlot,
    pub(crate) retirement_cleanup_handoff: crate::seam_hooks::PauseSlot,
    pub(crate) scratch_cleanup: crate::seam_hooks::PauseSlot,
    pub(crate) retention_unlink: crate::seam_hooks::PauseSlot,
    pub(crate) retention_batch: crate::seam_hooks::PauseSlot,
    pub(crate) retirement_started: AtomicBool,
}

#[cfg(any(test, feature = "test-support"))]
impl SessionHooks for SessionTestHooks {
    fn before_path_owner_sample(&self) -> crate::seam_hooks::HookFuture<'static> {
        self.path_owner_sample.hold()
    }

    fn before_playlist_publication(&self) -> crate::seam_hooks::HookFuture<'static> {
        self.playlist_publication.hold()
    }

    fn after_producer_install_authorized(&self) -> crate::seam_hooks::HookFuture<'static> {
        self.producer_install.hold()
    }

    fn after_refresh_playlist_read(&self) -> crate::seam_hooks::HookFuture<'static> {
        self.refresh_after_read.hold()
    }

    fn after_activity_snapshot(&self) -> crate::seam_hooks::HookFuture<'static> {
        self.activity_detail.hold()
    }

    fn after_control_applied(&self) -> crate::seam_hooks::HookFuture<'static> {
        self.control_applied.hold()
    }

    fn before_flow_completion(&self) -> crate::seam_hooks::HookFuture<'static> {
        self.flow_completion.hold()
    }

    fn after_media_committed(&self) -> crate::seam_hooks::HookFuture<'static> {
        self.media_committed.hold()
    }

    fn before_first_media_owner_claim(&self) -> crate::seam_hooks::HookFuture<'static> {
        self.first_media_owner_claim.hold()
    }

    fn retirement_started(&self) {
        self.retirement_started.store(true, Release);
    }

    fn after_retirement_cleanup_handoff(&self) -> crate::seam_hooks::HookFuture<'static> {
        self.retirement_cleanup_handoff.hold()
    }

    fn before_scratch_cleanup(&self) -> crate::seam_hooks::HookFuture<'static> {
        self.scratch_cleanup.hold()
    }

    fn before_retention_unlink(&self) -> crate::seam_hooks::HookFuture<'static> {
        self.retention_unlink.hold()
    }

    fn after_retention_batch(&self) -> crate::seam_hooks::HookFuture<'static> {
        self.retention_batch.hold()
    }
}

impl Session {
    #[cfg(target_os = "linux")]
    pub(super) fn arm_playback_lane(&self) {
        if let Ok(mut lane) = self.playback_lane.lock() {
            if let Some(lane) = lane.as_mut() {
                lane.arm_physical();
            }
        }
    }

    #[cfg(target_os = "linux")]
    pub(super) fn settle_playback_lane(&self) {
        if let Ok(mut lane) = self.playback_lane.lock() {
            if let Some(lane) = lane.take() {
                lane.known_finished();
            }
        }
    }

    /// Join the original registered copy stdout owner. A timed-out waiter
    /// leaves its JoinHandle in this session for the same retirement owner to
    /// retry; it never turns a writer counter into task-completion proof.
    pub(super) async fn join_copy_reader_owner(
        &self,
        deadline: tokio::time::Instant,
    ) -> Result<(), String> {
        let mut registered = self.copy_reader_task.lock().await;
        match &mut *registered {
            CopyReaderTask::Empty | CopyReaderTask::Joined => Ok(()),
            CopyReaderTask::Failed => Err("copy reader task failed".to_owned()),
            CopyReaderTask::Pending(task) => match tokio::time::timeout_at(deadline, task).await {
                Ok(Ok(())) => {
                    *registered = CopyReaderTask::Joined;
                    Ok(())
                }
                Ok(Err(error)) => {
                    *registered = CopyReaderTask::Failed;
                    Err(format!("copy reader task join failed: {error}"))
                }
                Err(_) => Err("copy reader task join timed out".to_owned()),
            },
        }
    }
}

#[cfg(any(test, feature = "test-support"))]
impl Session {
    /// The session's test hooks, installed on first use.
    pub(crate) fn test_hooks(&self) -> &SessionTestHooks {
        let hooks: &dyn std::any::Any = self
            .hooks
            .get_or_install(|| Box::new(SessionTestHooks::default()));
        hooks
            .downcast_ref()
            .expect("the session's hook slot holds SessionTestHooks")
    }
}

pub(super) enum SessionReapVerdict {
    Live(String, Arc<Session>),
    CleanupOwned,
    Expired {
        id: String,
        session: Arc<Session>,
        idle_seconds: u64,
        last_request: &'static str,
        cleanup_reason: &'static str,
    },
}

/// Keeps the replacement marker true across every await between actor
/// admission and publishing (or terminally failing) its successor.
///
/// Before admission, cancellation is harmless and releases the marker. After
/// admission, the actor and compatibility projections already name a new
/// attempt. Dropping that transaction must fail closed: reopening old paths
/// would serve predecessor bytes under successor ownership.
pub(super) struct ChildReplacement<'a> {
    session: &'a Session,
    _transition: tokio::sync::MutexGuard<'a, ()>,
    state: ChildReplacementState,
    cancellation_failure: Option<PlaylistError>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ChildReplacementState {
    PreAdmission,
    AdmissionPendingOrAccepted,
    Completed,
    TerminallySettled,
}

impl ChildReplacement<'_> {
    /// The actor can commit an attempt before its oneshot reply is delivered.
    /// Mark that cancellation-sensitive interval before awaiting the command.
    pub(super) fn mark_admission_pending(&mut self) {
        self.state = ChildReplacementState::AdmissionPendingOrAccepted;
    }

    pub(super) fn mark_actor_decision_pending(&mut self, failure: PlaylistError) {
        self.cancellation_failure = Some(failure);
        self.mark_admission_pending();
    }

    /// A typed rejection proves the actor did not change path ownership.
    #[cfg(test)]
    fn admission_rejected(&mut self) {
        self.state = ChildReplacementState::PreAdmission;
    }

    /// Publish completion and release the transition when this call returns.
    /// A completed transaction must not remain a hidden mutex owner merely
    /// because its caller keeps the now-useless local binding in scope.
    pub(super) fn complete(mut self) {
        self.state = ChildReplacementState::Completed;
        self.session.replacing_child.store(false, Release);
    }

    /// Final installation can lose to an actor-owned terminal verdict after
    /// the candidate was spawned. Keep path ownership fenced without turning
    /// that ordinary race into a synthetic "cancelled" session failure.
    pub(super) fn settle_terminal_rejection(&mut self) {
        self.state = ChildReplacementState::TerminallySettled;
        self.request_terminal_fence();
    }

    fn request_terminal_fence(&self) {
        if self.session.control.is_retired() {
            return;
        }
        // Drop cannot await and Session is borrowed by the transition guard.
        // Retire through the cloneable actor handle; the ordinary repair loop
        // owns child/scratch cleanup. Keep `replacing_child` true until then so
        // no request can reopen predecessor paths in the successor attempt.
        let control = self.session.control.clone();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                if control.end().await.is_err() || !control.is_retired() {
                    control.fence_unavailable();
                }
            });
        } else {
            control.fence_unavailable();
        }
    }
}

impl Drop for ChildReplacement<'_> {
    fn drop(&mut self) {
        match self.state {
            ChildReplacementState::PreAdmission | ChildReplacementState::Completed => {
                self.session.replacing_child.store(false, Release);
            }
            ChildReplacementState::TerminallySettled => {}
            ChildReplacementState::AdmissionPendingOrAccepted => {
                self.session
                    .fail(self.cancellation_failure.clone().unwrap_or_else(|| {
                        PlaylistError::SessionFailed(
                            "producer replacement was cancelled before publication".into(),
                        )
                    }));
                self.request_terminal_fence();
            }
        }
    }
}

#[derive(Default)]
pub(super) struct SessionEventFields<'a> {
    pub(super) reason: Option<&'a str>,
    pub(super) extra: Option<String>,
    pub(super) hold_reason: Option<AheadHoldReason>,
    pub(super) ms: Option<i64>,
}

pub(super) async fn emit_session_event_to_store(
    store: Arc<dyn Store>,
    session_id: &str,
    session: &Session,
    event: &str,
    fields: SessionEventFields<'_>,
) {
    let method = match session.method {
        crate::delivery::Method::Direct => "direct_play",
        crate::delivery::Method::Remux | crate::delivery::Method::HlsCopy => "remux",
        crate::delivery::Method::Transcode => "transcode",
    };
    let hold_reason = if let Some(reason) = fields.hold_reason {
        Some(reason)
    } else if session.suspended.load(Relaxed) {
        (*session.suspended_at.lock().await).map(|held| held.hold.reason)
    } else {
        None
    }
    .map(|reason| {
        match reason {
            AheadHoldReason::Demand => "demand",
            AheadHoldReason::Time => "time",
            AheadHoldReason::Bytes => "bytes",
            AheadHoldReason::Global => "global",
        }
        .to_owned()
    });
    crate::telemetry::emit(
        store,
        PlaybackEvent {
            at_unix_ms: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_millis().min(i64::MAX as u128) as i64)
                .unwrap_or(0),
            session_id: Some(session_log_id(session_id)),
            file_id: Some(session.file_id),
            event: event.to_owned(),
            method: Some(method.to_owned()),
            encoder: Some((*session.encoder_label.lock().await).to_owned()),
            height: Some(session.target_height),
            ms: fields.ms,
            speed_recent: session.progress.recent_speed(),
            ahead_seconds: session.ahead().await.map(|ahead| ahead.seconds),
            suspended: Some(session.suspended.load(Relaxed)),
            hold_reason,
            delivered_bps: session.delivery.recent_bps().map(|bytes| bytes * 8),
            readrate: Some(session.readrate),
            reason: fields.reason.map(str::to_owned),
            extra: fields.extra,
            ..PlaybackEvent::default()
        },
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum SessionRegistrationRejection {
    ServingFence,
    SessionRelease,
    AdoptionCapacity,
    Producer(crate::playback_control::ProducerAttemptRejection),
}

impl SessionRegistrationRejection {
    /// The start error for a `what` session whose registration was refused.
    /// A fence refusal is this node losing serving authority before the
    /// session was published, so it carries the serving-fence class every
    /// create answers as an authority loss (a 503 the create may re-admit
    /// after the outage), never an untyped internal error.
    pub(super) fn start_error(self, what: &str) -> String {
        let message = format!("{what} registration rejected: {self:?}");
        match self {
            Self::ServingFence => crate::transcode::serving_fence_error(message),
            _ => message,
        }
    }
}

/// The start error a fence-refused rolling registration returns, for the
/// HTTP layer's test of the status it answers.
#[cfg(feature = "test-support")]
pub fn fence_refused_registration_error_for_test() -> String {
    SessionRegistrationRejection::ServingFence.start_error("rolling copy session")
}

/// How far a session's published media runs ahead of the client's download
/// frontier, in seconds and in bytes.
///
/// Both terms are session-relative: ffmpeg's input seek restarts output
/// timestamps at zero and segment numbering restarts with the session, so the
/// subtraction needs no absolute timeline.
pub(super) fn ahead_of(index: &SegmentIndex, fetched_end_ms: i64) -> Option<Ahead> {
    let produced_end = index.produced_playable_end_ms()?;
    Some(Ahead {
        seconds: (produced_end - fetched_end_ms) / 1000,
        bytes: index.bytes_after_ms(fetched_end_ms),
    })
}

impl Session {
    pub(super) async fn signal_backing_flow(
        &self,
        paused: bool,
        mode: crate::playback_control::RollingLeaseMode,
    ) -> BackingFlow {
        if self.backing.writer_directory().is_none() {
            return BackingFlow::NotSignalled;
        }
        if !paused {
            let child = self.child.lock().await;
            if let Some(observer) = child
                .as_ref()
                .and_then(|child| child.source_observer.as_ref())
            {
                if mode == crate::playback_control::RollingLeaseMode::Explicit
                    && observer.declare_rolling_policy().await.is_err()
                {
                    return BackingFlow::RefillDeferred;
                }
                if observer.refill().await.is_err() {
                    return BackingFlow::RefillDeferred;
                }
            }
        }
        let signal = if paused {
            crate::process_control::ProcessSignal::Suspend
        } else {
            crate::process_control::ProcessSignal::Resume
        };
        let child = self.child.lock().await;
        // The process owner rechecks the exact attempt immediately before
        // signalling, with the caller still holding the producer transition lock.
        let sent = match child.as_ref() {
            Some(child) => child.signal(signal).await.unwrap_or(false),
            None => false,
        };
        if sent {
            BackingFlow::Applied
        } else {
            BackingFlow::NotSignalled
        }
    }

    pub(super) fn directory(&self) -> &Path {
        match &self.backing {
            RollingBacking::Writer { directory } | RollingBacking::Cached { directory, .. } => {
                directory
            }
            #[cfg(unix)]
            RollingBacking::LocalRange { directory, .. } => directory,
        }
    }

    pub(super) fn is_cached(&self) -> bool {
        matches!(self.backing, RollingBacking::Cached { .. })
    }

    pub(super) fn cache_location(&self) -> Option<&CachedLocationIdentity> {
        match &self.backing {
            RollingBacking::Cached { location, .. } => location.as_deref(),
            _ => None,
        }
    }

    /// Measure everything this session has in its scratch directory, and say
    /// whether the measurement is complete.
    ///
    /// Session scratch is one flat directory: `init.mp4`, `index.m3u8`, the
    /// segment objects, their `*.tmp` staging names and the
    /// `.plurx-retention-*` renames are all regular files at its top level.
    /// Nothing writes a subdirectory here, and nothing writes a symlink —
    /// `DirEntry::metadata` does not traverse one, so `is_file()` is false
    /// for a link and it is skipped rather than charged for its target. That
    /// undercounts a thing this directory never contains; it is recorded
    /// because a reader deserves to know which way the scanner is wrong.
    ///
    /// The sum is `metadata.len()` — apparent length in this namespace, not
    /// `st_blocks` and not a claim about physical reclamation.
    ///
    /// A read or stat failure keeps the previous charge, because a transient
    /// metadata error must never make capacity reappear. The caller is told
    /// which happened: retirement may only collapse a reservation onto a
    /// `Complete` inventory.
    pub(super) async fn measure_scratch_bytes(&self) -> ScratchMeasurement {
        #[cfg(target_os = "linux")]
        if self.selected_core_copy {
            // The core copy role journals its scratch inventory and charge.
            // A second, path-based daemon scan would neither own those files
            // nor be allowed to collapse the reservation on a missing path.
            return ScratchMeasurement::NotScratch;
        }
        let Some(directory) = self.backing.writer_directory() else {
            return ScratchMeasurement::NotScratch;
        };
        let mut entries = match tokio::fs::read_dir(directory).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return ScratchMeasurement::Absent;
            }
            Err(_) => return ScratchMeasurement::Incomplete,
        };
        let mut bytes = 0_i64;
        loop {
            let entry = match entries.next_entry().await {
                Ok(Some(entry)) => entry,
                Ok(None) => break,
                Err(_) => return ScratchMeasurement::Incomplete,
            };
            let metadata = match entry.metadata().await {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(_) => return ScratchMeasurement::Incomplete,
            };
            if metadata.is_file() {
                bytes = bytes.saturating_add(i64::try_from(metadata.len()).unwrap_or(i64::MAX));
            }
        }
        ScratchMeasurement::Complete(bytes)
    }

    /// The periodic sample. It publishes a measurement to the cached figure
    /// and to the ledger, and it can only be an observation: while a producer
    /// runs, a scan that happens to find few bytes is not evidence that the
    /// future capacity it was admitted with is no longer needed.
    pub(super) async fn refresh_scratch_bytes(&self) -> ScratchMeasurement {
        // What had landed before the walk began is all the walk can be
        // trusted to have seen.
        let written_before = self
            .scratch
            .as_ref()
            .map_or(0, |permit| permit.ledger().written_of(permit.key()));
        let measurement = self.measure_scratch_bytes().await;
        match measurement {
            ScratchMeasurement::Complete(bytes) => {
                self.live_bytes.store(bytes, Release);
                self.observe_scratch_bytes(bytes, written_before);
            }
            ScratchMeasurement::Absent => {
                self.live_bytes.store(0, Release);
                self.observe_scratch_bytes(0, written_before);
            }
            ScratchMeasurement::Incomplete | ScratchMeasurement::NotScratch => {}
        }
        measurement
    }

    pub(super) fn scratch_key(&self) -> Option<crate::scratch_ledger::ScratchKey> {
        self.scratch
            .as_ref()
            .map(crate::scratch_ledger::ScratchPermit::key)
    }

    pub(super) fn observe_scratch_bytes(&self, bytes: i64, written_before: i64) {
        if let Some(permit) = self.scratch.as_ref() {
            permit
                .ledger()
                .observe_walk(permit.key(), bytes, written_before);
        }
    }

    pub(super) fn ensure_publication_worker(self: &Arc<Self>, session_id: &str) {
        if self.is_cached() || self.publication_worker_started.swap(true, AcqRel) {
            return;
        }
        let session = Arc::clone(self);
        let session_id = session_id.to_owned();
        tokio::spawn(async move {
            while !session.control.is_retired() {
                if let Err(reason) = session.publication_cycle(&session_id).await {
                    tracing::error!(
                        target: "plurxd::transcode",
                        session = %session_log_id(&session_id),
                        %reason,
                        "rolling publication clock retired an invalid presentation"
                    );
                    let insufficient_capacity =
                        reason.starts_with("rolling_insufficient_capacity:");
                    // Short capacity is this node's own verdict on the
                    // generation, and a fresh create may be placed where
                    // there is room. The clock's other errors (an output
                    // that is closing, a playlist read under a removed
                    // directory) can be a close racing it, so they leave the
                    // route to the ordinary settlement.
                    if insufficient_capacity {
                        session.record_terminal_producer_failure();
                    }
                    session.fail(if insufficient_capacity {
                        PlaylistError::InsufficientCapacity(reason)
                    } else {
                        PlaylistError::SessionFailed(reason)
                    });
                    if let Some(ticket) =
                        spawn_context_retirement_owner(&session, None, "publication_clock")
                    {
                        let _ = ticket.wait().await;
                    }
                    break;
                }
                tokio::time::sleep(ROLLING_PUBLICATION_POLL).await;
            }
            session.publication_worker_started.store(false, Release);
        });
    }

    /// The writer's own playlist, from the output that owns it: a selected
    /// core copy keeps its playlist in core and never writes it to `dir`.
    /// Reading that one charges a response buffer, which clients can briefly
    /// use up, so it is retried: this answer decides whether a film finished.
    pub(super) async fn produced_playlist(&self, deadline: Instant) -> Option<Vec<u8>> {
        #[cfg(target_os = "linux")]
        if self.selected_core_copy {
            loop {
                let output = self
                    .core_copy
                    .lock()
                    .await
                    .as_ref()
                    .map(|owner| owner.output())?;
                match output.produced_playlist_buffer(deadline).await {
                    Ok(bytes) => return bytes.map(|bytes| bytes.to_vec()),
                    Err(_) if self.control.is_retired() || Instant::now() >= deadline => {
                        return None;
                    }
                    Err(_) => {}
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
        #[cfg(not(target_os = "linux"))]
        if self.selected_core_copy || Instant::now() >= deadline {
            return None;
        }
        plurx_core::transcode::manifest::read_bounded_playlist(self.directory(), "index.m3u8")
            .await
            .ok()
            .flatten()
    }

    pub(super) async fn publication_cycle(&self, session_id: &str) -> Result<(), String> {
        self.publication_cycle_at(session_id, Instant::now()).await
    }

    pub(super) async fn publication_cycle_at(
        &self,
        session_id: &str,
        now: Instant,
    ) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        let _selected_publication = if self.core_copy.lock().await.is_some() {
            Some(self.core_copy_refresh_gate.lock().await)
        } else {
            None
        };
        // A write the muxer's upload needed failed. FFmpeg does not read the
        // reply, so it would keep producing objects no playlist can name.
        if let Some(reason) = self
            .upload
            .as_ref()
            .and_then(crate::scratch_put::PutSink::failure)
        {
            return Err(reason);
        }
        // Preparation status must observe completed writer media before the
        // first served snapshot exists. Waiting for a fetch or the reaper's
        // fifteen-second repair pass leaves an actively preparing session
        // reporting no inventory to clients deciding whether to keep waiting.
        // This refresh retains the normal attempt/revision fences and does
        // not authorize publication before its cushion is ready.
        self.refresh_segments_inner().await;
        if self.replacing_child.load(Acquire) {
            return Ok(());
        }
        let producer_attempt = self.control.current_producer_attempt();
        if self.compatibility_producer_attempt() != producer_attempt {
            return Ok(());
        }
        #[cfg(target_os = "linux")]
        let copy_output = self
            .core_copy
            .lock()
            .await
            .as_ref()
            .map(|owner| owner.output());
        #[cfg(target_os = "linux")]
        if self.selected_core_copy && copy_output.is_none() {
            return Err("selected copy output is closing".to_owned());
        }
        #[cfg(target_os = "linux")]
        let charged_playlist = if let Some(output) = copy_output.as_ref() {
            output
                .produced_playlist_buffer(now + Duration::from_secs(5))
                .await
                .map_err(|error| format!("reading admitted copy playlist: {error}"))?
        } else {
            None
        };
        #[cfg(target_os = "linux")]
        let legacy_playlist = if copy_output.is_none() {
            plurx_core::transcode::manifest::read_bounded_playlist(self.directory(), "index.m3u8")
                .await
                .map_err(|error| format!("reading rolling writer playlist: {error}"))?
        } else {
            None
        };
        #[cfg(target_os = "linux")]
        let raw = charged_playlist.as_deref().or(legacy_playlist.as_deref());
        #[cfg(not(target_os = "linux"))]
        let legacy_playlist =
            plurx_core::transcode::manifest::read_bounded_playlist(self.directory(), "index.m3u8")
                .await
                .map_err(|error| format!("reading rolling writer playlist: {error}"))?;
        #[cfg(not(target_os = "linux"))]
        let raw = legacy_playlist.as_deref();
        let Some(raw) = raw else {
            return Ok(());
        };
        if raw.is_empty() {
            return Ok(());
        }
        let text = std::str::from_utf8(raw)
            .map_err(|_| "rolling writer playlist was not UTF-8".to_owned())?;
        if !text.lines().any(|line| line.trim().starts_with("#EXTINF:")) {
            return Ok(());
        }
        validate_rolling_target(raw)?;
        #[cfg(target_os = "linux")]
        let parsed = if copy_output.is_some() {
            parse_selected_copy_playlist(text,
                plurx_core::adaptive_resources::runtime::copy_vod::CopyVodRequest::maximum_segment_names())
                .map_err(str::to_owned)?
        } else {
            parse_playlist(text)
        };
        #[cfg(not(target_os = "linux"))]
        let parsed = parse_playlist(text);
        let index = SegmentIndex {
            segs: parsed,
            revision: 0,
        };
        let Some(last_segment) = index.segs.last().map(|segment| segment.index) else {
            return Ok(());
        };
        let Some(end_ms) = index.produced_playable_end_ms() else {
            return Ok(());
        };
        let end_list = text.lines().any(|line| line.trim() == "#EXT-X-ENDLIST");
        let lease = self.control.snapshot().await;
        let demand = lease.as_ref().and_then(|lease| lease.demand.as_ref());
        let playback_rate = rolling_playback_rate(demand);
        let producer_speed = self.progress.recent_speed();
        let media_origin_ms = (self.media_origin_seconds * 1_000.0).round() as i64;
        let wants_early_publication = lease.as_ref().is_some_and(|lease| {
            lease.demand_observation_age.is_some_and(|age| {
                age <= Duration::from_millis(
                    crate::playback_control::ROLLING_EXPLICIT_LEASE_TIMEOUT_MS as u64,
                )
            }) && lease.demand.as_ref().is_some_and(|demand| {
                demand.demand == crate::playback_control::PlaybackDemand::Active
                    && demand.render_state == crate::playback_control::RenderState::Rendering
                    && demand.runway_ms() <= ROLLING_PUBLICATION_GUARD_MS
            })
        });
        // A producer the flow controller holds for scratch (the global cap or
        // a refused ledger grant) is waiting on capacity, not stuck: the same
        // hold the progress deadline already exempts. Its publication clock
        // must not retire the session while the hold lasts.
        let held_for_scratch = (*self.suspended_at.lock().await)
            .is_some_and(|held| held.hold.reason == AheadHoldReason::Global);
        // A global scratch hold explicitly suspends production service. Its
        // retained speed sample cannot establish the short MPV envelope.
        let admission_producer_speed = producer_speed.filter(|_| !held_for_scratch);
        let (publish, expired, insufficient, retention_first_segment, budget, fel_tail_frontier) = {
            let mut clock = self.publication.lock().await;
            clock.reset_for_attempt(producer_attempt);
            clock.first_staged_at.get_or_insert_with(Instant::now);
            if held_for_scratch {
                // Restart the hard deadline on every held cycle, so it runs
                // its full length again from the moment the hold clears and
                // a producer that stays stuck afterwards is still retired.
                if let Some(deadline) = clock.hard_deadline.as_mut() {
                    *deadline = (*deadline).max(now + ROLLING_PUBLICATION_HARD);
                }
            }
            if clock
                .staged_last_segment
                .is_none_or(|current| last_segment >= current)
            {
                clock.staged_last_segment = Some(last_segment);
                clock.staged_end_ms =
                    Some(clock.staged_end_ms.map_or(end_ms, |old| old.max(end_ms)));
            }
            let mut budget = clock.publication_budget_at(
                now,
                producer_attempt,
                lease.as_ref(),
                media_origin_ms,
                (self.start_seconds * 1_000.0).round() as i64,
            );
            clock.update_reserve_phase(lease.as_ref(), &budget);
            if clock.served.is_none() {
                // Keep steady production/allowance intact. Only first snapshot
                // readiness and endpoint selection use the frozen policy.
                budget.desired_end_ms =
                    clock.first_ready_end_ms(&budget, lease.as_ref(), admission_producer_speed);
            }
            #[cfg(target_os = "linux")]
            let fel_tail_frontier = if end_list {
                let eof = Some((last_segment, end_ms));
                if clock.staged_eof != eof {
                    clock.staged_eof = eof;
                    if let Some(split) = self.native_split.as_ref() {
                        split.changed.notify_waiters();
                    }
                }
                let tail = clock.served.as_ref().and_then(|served| {
                    let guard = (ROLLING_PUBLICATION_GUARD_MS as f64 * playback_rate).ceil() as i64;
                    let fresh_viewer = lease.as_ref().is_some_and(|lease| {
                        lease.demand_observation_age.is_some_and(|age| {
                            age <= Duration::from_millis(
                                crate::playback_control::ROLLING_EXPLICIT_LEASE_TIMEOUT_MS as u64,
                            )
                        })
                    }) && budget.demand_sequence.is_some();
                    (served.producer_attempt == producer_attempt
                        && !served.end_list
                        && fresh_viewer
                        && served.end_ms.saturating_sub(budget.consumed_end_ms) > guard)
                        .then_some(served.last_segment)
                        .and_then(|served| {
                            let frontier = self.native_split.as_ref()?.fel_tail_frontier(
                                producer_attempt,
                                served,
                                last_segment,
                            )?;
                            Some(
                                index
                                    .segs
                                    .iter()
                                    .rev()
                                    .find(|segment| {
                                        segment.index <= frontier
                                            && segment.end_ms <= budget.allowed_end_ms
                                    })
                                    .map_or(served, |segment| segment.index.max(served)),
                            )
                        })
                });
                tail.filter(|frontier| {
                    let can_advance = clock
                        .served
                        .as_ref()
                        .is_some_and(|served| *frontier > served.last_segment);
                    let within_pacing = clock.hard_deadline.is_none_or(|deadline| now < deadline);
                    (can_advance || within_pacing)
                        && now
                            < *clock
                                .fel_eof_wait_until
                                .get_or_insert(now + ROLLING_PUBLICATION_HARD)
                })
            } else {
                None
            };
            #[cfg(not(target_os = "linux"))]
            let fel_tail_frontier: Option<i64> = None;
            let publish = match clock.served.as_ref() {
                None => {
                    let ordinary_ready = end_list || end_ms >= budget.desired_end_ms;
                    #[cfg(target_os = "linux")]
                    let ordinary_ready = ordinary_ready
                        && (end_list
                            || !self.native_split.as_ref().is_some_and(|split| {
                                split.defer_first_snapshot_for_prepared_head(now)
                            }));
                    ordinary_ready
                }
                Some(served) if served.producer_attempt != producer_attempt => false,
                Some(served)
                    if end_list && (last_segment > served.last_segment || !served.end_list) =>
                {
                    fel_tail_frontier.is_none_or(|frontier| frontier > served.last_segment)
                }
                Some(served) => {
                    (clock.startup_policy.uses_small_bootstrap()
                        && clock.reserve_phase != RollingReservePhase::Steady
                        && last_segment > served.last_segment
                        && now
                            >= served.available_at
                                + Duration::from_secs(u64::from(
                                    plurx_core::transcode::SEGMENT_SECONDS,
                                )))
                        || clock.next_publish_at.is_some_and(|target| now >= target)
                        || (wants_early_publication
                            && now >= served.available_at + ROLLING_PUBLICATION_EARLIEST)
                }
            };
            let expired = !end_list
                && clock.served.as_ref().is_some_and(|served| {
                    clock.hard_deadline.is_some_and(|deadline| now >= deadline)
                        && end_ms <= served.end_ms
                });
            // The first snapshot and a short MPV snapshot's unpaid runway
            // both retain the established initial capacity assessment.
            let initial_capacity_due = !end_list
                && (clock.served.is_none() || clock.initial_capacity_pending_after_short_admission)
                && !held_for_scratch
                && end_ms >= rolling_initial_runway_ms(playback_rate);
            let raw_deficit = producer_speed.filter(|speed| {
                !end_list && rolling_insufficient_capacity(playback_rate, Some(*speed))
            });
            if initial_capacity_due
                && raw_deficit.is_none()
                && producer_speed.is_some_and(|speed| speed.is_finite())
            {
                clock.initial_capacity_checked = true;
                clock.initial_capacity_pending_after_short_admission = false;
            }
            let initial_insufficient =
                raw_deficit
                    .filter(|_| initial_capacity_due)
                    .and_then(|speed| {
                        // Before the first committed snapshot, unpaced encoders
                        // also owe fresh evidence from the original paid media.
                        if clock.served.is_none()
                            && self.readrate == 0.0
                            && self.observes_rolling_encoder()
                        {
                            self.verified_unpaced_startup_speed(
                                producer_attempt,
                                lease.as_ref(),
                                now,
                            )
                            .filter(|speed| {
                                rolling_insufficient_capacity(playback_rate, Some(*speed))
                            })
                        } else {
                            Some(speed)
                        }
                    });
            let insufficient = initial_insufficient.or(raw_deficit.filter(|_| expired));
            (
                publish,
                expired,
                insufficient,
                clock.retention_first_segment,
                budget,
                fel_tail_frontier,
            )
        };
        if let Some(speed) = insufficient {
            return Err(format!(
                "rolling_insufficient_capacity: playback rate {playback_rate:.2}x requires at least {playback_rate:.2}x production; measured {speed}x"
            ));
        }
        if expired {
            return Err(format!(
                "rolling publication missed its {}s hard deadline without a completed segment",
                ROLLING_PUBLICATION_HARD.as_secs()
            ));
        }
        if !publish {
            return Ok(());
        }

        let previous_served = self.publication.lock().await.served.clone();
        let first_new_segment = previous_served
            .as_ref()
            .map_or(i64::MIN, |served| served.last_segment.saturating_add(1));
        let initial_admission_policy = self
            .publication
            .lock()
            .await
            .startup_policy
            .admission_policy(playback_rate, admission_producer_speed);
        let frozen_first_snapshot =
            previous_served.is_none() && initial_admission_policy.owns_bootstrap_position();
        let selected_last = if end_list {
            fel_tail_frontier.unwrap_or(last_segment)
        } else if budget.demand_sequence.is_none() && !frozen_first_snapshot {
            // A legacy viewer has no accepted playback position with which to
            // authorize a rounded-up segment.  Its fixed wall/download clock
            // therefore exposes only the last complete endpoint *inside* the
            // allowance.  Requiring an endpoint at or beyond the desired
            // frontier deadlocks variable-duration startup whenever one
            // segment ends just below the boundary and the next ends above it.
            let Some(selected) = index.segs.iter().rev().find(|segment| {
                segment.index >= first_new_segment && segment.end_ms <= budget.allowed_end_ms
            }) else {
                return Ok(());
            };
            selected.index
        } else {
            // Explicit demand and the frozen consumer bootstrap position can
            // authorize the first complete cut beyond the admission floor.
            // The producer retains its steady allowance plus that bounded
            // complete-cut envelope. A short candidate may use less of it:
            // keep its first advertised endpoint within the policy ceiling.
            let short_first_snapshot =
                previous_served.is_none() && initial_admission_policy.uses_small_bootstrap();
            let selection_allowed_end_ms = if short_first_snapshot {
                budget.allowed_end_ms.min(
                    budget
                        .consumed_end_ms
                        .saturating_add(ROLLING_RESERVE_MAX_MS),
                )
            } else {
                budget.allowed_end_ms
            };
            let earned = index.segs.iter().find(|segment| {
                segment.index >= first_new_segment
                    && segment.end_ms >= budget.desired_end_ms
                    && segment.end_ms <= selection_allowed_end_ms
            });
            let low_reserve = {
                let clock = self.publication.lock().await;
                clock.startup_policy.uses_small_bootstrap()
                    && clock.reserve_phase != RollingReservePhase::Steady
            };
            let floor = earned.or_else(|| {
                // Bootstrap replenishment serves every completed bounded cut,
                // including legacy fetch-driven owners without film telemetry.
                if low_reserve && previous_served.is_some() {
                    return index.segs.iter().rev().find(|segment| {
                        segment.index >= first_new_segment
                            && segment.end_ms <= budget.allowed_end_ms
                            && segment.end_ms.saturating_sub(budget.consumed_end_ms)
                                <= ROLLING_RESERVE_MAX_MS
                    });
                }
                budget.demand_sequence.and_then(|_| {
                    if short_first_snapshot {
                        // At the 124s bootstrap ceiling the next complete cut
                        // may be paid for but exceed the first snapshot limit.
                        // Round down by at most one bounded
                        // segment, never fall through to the first tiny object.
                        return index.segs.iter().rev().find(|segment| {
                            segment.end_ms <= selection_allowed_end_ms
                                && segment.end_ms
                                    >= budget.desired_end_ms.saturating_sub(ROLLING_SEGMENT_MAX_MS)
                        });
                    }
                    index.segs.iter().find(|segment| {
                        segment.index >= first_new_segment
                            && segment.end_ms.saturating_sub(budget.consumed_end_ms)
                                <= ROLLING_RESERVE_MAX_MS
                    })
                })
            });
            let Some(selected) = floor else {
                if let Some(first_new) = budget.demand_sequence.and_then(|_| {
                    index
                        .segs
                        .iter()
                        .find(|segment| segment.index >= first_new_segment)
                }) {
                    // The next segment is only early: publishing nothing never
                    // moves the served window, so the protected segment stays
                    // served (the window check below is the invariant). Wait
                    // for the viewer to consume into the floor instead of
                    // ending the session, whenever that wait is bounded or
                    // owned elsewhere:
                    //
                    // - not consuming (paused, waiting, seeking): the floor walk
                    //   reaches the reserve ceiling after one to two minutes of
                    //   pause, and before this every pause that long ended the
                    //   session (2026-10-04, file 5208, retired two seconds
                    //   after a 1x resume). The pause grace owns how long a
                    //   paused viewer is kept;
                    // - consuming at 1x or faster: the overshoot drains at least
                    //   as fast as wall time, and is at most one segment after
                    //   a pause (longer only after a seek back into the buffer);
                    // - a slower viewer whose wait still fits the hard deadline.
                    //
                    // Only a slow viewer who would wait past the hard deadline
                    // is retired, which is the case this guard exists for, and
                    // every deferral episode is bounded by the pause grace.
                    let overshoot_ms = first_new.end_ms.saturating_sub(
                        budget
                            .consumed_end_ms
                            .saturating_add(ROLLING_RESERVE_MAX_MS),
                    );
                    let consuming = demand.is_some_and(|demand| {
                        demand.demand == crate::playback_control::PlaybackDemand::Active
                            && demand.render_state
                                == crate::playback_control::RenderState::Rendering
                    });
                    let eligible_in_ms = if consuming {
                        // `rolling_playback_rate` clamps to at least 0.25x.
                        ((overshoot_ms as f64) / playback_rate.max(0.25)).ceil() as i64
                    } else {
                        i64::MAX
                    };
                    // A slower viewer must see the next segment before the hard
                    // deadline measured from the *last* publication, not from
                    // this cycle, which already runs a full cycle after it.
                    let slow_wait_fits = previous_served.as_ref().is_some_and(|served| {
                        let window_left = served
                            .available_at
                            .checked_add(ROLLING_PUBLICATION_HARD)
                            .map_or(Duration::ZERO, |deadline| {
                                deadline.saturating_duration_since(now)
                            });
                        u128::try_from(eligible_in_ms.max(0)).unwrap_or(u128::MAX)
                            <= window_left.as_millis()
                    });
                    // Every deferral episode is bounded whatever its reason: a
                    // wedged client that keeps reporting Waiting, or a
                    // Rendering client whose position never advances, must not
                    // hold a producer forever.
                    let (deferred_for, first_deferral) = {
                        let mut clock = self.publication.lock().await;
                        let first = clock.deferred_since.is_none();
                        let since = *clock.deferred_since.get_or_insert(now);
                        (now.saturating_duration_since(since), first)
                    };
                    if previous_served.is_some()
                        && deferred_for <= crate::playback_control::ROLLING_PAUSE_GRACE
                        && (!consuming || playback_rate >= 1.0 || slow_wait_fits)
                    {
                        if first_deferral {
                            tracing::info!(
                                target: "plurxd::transcode",
                                session = %crate::transcode::session_log_id(session_id),
                                consumed_end_ms = budget.consumed_end_ms,
                                first_new_end_ms = first_new.end_ms,
                                served_end_ms = previous_served
                                    .as_ref()
                                    .map_or(-1, |served| served.end_ms),
                                consuming,
                                playback_rate,
                                "rolling publication waiting for the viewer: the next segment is past the reserve ceiling"
                            );
                        }
                        return Ok(());
                    }
                    // The verdict ends the viewer's session, so it carries the
                    // numbers that produced it.
                    return Err(format!(
                        "rolling_window_budget_exhausted: next completed segment exceeds the active publication safety floor \
                         (consumed_end_ms={} desired_end_ms={} allowed_end_ms={} reserve_max_ms={} \
                         first_new_segment={} first_new_end_ms={} served_end_ms={} demand_sequence={} observation_age_ms={} \
                         consuming={consuming} playback_rate={playback_rate:.2} eligible_in_ms={eligible_in_ms} \
                         deferred_for_ms={})",
                        budget.consumed_end_ms,
                        budget.desired_end_ms,
                        budget.allowed_end_ms,
                        ROLLING_RESERVE_MAX_MS,
                        first_new.index,
                        first_new.end_ms,
                        previous_served.as_ref().map_or(-1, |served| served.end_ms),
                        budget.demand_sequence.unwrap_or_default(),
                        budget.observation_age_ms.unwrap_or(-1),
                        deferred_for.as_millis(),
                    ));
                }
                return Ok(());
            };
            selected.index
        };
        let end_list = end_list && selected_last == last_segment;
        if previous_served.as_ref().is_some_and(|served| {
            selected_last <= served.last_segment && (served.end_list || !end_list)
        }) {
            return Ok(());
        }
        let selected_end_ms = index
            .end_ms_of(selected_last)
            .ok_or_else(|| "rolling budget selected a missing segment".to_owned())?;
        let window_floor_ms = selected_end_ms.saturating_sub(ROLLING_SERVED_WINDOW_MS);
        let window_first_segment = index
            .segs
            .iter()
            .find(|segment| segment.end_ms > window_floor_ms)
            .map(|segment| segment.index)
            .unwrap_or(selected_last);
        let protected_first_segment = index
            .segs
            .iter()
            .find(|segment| segment.end_ms > budget.protected_position_ms)
            .map(|segment| segment.index)
            .unwrap_or(selected_last);
        if !end_list && window_first_segment > protected_first_segment {
            return Err("rolling_window_budget_exhausted: protected playback segment no longer fits the served window".to_owned());
        }
        let requested_first_segment = retention_first_segment
            .map_or(window_first_segment, |retained| {
                retained.max(window_first_segment)
            });
        let mut first_segment = requested_first_segment.min(protected_first_segment);
        if !end_list
            && previous_served
                .as_ref()
                .is_some_and(|served| first_segment > served.first_segment)
        {
            // The audited hls.js bootstrap may be short. Native admission and
            // every prefix removal retain three fixed target durations.
            let old_first = previous_served
                .as_ref()
                .expect("previous snapshot checked")
                .first_segment;
            let max_start = selected_end_ms.saturating_sub(ROLLING_INITIAL_RUNWAY_MS);
            first_segment = index
                .segs
                .iter()
                .rev()
                .find(|segment| segment.index <= first_segment && segment.start_ms <= max_start)
                .map_or(old_first, |segment| segment.index.max(old_first));
        }
        #[cfg(target_os = "linux")]
        let (served_raw, copy_revision) = if let Some(output) = copy_output.as_ref() {
            let first = u32::try_from(first_segment)
                .map_err(|_| "rolling copy selected an invalid first segment".to_owned())?;
            let last = u32::try_from(selected_last)
                .map_err(|_| "rolling copy selected an invalid last segment".to_owned())?;
            let revision = output
                .commit_served_playlist(first, last, Instant::now() + Duration::from_secs(5))
                .await
                .map_err(|error| format!("committing admitted copy playlist: {error}"))?;
            (revision.as_ref().to_vec(), Some(revision))
        } else {
            let served = served_live_playlist(
                raw.to_vec(),
                Some(first_segment),
                (selected_last < last_segment).then_some(selected_last),
                self.takeover.as_ref(),
                self.served_picture_lead_ms(raw).await,
            )
            .ok_or_else(|| {
                "rolling snapshot could not retain a complete media window".to_owned()
            })?;
            (served, None)
        };
        #[cfg(not(target_os = "linux"))]
        let served_raw = served_live_playlist(
            raw.to_vec(),
            Some(first_segment),
            (selected_last < last_segment).then_some(selected_last),
            self.takeover.as_ref(),
            self.served_picture_lead_ms(raw).await,
        )
        .ok_or_else(|| "rolling snapshot could not retain a complete media window".to_owned())?;
        #[cfg(target_os = "linux")]
        let served_segments = if copy_output.is_some() {
            let text = std::str::from_utf8(&served_raw)
                .map_err(|_| "admitted copy playlist is not UTF-8".to_owned())?;
            parse_selected_copy_playlist(text,
                plurx_core::adaptive_resources::runtime::copy_vod::CopyVodRequest::maximum_segment_names())
                .map_err(str::to_owned)?
        } else {
            parse_playlist(&String::from_utf8_lossy(&served_raw))
        };
        #[cfg(not(target_os = "linux"))]
        let served_segments = parse_playlist(&String::from_utf8_lossy(&served_raw));
        let served_index = SegmentIndex {
            segs: served_segments,
            revision: 0,
        };
        let served_first = served_index
            .segs
            .first()
            .map(|segment| segment.index)
            .ok_or_else(|| "rolling snapshot contained no served media".to_owned())?;
        let served_last = served_index
            .segs
            .last()
            .map(|segment| segment.index)
            .ok_or_else(|| "rolling snapshot contained no served media".to_owned())?;
        let served_end_ms = index
            .end_ms_of(served_last)
            .ok_or_else(|| "rolling snapshot had no playable end".to_owned())?;
        let served_start_ms = index
            .segs
            .iter()
            .find(|segment| segment.index == served_first)
            .map(|segment| segment.start_ms)
            .ok_or_else(|| "rolling snapshot had no playable start".to_owned())?;
        let served_duration_ms = served_end_ms.saturating_sub(served_start_ms);

        // Snapshot admission and publication share the same producer
        // transition as replacement and signaling. Actor acceptance happens
        // first; only its exact attempt may then make these bytes retrievable.
        let _transition = self.child_transition.lock().await;
        if self.replacing_child.load(Acquire)
            || self.control.current_producer_attempt() != producer_attempt
            || self.compatibility_producer_attempt() != producer_attempt
        {
            return Ok(());
        }
        let accepted = self
            .control
            .observe_publication(crate::playback_control::RollingPublicationObservation {
                producer_attempt,
                publication_commit: true,
                demand_sequence: budget.demand_sequence,
                produced_segment: Some(last_segment),
                produced_end_ms: Some(end_ms),
                playlist_ready: true,
                published_segment: Some(served_last),
                published_end_ms: Some(served_end_ms),
                published_first_segment: Some(served_first),
                published_start_ms: Some(served_start_ms),
                media_origin_ms,
                next_media_sequence: served_last.saturating_add(1),
                resolved_fetched_segment: None,
                resolved_fetched_end_ms: None,
            })
            .await;
        if !accepted {
            return Ok(());
        }
        // `now` is an injectable policy clock used to decide whether this
        // cycle is due.  Publication may have awaited disk and actor work
        // since then, so availability, object grace and the next deadlines
        // begin at the actual commit point rather than being backdated to the
        // policy observation. A test may inject a future policy clock; keep
        // that clock coherent across commits without backdating real work.
        let available_at = Instant::now().max(now);
        let mut clock = self.publication.lock().await;
        if self.control.current_producer_attempt() != producer_attempt
            || clock.budget_attempt != Some(producer_attempt)
            || clock.budget_anchor_sequence != budget.demand_sequence
        {
            return Ok(());
        }
        #[cfg(target_os = "linux")]
        if let (Some(output), Some(revision)) = (copy_output.as_ref(), copy_revision) {
            output
                .activate_served_playlist(revision)
                .map_err(|error| format!("activating admitted copy playlist: {error}"))?;
        }
        if clock.served.is_none() {
            clock.initial_capacity_pending_after_short_admission = initial_admission_policy
                == RollingStartupPolicy::MpvReload
                && !clock.initial_capacity_checked
                && served_end_ms < rolling_initial_runway_ms(playback_rate);
            tracing::info!(
                target: "plurxd::transcode",
                session = %session_log_id(session_id),
                producer_attempt,
                phase = "writer_inventory_to_first_snapshot",
                elapsed_ms = clock.first_staged_at.map(|at| available_at.saturating_duration_since(at).as_millis() as u64),
                produced_end_ms = end_ms,
                startup_policy = ?clock.startup_policy,
                admission_policy = ?initial_admission_policy,
                bootstrap_ms = budget.desired_end_ms.saturating_sub(budget.consumed_end_ms),
                producer_speed = ?producer_speed,
                initial_capacity_checked = clock.initial_capacity_checked,
                initial_capacity_pending_after_short_admission = clock.initial_capacity_pending_after_short_admission,
                held_for_scratch,
                consumed_end_ms = budget.consumed_end_ms,
                demand_sequence = ?budget.demand_sequence,
                lease_mode = ?lease.as_ref().map(|lease| lease.mode),
                presentation_phase = ?lease.as_ref().map(|lease| lease.startup.phase),
                media_committed = lease.as_ref().is_some_and(|lease| lease.delivery.first_media_committed_at.is_some()),
                served_end_ms,
                requested_position_ms = (self.start_seconds * 1_000.0).round() as i64,
                media_origin_ms,
                end_list,
                "playback startup phase completed"
            );
        }
        let revision = clock
            .served
            .as_ref()
            .map_or(1, |served| served.revision.saturating_add(1));
        let previous_duration_ms = clock
            .served
            .as_ref()
            .map_or(served_duration_ms, |served| served.duration_ms);
        // The first served playlist is the server's share of a rolling start.
        // Its facts are taken here, under the locks this commit already
        // holds, and written once the publication clock is released.
        let mut first_publication =
            (!clock.has_published).then(|| crate::transcode::RollingFirstPublication {
                policy: initial_admission_policy.label(),
                staged_ms: clock.first_staged_at.map(|at| {
                    i64::try_from(available_at.saturating_duration_since(at).as_millis())
                        .unwrap_or(i64::MAX)
                }),
                media_ms: served_duration_ms,
                bytes: 0,
                speed: producer_speed,
            });
        {
            let mut segments = self.segments.lock().await;
            if let Some(publication) = first_publication.as_mut() {
                publication.bytes = segments
                    .segs
                    .iter()
                    .filter(|segment| (served_first..=served_last).contains(&segment.index))
                    .map(|segment| segment.bytes)
                    .sum();
            }
            for segment in segments.segs.iter_mut().filter(|segment| {
                segment.visibility.is_advertised() && segment.index < served_first
            }) {
                let segment_duration_ms = segment.end_ms.saturating_sub(segment.start_ms);
                let promise_ms = segment_duration_ms.saturating_add(previous_duration_ms);
                let promise =
                    Duration::from_millis(u64::try_from(promise_ms.max(0)).unwrap_or(u64::MAX));
                segment.visibility = SegmentVisibility::Grace {
                    removed_at: available_at,
                    serve_until: available_at.checked_add(promise).unwrap_or(available_at),
                };
            }
            segments.revision = segments.revision.wrapping_add(1);
        }
        #[cfg(target_os = "linux")]
        if clock.served.is_none() {
            if let Some(split) = &self.native_split {
                let rejected = split.publish_prepared_head(
                    producer_attempt,
                    served_first,
                    served_last,
                    self.recovery
                        .as_ref()
                        .map(|owner| owner.incarnation_id.as_str()),
                );
                queue_rejected_native_fel_objects(self, rejected);
            }
        }
        clock.deferred_since = None;
        clock.has_published = true;
        clock.served = Some(ServedPlaylistSnapshot {
            raw: Arc::from(served_raw),
            producer_attempt,
            revision,
            last_segment: served_last,
            first_segment: served_first,
            end_ms: served_end_ms,
            duration_ms: served_duration_ms,
            end_list,
            available_at,
        });
        if let Some(split) = &self.native_split {
            if let Ok(first) = u64::try_from(served_first) {
                split.advance_hdr10_discontinuities(first);
            }
            split.changed.notify_waiters();
        }
        // The newly committed prefix can establish steady reserve even when
        // the previous prefix was low at this cycle's consumed position.
        // Compare with the steady frontier, never the smaller first gate.
        clock.update_reserve_phase(
            lease.as_ref(),
            &RollingPublicationBudget {
                desired_end_ms: budget
                    .consumed_end_ms
                    .saturating_add(rolling_initial_runway_ms(playback_rate)),
                ..budget
            },
        );
        clock.carried_surplus_ms = served_end_ms.saturating_sub(budget.desired_end_ms).max(0);
        clock.next_publish_at = (!end_list).then(|| available_at + ROLLING_PUBLICATION_TARGET);
        clock.hard_deadline = (!end_list).then(|| available_at + ROLLING_PUBLICATION_HARD);
        let carried_surplus_ms = clock.carried_surplus_ms;
        let after_first_publication = clock.after_first_publication.take();
        drop(clock);
        self.control.request_flow();
        if let Some(work) = after_first_publication {
            tokio::spawn(work);
        }
        if let (Some(publication), Some(context)) =
            (first_publication, self.retirement_context.as_ref())
        {
            crate::telemetry::emit(
                Arc::clone(&context.store),
                crate::transcode::rolling_first_publication_event(
                    session_id,
                    self.file_id,
                    publication,
                ),
            );
        }
        tracing::debug!(
            target: "plurxd::transcode",
            session = %session_log_id(session_id),
            producer_attempt,
            revision,
            last_segment,
            end_ms,
            budget_anchor_sequence = ?budget.demand_sequence,
            allowed_end_ms = budget.allowed_end_ms,
            carried_surplus_ms,
            demand_observation_age_ms = ?budget.observation_age_ms,
            end_list,
            "rolling playlist snapshot became available"
        );
        Ok(())
    }

    pub(super) async fn backing_playlist(
        &self,
        producer_attempt: u64,
        shared_cache: Option<&crate::shared_cache::SharedCacheCoordinator>,
    ) -> Result<Option<Vec<u8>>, PlaylistError> {
        let bytes = match &self.backing {
            #[cfg(unix)]
            RollingBacking::LocalRange { range, .. } => {
                let snapshot = range.snapshot().await;
                (snapshot.live && snapshot.init && !snapshot.segments.is_empty())
                    .then(|| with_picture_lead(snapshot.playlist, self.picture_lead_ms))
            }
            RollingBacking::Writer { .. } => self
                .served_playlist(producer_attempt)
                .await
                .map(|bytes| bytes.as_ref().to_vec()),
            RollingBacking::Cached {
                directory,
                manifest: None,
                ..
            } => plurx_core::transcode::manifest::read_bounded_playlist(directory, "index.m3u8")
                .await
                .ok()
                .flatten(),
            RollingBacking::Cached {
                directory,
                manifest: Some(manifest),
                location,
                ..
            } => {
                if location
                    .as_ref()
                    .is_some_and(|location| location.storage_class == "shared")
                {
                    let shared_cache = shared_cache.ok_or_else(|| {
                        PlaylistError::SessionFailed(
                            "shared cache coordinator is unavailable".to_owned(),
                        )
                    })?;
                    let manifest = Arc::clone(manifest);
                    let directory = directory.clone();
                    shared_cache
                        .run_mount_io("shared_playlist_read_timeout", async move {
                            manifest
                                .read_verified_playlist(&directory, "index.m3u8")
                                .await
                                .map_err(|error| error.to_string())
                        })
                        .await
                        .ok()
                        .flatten()
                } else {
                    manifest
                        .read_verified_playlist(directory, "index.m3u8")
                        .await
                        .ok()
                        .flatten()
                }
            }
        };
        Ok(bytes)
    }

    /// Run `work` once this session's first playlist is out: now if it is.
    pub(super) async fn after_first_publication(
        &self,
        work: futures_util::future::BoxFuture<'static, ()>,
    ) {
        let mut clock = self.publication.lock().await;
        if clock.has_published {
            drop(clock);
            tokio::spawn(work);
        } else {
            clock.after_first_publication = Some(work);
        }
    }

    pub(super) async fn served_playlist(&self, producer_attempt: u64) -> Option<Arc<[u8]>> {
        self.publication
            .lock()
            .await
            .served
            .as_ref()
            .filter(|snapshot| snapshot.producer_attempt == producer_attempt)
            .map(|snapshot| Arc::clone(&snapshot.raw))
    }

    #[cfg(target_os = "linux")]
    pub(in crate::transcode) async fn retains_native_fel_eof_frontier(
        &self,
        producer_attempt: u64,
        final_segment: Option<i64>,
    ) -> bool {
        let Some(split) = self.native_split.as_ref() else {
            return false;
        };
        let clock = self.publication.lock().await;
        clock.served.as_ref().is_some_and(|served| {
            served.producer_attempt == producer_attempt
                && !served.end_list
                && final_segment.is_some_and(|last| served.last_segment < last)
                && (clock.fel_eof_wait_until.is_some() || split.owns_fel_tail(producer_attempt))
        })
    }

    pub(super) async fn needs_native_fel_return(&self, producer_attempt: u64) -> bool {
        #[cfg(target_os = "linux")]
        if let Some(successor) = self
            .native_split
            .as_ref()
            .and_then(|split| split.unstaged_fel_return(producer_attempt))
        {
            return self
                .publication
                .lock()
                .await
                .served
                .as_ref()
                .is_some_and(|snapshot| {
                    snapshot.producer_attempt == producer_attempt
                        && !snapshot.end_list
                        && u64::try_from(snapshot.last_segment)
                            .is_ok_and(|last| last < successor.saturating_sub(1))
                });
        }
        let _ = producer_attempt;
        false
    }

    pub(super) async fn staged_publication_seconds(&self, producer_attempt: u64) -> Option<i64> {
        let clock = self.publication.lock().await;
        clock
            .served
            .as_ref()
            .filter(|snapshot| snapshot.producer_attempt == producer_attempt)
            .map(|_| clock.staged_seconds())
    }

    /// Convert the final advertised window into read-only object promises.
    /// The producer is already terminal when this runs; only the original
    /// paths, byte accounting, and immutable response incarnation survive.
    pub(super) async fn prepare_retired_object_promise(&self) -> Instant {
        let now = Instant::now();
        let playlist_duration_ms = self
            .publication
            .lock()
            .await
            .served
            .as_ref()
            .map_or(0, |served| served.duration_ms.max(0));
        let mut serve_until = now
            .checked_add(Duration::from_millis(
                u64::try_from(playlist_duration_ms).unwrap_or(u64::MAX),
            ))
            .unwrap_or(now);
        let mut segments = self.segments.lock().await;
        for segment in &mut segments.segs {
            match segment.visibility {
                SegmentVisibility::Advertised => {
                    let promise_ms = playlist_duration_ms
                        .saturating_add(segment.end_ms.saturating_sub(segment.start_ms))
                        .max(0);
                    let deadline = now
                        .checked_add(Duration::from_millis(
                            u64::try_from(promise_ms).unwrap_or(u64::MAX),
                        ))
                        .unwrap_or(now);
                    segment.visibility = SegmentVisibility::Grace {
                        removed_at: now,
                        serve_until: deadline,
                    };
                    serve_until = serve_until.max(deadline);
                }
                SegmentVisibility::Grace {
                    serve_until: existing,
                    ..
                } => serve_until = serve_until.max(existing),
                SegmentVisibility::Deleted => {}
            }
        }
        segments.revision = segments.revision.wrapping_add(1);
        // An eligible viewer released this session before it finished
        // retiring. Fold that in here rather than racing the cleanup owner's
        // sleep: the promise is published once, already shortened.
        let serve_until = match self.retired_release.released() {
            Some((released_at, allowance)) => serve_until.min(
                released_at
                    .checked_add(allowance)
                    .unwrap_or(serve_until)
                    .max(now),
            ),
            None => serve_until,
        };
        self.retired_release.publish(serve_until);
        serve_until
    }

    /// Record one accepted exact-incarnation release.
    ///
    /// Returns the shortened deadline when this release actually moved it.
    /// Non-renewing by construction: the first accepted release wins, a
    /// duplicate DELETE finds the latch taken, and the deadline can only move
    /// in. A conservative class records nothing at all.
    pub(super) fn accept_exact_release(
        &self,
        now: Instant,
        class: ReleaseClass,
    ) -> Option<Instant> {
        let allowance = class.allowance()?;
        if !self.retired_release.accept_release(now, allowance) {
            return None;
        }
        let deadline = now.checked_add(allowance)?;
        // Already retired: pull the published promise in and wake cleanup.
        // Not yet retired: `prepare_retired_object_promise` reads the
        // recorded release time above when it publishes.
        self.retired_release.shorten_to(deadline)
    }

    /// Bring every per-object grace deadline in with the promise.
    ///
    /// Without this the cleanup owner deletes at the shortened deadline while
    /// the segment index still advertises the old one, so a read admitted in
    /// between opens a file that is already gone and answers a bare miss
    /// instead of the retired/gone answer the contract specifies. Reads
    /// already accepted are untouched: they hold an open descriptor and a
    /// ledger pin, and neither is a deadline.
    pub(super) async fn shorten_object_grace(&self, deadline: Instant) {
        let mut segments = self.segments.lock().await;
        let mut moved = false;
        for segment in &mut segments.segs {
            if let SegmentVisibility::Grace {
                removed_at,
                serve_until,
            } = segment.visibility
            {
                if serve_until > deadline {
                    segment.visibility = SegmentVisibility::Grace {
                        removed_at,
                        serve_until: deadline,
                    };
                    moved = true;
                }
            }
        }
        if moved {
            segments.revision = segments.revision.wrapping_add(1);
        }
    }

    /// The identity a reservation against the recovery ledger is keyed by,
    /// when this session has one.
    ///
    /// `None` for a cached serve and a test fixture, which have no producer.
    /// `None` too for a legacy process-local start and a relayed worker start:
    /// both reach the daemon without a server-minted epoch, so both mean *no
    /// budget* rather than *an unspent budget* — a distinction a caller must
    /// not collapse, because reading "no epoch" as "a fresh one" grants an
    /// automatic recovery per attempt on exactly the paths that have no
    /// durable bound.
    ///
    /// The filter checks all three fields rather than the epoch alone. The
    /// store refuses a non-positive `user_id`, an empty incarnation and an
    /// empty epoch, and it refuses them separately — so a `Some` this method
    /// returned on the strength of the epoch alone would be a reservation the
    /// store rejects at the moment it is needed. Today the three legacy sites
    /// zero all three together and the epoch check happens to catch them, but
    /// "happens to" is not a contract, and this method is the one place a
    /// caller is entitled to trust.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(super) fn recovery_identity(&self) -> Option<&SessionRecoveryIdentity> {
        self.recovery.as_ref().filter(|recovery| {
            recovery.principal.valid_admission_shape()
                && !recovery.incarnation_id.is_empty()
                && !recovery.recovery_epoch.is_empty()
        })
    }

    /// The durable route generation this worker serves: a takeover's
    /// claimed epoch, otherwise the original owner's, which is always the
    /// first (`rolling_session_for_owner` relies on the same fact). `None`
    /// when no durable route names this worker.
    fn durable_route_generation(&self) -> Option<(&str, i64)> {
        match &self.takeover {
            Some(takeover) => Some((takeover.incarnation_id.as_str(), takeover.owner_epoch)),
            None => self
                .recovery
                .as_ref()
                .filter(|recovery| !recovery.incarnation_id.is_empty())
                .map(|recovery| (recovery.incarnation_id.as_str(), 1)),
        }
    }

    /// The one sink for a producer failure that is final for this
    /// generation: the owner's lease loop then ends the durable route rather
    /// than holding it for a takeover ([`TerminalProducerFailures`]).
    ///
    /// Only this node's own verdict counts. A failure while serving authority
    /// is lost, or once the process drains (the ledger refuses it then), is
    /// the node loss a takeover exists for, and is not recorded.
    pub(super) fn record_terminal_producer_failure(&self) {
        let (Some(context), Some((incarnation_id, owner_epoch))) = (
            self.retirement_context.as_ref(),
            self.durable_route_generation(),
        ) else {
            return;
        };
        if context.serving_authority.admit().is_none() {
            return;
        }
        context
            .terminal_producer_failures
            .record(incarnation_id, owner_epoch);
    }

    /// The lead to name in a served playlist, unless its writer already did.
    ///
    /// The copy segmenter measures the lead of a copy from the film's start
    /// and writes it itself. FFmpeg's own HLS muxer, which the retry uses,
    /// cannot, so it is read from the first segment that muxer finished.
    pub(super) async fn served_picture_lead_ms(&self, raw: &[u8]) -> i64 {
        let film_zero_seconds = self
            .frozen_presentation
            .as_ref()
            .map_or(0, |frozen| frozen.context.film_zero_seconds);
        if self.picture_lead_ms != 0 || film_zero_seconds == 0 {
            return self.picture_lead_ms;
        }
        if let Some(lead) = self.muxer_picture_lead_ms.get() {
            return *lead;
        }
        let Some((init, segment)) = std::str::from_utf8(raw).ok().and_then(first_media_names)
        else {
            return 0;
        };
        let (init, segment) = (self.directory().join(init), self.directory().join(segment));
        let earliest = tokio::task::spawn_blocking(move || {
            plurx_core::fmp4::earliest_decode_seconds(
                &std::fs::read(init)?,
                &mut std::fs::File::open(segment)?,
            )
        })
        .await
        .unwrap_or_else(|error| Err(std::io::Error::other(error)));
        match earliest {
            Ok(Some(earliest)) => {
                let lead = (f64::from(film_zero_seconds) - earliest) * 1_000.0;
                *self
                    .muxer_picture_lead_ms
                    .get_or_init(|| lead.round().max(0.0) as i64)
            }
            Ok(None) => 0,
            Err(error) => {
                tracing::warn!(
                    target: "plurxd::transcode",
                    %error,
                    "could not read a copy's picture lead; hls.js may show it slightly late"
                );
                0
            }
        }
    }

    pub(super) fn compatibility_producer_attempt(&self) -> u64 {
        *self
            .compatibility_attempt
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Capture one producer attempt that coherently owns the compatibility
    /// paths. Sampling the compatibility tag before the actor attempt and
    /// checking the replacement marker on both sides closes the interval in
    /// which actor admission has advanced but predecessor paths still exist.
    pub(super) async fn coherent_path_producer_attempt(&self) -> Option<u64> {
        if self.replacing_child.load(Acquire) {
            return None;
        }
        self.hooks.get().before_path_owner_sample().await;
        let compatibility_attempt = self.compatibility_producer_attempt();
        let producer_attempt = self.control.current_producer_attempt();
        (!self.replacing_child.load(Acquire) && compatibility_attempt == producer_attempt)
            .then_some(producer_attempt)
    }

    pub(super) fn compatibility_playlist_published(&self, producer_attempt: u64) -> Option<bool> {
        let projected_attempt = self
            .compatibility_attempt
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (*projected_attempt == producer_attempt).then(|| self.playlist_published.load(Relaxed))
    }

    pub(super) async fn publish_compatibility_playlist(
        &self,
        producer_attempt: u64,
        deadline: Instant,
    ) -> bool {
        if tokio::time::Instant::now().into_std() >= deadline {
            return false;
        }
        self.hooks.get().before_playlist_publication().await;
        if tokio::time::Instant::now().into_std() >= deadline {
            return false;
        }
        let projected_attempt = self
            .compatibility_attempt
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if *projected_attempt != producer_attempt {
            return false;
        }
        self.playlist_published.store(true, Relaxed);
        true
    }

    /// Reset every compatibility projection immediately after the actor
    /// allocates a successor attempt and before the predecessor is touched.
    /// The actor remains authoritative; this short gate exists only until M4
    /// removes the atomics that legacy pacing and pruning still consume.
    #[cfg(any(test, feature = "test-support"))]
    pub(super) async fn reset_compatibility_delivery(&self, producer_attempt: u64) {
        {
            let mut projected_attempt = self
                .compatibility_attempt
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            *projected_attempt = producer_attempt;
            self.high_segment.store(-1, Relaxed);
            self.fetched_end_ms.store(0, Relaxed);
            self.ahead_bytes.store(0, Relaxed);
        }
        *self.segments.lock().await = SegmentIndex::default();
        self.publication.lock().await.clear_attempt();
        if matches!(&self.kind, SessionKind::Transcode { .. }) {
            self.playlist_published.store(false, Relaxed);
        }
        self.progress.begin_fenced_attempt(producer_attempt);
    }

    /// Clear all legacy catalog/frontier/accounting projections only after
    /// predecessor scratch was verified empty and before actor retry
    /// admission. The attempt tag deliberately remains on the predecessor
    /// until the actor returns the exact admitted successor id; path serving
    /// is fenced for this whole interval by `replacing_child`.
    pub(super) async fn clear_compatibility_before_retry(&self) {
        self.high_segment.store(-1, Relaxed);
        self.fetched_end_ms.store(0, Relaxed);
        self.ahead_bytes.store(0, Relaxed);
        *self.segments.lock().await = SegmentIndex::default();
        self.publication.lock().await.clear_attempt();
        self.playlist_published.store(false, Relaxed);
        self.suspended.store(false, Release);
        *self.suspended_at.lock().await = None;
    }

    pub(super) async fn bind_retry_compatibility_attempt(&self, producer_attempt: u64) {
        *self
            .compatibility_attempt
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = producer_attempt;
        self.progress.begin_fenced_attempt(producer_attempt);
    }

    /// Release predecessor scratch accounting only after the verified clear
    /// has removed every old served path. Admission resets the compatibility
    /// catalog earlier, but rename/removal has not freed physical bytes then.
    pub(super) fn confirm_predecessor_scratch_cleared(&self) {
        let mut cleanup_queue = self
            .retention_cleanup_queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Verified-empty scratch means every queued hidden path is already
        // absent. Removing those identities under the same accounting lock
        // makes a detached cleaner's later NotFound a no-op instead of a
        // subtraction from the successor's totals.
        cleanup_queue.clear();
        self.retention_garbage_bytes.store(0, Release);
        self.live_bytes.store(0, Release);
    }

    /// The actor clears its compatibility prepublication projection before the
    /// detached first-media waiter can synchronously claim the retained
    /// lifetime owner. Until that second publication is visible, retirement
    /// must keep using the cancellation-safe confirmed-reap path.
    pub(super) fn prepublication_process_cleanup_required(&self) -> bool {
        self.actor_managed_prepublication_process && !self.first_media_handoff_applied.load(Acquire)
    }

    /// Fence every later renewal in the control actor before publishing the
    /// process-local serving verdict. Actor ordering replaces the old
    /// check-plus-two-lock activity-clock protocol.
    #[cfg(test)]
    pub(super) async fn end_activity(&self) {
        let _ = self.end_activity_until(None).await;
    }

    /// Preserve a replacement request's absolute deadline while waiting for
    /// the actor End round trip. Once the command has entered the actor queue,
    /// dropping this waiter cannot revoke it: Terminal applies independently
    /// of reply delivery and the ordinary reaper observes the retired actor.
    pub(super) async fn end_activity_until(
        &self,
        deadline: Option<tokio::time::Instant>,
    ) -> Result<crate::playback_control::RollingTerminalCause, String> {
        if let Some(release) = self.control.projected_release() {
            // A release or operator stop already committed this generation's
            // terminal synchronously. Observe the cause the actor committed
            // first instead of racing it with an End that can only lose. Any
            // command imports the projection, so the snapshot carries it; an
            // unavailable actor (or a passed deadline) leaves the projected
            // release as the first retirement.
            let snapshot = match deadline {
                Some(deadline) => tokio::time::timeout_at(deadline, self.control.snapshot())
                    .await
                    .ok()
                    .flatten(),
                None => self.control.snapshot().await,
            };
            return Ok(snapshot
                .and_then(|snapshot| snapshot.terminal)
                .unwrap_or(release));
        }
        let outcome = match deadline {
            Some(deadline) => match self.control.end_before(deadline.into_std()).await {
                Ok(outcome) => Ok(outcome),
                Err(crate::playback_control::RollingTerminalRequestError::AdmissionDeadline) => {
                    return Err(replacement_deadline_error());
                }
                Err(crate::playback_control::RollingTerminalRequestError::ControlUnavailable) => {
                    Err(())
                }
            },
            None => self.control.end().await.map_err(|_| ()),
        };
        match outcome {
            Ok(outcome) => {
                tracing::trace!(
                    target: "plurxd::transcode",
                    terminal = ?outcome.cause(), "rolling session end observed"
                );
                Ok(outcome.cause())
            }
            Err(_) => {
                self.control.fence_unavailable();
                Ok(crate::playback_control::RollingTerminalCause::AuthorityFence)
            }
        }
    }

    /// Fence this generation because the node can no longer prove durable or
    /// cluster serving authority. This cause must survive later cleanup so
    /// failover is never misreported as an ordinary lifecycle end.
    pub(super) fn project_authority_fence(&self) {
        // This synchronous projection uses the same producer transition as
        // actor response admission. The actor imports the shared retirement
        // bit as typed AuthorityFence before applying its next queued command.
        self.control.fence_unavailable();
    }

    /// Retire this generation because its viewer released it or an operator
    /// stopped it. Same synchronous producer transition as the authority
    /// fence, with its own typed cause; the first retirement keeps its cause.
    pub(super) fn project_release(&self, cause: crate::playback_control::RollingTerminalCause) {
        self.control.release_unavailable(cause);
    }

    /// Project a durable terminal intent onto this generation: a client
    /// release or operator stop with its own cause, anything else as the
    /// authority fence it is.
    pub(super) fn project_terminal_intent(&self, terminal: crate::vodserve::Terminal) {
        match crate::playback_control::RollingTerminalCause::release_for(terminal) {
            Some(cause) => self.project_release(cause),
            None => self.project_authority_fence(),
        }
    }

    pub(super) async fn settle_authority_fence(&self) {
        match self.control.authority_fence().await {
            Ok(outcome) => {
                tracing::trace!(
                    target: "plurxd::transcode",
                    terminal = ?outcome.cause(), "rolling authority fence observed"
                );
            }
            Err(_) => self.control.fence_unavailable(),
        }
    }

    /// Renew the actor-owned playback lease only if no serving fence
    /// linearized first.
    #[cfg(test)]
    pub(super) async fn touch_attempt_if_active(
        &self,
        kind: &'static str,
        producer_attempt: u64,
    ) -> bool {
        self.control
            .commit_media(
                kind,
                producer_attempt,
                None,
                None,
                None,
                tokio::time::Instant::now().into_std() + Duration::from_secs(5),
            )
            .await
    }

    /// Submit sequence acceptance and lease renewal as one actor command.
    /// Equal/stale controls return without mutating either fact.
    pub(super) async fn accept_control(
        &self,
        request: crate::playback_control::LocalControlRequest<'_>,
        deadline_unix_ms: i64,
        terminal_admission: Option<Arc<dyn crate::playback_control::RollingTerminalAdmission>>,
        preparation_admission: Option<
            Arc<dyn crate::playback_control::PreparationSettlementAdmission>,
        >,
    ) -> Option<
        Result<
            (crate::playback_control::RollingControlOutcome, bool),
            crate::playback_control::ControlStateError,
        >,
    > {
        let metadata_bytes = self.live_metadata_bytes(request.session_id, self.placed_by.get());
        let outcome = match self
            .control
            .control_before_with_consumer(
                request,
                deadline_unix_ms,
                terminal_admission,
                preparation_admission,
                metadata_bytes,
            )
            .await
        {
            Ok(outcome) => outcome,
            Err(error) => return Some(Err(error)),
        };
        let acknowledged_end = outcome.lease.terminal
            == Some(crate::playback_control::RollingTerminalCause::End)
            && outcome.lease.demand.as_ref().is_some_and(|demand| {
                demand.demand == crate::playback_control::PlaybackDemand::End
            });
        // Move the WHOLE payload owner across this await boundary. A bare
        // tuple of heap fields and a separately dropped guard loses ordering.
        Some(Ok((outcome, acknowledged_end)))
    }

    /// Where this generation's session-relative zero sits on the durable
    /// incarnation timeline.
    ///
    /// Derived, never stored, and derived from `media_origin_seconds` — the
    /// origin this session *achieved*. A remux cannot start anywhere but a
    /// keyframe, so it begins at or before the position it was asked for;
    /// recording the requested offset instead would report a frontier ahead
    /// of the media actually produced, and the next successor would resume
    /// past a span no generation ever fills. Because there is one field to
    /// read, no construction site can pick the wrong one.
    pub(super) fn frontier_offset_ms(&self) -> i64 {
        self.takeover.as_ref().map_or(0, |takeover| {
            ((self.media_origin_seconds * 1_000.0).round() as i64)
                .saturating_sub(takeover.origin_base_ms)
        })
    }

    /// Fail this session *and say why*, in one step.
    ///
    /// The pairing is the point: a bare `failed.store(true)` is how a cause
    /// that was known at the verdict became an anonymous 404 three layers
    /// later. First writer wins — the initial verdict is the real one, and a
    /// later reader that merely notices the flag must not overwrite it with a
    /// vaguer restatement.
    pub(super) fn fail(&self, reason: PlaylistError) {
        self.failure
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_or_insert(reason);
        // The actor-owned response contract reads this with Acquire while
        // authorizing copy/cache responses. This Release is the synchronous
        // half of that ordering: an earlier failure rejects publication,
        // while an authorization that sampled false linearized first.
        self.failed.store(true, Release);
    }

    /// The recorded cause, for a reader that has already seen `failed`.
    ///
    /// Falls back to an unnamed verdict rather than to "no failure": the flag
    /// is the authority on *whether* the session is dead, and a store this
    /// path cannot see is still a dead session.
    pub(super) fn failure_reason(&self) -> PlaylistError {
        self.failure
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .unwrap_or_else(|| {
                PlaylistError::SessionFailed("the transcode stopped before it could start".into())
            })
    }

    /// Actor-owned post-publication producer failure, if this exact attempt has
    /// one. This is deliberately not projected into `Session::failed`: that
    /// compatibility fence would reject the playlist and segments which were
    /// already admitted before the producer ended.
    pub(super) async fn published_producer_ended_before(
        &self,
        producer_attempt: u64,
        deadline: Instant,
    ) -> Option<(PlaylistError, Option<i64>)> {
        if !self.actor_managed_prepublication_process {
            return None;
        }
        let snapshot = tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            self.control.snapshot(),
        )
        .await
        .ok()
        .flatten()?;
        if snapshot.terminal.is_some()
            || snapshot.delivery.producer_attempt != producer_attempt
            || !snapshot.producer_control.producer_media_published
            || !snapshot.producer_control.producer_ended_with_proposal
        {
            return None;
        }
        let reason = snapshot.producer_control.decision_reason?;
        Some((
            PlaylistError::ProducerEnded(reason.to_owned()),
            snapshot.delivery.published_segment,
        ))
    }

    /// C5: how a wait bound to exact attempt `producer_attempt` stands, read
    /// from one coherent actor snapshot (see
    /// `playback_control::classify_prepublication_attempt`). Legacy sessions,
    /// an unreachable actor and a session-level terminal all answer
    /// `Waiting`: the existing checks own those cases.
    pub(super) async fn prepublication_attempt_outcome_before(
        &self,
        producer_attempt: u64,
        deadline: Instant,
    ) -> crate::playback_control::PrepublicationAttemptOutcome {
        use crate::playback_control::PrepublicationAttemptOutcome;
        if !self.actor_managed_prepublication_process {
            return PrepublicationAttemptOutcome::Waiting;
        }
        let Some(snapshot) = tokio::time::timeout_at(
            tokio::time::Instant::from_std(deadline),
            self.control.snapshot(),
        )
        .await
        .ok()
        .flatten() else {
            return PrepublicationAttemptOutcome::Waiting;
        };
        if snapshot.terminal.is_some() {
            return PrepublicationAttemptOutcome::Waiting;
        }
        crate::playback_control::classify_prepublication_attempt(
            &snapshot.producer_control,
            snapshot.delivery.producer_attempt,
            producer_attempt,
        )
    }

    /// A cache-integrity failure owner remains an exact response capability
    /// after its detached cleanup removes this Session from the live registry.
    /// The monotonic cleanup latch and first-writer failure cell together make
    /// that exception specific to this Arc and this typed verdict; an ordinary
    /// stale owner still cannot authorize through an absent or reused id.
    pub(super) fn owns_retired_cache_integrity_failure(&self, error: &PlaylistError) -> bool {
        self.is_cached()
            && self.cache_integrity_cleanup_started.load(Acquire)
            && self.failed.load(Relaxed)
            && matches!(
                error,
                PlaylistError::SessionFailed(reason)
                    if reason == CACHED_MEDIA_INTEGRITY_FAILURE
            )
            && self.failure_reason() == *error
    }

    pub(super) async fn begin_child_replacement(&self) -> ChildReplacement<'_> {
        let transition = self.child_transition.lock().await;
        self.replacing_child.store(true, Release);
        ChildReplacement {
            session: self,
            _transition: transition,
            state: ChildReplacementState::PreAdmission,
            cancellation_failure: None,
        }
    }

    #[cfg(test)]
    pub(super) async fn kill_child_for_replacement(
        &self,
    ) -> Result<(ChildReplacement<'_>, u64), crate::playback_control::ProducerAttemptRejection>
    {
        let mut replacement = self.begin_child_replacement().await;
        // Retirement uses the same transition. If it won first, this
        // previously scheduled fallback is stale and must not resurrect an
        // encoder after the manager removed the session. Holding the gate
        // through the check and successor publication also prevents
        // retirement from starting between this verdict and the caller's
        // install.
        if self.control.is_retired() {
            return Err(crate::playback_control::ProducerAttemptRejection::SessionEnded);
        }
        replacement.mark_admission_pending();
        let producer_attempt = match self.control.begin_producer_attempt().await {
            Ok(producer_attempt) => producer_attempt,
            Err(crate::playback_control::ProducerAttemptRejection::ControlUnavailable) => {
                replacement.settle_terminal_rejection();
                return Err(crate::playback_control::ProducerAttemptRejection::ControlUnavailable);
            }
            Err(rejection) => {
                replacement.admission_rejected();
                return Err(rejection);
            }
        };
        self.reset_compatibility_delivery(producer_attempt).await;
        self.kill_child().await;
        // This replacement driver is test-only, so its pause is not a point
        // of the shipped session.
        self.test_hooks().replacement.hold().await;
        Ok((replacement, producer_attempt))
    }

    /// Install a spawned replacement only if the actor still authorizes this
    /// exact attempt at the install linearization point. Actor expiry can win
    /// while teardown waits behind `child_transition`; staging the supervised
    /// process must never make it serveable merely because its earlier
    /// admission succeeded.
    ///
    /// The prepublication variant acquires the Session slot *before* spawning
    /// and places the new process under AttemptChild supervision without an
    /// intervening await. Cancellation can therefore never strand a raw Child
    /// outside the cleanup owner's confirmed-reap path.
    pub(super) async fn spawn_and_install_prepublication_child<F>(
        &self,
        producer_attempt: u64,
        spawn: F,
    ) -> Result<(), String>
    where
        F: FnOnce(Option<&str>) -> Result<ObservedFfmpeg, String>,
    {
        let mut slot = self.child.lock().await;
        if let Some(child) = slot.as_ref() {
            return Err(format!(
                "producer attempt {producer_attempt} cannot stage over installed attempt {}",
                child.producer_attempt
            ));
        }
        let custody = match &self.source_request {
            Some(request) => Some(
                crate::source_input::SourceInput::open(request.clone(), producer_attempt).await?,
            ),
            None => None,
        };
        let (candidate, child_job, diagnostics, object_render) =
            spawn(custody.as_ref().map(|input| input.url()))?.into_parts();
        *slot = Some(AttemptChild::new_with_source_job(
            producer_attempt,
            candidate,
            Some(child_job),
            self.control.clone(),
            Some(diagnostics),
            custody,
            object_render,
        ));
        drop(slot);

        let install_authorization = match self
            .control
            .authorize_producer_install(producer_attempt)
            .await
        {
            Ok(authorization) => authorization,
            Err(reason) => {
                let cleanup = terminate_exact_prepublication_child(self, producer_attempt).await;
                return Err(match cleanup {
                    Ok(()) => format!("actor rejected exact producer installation: {reason:?}"),
                    Err(error) => format!(
                        "actor rejected exact producer installation ({reason:?}); staged candidate reap failed: {error}"
                    ),
                });
            }
        };
        self.hooks.get().after_producer_install_authorized().await;
        let final_rejection = {
            let slot = self.child.lock().await;
            if !slot
                .as_ref()
                .is_some_and(|child| child.producer_attempt == producer_attempt)
            {
                Some(crate::playback_control::ProducerAttemptRejection::SessionEnded)
            } else {
                self.control
                    .lock_authorized_producer_install(install_authorization)
                    .err()
            }
        };
        let Some(reason) = final_rejection else {
            return Ok(());
        };
        let cleanup = terminate_exact_prepublication_child(self, producer_attempt).await;
        Err(match cleanup {
            Ok(()) => format!("actor rejected final producer installation fence: {reason:?}"),
            Err(error) => format!(
                "actor rejected final producer installation fence ({reason:?}); staged candidate reap failed: {error}"
            ),
        })
    }

    /// Pipe-producing counterpart to `spawn_and_install_prepublication_child`.
    /// The raw Child enters exact-attempt supervision synchronously before the
    /// stdout reader is returned, so cancellation cannot detach either half.
    pub(super) async fn spawn_and_install_prepublication_pipe_child<F>(
        &self,
        producer_attempt: u64,
        spawn: F,
    ) -> Result<tokio::process::ChildStdout, String>
    where
        F: FnOnce(
            Option<&crate::source_input::SourceInput>,
        ) -> Result<(ObservedFfmpeg, tokio::process::ChildStdout), String>,
    {
        let mut slot = self.child.lock().await;
        if let Some(child) = slot.as_ref() {
            return Err(format!(
                "producer attempt {producer_attempt} cannot stage over installed attempt {}",
                child.producer_attempt
            ));
        }
        let custody = match &self.source_request {
            Some(request) => Some(
                crate::source_input::SourceInput::open(request.clone(), producer_attempt).await?,
            ),
            None => None,
        };
        let (observed, stdout) = spawn(custody.as_ref())?;
        let (candidate, child_job, diagnostics, object_render) = observed.into_parts();
        *slot = Some(AttemptChild::new_with_source_job(
            producer_attempt,
            candidate,
            Some(child_job),
            self.control.clone(),
            Some(diagnostics),
            custody,
            object_render,
        ));
        drop(slot);

        let install_authorization = match self
            .control
            .authorize_producer_install(producer_attempt)
            .await
        {
            Ok(authorization) => authorization,
            Err(reason) => {
                drop(stdout);
                let cleanup = terminate_exact_prepublication_child(self, producer_attempt).await;
                return Err(match cleanup {
                    Ok(()) => {
                        format!("actor rejected exact pipe producer installation: {reason:?}")
                    }
                    Err(error) => format!(
                        "actor rejected exact pipe producer installation ({reason:?}); staged candidate reap failed: {error}"
                    ),
                });
            }
        };
        self.hooks.get().after_producer_install_authorized().await;
        let final_rejection = {
            let slot = self.child.lock().await;
            if !slot
                .as_ref()
                .is_some_and(|child| child.producer_attempt == producer_attempt)
            {
                Some(crate::playback_control::ProducerAttemptRejection::SessionEnded)
            } else {
                self.control
                    .lock_authorized_producer_install(install_authorization)
                    .err()
            }
        };
        let Some(reason) = final_rejection else {
            return Ok(stdout);
        };
        drop(stdout);
        let cleanup = terminate_exact_prepublication_child(self, producer_attempt).await;
        Err(match cleanup {
            Ok(()) => format!("actor rejected final pipe producer installation fence: {reason:?}"),
            Err(error) => format!(
                "actor rejected final pipe producer installation fence ({reason:?}); staged candidate reap failed: {error}"
            ),
        })
    }

    /// Install a spawned replacement only if the actor still authorizes this
    /// exact attempt at the install linearization point. Legacy copy callers
    /// still pass an already-spawned child; actor-owned transcodes use the
    /// cancellation-safe prepublication variant above.
    #[cfg(test)]
    async fn terminate_rejected_candidate(&self, mut candidate: Child, producer_attempt: u64) {
        let mut first_error = None;
        for signal_attempt in 1..=2 {
            match candidate.kill().await {
                Ok(()) => return,
                Err(error) => match candidate.try_wait() {
                    Ok(Some(_)) => return,
                    Ok(None) if signal_attempt == 1 => {
                        first_error = Some(error);
                        tokio::task::yield_now().await;
                    }
                    Ok(None) => {
                        let first_error = first_error.as_ref().unwrap_or(&error);
                        tracing::error!(
                            target: "plurxd::transcode",
                            producer_attempt,
                            first_error = %first_error,
                            retry_error = %error,
                            "rejected replacement remained live after two termination attempts"
                        );
                        self.fail(PlaylistError::SessionFailed(format!(
                            "rejected producer {producer_attempt} could not be terminated: {error}"
                        )));
                        return;
                    }
                    Err(status_error) => {
                        tracing::error!(
                            target: "plurxd::transcode",
                            producer_attempt,
                            signal_error = %error,
                            %status_error,
                            "rejected replacement termination status could not be observed"
                        );
                        self.fail(PlaylistError::SessionFailed(format!(
                            "rejected producer {producer_attempt} termination could not be observed: {status_error}"
                        )));
                        return;
                    }
                },
            }
        }
    }

    #[cfg(test)]
    pub(super) async fn install_replacement_child(
        &self,
        producer_attempt: u64,
        candidate: Child,
    ) -> Result<(), crate::playback_control::ProducerAttemptRejection> {
        // Acquire the async slot before authorization. The exact actor fence
        // below is synchronous and must never be held across an await.
        let mut child = self.child.lock().await;
        let install_authorization = match self
            .control
            .authorize_producer_install(producer_attempt)
            .await
        {
            Ok(authorization) => authorization,
            Err(reason) => {
                drop(child);
                self.terminate_rejected_candidate(candidate, producer_attempt)
                    .await;
                return Err(reason);
            }
        };
        self.hooks.get().after_producer_install_authorized().await;
        let rejected = {
            match self
                .control
                .lock_authorized_producer_install(install_authorization)
            {
                Ok(install) => {
                    *child = Some(AttemptChild::new(
                        producer_attempt,
                        candidate,
                        self.control.clone(),
                        None,
                    ));
                    drop(install);
                    None
                }
                Err(reason) => Some((candidate, reason)),
            }
        };
        drop(child);
        let Some((candidate, reason)) = rejected else {
            return Ok(());
        };
        // The std MutexGuard Result is gone before this await. Rejection owns
        // the candidate until SIGKILL is confirmed and the process is reaped;
        // no detached task or session slot can lose that lifecycle.
        self.terminate_rejected_candidate(candidate, producer_attempt)
            .await;
        Err(reason)
    }

    /// Stop the encoder, if there is one. A cache hit has no process; a
    /// session whose ffmpeg already exited has one that is already reaped.
    /// Keep the handle in the slot after waiting so exact-attempt lifecycle
    /// tests can inspect the supervisor's terminal record.
    #[cfg(test)]
    pub(super) async fn kill_child(&self) {
        if let Some(child) = self.child.lock().await.as_mut() {
            let _ = child.kill().await;
            let _ = child.try_wait_observed(&self.control);
        }
    }

    /// Bypass the prepublication-reap retention fence only when the caller has
    /// either confirmed physical reap or is intentionally transferring a live
    /// hardware producer to its admitted software successor.
    pub(super) fn release_hardware_after_confirmed_reap(&self) {
        let _ = self.hw_slot.lock().expect("hw slot mutex").take();
    }

    pub(super) fn release_software_after_confirmed_reap(&self) {
        let _ = self.sw_permit.lock().expect("sw permit mutex").take();
        let _ = self
            .sw_delta_permit
            .lock()
            .expect("sw delta permit mutex")
            .take();
    }

    /// The bookkeeping half of the hardware→software fallback, split out so a
    /// test can prove it. Two things must happen at the transition, not at
    /// teardown: the hardware slot goes back (a software session holding a
    /// GPU slot parks the next hardware start in the admission queue for as
    /// long as this session lives — potentially a whole film), and the
    /// admission class flips to software, so the speeds measured from here on
    /// are recorded as what they are rather than poisoning the hardware
    /// class's record with a software encoder's numbers.
    /// The mixed transition: keep the encoder and its hardware slot, add the
    /// CPU the pipeline has started spending.
    ///
    /// Deliberately not [`Self::demote_to_software`]. Releasing the hardware
    /// slot here would leave a live hardware encoder running with nothing
    /// reserved for it, and the next hardware start would be admitted onto the
    /// same block — one slot authorizing two encoders, which is the exact
    /// contention the cap exists to prevent. The class becomes a mixed one for
    /// the same reason the demotion changes class: measurements recorded under
    /// the all-hardware class would make every later hardware admission
    /// decision from numbers a software decode produced.
    pub(super) fn add_cpu_decode_reservation(&self, permit: crate::admission::SwPermit) {
        *self.sw_delta_permit.lock().expect("sw delta permit mutex") = Some(permit);
    }

    /// CPU threads this session has reserved, across both slots.
    ///
    /// A recovery that moves more of the pipeline onto the CPU owes the
    /// *difference*, not the whole estimate: the session is already paying for
    /// what it reserved at admission, and asking for the full amount again
    /// makes it pay twice to end up owning once.
    pub(super) fn software_threads_held(&self) -> usize {
        let base = self
            .sw_permit
            .lock()
            .expect("sw permit mutex")
            .as_ref()
            .map_or(0, crate::admission::SwPermit::threads);
        let delta = self
            .sw_delta_permit
            .lock()
            .expect("sw delta permit mutex")
            .as_ref()
            .map_or(0, crate::admission::SwPermit::threads);
        base + delta
    }

    pub(super) fn demote_to_software(
        &self,
        work: Workload<'_>,
        permit: crate::admission::SwPermit,
    ) {
        self.release_hardware_after_confirmed_reap();
        *self.class.lock().expect("class mutex") = work.software_class();
        // Forced, not negotiated — the viewer is already watching — but on
        // the books: the pool runs over budget and every later admission
        // sees it (review §2.4).
        *self.sw_permit.lock().expect("sw permit mutex") = Some(permit);
    }

    /// Re-read the playlist, take in what is newly published, and measure
    /// only that.
    ///
    /// Parsing and metadata reads are prepared outside the producer-transition
    /// gate. The final in-memory merge is attempt-revalidated under that gate,
    /// so slow storage cannot block stop/replacement/control while an old
    /// playlist still cannot enter its successor's compatibility index.
    pub(super) async fn refresh_segments(&self) {
        #[cfg(target_os = "linux")]
        let _selected_refresh = if self.core_copy.lock().await.is_some() {
            Some(self.core_copy_refresh_gate.lock().await)
        } else {
            None
        };
        self.refresh_segments_inner().await;
    }

    pub(super) fn observes_rolling_encoder(&self) -> bool {
        self.method == crate::delivery::Method::Transcode
            && !self.is_cached()
            && self.upload.is_some()
    }

    fn verified_unpaced_startup_speed(
        &self,
        producer_attempt: u64,
        lease: Option<&crate::playback_control::RollingLeaseSnapshot>,
        now: Instant,
    ) -> Option<f64> {
        use plurx_core::process::observation::Metric;
        use plurx_core::resource_observation::{ServiceUnit, WorkPhase};

        let lease = lease?;
        if lease.retired
            || lease.terminal.is_some()
            || lease.delivery.producer_attempt != producer_attempt
            || lease.delivery.producer_exit.is_some()
            || lease.delivery.published_segment.is_some()
            || lease.delivery.first_media_committed_at.is_some()
            || lease.producer_control.producer_media_published
        {
            return None;
        }

        // The publication clock is already held. Do not wait behind the
        // inverse lock order used by replacement and response publication.
        let _transition = self.child_transition.try_lock().ok()?;
        if self.control.is_retired()
            || self.replacing_child.load(Acquire)
            || self.suspended.load(Acquire)
            || self.playlist_published.load(Acquire)
            || self.control.current_producer_attempt() != producer_attempt
            || self.compatibility_producer_attempt() != producer_attempt
        {
            return None;
        }

        // The refresh can have committed a sample after the cycle began.
        let service = self
            .progress
            .rolling_resource_service(producer_attempt, now.max(Instant::now()))?;
        match (service.phase, service.unit, service.units_per_second) {
            (WorkPhase::Producing, ServiceUnit::MediaMilliseconds, Metric::Known(rate)) => {
                Some(rate as f64 / 1_000.0)
            }
            _ => None,
        }
    }

    async fn refresh_segments_inner(&self) {
        let _ = self.refresh_scratch_bytes().await;
        // Actor admission deliberately precedes predecessor teardown. During
        // that interval the current attempt already names the successor while
        // the directory can still contain predecessor bytes. Never prepare an
        // observation in that mixed state: otherwise it could wait on the
        // transition and merge the old index after successor publication.
        let Some(producer_attempt) = self.coherent_path_producer_attempt().await else {
            return;
        };
        let service_flow_revision = self
            .observes_rolling_encoder()
            .then(|| self.progress.rolling_flow_revision(producer_attempt))
            .flatten();
        // Capture the catalog generation before starting any storage work.
        // Capturing it after the playlist read gives an old read a new token
        // when another refresh lands during that read, allowing stale bytes
        // to overwrite the newer observation.
        #[cfg(target_os = "linux")]
        let copy_output = self
            .core_copy
            .lock()
            .await
            .as_ref()
            .map(|owner| owner.output());
        #[cfg(target_os = "linux")]
        if self.selected_core_copy && copy_output.is_none() {
            return;
        }
        #[cfg(target_os = "linux")]
        let (base_revision, previous) = {
            let current = self.segments.lock().await;
            (
                current.revision,
                copy_output.is_none().then(|| current.clone()),
            )
        };
        #[cfg(not(target_os = "linux"))]
        let (base_revision, previous) = {
            let current = self.segments.lock().await;
            (current.revision, Some(current.clone()))
        };
        let pending_fetched_segment = self
            .control
            .snapshot()
            .await
            .and_then(|snapshot| snapshot.delivery.pending_fetched_segment);
        #[cfg(target_os = "linux")]
        let charged_playlist = if let Some(output) = copy_output.as_ref() {
            match output
                .produced_playlist_buffer(Instant::now() + Duration::from_secs(5))
                .await
            {
                Ok(value) => value,
                Err(_) => return,
            }
        } else {
            None
        };
        #[cfg(target_os = "linux")]
        let legacy_playlist = if copy_output.is_none() {
            tokio::fs::read(self.directory().join("index.m3u8"))
                .await
                .ok()
        } else {
            None
        };
        #[cfg(target_os = "linux")]
        let raw = charged_playlist.as_deref().or(legacy_playlist.as_deref());
        #[cfg(not(target_os = "linux"))]
        let legacy_playlist = tokio::fs::read(self.directory().join("index.m3u8"))
            .await
            .ok();
        #[cfg(not(target_os = "linux"))]
        let raw = legacy_playlist.as_deref();
        let Some(raw) = raw else {
            return;
        };
        self.hooks.get().after_refresh_playlist_read().await;
        #[cfg(target_os = "linux")]
        let parsed = if copy_output.is_some() {
            let text = match std::str::from_utf8(raw) {
                Ok(text) => text,
                Err(_) => return,
            };
            match parse_selected_copy_playlist(text,
                plurx_core::adaptive_resources::runtime::copy_vod::CopyVodRequest::maximum_segment_names()) {
                Ok(parsed) => parsed,
                Err(_) => return,
            }
        } else {
            parse_playlist(&String::from_utf8_lossy(raw))
        };
        #[cfg(not(target_os = "linux"))]
        let parsed = parse_playlist(&String::from_utf8_lossy(raw));
        let mut observed = SegmentIndex {
            segs: parsed,
            revision: 0,
        };
        // Preserve known sizes and visibility promises only when this observation agrees
        // with the snapshot it extends. A rewrite describes different files
        // even when it reused their names, so all of those sizes are measured
        // again.
        if let Some(previous) = previous.as_ref() {
            let compatible_prefix =
                previous
                    .segs
                    .iter()
                    .zip(&observed.segs)
                    .all(|(current, observed)| {
                        current.index == observed.index
                            && current.name == observed.name
                            && current.start_ms == observed.start_ms
                            && current.end_ms == observed.end_ms
                    });
            if compatible_prefix {
                for (observed, previous) in observed.segs.iter_mut().zip(&previous.segs) {
                    observed.bytes = previous.bytes;
                    observed.visibility = previous.visibility;
                }
            }
        }
        #[cfg(target_os = "linux")]
        let produced_lengths = if let Some(output) = copy_output.as_ref() {
            match output.produced_segment_lengths().await {
                Ok(lengths) => Some(lengths),
                Err(_) => return,
            }
        } else {
            None
        };
        for segment in observed
            .segs
            .iter_mut()
            .filter(|segment| segment.bytes == 0 && segment.visibility.is_advertised())
        {
            #[cfg(target_os = "linux")]
            if let Some(lengths) = produced_lengths.as_ref() {
                if let Some(plurx_core::adaptive_resources::runtime::copy_vod::CopyFile::Segment(
                    wanted,
                )) =
                    plurx_core::adaptive_resources::runtime::copy_vod::CopyFile::from_canonical_name(
                        &segment.name,
                    )
                {
                    if let Ok(found) = lengths.binary_search_by_key(&wanted, |(index, _)| *index) {
                        segment.bytes = i64::try_from(lengths[found].1).unwrap_or(i64::MAX);
                    }
                }
            } else if let Ok(meta) = tokio::fs::metadata(self.directory().join(&segment.name)).await
            {
                segment.bytes = meta.len() as i64;
            }
            #[cfg(not(target_os = "linux"))]
            if let Ok(meta) = tokio::fs::metadata(self.directory().join(&segment.name)).await {
                segment.bytes = meta.len() as i64;
            }
        }
        if self.replacing_child.load(Acquire)
            || self.compatibility_producer_attempt() != producer_attempt
        {
            return;
        }

        // Producer replacement owns this gate from actor admission through
        // successor publication. Only the final in-memory projection crosses
        // it; every filesystem operation above remains independently bounded
        // by the storage layer rather than blocking lifecycle actions.
        let (produced_segment, produced_end_ms, resolved_fetched_end_ms) = {
            let producer_transition = self.child_transition.lock().await;
            if self.control.current_producer_attempt() != producer_attempt {
                return;
            }
            let mut index = self.segments.lock().await;
            let projected_attempt = self
                .compatibility_attempt
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if *projected_attempt != producer_attempt {
                return;
            }
            let Some(rebuilt) = index.merge_prepared(base_revision, observed) else {
                // Another same-attempt observation (or retention mutation)
                // landed while metadata was prepared. Its newer catalog is
                // authoritative; a later refresh will observe anything this
                // discarded read still has to add.
                return;
            };
            // The encoder's PutSink only exposes a playlist after its named
            // objects commit. The measured prefix also needs positive file
            // lengths under this same attempt and index revision.
            if let Some(flow_revision) = service_flow_revision {
                self.progress.note_rolling_segments(
                    producer_attempt,
                    flow_revision,
                    &index,
                    rebuilt,
                    self.readrate > 0.0,
                    Instant::now(),
                );
            }
            if rebuilt {
                tracing::debug!(
                    target: "plurxd::transcode",
                    "segment index rebuilt — the playlist was truncated or replaced"
                );
            }
            // Resolve the frontier against the fresh index: a segment served
            // before its EXTINF was known gets its real end time now.
            let high = self.high_segment.load(Relaxed);
            if high >= 0 {
                if let Some(end) = index.end_ms_of(high) {
                    self.fetched_end_ms.fetch_max(end, Relaxed);
                }
            }
            // A cached asset's bytes are not scratch, and must not be counted
            // as any. The global budget is a sum over every session, and it
            // decides whether live encoders get suspended — so a 6 GB cached
            // 4K title reported here would blow the budget the moment somebody
            // pressed play and hold every real encoder on the box. Those bytes
            // are already accounted for by the cache's own size budget.
            if !self.is_cached() {
                if let Some(ahead) = ahead_of(&index, self.fetched_end_ms.load(Relaxed).max(0)) {
                    self.ahead_bytes.store(ahead.bytes, Relaxed);
                }
            }
            let result = (
                index.segs.last().map(|segment| segment.index),
                index.produced_playable_end_ms(),
                pending_fetched_segment.and_then(|segment| index.end_ms_of(segment)),
            );
            drop(projected_attempt);
            drop(index);
            drop(producer_transition);
            result
        };
        let served = self
            .publication
            .lock()
            .await
            .served
            .as_ref()
            .filter(|snapshot| snapshot.producer_attempt == producer_attempt)
            .cloned();
        // Never hold a filesystem/process or segment-index lock while waiting
        // on the actor mailbox. A replacement that wins after the projection
        // check increments the attempt first, and the actor rejects this stale
        // observation.
        let _ = self
            .control
            .observe_publication(crate::playback_control::RollingPublicationObservation {
                producer_attempt,
                publication_commit: false,
                demand_sequence: None,
                produced_segment,
                produced_end_ms,
                playlist_ready: served.is_some(),
                published_segment: served.as_ref().map(|snapshot| snapshot.last_segment),
                published_end_ms: served.as_ref().map(|snapshot| snapshot.end_ms),
                published_first_segment: None,
                published_start_ms: None,
                media_origin_ms: (self.media_origin_seconds * 1_000.0).round() as i64,
                next_media_sequence: served
                    .as_ref()
                    .map_or(0, |snapshot| snapshot.last_segment.saturating_add(1)),
                resolved_fetched_segment: pending_fetched_segment
                    .filter(|_| resolved_fetched_end_ms.is_some()),
                resolved_fetched_end_ms,
            })
            .await;
    }

    pub(super) async fn ahead(&self) -> Option<Ahead> {
        ahead_of(
            &*self.segments.lock().await,
            self.fetched_end_ms.load(Relaxed).max(0),
        )
    }
}

/// A client that has completed no delivery for this long, while media it has
/// not fetched is published, is wedged rather than slow. The Apple
/// `DeliveryStarvationDetector`'s idle threshold, so both sides call the same
/// session wedged.
pub(crate) const WEDGE_IDLE_MS: i64 = 16_000;
/// Published media the client has not fetched. The same detector's pending
/// threshold.
pub(crate) const WEDGE_GAP_MS: i64 = 10_000;

/// The server-side signature of a fetch wedge: the client completed no
/// delivery for `WEDGE_IDLE_MS` while `WEDGE_GAP_MS` of published media sat
/// unfetched.
///
/// A slow link fails the first term — it is still completing deliveries,
/// slowly — and so keeps the rung step it deserves. A wedge is not a link
/// verdict at all, and lowering quality for one costs the viewer picture for a
/// fault the link never had.
pub(super) fn delivery_wedge(
    delivered_idle_ms: i64,
    published_end_ms: Option<i64>,
    fetched_end_ms: i64,
) -> bool {
    delivered_idle_ms >= WEDGE_IDLE_MS
        && published_end_ms
            .is_some_and(|published| published.saturating_sub(fetched_end_ms) >= WEDGE_GAP_MS)
}

/// The two frontiers one live session is judged by: how far this client has
/// fetched, and how far media has been published for it.
///
/// One reader, because the rung a stall reopen gets and the numbers the
/// activity page shows are the same facts, and a second copy of these
/// expressions is how they would come to disagree. The lease is authority when
/// there is one; the in-memory index is the answer for a session that has
/// never exchanged control.
///
/// Takes the `segments` mutex. Never call it while holding `sessions`.
async fn delivery_frontier(
    session: &Session,
    lease: Option<&crate::playback_control::RollingLeaseSnapshot>,
) -> (i64, Option<i64>) {
    let fetched_end_ms = lease.map_or_else(
        || session.fetched_end_ms.load(Relaxed),
        |lease| lease.delivery.fetched_end_ms,
    );
    let published_end_ms = match lease {
        Some(lease) => lease.delivery.published_end_ms,
        None => session.segments.lock().await.produced_playable_end_ms(),
    };
    (fetched_end_ms, published_end_ms)
}

/// Whether this session is wedged, read from the same two frontiers the
/// activity page publishes.
pub(super) async fn delivery_wedge_signature(session: &Session) -> bool {
    let lease = session.control.snapshot().await;
    let (fetched_end_ms, published_end_ms) = delivery_frontier(session, lease.as_ref()).await;
    delivery_wedge(
        session.delivery.idle_for_ms(),
        published_end_ms,
        fetched_end_ms,
    )
}

impl Session {
    fn live_identity_reason(&self) -> Option<&'static str> {
        matches!(
            self.kind,
            SessionKind::Copy {
                convert_dolby_vision: true,
                ..
            }
        )
        .then_some("Live copy uses the v1 identity converter")
    }

    // The Live reply owns both the legacy reason and the report's reason.
    // Project the strings from borrowed sources before actor admission.
    pub(super) fn live_metadata_bytes(
        &self,
        id: &str,
        placed_by: Option<&String>,
    ) -> Option<usize> {
        let predecessor = self
            .takeover
            .as_ref()
            .and_then(|t| t.predecessor_node_id.as_ref());
        id.len()
            .checked_add(self.item_title.capacity())?
            .checked_add(self.user_name.capacity())?
            .checked_add(placed_by.map_or(0, String::len))?
            .checked_add(predecessor.map_or(0, String::len))?
            .checked_add(
                self.live_identity_reason()
                    .map_or(0, str::len)
                    .checked_mul(2)?,
            )
    }

    /// How this session reached this node. A takeover outranks the remote
    /// START that created it: the successor exists because the original
    /// owner stopped answering, which is the fact the page must say.
    pub(super) fn placement(&self, placed_by: Option<&String>) -> SessionPlacement {
        SessionPlacement {
            placed_by_node_id: placed_by.cloned(),
            taken_over_from: self
                .takeover
                .as_ref()
                .map(|takeover| takeover.predecessor_node_id.clone()),
        }
    }
}

/// One live session as the activity page and the stats overlay see it.
pub(super) async fn session_info(
    id: &str,
    s: &Session,
    limits: AheadLimits,
    global_live_bytes: i64,
    global_ahead_bytes: i64,
) -> SessionInfo {
    let owned = session_info_owned(
        id,
        s,
        limits,
        global_live_bytes,
        global_ahead_bytes,
        None,
        None,
        0,
    )
    .await
    .expect("legacy status construction has no finite reservation to refuse");
    debug_assert!(
        owned.allocation.is_none(),
        "legacy status must not discard a finite allocation"
    );
    owned.status
}

/// What this rolling session sends ([`plurx_core::playback::sent_stream`]),
/// read off the plan the session recorded when it was built, never off the
/// request or the library row. Every value is the plan.
///
/// The recorded plan is the delivery `kind` (copy flags already the served
/// ones), the frozen master inputs (`frozen_presentation`: the output
/// geometry a transcode's master advertises and its CODECS), the delivered
/// `grade` the start response reports, and the audio decision
/// (`audio_delivery`, `source_audio_index`). `None` before that plan exists.
///
/// Left out: a transcode's video bitrate and profile (the session does not
/// record them), its frame rate (the frozen rate is the source's, and a
/// normalizing contract may change the output's), and its container (a
/// retry may change the muxer).
///
/// Audio follows the same rules for every way a session is built. A cached
/// or retained transcode freezes `FrozenHlsCodecFacts::encoded(plan)`, so it
/// reports `encode` `aac` when that plan runs the legacy AAC arguments; a
/// retained copy reports from its `aac` flag. Either carries no
/// `source_index` when it resolved no soundtrack of its own.
pub(super) fn rolling_sent_stream(
    id: &str,
    s: &Session,
) -> Option<plurx_core::playback::sent_stream::SentStream> {
    use plurx_core::playback::sent_stream::{
        Packaging, Reading, SentContainer, SentSessionKind, SentStream, SentVideo, TrackAction,
    };
    let frozen = s.frozen_presentation.as_ref()?;
    let file = &frozen.file;
    let mut sent = SentStream::new(SentSessionKind::Hls, id, Packaging::Hls);
    match s.kind {
        SessionKind::Copy {
            preserve_dolby_vision,
            convert_dolby_vision,
            ..
        } => {
            // Both copy writers (the GOP-aware segmenter and FFmpeg's HLS
            // muxer) write an fMP4 init plus fragments.
            sent.container = Some(Reading::planned(SentContainer::Fmp4));
            // The copy's bitstream filter decides its signalling, by the
            // rule the start response's badge uses
            // (`session_delivered_dynamic_range`).
            sent.video = file
                .video_codec
                .as_deref()
                .filter(|codec| !codec.is_empty())
                .map(|_| {
                    SentVideo::planned_copy(
                        plurx_core::playback::delivered_dynamic_range(
                            file,
                            plurx_core::playback::PlaybackMethod::Remux,
                            preserve_dolby_vision,
                            OutputGrade::Sdr,
                        ),
                        plurx_core::playback::delivered_dolby_vision_profile(
                            file,
                            plurx_core::playback::PlaybackMethod::Remux,
                            preserve_dolby_vision,
                            convert_dolby_vision,
                        ),
                        rolling_sent_hdr10plus(
                            id,
                            s,
                            file,
                            None,
                            plurx_core::playback::delivered_dynamic_range(
                                file,
                                plurx_core::playback::PlaybackMethod::Remux,
                                preserve_dolby_vision,
                                OutputGrade::Sdr,
                            ) == "dolby_vision",
                        ),
                    )
                });
        }
        SessionKind::Transcode { .. } => {
            // The master's CODECS name the planned sample-entry family; the
            // grade fixes it for the session (`transcoded_hls_codecs_for_plan`).
            let codec = frozen
                .context
                .codecs
                .split(',')
                .next()
                .map(str::trim)
                .and_then(|entry| match entry.get(..4) {
                    Some("avc1" | "avc3") => Some("h264"),
                    Some("hvc1" | "hev1" | "dvh1" | "dvhe") => Some("hevc"),
                    // `transcode::VideoCodec` encodes only H.264 and HEVC.
                    _ => None,
                });
            let size = |value: Option<i64>| {
                value
                    .and_then(|value| u32::try_from(value).ok())
                    .filter(|value| *value > 0)
                    .map(Reading::planned)
            };
            sent.video = Some(SentVideo {
                codec: codec.map(|codec| Reading::planned(codec.to_owned())),
                // `frozen.file` carries the planned output geometry for a
                // transcode (`FrozenHlsPresentation::from_contract_and_rolling`).
                width: size(file.width),
                height: size(file.height),
                // No rolling encode rung authors Dolby Vision.
                dynamic_range: Some(Reading::planned(
                    s.grade.delivered_dynamic_range().to_owned(),
                )),
                hdr10plus: rolling_sent_hdr10plus(id, s, file, Some(s.grade), false)
                    .map(Reading::planned),
                ..SentVideo::action(Reading::planned(TrackAction::Encode))
            });
        }
    }
    sent.audio = rolling_sent_audio(s, frozen);
    Some(sent)
}

/// What a rolling session's sent picture does with HDR10+: `grade` is the
/// re-encode's, `None` for a copy. A copy keeps the title's own metadata; a
/// generating copy or a re-encode answers once its writer reports the first
/// fragment ([`crate::hdr10plus_rolling::outcome`]), and nothing before.
/// The last report is latched on the session, so the answer holds once the
/// writer has finished or while a restarted one is pending. A copy that keeps
/// Dolby Vision answers nothing (`delivers_dolby_vision`).
fn rolling_sent_hdr10plus(
    id: &str,
    s: &Session,
    file: &plurx_core::domain::MediaFile,
    grade: Option<OutputGrade>,
    delivers_dolby_vision: bool,
) -> Option<plurx_core::playback::hdr10plus_rows::Hdr10PlusDelivered> {
    use plurx_core::playback::hdr10plus_rows::{delivered_hdr10plus, Hdr10PlusDelivery as D};
    let outcome = {
        let mut latched = s
            .hdr10plus_outcome
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(now) = crate::hdr10plus_rolling::outcome(id) {
            *latched = Some(now);
        }
        *latched
    };
    let delivery = match (grade, outcome) {
        (None, Some((true, true))) => D::CopiedGenerated,
        (None, _) => D::Copied,
        (Some(OutputGrade::Sdr), _) => D::ToneMappedSdr,
        (Some(_), Some((true, true))) => D::ReEncodedGenerated,
        (Some(_), Some((true, false))) => D::ReEncodedCarried,
        (Some(_), Some((false, _))) => D::ReEncodedNotCarried,
        (Some(_), None) => return None,
    };
    delivered_hdr10plus(
        plurx_core::playback::delivery_counts_hdr10plus(file, delivers_dolby_vision),
        delivery,
    )
}

fn rolling_sent_audio(
    s: &Session,
    frozen: &FrozenHlsPresentation,
) -> Option<plurx_core::playback::sent_stream::SentAudio> {
    use plurx_core::playback::sent_stream::{Reading, SentAudio, TrackAction};
    let file = &frozen.file;
    if file.audio_streams.is_empty() {
        return None;
    }
    let streams = &file.audio_streams;
    if let Some(delivery) = s.audio_delivery.as_ref() {
        return SentAudio::planned_from_delivery(delivery, s.source_audio_index, streams);
    }
    let encode_aac = || SentAudio {
        codec: Some(Reading::planned("aac".to_owned())),
        ..SentAudio::action(Reading::planned(TrackAction::Encode))
    };
    let mut audio = match s.kind {
        // `aac` re-encodes the audio the client cannot take.
        SessionKind::Copy { aac: true, .. } => encode_aac(),
        SessionKind::Copy { aac: false, .. } => {
            SentAudio::action(Reading::planned(TrackAction::Copy))
        }
        // Without a typed delivery a transcode's audio is recorded only when
        // its frozen codec facts name the legacy AAC encode.
        SessionKind::Transcode { .. }
            if frozen
                .context
                .codec_facts
                .as_ref()
                .is_some_and(FrozenHlsCodecFacts::legacy_aac_encode) =>
        {
            encode_aac()
        }
        SessionKind::Transcode { .. } => return None,
    };
    audio.set_track(s.source_audio_index, None, streams);
    Some(audio)
}

/// The status and its original role reservation move together. The slot is
/// last so all owned strings are destroyed before its quota is returned.
pub(super) struct OwnedSessionInfo {
    pub(super) status: SessionInfo,
    pub(super) allocation: Option<crate::playback_control::ActorPayloadAllocation>,
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn session_info_owned(
    id: &str,
    s: &Session,
    limits: AheadLimits,
    global_live_bytes: i64,
    global_ahead_bytes: i64,
    lease_source: Option<&crate::playback_control::RollingLeaseSnapshot>,
    allocation: Option<crate::playback_control::ActorPayloadAllocation>,
    moved_result_bytes: usize,
) -> Result<OwnedSessionInfo, crate::playback_control::ControlStateError> {
    #[cfg(not(target_os = "linux"))]
    let _ = moved_result_bytes;
    let observed_at = Instant::now();
    let lease = match lease_source {
        Some(lease) => Some(std::borrow::Cow::Borrowed(lease)),
        None => s.control.snapshot().await.map(std::borrow::Cow::Owned),
    };
    let demand = lease.as_deref().and_then(|lease| lease.demand.as_ref());
    let media_origin_ms = (s.media_origin_seconds * 1_000.0).round() as i64;
    let ready_anchor_ms =
        demand.map(crate::playback_control::PlaybackDemandSnapshot::buffer_anchor_ms);
    s.hooks.get().after_activity_snapshot().await;
    let live_bytes = s.live_bytes.load(Acquire);
    #[cfg(unix)]
    let live_bytes = match s.backing.local_range() {
        Some(range) => i64::try_from(range.payload_bytes().await).unwrap_or(i64::MAX),
        None => live_bytes,
    };
    let (fetched_end_ms, published_end_ms) = delivery_frontier(s, lease.as_deref()).await;
    let (
        ahead,
        first_retained_segment,
        server_ready,
        produced_end_ms,
        advertised_bytes,
        grace_bytes,
    ) = {
        let index = s.segments.lock().await;
        (
            ahead_of(&index, fetched_end_ms.max(0)),
            index.first_retained_index(),
            ready_anchor_ms.map_or_else(ReadyCoverage::unavailable, |anchor| {
                index.server_ready(media_origin_ms, anchor)
            }),
            index.produced_playable_end_ms(),
            index.advertised_bytes(),
            index.grace_bytes(),
        )
    };
    let (
        served_end_ms,
        served_revision,
        last_segment_advanced_idle_ms,
        next_publication_in_ms,
        publication_deadline_remaining_ms,
        budget_anchor_sequence,
        allowed_end_ms,
        carried_surplus_ms,
        demand_observation_age_ms,
    ) = {
        let publication = s.publication.lock().await;
        let served_end_ms = publication.served.as_ref().map(|served| served.end_ms);
        (
            served_end_ms,
            publication.served.as_ref().map(|served| served.revision),
            publication.served.as_ref().map(|served| {
                i64::try_from(
                    observed_at
                        .saturating_duration_since(served.available_at)
                        .as_millis(),
                )
                .unwrap_or(i64::MAX)
            }),
            publication.next_publish_at.map(|deadline| {
                i64::try_from(deadline.saturating_duration_since(observed_at).as_millis())
                    .unwrap_or(i64::MAX)
            }),
            publication.hard_deadline.map(|deadline| {
                i64::try_from(deadline.saturating_duration_since(observed_at).as_millis())
                    .unwrap_or(i64::MAX)
            }),
            publication.budget_anchor_sequence,
            publication.allowed_end_ms,
            publication
                .served
                .as_ref()
                .map(|_| publication.carried_surplus_ms),
            publication.demand_observation_age_ms,
        )
    };
    // Both served boundary and revision above came from one publication
    // borrow. Segment statistics were always an independent observation;
    // summing their current scalar values avoids owning a heap snapshot or
    // holding either lock while waiting for the other.
    let staged_bytes = {
        let index = s.segments.lock().await;
        index
            .segs
            .iter()
            .filter(|segment| segment.start_ms >= served_end_ms.unwrap_or(0))
            .map(|segment| segment.bytes)
            .sum()
    };
    let idle_seconds = lease
        .as_deref()
        .map_or(SESSION_IDLE_SECS, |lease| lease.idle_for.as_secs());
    let last_request_kind = lease
        .as_deref()
        .map_or("control-unavailable", |lease| lease.last_renewal_kind);
    let lease_mode = match lease.as_deref().map(|lease| lease.mode) {
        Some(crate::playback_control::RollingLeaseMode::Explicit) => "explicit",
        Some(crate::playback_control::RollingLeaseMode::Legacy) => "legacy",
        None => "unavailable",
    };
    let lease_state = match lease.as_deref() {
        Some(lease) => lease.terminal.map_or("active", |cause| cause.status()),
        None => "unavailable",
    };
    let delivery = lease.as_deref().map(|lease| &lease.delivery);
    let control_demand = demand.map(|demand| match demand.demand {
        crate::playback_control::PlaybackDemand::Active => "active",
        crate::playback_control::PlaybackDemand::Hold => "hold",
        crate::playback_control::PlaybackDemand::End => "end",
    });
    let render_state = demand.map(|demand| match demand.render_state {
        crate::playback_control::RenderState::Starting => "starting",
        crate::playback_control::RenderState::Rendering => "rendering",
        crate::playback_control::RenderState::Waiting => "waiting",
        crate::playback_control::RenderState::Stalled => "stalled",
        crate::playback_control::RenderState::Seeking => "seeking",
        crate::playback_control::RenderState::Ended => "ended",
        crate::playback_control::RenderState::Failed => "failed",
    });
    let suspended = s.suspended.load(Relaxed);
    let staged_publication_seconds = s
        .staged_publication_seconds(s.control.current_producer_attempt())
        .await;
    let needs_native_fel_return = s
        .needs_native_fel_return(s.control.current_producer_attempt())
        .await;
    let flow = lease.as_deref().map(|lease| {
        evaluate_flow(FlowInputs {
            physical_ahead: ahead,
            produced_end_ms,
            staged_publication_seconds,
            needs_native_fel_return,
            startup_protected: lease.startup.protects_from_time_hold(),
            media_origin_ms,
            lease_mode: lease.mode,
            demand: lease.demand.as_ref(),
            demand_observation_age: lease.demand_observation_age,
            global_live_bytes,
            global_ahead_bytes,
            limits,
            currently_suspended: suspended,
            scratch_grant_exhausted: None,
        })
    });
    let active_hold = if suspended {
        (*s.suspended_at.lock().await).map(|held| held.hold)
    } else {
        None
    };
    let status_owner_attempt = delivery.map_or_else(
        || s.control.current_producer_attempt(),
        |delivery| delivery.producer_attempt,
    );
    let actor_available = delivery.is_some();
    let (child_is_running, fallback_exit) = {
        let child = s.child.lock().await;
        child.as_ref().map_or((false, None), |child| {
            if child.producer_attempt != status_owner_attempt {
                return (false, None);
            }
            (
                child.id().is_some(),
                if actor_available {
                    None
                } else {
                    child.terminal_exit_snapshot()
                },
            )
        })
    };
    let producer_exit = delivery
        .and_then(|delivery| delivery.producer_exit.clone())
        .or(fallback_exit);
    let recent_speed = delivery
        .and_then(|delivery| delivery.producer_recent_speed_milli)
        .map(|speed| speed as f64 / 1_000.0);
    let cumulative_speed = delivery
        .and_then(|delivery| delivery.producer_speed_milli)
        .map(|speed| speed as f64 / 1_000.0);
    let rate_estimate_source = if recent_speed.is_some() {
        "recent_progress"
    } else if cumulative_speed.is_some() {
        "cumulative_progress"
    } else {
        "unavailable"
    };
    let actor_producer = lease.as_deref().map(|lease| &lease.producer_control);
    let http_waits = s.http_waits.snapshot();
    let producer_state = if s.failed.load(Relaxed) {
        "failed"
    } else if s.is_cached()
        || (s.actor_managed_prepublication_process
            && actor_producer.is_some_and(|producer| producer.completion != "incomplete"))
        || (!s.actor_managed_prepublication_process
            && producer_exit.as_ref().is_some_and(|exit| exit.success))
    {
        "complete"
    } else if actor_producer.is_some_and(|producer| producer.producer_ended_with_proposal) {
        "producer_ended_with_proposal"
    } else if producer_exit.is_some() {
        "exited"
    } else if suspended {
        "held"
    } else if child_is_running {
        "running"
    } else {
        "waiting"
    };
    // Pin the OnceLock observation across the encoder await. A remote START
    // racing admission may add placement, so validate before cloning anything.
    let placed_by = s.placed_by.get();
    #[cfg(target_os = "linux")]
    if let Some(allocation) = allocation.as_ref() {
        let bytes = std::mem::size_of::<SessionInfo>()
            .checked_add(moved_result_bytes)
            .and_then(|value| value.checked_add(s.live_metadata_bytes(id, placed_by)?))
            .and_then(|value| {
                value.checked_add(lease.as_deref().map_or(Some(0), |lease| {
                    lease.producer_control.requested_heap_bytes()
                })?)
            })
            .ok_or(crate::playback_control::ControlStateError::Unavailable)?;
        allocation
            .validate_actual(bytes)
            .map_err(|_| crate::playback_control::ControlStateError::Unavailable)?;
    }
    let dv_refit_identity_reason = s.live_identity_reason().map(str::to_owned);
    let status = SessionInfo {
        dolby_vision_refit: dv_refit_identity_reason
            .clone()
            .map(crate::transcode::RefitPlaybackReport::identity),
        vod_observation: None,
        dv_refit_digest: None,
        dv_refit_identity_reason,
        id: id.to_owned(),
        presentation: "live-recovery",
        file_id: s.file_id,
        item_id: s.item_id,
        item_title: s.item_title.clone(),
        user_name: s.user_name.clone(),
        target_height: s.target_height,
        encoder: *s.encoder_label.lock().await,
        tone_map_peak_nits: s.tone_map_peak_nits,
        tone_map_peak_source: s.tone_map_peak_source,
        tone_mapped: s.tone_mapped,
        started_unix: s.started_unix,
        idle_seconds,
        last_request: last_request_kind,
        lease_mode,
        lease_state,
        lease_timeout_ms: lease.as_deref().map(|lease| lease.timeout_ms()),
        startup_state: lease.as_deref().map(|lease| lease.startup.status()),
        startup_remaining_ms: lease.as_deref().and_then(|lease| {
            lease
                .startup
                .remaining
                .map(|remaining| i64::try_from(remaining.as_millis()).unwrap_or(i64::MAX))
        }),
        presentation_progress_seen: lease
            .as_deref()
            .map(|lease| lease.startup.presentation_progress_seen),
        produced_end_ms,
        served_end_ms,
        budget_anchor_sequence,
        allowed_end_ms,
        carried_surplus_ms,
        demand_observation_age_ms,
        staged_bytes,
        playlist_target_ms: Some(
            i64::try_from(ROLLING_PUBLICATION_TARGET.as_millis()).unwrap_or(i64::MAX),
        ),
        served_revision,
        last_segment_advanced_idle_ms,
        next_publication_in_ms,
        publication_deadline_remaining_ms,
        maintenance_state: if s.retention_cleanup_active.load(Acquire) {
            "retention_cleanup"
        } else if s.retention_garbage_bytes.load(Acquire) > 0 {
            "retention_pending"
        } else {
            "idle"
        },
        rate_estimate_source,
        estimate_active_speed: recent_speed.or(cumulative_speed),
        pause_grace_remaining_ms: lease.as_deref().and_then(|lease| {
            lease
                .pause_remaining
                .map(|remaining| i64::try_from(remaining.as_millis()).unwrap_or(i64::MAX))
        }),
        retirement_reason: lease
            .as_deref()
            .and_then(|lease| lease.terminal.map(|cause| cause.status())),
        advertised_bytes,
        grace_bytes,
        reserved_bytes: s
            .scratch
            .as_ref()
            .map(crate::scratch_ledger::ScratchPermit::admitted_bytes)
            .filter(|bytes| *bytes > 0),
        live_bytes,
        control_demand,
        reported_position_ms: demand.map(|demand| demand.position_ms),
        client_runway_ms: demand.map(|demand| demand.runway_ms()),
        render_state,
        server_ready_state: server_ready.state,
        server_ready_anchor_ms: server_ready.anchor_ms,
        server_ready_end_ms: server_ready.end_ms,
        server_ready_seconds: server_ready.seconds,
        server_next_ready_start_ms: server_ready.next_start_ms,
        server_next_ready_end_ms: server_ready.next_end_ms,
        production_policy: flow.map_or("unavailable", |flow| flow.policy),
        production_ahead_seconds: flow.and_then(|flow| flow.production_ahead_seconds),
        production_target_seconds: flow.and_then(|flow| flow.production_target_seconds),
        producer_control: lease.as_deref().map(|lease| lease.producer_control.clone()),
        producer_state,
        producer_attempt: Some(status_owner_attempt),
        playlist_ready: delivery.map(|delivery| delivery.playlist_ready),
        published_segment: delivery.and_then(|delivery| delivery.published_segment),
        next_media_sequence: delivery.map(|delivery| delivery.next_media_sequence),
        pending_fetched_segment: delivery.and_then(|delivery| delivery.pending_fetched_segment),
        speed: cumulative_speed,
        recent_speed,
        resource_service: (child_is_running
            && lease
                .as_deref()
                .is_some_and(|lease| !lease.retired && lease.terminal.is_none()))
        .then(|| {
            s.progress
                .rolling_resource_service(status_owner_attempt, Instant::now())
        })
        .flatten(),
        out_time_ms: delivery.and_then(|delivery| delivery.producer_out_time_ms),
        progress_idle_ms: delivery.map_or(-1, |delivery| delivery.producer_progress_idle_ms),
        producer_exit_success: producer_exit.as_ref().map(|exit| exit.success),
        producer_exit_code: producer_exit.as_ref().and_then(|exit| exit.code),
        producer_exit_signal: producer_exit.as_ref().and_then(|exit| exit.signal),
        producer_exit_idle_ms: producer_exit.as_ref().map(|exit| exit.observed_idle_ms),
        published_end_ms,
        fetched_end_ms,
        fetched_segment: lease.as_deref().map_or_else(
            || Some(s.high_segment.load(Relaxed)).filter(|index| *index >= 0),
            |lease| lease.delivery.fetched_segment,
        ),
        first_retained_segment,
        playlist_shape: if s.is_cached() { "vod" } else { "sliding" },
        ahead_seconds: ahead.map(|a| a.seconds),
        hold_reason: active_hold.map(|hold| hold.reason),
        resume_below_seconds: active_hold
            .filter(|hold| hold.reason == AheadHoldReason::Time)
            .map(|hold| hold.release_value),
        resume_below_bytes: active_hold
            .filter(|hold| {
                matches!(
                    hold.reason,
                    AheadHoldReason::Bytes | AheadHoldReason::Global
                )
            })
            .map(|hold| hold.release_value),
        ahead_bytes: ahead.map(|a| a.bytes),
        delivered_bytes: s.delivery.total_bytes(),
        delivered_bps: s.delivery.recent_bps().map(|b| b * 8),
        delivered_idle_ms: s.delivery.idle_for_ms(),
        http_wait_count: http_waits.count,
        http_wait_oldest_ms: http_waits.oldest_ms,
        http_wait_segment: http_waits.oldest_segment,
        status_generated_unix_ms: crate::media_sessions::unix_ms(),
        readrate: s.readrate,
        suspended,
        suspend_count: s.suspend_count.load(Relaxed),
        placement: s.placement(placed_by),
        sent_stream: None,
    };
    #[cfg(target_os = "linux")]
    if let Some(allocation) = allocation.as_ref() {
        let actual = std::mem::size_of::<SessionInfo>()
            .checked_add(moved_result_bytes)
            .and_then(|value| value.checked_add(status.requested_heap_bytes()?));
        allocation
            .validate_actual(actual.ok_or(crate::playback_control::ControlStateError::Unavailable)?)
            .expect("constructed Live status exceeded its exact source projection");
    }
    Ok(OwnedSessionInfo { status, allocation })
}

pub(super) fn vod_delivery_session_info(info: crate::vodserve::VodDeliveryInfo) -> SessionInfo {
    let observation = info.observation.as_ref();
    SessionInfo {
        dolby_vision_refit: info.dolby_vision_refit,
        vod_observation: info.observation.clone(),
        dv_refit_digest: info.dv_refit_digest,
        dv_refit_identity_reason: info.dv_refit_identity_reason,
        id: info.id,
        presentation: "vod",
        file_id: info.file_id,
        item_id: info.item_id,
        item_title: info.item_title,
        user_name: info.user_name,
        target_height: info.target_height,
        encoder: "vod",
        tone_map_peak_nits: None,
        tone_map_peak_source: None,
        tone_mapped: info.tone_mapped,
        started_unix: info.started_unix,
        idle_seconds: info.idle_seconds,
        last_request: "vod",
        lease_mode: "vod",
        lease_state: "unavailable",
        lease_timeout_ms: Some(crate::playback_control::VOD_LEASE_TIMEOUT_MS),
        startup_state: None,
        startup_remaining_ms: None,
        presentation_progress_seen: None,
        produced_end_ms: None,
        served_end_ms: None,
        budget_anchor_sequence: None,
        allowed_end_ms: None,
        carried_surplus_ms: None,
        demand_observation_age_ms: observation
            .and_then(|o| o.control_age_ms)
            .map(|age| i64::try_from(age).unwrap_or(i64::MAX)),
        staged_bytes: 0,
        playlist_target_ms: None,
        served_revision: None,
        last_segment_advanced_idle_ms: None,
        next_publication_in_ms: None,
        publication_deadline_remaining_ms: None,
        maintenance_state: "immutable",
        rate_estimate_source: "unavailable",
        estimate_active_speed: None,
        pause_grace_remaining_ms: None,
        retirement_reason: None,
        advertised_bytes: 0,
        grace_bytes: 0,
        reserved_bytes: None,
        live_bytes: 0,
        control_demand: observation.and_then(|o| o.demand()),
        reported_position_ms: observation.and_then(|o| o.position_ms),
        client_runway_ms: observation.and_then(|o| o.client_runway_ms),
        render_state: observation.and_then(|o| o.render()),
        server_ready_state: "unavailable",
        server_ready_anchor_ms: None,
        server_ready_end_ms: None,
        server_ready_seconds: None,
        server_next_ready_start_ms: None,
        server_next_ready_end_ms: None,
        production_policy: "immutable_vod",
        production_ahead_seconds: None,
        production_target_seconds: None,
        producer_control: None,
        producer_state: observation.map_or("unknown", |o| o.producer()),
        producer_attempt: None,
        playlist_ready: None,
        published_segment: None,
        next_media_sequence: None,
        pending_fetched_segment: None,
        speed: None,
        recent_speed: None,
        resource_service: None,
        out_time_ms: None,
        progress_idle_ms: 0,
        producer_exit_success: None,
        producer_exit_code: None,
        producer_exit_signal: None,
        producer_exit_idle_ms: None,
        published_end_ms: None,
        fetched_end_ms: 0,
        fetched_segment: None,
        first_retained_segment: None,
        playlist_shape: "vod",
        ahead_seconds: None,
        hold_reason: None,
        resume_below_seconds: None,
        resume_below_bytes: None,
        ahead_bytes: None,
        // Measured, not assumed. The zero and the session-touch age this
        // replaces looked like a reading and were not one: a handle touched a
        // second ago reported a fresh delivery whether or not a byte had moved.
        delivered_bytes: info.delivered_bytes,
        delivered_bps: info.delivered_bps,
        delivered_idle_ms: info.delivered_idle_ms,
        http_wait_count: 0,
        http_wait_oldest_ms: None,
        http_wait_segment: None,
        status_generated_unix_ms: crate::media_sessions::unix_ms(),
        readrate: 0.0,
        suspended: observation.is_some_and(|o| o.producer() == "held"),
        suspend_count: 0,
        placement: SessionPlacement {
            placed_by_node_id: info.placed_by_node_id,
            taken_over_from: None,
        },
        sent_stream: None,
    }
}

#[cfg(test)]
mod activity_vod_tests {
    use super::*;
    #[test]
    fn vod_activity_projects_real_control_without_rolling_measurements() {
        let info = crate::vodserve::VodDeliveryInfo {
            dolby_vision_refit: None,
            dv_refit_digest: None,
            dv_refit_identity_reason: None,
            observation: Some(crate::vodserve::VodActivityObservation {
                processing: None,
                display_target: None,
                control_demand: Some("hold".into()),
                render_state: Some("rendering".into()),
                position_ms: Some(12000),
                client_runway_ms: Some(3000),
                policy_runway_ms: None,
                control_age_ms: Some(99),
                producer_state: Some("held".into()),
                producer_hold: Some("ahead".into()),
            }),
            id: "test-session".into(),
            method: crate::delivery::Method::HlsCopy,
            file_id: 1,
            item_id: 2,
            item_title: "fixture".into(),
            user_name: "viewer".into(),
            client: None,
            target_height: 720,
            tone_mapped: false,
            started_unix: 1,
            idle_seconds: 0,
            delivered_bytes: 0,
            delivered_bps: None,
            delivered_idle_ms: 100,
            placed_by_node_id: None,
        };
        let projected = vod_delivery_session_info(info);
        assert_eq!(projected.control_demand, Some("hold"));
        assert_eq!(projected.reported_position_ms, Some(12000));
        assert_eq!(projected.demand_observation_age_ms, Some(99));
        assert_eq!(projected.producer_state, "held");
        assert_ne!(projected.lease_state, "active");
        assert!(projected.speed.is_none());
        assert!(projected.produced_end_ms.is_none());
        assert_eq!(projected.delivered_bytes, 0);
        assert!(projected.delivered_bps.is_none());
    }
}
