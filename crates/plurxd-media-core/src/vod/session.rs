use super::*;
use crate::seam_hooks::{HookFuture, HookReady};

/// The rendition's init identity and where it came from — `from_disk` marks a
/// resurrection adoption, which is the only case §5's mismatch arm may purge
/// and re-establish rather than fail typed.
#[derive(Debug, Default)]
pub(super) struct IdentityState {
    pub(super) identity: Option<InitIdentity>,
    pub(super) from_disk: bool,
}

/// One live rendition: a directory, a manifest, a producer, and its readers.
pub(super) struct Rendition {
    /// A private processing actor, never a complete-output cache artifact.
    /// Its plan and public candidate remain canonical across instances.
    pub(super) ephemeral_processing: bool,
    pub(super) _processed_instance_allowance: Option<Arc<ProcessedInstanceAllowance>>,
    pub(super) key: String,
    pub(super) dir: RenditionDir,
    pub(super) recipe: Recipe,
    /// One opened source object for the rendition's whole life. Every ffmpeg
    /// generation inherits this descriptor and every materialization/serve
    /// checks its object version, so pathname replacement or in-place mutation
    /// cannot mix two source revisions under one immutable playlist.
    pub(super) source: Option<crate::fragment_index_cluster::SourceFence>,
    /// The stored plan — normative, immutable, the source of everything below.
    pub(super) plan: SegmentPlan,
    /// Rendered ONCE from the plan at attach; identical for the rendition's
    /// whole life (plan §2.1).
    pub(super) playlist: Vec<u8>,
    pub(super) timescale: u32,
    pub(super) seconds_per_segment: f64,
    pub(super) index: Option<FragmentIndex>,
    pub(super) policy: CutPolicy,
    pub(super) working_set_budget: u64,
    pub(super) completed_cache_budget: u64,
    pub(super) materialize_budget: Duration,
    /// Seconds a generation's transfer input reads before epoch pacing.
    pub(super) source_burst_secs: f64,
    /// The settings this incarnation was built with; a finite successor
    /// generation is built with the same ones. Inline, no heap.
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "Only a Linux finite successor rebuilds from them."
        )
    )]
    pub(super) build_settings: Option<VodSettings>,
    pub(super) manifest: Mutex<Manifest>,
    pub(super) output_measurement: StdMutex<PublishedOutputMeasurement>,
    /// Immutable storage domain. Job release cannot turn private bytes ordinary.
    pub(super) private_storage: Option<Arc<super::copy_preparation::PreparationAllowance>>,
    pub(super) copy_preparation: StdMutex<Option<Arc<super::copy_preparation::CopyPreparation>>>,
    pub(super) resume_preparation:
        StdMutex<Option<super::resume_preparation::ResumePreparationDispatch>>,
    pub(super) preparation_epoch: AtomicU64,
    /// Identity of the complete output already handed to retained assembly
    /// (in flight or assembled). Maintenance never re-offers it.
    pub(super) retained_offer: StdMutex<Option<[u8; 32]>>,
    pub(super) cancelled_preparation_epoch: AtomicU64,
    pub(super) identity: Mutex<IdentityState>,
    pub(super) slot: Arc<ProducerSlot>,
    pub(super) source_owners: SourceRenditionOwners,
    /// Capacity can be shared by parents of this exact immutable rendition,
    /// without keeping a cache-only rendition admitted after the final reap.
    pub(super) retained_admission: crate::vodencode::RetainedEncodeAdmission,
    pub(super) readers: Mutex<ReaderTable>,
    /// Monotonic identity of each successful segment publication. The ledger
    /// stores this beside an entry index so eviction followed by ordinary
    /// rematerialization cannot inherit stale prewarm credit.
    pub(super) publication_serial: AtomicU64,
    pub(super) publication_versions: StdMutex<Vec<Option<u64>>>,
    /// Attribution for work already dispatched to one producer generation.
    /// Control may disable future speculation while that generation has the
    /// landing fragment in flight; the dispatch survives just long enough to
    /// credit that publication to the playback that requested it.
    pub(super) marker_prewarm_dispatch: StdMutex<Option<MarkerPrewarmDispatch>>,
    /// Keeps the ordinary producer publication path O(1) when no playback is
    /// currently attributing work to marker prewarm.
    pub(super) active_marker_prewarms: AtomicU32,
    /// The generation that was started or repurposed for speculative marker
    /// work, encoded as epoch + 1 so zero means absent. Attribution may end as
    /// soon as the requested window publishes, but the producer can still
    /// have output queued; capacity work must fence that generation until it
    /// physically retires.
    pub(super) marker_prewarm_generation: AtomicU64,
    /// A recorded producer failure: subsequent planned-segment GETs answer
    /// `ProducerFailed` until a new create replaces the rendition.
    ///
    /// The class travels with the prose. The prose is a sentence for an
    /// operator reading a log; the class is the only part a client can act on,
    /// because `producer_state` flattens every failure to the word `failed`
    /// and a client that cannot tell "try again" from "this will never work"
    /// guesses toward retry — reopening, getting the same verdict, reopening
    /// again.
    pub(super) failed: StdMutex<Option<RenditionFailure>>,
    /// Start entries a generation could not be placed at, with the sentence
    /// that said why ([`vodgen::Failure::Unplaced`]).
    ///
    /// Scoped to the entry on purpose. An undetermined landing is a fact about
    /// the bytes around one seek position, so recording it in `failed` made
    /// one unlucky seek refuse every later GET of the session in milliseconds
    /// (lab N2, 2026-10-11). A generation is never spawned at an entry listed
    /// here — the same seek lands the same way — and waiters on it are told
    /// the failure; every other entry still gets a fresh generation.
    pub(super) unplaced: StdMutex<HashMap<u32, String>>,
    /// The PTS of the source's first video keyframe, the zero its fragment
    /// index counts from, measured once by the first landing probe that needs
    /// it ([`super::generation::LandingProbe`]). The held source cannot change
    /// under the rendition, so neither can this.
    pub(super) landing_origin: tokio::sync::OnceCell<crate::m7_copy::LandingPacket>,
    /// The clock its copied audio is verified and placed on, once the first
    /// generation that needs it has opened the evidence and measured the
    /// origin ([`super::copied_audio::copied_audio_clock`]).
    pub(super) copied_audio: tokio::sync::OnceCell<plurx_core::fmp4::CopiedAudioClock>,
    /// The copied-audio evidence this rendition was admitted with, held open
    /// so a generation never finds it evicted.
    pub(super) copied_audio_evidence:
        std::sync::OnceLock<Arc<plurx_core::fmp4::CopiedAudioEvidence>>,
    /// The capacity hold this rendition is under, if any, retained across the
    /// producer that was terminated for it.
    ///
    /// A hold that cannot clear on its own terminates the producer — a stopped
    /// one goes on holding everything a running one held — which leaves the
    /// belief `Absent` and takes the reason with it. So the status said
    /// `waiting` with no hold: the viewer's control plane saw a producer that
    /// had stopped and never saw *why*, which for a capacity stall is the only
    /// fact that explains why nothing is arriving. Recorded from each pass's
    /// own decision and cleared by the first pass that decides anything else,
    /// so it cannot outlive the condition.
    pub(super) capacity_hold: StdMutex<Option<crate::prodsched::Hold>>,
    /// Survives a yielded process so it cannot re-admit one segment after
    /// giving its permit to a live waiter.
    pub(super) ahead_hold: AtomicBool,
    /// Woken when `init.mp4` lands, for GETs waiting on the identity.
    pub(super) init_notify: Notify,
    /// The driver's kick: wait registration, segment GETs, attach/detach,
    /// maintain ticks.
    pub(super) wake: Notify,
    /// The driver's observation points (TRANSCODE-DECOMPOSITION-PLAN §3.9,
    /// M8), held in every build and chosen where the rendition is built.
    pub(super) hooks: Box<dyn RenditionHooks>,
    /// Bumped whenever the driver kills or replaces the producer, so a
    /// generation that ends can tell "I died on my own" from "I was told to".
    pub(super) gen_epoch: AtomicU64,
    /// The most recent generation child's pid, for diagnostics and tests.
    pub(super) last_child_pid: AtomicU32,
    pub(super) dormant_since: StdMutex<Option<Instant>>,
    /// Set when the rendition is purged or replaced; the driver exits and the
    /// sink refuses further writes as the quiet `NotFound` teardown.
    pub(super) closed: AtomicBool,
    /// One admission-refusal line per fill, not one per materialize.
    pub(super) warned_admission: AtomicBool,
    /// One "waiting for an encoder permit" line per wait episode, not one per
    /// driver pass. Cleared when a permit is granted or demand goes away.
    pub(super) permit_wait_logged: AtomicBool,
    /// Since when a missing producer has been held for working-set space, and
    /// whether a viewer was waiting on it when that was last logged. One line
    /// opens the hold, one more says a viewer has started waiting, one ends it.
    pub(super) space_hold_since: StdMutex<Option<(Instant, bool)>>,
    /// While live, this rendition's producer must give its encoder permit to
    /// the prepared successor named here (and not take one back).
    pub(super) handoff: StdMutex<Option<HandoffRequest>>,
    /// One expiry wake-up task per parked episode.
    pub(super) handoff_expiry_armed: AtomicBool,
    /// First blocked demand per plan entry, retained across HTTP 503 retries.
    pub(super) demand_since: StdMutex<DemandTable>,
    /// The last fragment the output writer received, as (generation epoch,
    /// plan entry). An expired deadline uses it to tell "the producer
    /// delivered this entry and publication did not finish" from "the
    /// producer never delivered it".
    pub(super) fragment_received: StdMutex<Option<(u64, u32)>>,
    /// Holds the in-role metadata partition while any published Arc of this
    /// immutable rendition remains live. It is intentionally the last field
    /// so normal field drop releases the lease after the metadata owners.
    #[cfg(target_os = "linux")]
    pub(super) finite_metadata_lease:
        Option<plurx_core::adaptive_resources::runtime::finite_vod::FiniteMetadataLease>,
    /// Client allocations retain their own slots after reader/ledger aliases
    /// leave the rendition. Keep the sole top lease after both tables.
    #[cfg(target_os = "linux")]
    pub(super) finite_client_lease:
        Option<plurx_core::adaptive_resources::runtime::finite_vod::FiniteClientStateLease>,
    /// Last field. A response's alias observes settlement only after this
    /// exact rendition's source, manifest, reader and admission fields drop.
    #[cfg(target_os = "linux")]
    pub(super) processed_owner_release: std::sync::OnceLock<ProcessedOwnerRelease>,
}

/// The exact facts a retained-output attachment compares. It can exist
/// before any rendition is built, so a capturable retained S is selected
/// without admitting or starting a replacement finite producer.
pub(super) struct RetainedAttachProbe<'a> {
    pub(super) key: &'a str,
    pub(super) playlist: &'a [u8],
    pub(super) recipe: &'a Recipe,
    source: RetainedAttachSource<'a>,
}

enum RetainedAttachSource<'a> {
    /// A legacy rendition's own daemon source fence.
    Fence(&'a crate::fragment_index_cluster::SourceFence),
    /// Finite output: core holds the source; the recipe freezes its version.
    #[cfg(target_os = "linux")]
    Finite,
    Absent,
}

impl<'a> RetainedAttachProbe<'a> {
    /// The finite output a selected software recipe would produce under `key`.
    #[cfg(target_os = "linux")]
    pub(super) fn finite(key: &'a str, playlist: &'a [u8], recipe: &'a Recipe) -> Self {
        Self {
            key,
            playlist,
            recipe,
            source: RetainedAttachSource::Finite,
        }
    }

    pub(super) fn source_present(&self) -> bool {
        matches!(self.source, RetainedAttachSource::Fence(_))
    }

    pub(super) fn source_unchanged(&self) -> bool {
        matches!(self.source, RetainedAttachSource::Fence(source) if source.unchanged_in_place())
    }

    /// Whether this target attaches under the held source `version` a
    /// retained artifact was produced from. A legacy rendition holds its own
    /// daemon `SourceFence` for its whole life, and that fence must still be
    /// unchanged. Finite output has no daemon fence: core owns the actual held
    /// source, and the exact object version frozen in its recipe and encoding
    /// is the identity every artifact of that output carries.
    pub(super) fn attaches_under_source_version(&self, version: &str) -> bool {
        match self.source {
            RetainedAttachSource::Fence(source) => {
                source.unchanged_in_place() && source.object_version() == version
            }
            #[cfg(target_os = "linux")]
            RetainedAttachSource::Finite => {
                super::finite_profile::source_version(self.recipe).is_ok_and(|held| held == version)
            }
            RetainedAttachSource::Absent => false,
        }
    }
}

impl Rendition {
    pub(super) fn retained_probe(&self) -> RetainedAttachProbe<'_> {
        RetainedAttachProbe {
            key: &self.key,
            playlist: &self.playlist,
            recipe: &self.recipe,
            source: match self.source.as_ref() {
                Some(source) => RetainedAttachSource::Fence(source),
                #[cfg(target_os = "linux")]
                None if self.dir.is_finite() => RetainedAttachSource::Finite,
                None => RetainedAttachSource::Absent,
            },
        }
    }
}

#[cfg(target_os = "linux")]
impl Rendition {
    pub(super) fn requested_retained_metadata_bytes(&self) -> Option<usize> {
        super::finite_metadata::actual_rendition_bytes(self)
    }

    pub(super) async fn validate_retained_metadata(&self) -> std::io::Result<()> {
        let Some(lease) = &self.finite_metadata_lease else {
            return Ok(());
        };
        let actual = super::finite_metadata::live_rendition_bytes(self)
            .await
            .ok_or_else(|| std::io::Error::other("finite metadata capacity is unavailable"))?;
        lease.validate_actual(actual)
    }
}

/// The points of a [`Rendition`]'s driver that a test observes
/// (TRANSCODE-DECOMPOSITION-PLAN §3.9, M8).
///
/// A rendition holds one of these in every build, so its layout is the same in
/// the test and release binaries. Both points are records: synchronous, and
/// the no-op that production installs ([`NoopRenditionHooks`]) does nothing.
/// Tests that must prove the driver's stopped-encoder poll, rather than a
/// direct `driver_pass`, caused work install [`RenditionTestHooks`]. `Any` is
/// a supertrait only so a test can reach the test hooks behind a rendition.
pub(super) trait RenditionHooks: std::any::Any + Send + Sync {
    /// The actual child is already held by a cancellation-independent owner.
    /// Production is immediately ready; tests pause the registration race.
    fn before_producer_registration(&self) -> HookFuture<'_> {
        Box::pin(HookReady)
    }

    /// The driver chose the stopped-encoder poll and is about to wait on it.
    fn stopped_poll_armed(&self);
    /// The driver's stopped-encoder wait ended, by the poll or by a kick.
    fn stopped_poll_fired(&self);
}

/// What production installs: each hook does nothing.
pub(super) struct NoopRenditionHooks;

impl RenditionHooks for NoopRenditionHooks {
    fn stopped_poll_armed(&self) {}

    fn stopped_poll_fired(&self) {}
}

/// The test hooks: each point notifies, so a test can wait for the driver to
/// arm its stopped-encoder timer before it moves a paused clock.
#[cfg(test)]
#[derive(Default)]
pub(super) struct RenditionTestHooks {
    pub(super) stopped_poll_armed: Notify,
    pub(super) stopped_poll_fired: Notify,
}

#[cfg(test)]
impl RenditionTestHooks {
    /// The test hooks of a rendition a test built with them.
    pub(super) fn of(rendition: &Rendition) -> &Self {
        let hooks: &dyn std::any::Any = &*rendition.hooks;
        hooks
            .downcast_ref()
            .expect("the rendition was built with RenditionTestHooks")
    }
}

#[cfg(test)]
impl RenditionHooks for RenditionTestHooks {
    fn stopped_poll_armed(&self) {
        self.stopped_poll_armed.notify_one();
    }

    fn stopped_poll_fired(&self) {
        self.stopped_poll_fired.notify_one();
    }
}

impl Rendition {
    /// The exact source object this incarnation serves. A legacy rendition
    /// holds a source fence; a finite one leaves its source to core and was
    /// admitted under its recipe's frozen object version.
    pub(super) fn source_object_version(&self) -> Option<&str> {
        if let Some(source) = self.source.as_ref() {
            return Some(source.object_version());
        }
        #[cfg(unix)]
        if self.dir.is_finite() {
            return self
                .recipe
                .source_object_version
                .as_deref()
                .or_else(|| {
                    self.recipe
                        .encoding
                        .as_ref()
                        .map(|encoding| encoding.source_object_version.as_str())
                })
                .filter(|version| !version.is_empty());
        }
        None
    }

    /// Whether this incarnation can no longer vouch for its exact source. A
    /// legacy rendition answers through its fence. A finite one holds no
    /// fence: core opens its source natively (refusing a changed object) and
    /// the incarnation is bound to the frozen version it was admitted under.
    pub(super) async fn source_unverified(&self) -> bool {
        use crate::fragment_index_cluster::HeldSource as _;
        #[cfg(unix)]
        if self.source.is_none() && self.dir.is_finite() {
            return self.source_object_version().is_none();
        }
        self.source.as_ref().missing_or_changed().await
    }

    pub(super) fn prepare_client_reader(
        &self,
        key: &str,
        frontier: u32,
        priority: crate::admission::Priority,
        playback_id: &str,
    ) -> Result<(String, Reader), String> {
        #[cfg(target_os = "linux")]
        if let Some(lease) = &self.finite_client_lease {
            return Reader::with_priority_finite(key, frontier, priority, playback_id, lease)
                .map_err(|error| format!("finite reader capacity refused: {error}"));
        }
        let mut reader = Reader::with_priority(frontier, priority);
        reader.playback_id = (!playback_id.is_empty()).then(|| Arc::from(playback_id));
        Ok((key.to_owned(), reader))
    }

    /// Diagnostic producer belief for user-facing state. Finite VOD retains
    /// its persistent executor after setup; it does not replace core's
    /// physical closure or settlement authority.
    pub(super) async fn producer_belief(&self) -> Producer {
        #[cfg(target_os = "linux")]
        if let Some(producer) = self.dir.finite_producer() {
            return producer.belief();
        }
        self.slot.belief().await
    }

    pub(super) fn kick(&self) {
        self.wake.notify_one();
    }

    pub(super) fn note_fragment_received(&self, epoch: u64, entry: u32) {
        *self
            .fragment_received
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some((epoch, entry));
    }

    /// Classify an expired materialize deadline by what this rendition is
    /// actually doing, in the order that can be proven: a refused encoder
    /// permit with no producer, then a delivered but unpublished fragment,
    /// then the producer itself. `belief` is the producer slot's awaited
    /// state: a guess here decides capacity against producer.
    pub(super) fn materialize_verdict(&self, index: u32, belief: Producer) -> MaterializeVerdict {
        let name = if index == INIT_DEMAND_INDEX {
            INIT_NAME.to_owned()
        } else {
            segment_name(u64::from(index))
        };
        let expired = format!(
            "materializing {name} exceeded the {:.1}s producer deadline",
            self.materialize_budget.as_secs_f64()
        );
        let producer_present =
            matches!(belief, Producer::Running { .. } | Producer::Stopped { .. });
        if !producer_present {
            if let Some(refusal) = self
                .recipe
                .encoding
                .as_ref()
                .filter(|encoding| encoding.is_waiting())
                .and_then(|encoding| encoding.last_refusal())
            {
                return MaterializeVerdict::Capacity(format!(
                    "{expired} waiting for an encoder permit; no producer ran for it ({refusal})"
                ));
            }
        }
        let epoch = self.gen_epoch.load(Relaxed);
        let received = *self
            .fragment_received
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let received = received
            .filter(|(at, _)| *at == epoch)
            .map(|(_, entry)| entry);
        if index != INIT_DEMAND_INDEX && received == Some(index) {
            return MaterializeVerdict::Publication(format!(
                "{expired}: the producer delivered it, but publication did not complete"
            ));
        }
        let delivered = received.map_or_else(
            || "it delivered no fragment".to_owned(),
            |entry| {
                format!(
                    "its last delivered fragment was {}",
                    segment_name(u64::from(entry))
                )
            },
        );
        MaterializeVerdict::Producer(match belief {
            Producer::Running { positioned_at, .. } => format!(
                "{expired}: the producer started at {} did not deliver it; {delivered}",
                segment_name(u64::from(positioned_at))
            ),
            Producer::Stopped {
                positioned_at,
                reason,
                ..
            } => format!(
                "{expired}: the producer started at {} is stopped ({reason:?}); {delivered}",
                segment_name(u64::from(positioned_at))
            ),
            Producer::Absent { .. } => {
                format!("{expired}: no producer is running for it")
            }
        })
    }

    /// Ask (or keep asking) this producer to hand its permit to `successor`.
    /// `true` when this starts a new handoff rather than refreshing one.
    ///
    /// This may replace a trial's request: only the staged successor of that
    /// same incarnation can ask while the trial's upgrade holds its playback's
    /// one preparation slot, and a viewer's own change cancels that upgrade.
    pub(super) fn request_handoff(
        &self,
        incarnation: &str,
        deadline_ms: i64,
        successor: &Arc<Rendition>,
        wanted: crate::admission::TranscodeResourceEstimate,
    ) -> bool {
        let now = Instant::now();
        let mut slot = self.handoff.lock().expect("handoff lock");
        let fresh = !slot
            .as_ref()
            .is_some_and(|request| request.until > now && request.incarnation == incarnation);
        let admitted = slot
            .as_ref()
            .filter(|request| request.incarnation == incarnation)
            .map(|request| Arc::clone(&request.admitted))
            .unwrap_or_else(|| Arc::new(std::sync::atomic::AtomicBool::new(false)));
        *slot = Some(HandoffRequest {
            until: now + HANDOFF_REQUEST_TTL,
            deadline_ms,
            admitted,
            incarnation: incarnation.to_owned(),
            claimant: HandoffClaimant::Rendition(Arc::downgrade(successor)),
            wanted,
        });
        fresh
    }

    /// Ask this producer to hand its permit to its own viewer's processed
    /// upgrade trial. A request for a staged successor, or for another trial,
    /// is never replaced: one handoff at a time, and the staged one wins.
    pub(super) fn request_trial_handoff(
        &self,
        claim: &Arc<TrialClaim>,
        wanted: crate::admission::TranscodeResourceEstimate,
    ) -> bool {
        // Never replaces a live request: a staged successor's, or another
        // trial's whose claim is still open.
        if self.live_handoff().is_some() {
            return false;
        }
        let mut slot = self.handoff.lock().expect("handoff lock");
        *slot = Some(HandoffRequest {
            // A trial is not refreshed by a polling successor and has no
            // deadline of its own: the claim's liveness and the viewer's
            // runway bind it (see `live_handoff` and `bound_handoff`).
            until: Instant::now(),
            deadline_ms: i64::MAX,
            admitted: Arc::clone(&claim.admitted),
            incarnation: claim.incarnation.clone(),
            claimant: HandoffClaimant::Trial(Arc::clone(claim)),
            wanted,
        });
        true
    }

    /// Drop this trial's request, if it still owns the slot. A staged
    /// successor that took over the same incarnation keeps its handoff.
    pub(super) fn release_trial_claim(&self, claim: &Arc<TrialClaim>) {
        let released = {
            let mut slot = self.handoff.lock().expect("handoff lock");
            let owned = slot
                .as_ref()
                .is_some_and(|request| match &request.claimant {
                    HandoffClaimant::Trial(trial) => Arc::ptr_eq(trial, claim),
                    HandoffClaimant::Rendition(_) => false,
                });
            if owned {
                *slot = None;
            }
            owned
        };
        if released {
            self.kick();
        }
    }

    pub(super) fn live_handoff(&self) -> Option<HandoffRequest> {
        let mut request = self.handoff.lock().expect("handoff lock").as_ref()?.clone();
        match &request.claimant {
            HandoffClaimant::Rendition(successor) => {
                let successor = successor.upgrade()?;
                if successor.closed.load(Relaxed) || successor.failure().is_some() {
                    return None;
                }
            }
            HandoffClaimant::Trial(claim) => {
                if claim.is_closed() {
                    return None;
                }
                // Unstaged: liveness and runway (`bound_handoff`). Staged: the
                // preparation slot, which owns its own deadline and abort.
                return Some(request);
            }
        }
        let now = Instant::now();
        let remaining = request
            .deadline_ms
            .saturating_sub(crate::media_sessions::unix_ms());
        if remaining <= 0 {
            return None;
        }
        if request.admitted.load(std::sync::atomic::Ordering::Acquire) {
            // Admission completes the capacity transfer, not the staged
            // ownership. Recheck its bounded lifetime without a busy timer.
            request.until = now + Duration::from_millis(remaining.min(1_000) as u64);
        } else if request.until <= now {
            return None;
        }
        Some(request)
    }

    #[cfg(test)]
    pub(super) fn handoff_requested(&self) -> bool {
        self.live_handoff().is_some()
    }

    /// Drop a handoff request unless it names `live_incarnation`, and wake
    /// the producer so a parked viewer is served at once rather than at the
    /// request's expiry or its next GET.
    pub(super) fn release_handoff_unless(&self, live_incarnation: Option<&str>) {
        let released = {
            let mut slot = self.handoff.lock().expect("handoff lock");
            match slot.as_ref() {
                // A trial is bound by its claim, not the preparation slot: a
                // successor settling or aborting here does not end it.
                Some(request) if matches!(&request.claimant, HandoffClaimant::Trial(claim) if !claim.is_staged()) => {
                    false
                }
                Some(request) if Some(request.incarnation.as_str()) != live_incarnation => {
                    *slot = None;
                    true
                }
                _ => false,
            }
        };
        if released {
            self.kick();
        }
    }

    /// Why no generation can be placed at `entry`, if one was refused there.
    pub(super) fn unplaced_cause(&self, entry: u32) -> Option<String> {
        self.unplaced
            .lock()
            .expect("unplaced lock")
            .get(&entry)
            .cloned()
    }

    pub(super) fn failure(&self) -> Option<RenditionFailure> {
        self.failed.lock().expect("failed lock").clone()
    }

    /// Just the operator-facing sentence, for the paths that answer a typed
    /// HTTP refusal whose body is prose.
    pub(super) fn failure_cause(&self) -> Option<String> {
        self.failure().map(|failure| failure.cause)
    }

    pub(super) fn identity_path(&self) -> PathBuf {
        self.dir.path().join(IDENTITY_NAME)
    }

    /// Whether a player is waiting for the init: its request is open, or it
    /// was told to retry and the deadline it carries over has not expired.
    pub(super) fn opening_wait(&self) -> bool {
        self.demand_since
            .lock()
            .expect("demand lock")
            .get(&INIT_DEMAND_INDEX)
            .is_some_and(|clock| {
                clock.verdict.is_none() && (clock.owners > 0 || clock.retry_pending)
            })
    }

    pub(super) fn clear_demand(&self, index: u32) {
        self.demand_since
            .lock()
            .expect("demand lock")
            .remove(&index);
    }

    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "Current finite/adaptive production callers are Linux-only; preserve this portable metadata/owner interface for unsupported-platform behavior and fixtures."
        )
    )]
    pub(super) fn clear_all_demands(&self) {
        self.demand_since.lock().expect("demand lock").clear();
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(super) async fn attach_reader(&self, session_id: &str, frontier: u32) {
        let mut reader = Reader::new(frontier);
        if let Some(encoding) = self.recipe.encoding.as_ref() {
            if encoding.is_speculative() || encoding.nonpreemptive_trial {
                reader.admission_priority = crate::admission::Priority::Speculative;
            }
            reader.nonpreemptive_trial = encoding.nonpreemptive_trial;
        }
        self.readers
            .lock()
            .await
            .insert(session_id.to_string(), reader);
        *self.dormant_since.lock().expect("dormant lock") = None;
    }

    /// Detach one media reader without ending its parent playback. Family
    /// children release media demand independently; subtitle ownership belongs
    /// to the public parent and must survive a rung's retirement.
    pub(super) async fn detach_media_reader(
        &self,
        pool: &crate::waitpool::WaitPool,
        reader_id: &str,
    ) {
        {
            let mut readers = self.readers.lock().await;
            readers.remove(reader_id);
            if readers.is_empty() {
                *self.dormant_since.lock().expect("dormant lock") = Some(Instant::now());
            }
        }
        // Retire this session's parked GETs with its reader, not after them.
        // `playback_demands` ranks a blocked request against the reader that
        // asked for it, and with no reader to rank against it falls back to
        // marking the session's oldest wait foreground — so a departed
        // viewer's abandoned request outranks a present viewer's and aims the
        // producer at media nobody is watching until its deadline expires.
        pool.retire_session(&self.key, reader_id);
    }

    /// End a legacy single-rendition playback and its parent-owned captions.
    pub(super) async fn detach_reader(&self, pool: &crate::waitpool::WaitPool, session_id: &str) {
        self.detach_media_reader(pool, session_id).await;
        // Every VOD session *ending* converges here — terminal and idle reap
        // alike — so this is the one place a departing viewer's subtitle
        // window is released. Reattachment is deliberately not one of them:
        // it is not an ending, the id it reuses belongs to a viewer who is
        // still watching, and releasing fences that id for half a minute. It
        // stops its own obsolete flight by name instead, without the fence,
        // which the comment here used to claim it did through this function.
        // The readers guard is deliberately
        // dropped first: releasing waits for a real ffmpeg to settle, and
        // holding a rendition-wide lifecycle lock across that await would let
        // one leaving viewer stall every other reader of the same rendition.
        crate::subtitles::release_session_window(session_id).await;
    }

    /// Eviction windows for every attached reader (plan §2.4's reader guard).
    pub(super) async fn reader_windows(&self) -> Vec<ReaderWindow> {
        let readers = self.readers.lock().await;
        readers
            .values()
            .filter(|reader| !reader.authority_only)
            .map(|reader| reader_window(reader, self.seconds_per_segment))
            .collect()
    }
}

/// The points of a terminal cleanup's `wait` that a test can pause at
/// (TRANSCODE-DECOMPOSITION-PLAN §3.9, M8).
///
/// The cleanup holds one of these in every build, so its layout and the await
/// points of its `wait` are the same in the test and release binaries. Production installs [`NoopCleanupWaitHooks`]; the race test
/// installs a pausing implementation. A paused hook's timing is still a test
/// artefact: what this makes identical is the struct and the set of await
/// points, not scheduling.
pub(super) trait CleanupWaitHooks: Send + Sync {
    /// A waiter has registered its `Notify` interest and re-read the finished
    /// flag, and has not yet awaited the notification. A completion that lands
    /// here must still wake it.
    fn after_wait_check(&self) -> HookFuture<'_>;
}

/// What production installs: the point is already ready.
pub(super) struct NoopCleanupWaitHooks;

impl CleanupWaitHooks for NoopCleanupWaitHooks {
    fn after_wait_check(&self) -> HookFuture<'_> {
        Box::pin(HookReady)
    }
}

pub(super) struct TerminalCleanup {
    finished: AtomicBool,
    notify: Notify,
    completed_at: std::sync::OnceLock<tokio::time::Instant>,
    hooks: Box<dyn CleanupWaitHooks>,
}

impl TerminalCleanup {
    pub(super) fn new() -> Self {
        Self::with_hooks(Box::new(NoopCleanupWaitHooks))
    }

    pub(super) fn with_hooks(hooks: Box<dyn CleanupWaitHooks>) -> Self {
        Self {
            finished: AtomicBool::new(false),
            notify: Notify::new(),
            completed_at: std::sync::OnceLock::new(),
            hooks,
        }
    }

    pub(super) fn complete(&self) {
        // The late-response window starts only after reader detach, lifecycle
        // emission, and any terminal commit settlement owned by the cleanup
        // task have actually finished. Starting it at tombstone creation made
        // a slow cleanup immediately evictable.
        let _ = self.completed_at.set(tokio::time::Instant::now());
        self.finished.store(true, Release);
        self.notify.notify_waiters();
    }

    pub(super) fn is_finished(&self) -> bool {
        self.finished.load(Acquire)
    }

    pub(super) fn retention_expired(&self) -> bool {
        self.completed_at.get().is_some_and(|completed_at| {
            tokio::time::Instant::now() >= *completed_at + TERMINAL_TOMBSTONE_RETENTION
        })
    }

    pub(super) async fn wait(&self) {
        while !self.is_finished() {
            // `notify_waiters` stores no permit: it wakes only the waiters
            // registered when it runs. Register this one (Tokio counts a
            // `Notified` as registered once `notified()` returns; `enable` makes
            // that explicit) before the second state read, so a completion on
            // either side of that read, or between it and the await, is not
            // lost.
            let notified = self.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if self.is_finished() {
                return;
            }
            self.hooks.after_wait_check().await;
            notified.await;
        }
    }
}

pub(super) struct TerminalCleanupGuard(pub(super) Arc<TerminalCleanup>);

impl Drop for TerminalCleanupGuard {
    fn drop(&mut self) {
        self.0.complete();
    }
}

/// One detached ffmpeg whose Drop path still owns SIGKILL plus a confirmed
/// wait. The reaper task is intentionally independent of the request future:
/// dropping a resurrection/build cannot drop the only process owner.
pub(super) struct HeadChildOwner {
    child: Option<tokio::process::Child>,
    child_job: Option<crate::process_control::ChildJob>,
    pub(super) permit: Option<crate::vodencode::EncodeWorkerPermit>,
    /// Shared with the reaper task, which outlives the owner.
    hooks: Arc<dyn HeadChildOwnerHooks>,
}

/// The points of a [`HeadChildOwner`]'s reaper that a test can pause at
/// (TRANSCODE-DECOMPOSITION-PLAN §3.9, M8).
///
/// The owner holds one of these in every build and its detached reaper task
/// runs through a clone of it, so the owner's layout and the reaper's await
/// points are the same in the test and release binaries. Production installs
/// [`NoopHeadChildOwnerHooks`]; the test constructor installs a pausing
/// implementation. A paused hook's timing is still a test artefact: what this
/// makes identical is the struct and the set of await points, not scheduling.
pub(super) trait HeadChildOwnerHooks: Send + Sync {
    /// The child was sent SIGKILL and its reaper owns it, before the reaper
    /// waits for the exit.
    fn before_reap(&self) -> HookFuture<'_>;
}

/// What production installs: the point is already ready.
pub(super) struct NoopHeadChildOwnerHooks;

impl HeadChildOwnerHooks for NoopHeadChildOwnerHooks {
    fn before_reap(&self) -> HookFuture<'_> {
        Box::pin(HookReady)
    }
}

impl HeadChildOwner {
    pub(super) fn new(child: tokio::process::Child) -> Self {
        Self::with_hooks(child, None, Arc::new(NoopHeadChildOwnerHooks))
    }

    pub(super) fn new_job_owned(
        child: tokio::process::Child,
        child_job: crate::process_control::ChildJob,
    ) -> Self {
        Self::with_hooks(child, Some(child_job), Arc::new(NoopHeadChildOwnerHooks))
    }

    pub(super) fn with_hooks(
        child: tokio::process::Child,
        child_job: Option<crate::process_control::ChildJob>,
        hooks: Arc<dyn HeadChildOwnerHooks>,
    ) -> Self {
        Self {
            child: Some(child),
            child_job,
            permit: None,
            hooks,
        }
    }

    fn begin_reap(&mut self) -> Option<tokio::task::JoinHandle<()>> {
        let mut child = self.child.take()?;
        let child_job = self.child_job.take();
        let permit = self.permit.take();
        let _ = child.start_kill();
        let hooks = Arc::clone(&self.hooks);
        Some(tokio::spawn(async move {
            let _child_job = child_job;
            let _permit = permit;
            hooks.before_reap().await;
            let _ = child.wait().await;
        }))
    }

    pub(super) async fn terminate_and_reap(&mut self) {
        if let Some(reaper) = self.begin_reap() {
            // Cancelling this await only detaches the already-owned reaper.
            let _ = reaper.await;
        }
    }
}

impl From<tokio::process::Child> for HeadChildOwner {
    fn from(child: tokio::process::Child) -> Self {
        Self::new(child)
    }
}

impl Drop for HeadChildOwner {
    fn drop(&mut self) {
        let _ = self.begin_reap();
    }
}

#[derive(Debug)]
pub(super) enum HeadRegenerationError {
    Busy,
    Oversize,
    Failed(String),
}

impl std::fmt::Display for HeadRegenerationError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Busy => formatter.write_str("head-regeneration capacity is full"),
            Self::Oversize => write!(
                formatter,
                "head regeneration exceeded the {} byte init limit",
                HEAD_REGENERATION_MAX_BYTES
            ),
            Self::Failed(reason) => formatter.write_str(reason),
        }
    }
}

pub(super) fn deferred_terminal_commit(
    committer: Arc<dyn crate::playback_control::TerminalControlCommitter>,
    result: &mut crate::playback_control::LocalControlResult,
) -> crate::playback_control::TerminalCommitReceipt {
    // Install immutable prepared data before the outer receipt is attached.
    // Keeping that receipt out of the closure's captured result avoids the
    // outer -> closure -> prepared result -> outer Arc cycle.
    let prepared = Arc::new(StdMutex::new(Some(result.clone())));
    let inner = Arc::new(StdMutex::new(
        None::<crate::playback_control::TerminalCommitReceipt>,
    ));
    let receipt = crate::playback_control::TerminalCommitReceipt::deferred_retryable({
        let prepared = Arc::clone(&prepared);
        let inner = Arc::clone(&inner);
        move |attempt| {
            let (receipt, retry) = {
                let mut inner = inner
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(receipt) = inner.as_ref() {
                    (receipt.clone(), true)
                } else {
                    let receipt = {
                        let prepared = prepared
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        committer.start(
                            prepared
                                .as_ref()
                                .expect("deferred VOD terminal result must be installed"),
                        )
                    };
                    *inner = Some(receipt.clone());
                    (receipt, false)
                }
            };
            if let Some(expires_at_unix_ms) = receipt.expires_at_unix_ms() {
                attempt.set_expires_at_unix_ms(expires_at_unix_ms);
            }
            if retry {
                receipt.retry();
            }
            tokio::spawn(async move {
                attempt.complete_answer(receipt.wait().await);
            });
        }
    });
    result.terminal_commit = Some(receipt.clone());
    receipt
}

pub(super) fn terminal_reason(cause: Terminal) -> &'static str {
    match cause {
        Terminal::Deleted => "client_released",
        Terminal::Superseded => "superseded",
        Terminal::AdminStop => "killed",
        Terminal::Revoked => "revoked",
        Terminal::Replaced => "file_replaced",
        Terminal::AuthorityFenced => "authority_fenced",
        Terminal::ControlExpired => "control_expired",
        Terminal::StartupExpired => "startup_expired",
        Terminal::PauseExpired => "pause_expired",
    }
}

pub(super) struct ResolvedMediaReader {
    pub(super) rendition: Arc<Rendition>,
    pub(super) block_budget: Duration,
    pub(super) delivery: Arc<crate::meter::Meter>,
}

/// One private media reader owned by a public parent's incarnation. Its
/// opaque reader id is independent of the public capability, so delayed old
/// cleanup cannot remove a replacement parent's demand on shared media.
pub(super) struct ParentMediaReader {
    pub(super) versioned_family: bool,
    /// Optional startup work stays dormant until the first presented primary.
    /// Once activated, retain its demand until verified init can be advertised.
    pub(super) companion_bootstrap: bool,
    /// Only a controlled video child can release and reacquire its credit.
    pub(super) controlled: bool,
    pub(super) candidate_id: Option<plurx_core::playback::candidate::CandidateId>,
    pub(super) reader_id: String,
    pub(super) rendition: Arc<Rendition>,
    /// Autonomous admission lasts through detach; controlled cold video may
    /// release this claim. Workers retain their own claim through confirmed reap.
    pub(super) _reservation: Option<crate::vodencode::EncodePermit>,
}
/// A child media role with no Rendition incarnation: a deferred companion
/// before its promotion. It holds no reader, demand, encode credit, R,
/// compatibility permit or child process, only what installing it needs.
/// Installation builds its incarnation under its build gate, the parent's
/// lifecycle and incarnation fence, then attaches it as a ParentMediaReader.
pub(super) struct ParkedMediaReader {
    pub(super) versioned_family: bool,
    pub(super) controlled: bool,
    pub(super) candidate_id: Option<plurx_core::playback::candidate::CandidateId>,
    pub(super) rendition_key: String,
    /// The child's own create request and frozen recipe, with the create's
    /// settings, viewer demand and admission purpose.
    pub(super) request: Box<crate::transcode::SessionRequest>,
    pub(super) encoding: Arc<crate::vodencode::Encoding>,
    pub(super) settings: VodSettings,
    pub(super) viewer: Option<crate::playback_viewer_demand::PlaybackViewerDemand>,
    pub(super) admission_priority: crate::admission::Priority,
}

impl ParkedMediaReader {
    /// Requested heap capacity beyond the inline value: the key, the boxed
    /// request and its own heap, the viewer, and the Arc-held recipe. While
    /// parked no Rendition holds this recipe's charge, so its pointee is
    /// counted whole, as the session counts its media file. No `..`: adding a
    /// field forces this inventory to be reviewed.
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "The finite session record that charges a parked child is Linux-only; keep this portable projection compiled and tested on every platform."
        )
    )]
    pub(super) fn requested_heap_bytes(&self) -> Option<usize> {
        let Self {
            versioned_family: _,
            controlled: _,
            candidate_id: _,
            rendition_key,
            request,
            encoding,
            // Inline durations, counts and flags; no owned heap.
            settings: _,
            viewer,
            admission_priority: _,
        } = self;
        let mut bytes = rendition_key
            .capacity()
            .checked_add(std::mem::size_of::<crate::transcode::SessionRequest>())?
            .checked_add(request.requested_heap_bytes()?)?
            // `Encoding::requested_heap_bytes` includes its inline value.
            .checked_add(2 * std::mem::size_of::<usize>())?
            .checked_add(encoding.requested_heap_bytes()?)?;
        if let Some(viewer) = viewer {
            bytes = bytes.checked_add(viewer.requested_heap_bytes()?)?;
        }
        Some(bytes)
    }
}

impl ParentMediaReader {
    pub(super) async fn detach(self, pool: &crate::waitpool::WaitPool) {
        self.rendition
            .detach_media_reader(pool, &self.reader_id)
            .await;
        self.rendition.kick();
    }
}

/// Original reader application ownership of one adopted finite route.
#[derive(Default)]
pub(super) struct AdoptedReaderTerminal(std::sync::atomic::AtomicU8);

impl AdoptedReaderTerminal {
    pub(super) fn attach(&self) -> bool {
        self.0.compare_exchange(0, 1, AcqRel, Acquire).is_ok()
    }

    pub(super) fn finish_detach(&self) {
        let _ = self.0.compare_exchange(1, 2, AcqRel, Acquire);
    }

    #[cfg(target_os = "linux")]
    pub(super) fn attachment_not_entered(&self) -> bool {
        self.0.load(Acquire) == 0
    }

    /// Called only after the original Adopt's durable route has ended.
    #[cfg(target_os = "linux")]
    pub(super) fn finish_without_attachment(&self) -> bool {
        self.0.compare_exchange(0, 3, AcqRel, Acquire).is_ok()
    }

    #[cfg(target_os = "linux")]
    pub(super) fn ended_without_attachment(&self) -> bool {
        self.0.load(Acquire) == 3
    }

    #[cfg(any(target_os = "linux", test))]
    pub(super) fn detached(&self) -> bool {
        matches!(self.0.load(Acquire), 2 | 3)
    }
}

/// One session handle (plan §2.5): auth attribution, sliding TTL, reader
/// window, and — once it ends for good — a tombstone.
pub(super) struct Session {
    pub(super) adopted_reader: Option<Arc<AdoptedReaderTerminal>>,
    /// Cleared synchronously by the detached terminal cleanup owner before it
    /// publishes completion. The compact fields below retain exact 410/replay
    /// identity without retaining manifests, source handles, readers, or the
    /// producer graph until the next maintenance tick.
    /// Private video/audio readers share this parent's authority and cleanup.
    /// They never allocate additional public playback sessions or captions.
    pub(super) children: Vec<ParentMediaReader>,
    /// Child roles with no incarnation yet; see [`ParkedMediaReader`].
    pub(super) parked_children: Vec<ParkedMediaReader>,
    /// Attachments parked while a finite successor generation replaces the
    /// incarnation they were on.
    #[cfg(target_os = "linux")]
    pub(super) succession: Option<super::succession::SuccessionState>,
    /// The soundtrack this viewer asked for. A split copy's shared video
    /// recipe belongs to whichever viewer created it, so its master marks
    /// this session's own choice as DEFAULT.
    pub(super) requested_audio_index: Option<i64>,
    /// The create's pinned source object version
    /// (`SessionRequest::speaker_atmos_source`): speaker-sidecar eligibility
    /// only. `None` means this session has no speaker sidecar.
    pub(super) speaker_atmos_source: Option<String>,
    pub(super) vod_copy_layout: Option<crate::transcode::VodCopyLayout>,
    pub(super) encoded_projection:
        Option<Arc<super::vod_serve_encoded_split::EncodedVodProjection>>,
    /// Keeps a prepared root admitted without adding a stale private reader.
    /// A running worker retains its own clone until physical reap.
    pub(super) root_admission: Option<crate::vodencode::EncodePermit>,
    pub(super) processed_reuse_scope: Option<[u8; 32]>,
    pub(super) processed_reuse_seed: Option<ProcessedReuseSeed>,

    /// Immutable acquisition hint from this attachment's authorized create.
    /// It never changes the rendition timeline or follows control progress.
    pub(super) preferred_start_ms: Option<i64>,
    pub(super) rendition: Option<Arc<Rendition>>,
    pub(super) passive_grant: Option<Arc<passive_grant::Grant>>,
    pub(super) retained_output: Option<Arc<retained::RetainedVodArtifact>>,
    pub(super) rendition_key: String,
    /// True only for the frozen file of the original viewer start. An ordinary
    /// VOD recipe can reconstruct this file with different saved captions.
    pub(super) original_subtitle_catalog: bool,
    pub(super) file: Arc<MediaFile>,
    pub(super) playback_id: String,
    pub(super) user_name: String,
    /// The creating request's [`crate::delivery::client_label`], for the
    /// Activity row. Process-local: set once the HTTP create answers, never
    /// persisted, replicated or carried into a remote start.
    pub(super) client: Option<&'static str>,
    pub(super) item_title: String,
    pub(super) started_unix: i64,
    /// Echoed on an idempotent create replay (`request_id` recovery).
    pub(super) target_height: i64,
    /// Echoed on an idempotent create replay.
    pub(super) kind: SessionKind,
    /// The same user scope the legacy supersession sweep filters by, so one
    /// viewer's `playback_id` can never end another viewer's session.
    pub(super) supersession_user: String,
    pub(super) block_budget: Duration,
    /// Serializes authority-checked control with terminal/reap transitions for
    /// this session only. Keeping the gate on the session avoids making an
    /// unrelated rolling or VOD control wait behind node-wide Store I/O.
    pub(super) lifecycle: Arc<Mutex<()>>,
    /// Unique identity of this attachment while `lifecycle` is deliberately
    /// stable across same-id idle reap and resurrection.
    pub(super) incarnation: Arc<()>,
    pub(super) last_touch: StdMutex<Instant>,
    /// Bytes this viewer has actually been handed, over monotonic time.
    ///
    /// Per session rather than per rendition: two viewers of the same
    /// immutable rendition have two different links, and a rate that averaged
    /// them would describe neither. This is the VOD half of what
    /// `transcode::Session::delivery` already is for rolling delivery. The
    /// measurement remains useful for fleet advice and incident diagnosis,
    /// while missing or low values no longer veto prepared handoff.
    ///
    /// `Arc` because the response body outlives the registry lock: bytes are
    /// counted on the pump task, long after `segment` has returned and the
    /// `sessions` map has been unlocked.
    pub(super) delivery: Arc<crate::meter::Meter>,
    /// Owner-local sequence fence kept separate from media-object touches.
    pub(super) control: StdMutex<crate::playback_control::ControlState>,
    /// Stored, source-fenced marker boundaries projected onto this rendition's
    /// immutable plan. No request-path probing or detector runs here.
    pub(super) marker_destinations: Vec<MarkerDestination>,
    /// Latest accepted snapshot, used to correlate a session-less shipped
    /// marker beacon and to settle a seek whose transient state was coalesced.
    /// Replays never replace it or emit a second outcome.
    pub(super) control_observed_at: Option<Instant>,
    /// The peer whose remote START created this session, set once by that
    /// START (CLUSTER-FEATURE-VISIBILITY.md, "Activity roles").
    pub(super) placed_by: std::sync::OnceLock<String>,
    pub(super) last_control_snapshot: Option<crate::playback_control::PlaybackDemandSnapshot>,
    /// Exact terminal acknowledgement retained after a client `demand=end`
    /// tombstones the attachment. Other lifecycle causes never populate it.
    pub(super) control_end: Option<crate::playback_control::LocalControlResult>,
    /// Complete accepted End payload. Reusing its sequence with different
    /// observations is a conflict, not an idempotent terminal replay.
    pub(super) control_end_snapshot: Option<crate::playback_control::PlaybackDemandSnapshot>,
    /// Session-owned, idempotent reader detach. It continues if the request
    /// that committed the tombstone is cancelled and is joined by every later
    /// replay/end/maintenance path.
    pub(super) terminal_cleanup: Option<Arc<TerminalCleanup>>,
    pub(super) tombstone: Option<Terminal>,
    /// The durable incarnation this session was primed as, when it is a
    /// prepared successor. A predecessor hands its encoder permit only to the
    /// session whose incarnation its own preparation slot names.
    pub(super) prepared_incarnation: Option<String>,
    /// The finite attachment's original identity, marker and initial fence
    /// payload. Keep its provenance after all fields whose heap it charges.
    #[cfg(target_os = "linux")]
    pub(super) finite_session_slot: Option<super::client_state::ClientSlot>,
    /// Replaced only after a complete control candidate fits. In-flight
    /// marker controls keep aliases of the old slot until their payload drops.
    #[cfg(target_os = "linux")]
    pub(super) finite_control_slot: Option<super::client_state::ClientSlot>,
}

impl Session {
    /// Find preparation demand owned by this exact parent/child attachment,
    /// including families whose public root is authority-only.
    pub(super) async fn has_prepared_reader_on(
        &self,
        session_id: &str,
        rendition: &Arc<Rendition>,
    ) -> bool {
        let readers = rendition.readers.lock().await;
        let eligible = |id: &str| {
            readers.get(id).is_some_and(|reader| {
                !reader.authority_only && reader.may_request_predecessor_handoff()
            })
        };
        (self
            .rendition
            .as_ref()
            .is_some_and(|root| Arc::ptr_eq(root, rendition))
            && eligible(session_id))
            || self
                .children
                .iter()
                .any(|child| Arc::ptr_eq(&child.rendition, rendition) && eligible(&child.reader_id))
    }

    /// Change only this attachment's consumer purpose. Cached rendition
    /// identity and other viewers' admission authority remain independent.
    pub(super) async fn set_reader_admission_priority(
        &self,
        session_id: &str,
        priority: crate::admission::Priority,
    ) {
        if let Some(root) = self.rendition.as_ref() {
            if let Some(reader) = root.readers.lock().await.get_mut(session_id) {
                reader.admission_priority = priority;
            }
        }
        for child in &self.children {
            if let Some(reader) = child
                .rendition
                .readers
                .lock()
                .await
                .get_mut(&child.reader_id)
            {
                reader.admission_priority = priority;
            }
        }
    }

    /// Called only after first-prime validation of this session's durable
    /// preparation ledger. Do not change any other consumer of a cached Arc.
    pub(super) async fn set_prepared_bootstrap_reader_purpose(&self, session_id: &str) {
        if let Some(root) = self.rendition.as_ref() {
            if let Some(reader) = root.readers.lock().await.get_mut(session_id) {
                reader.nonpreemptive_trial = false;
            }
        }
        for child in &self.children {
            if let Some(reader) = child
                .rendition
                .readers
                .lock()
                .await
                .get_mut(&child.reader_id)
            {
                reader.nonpreemptive_trial = false;
            }
        }
    }

    /// An immutable retained response keeps the viewer's control identity,
    /// but has no missing bytes for this rendition's producer to generate.
    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn attachment_reader(&self, frontier: u32) -> Reader {
        let mut reader = Reader::new(frontier);
        reader.playback_id = Some(Arc::from(self.playback_id.as_str()));
        reader.authority_only =
            self.retained_output.is_some() || self.children.iter().any(|child| child.controlled);
        reader
    }

    pub(super) fn invalidate_observational_attachment(&self) {
        self.control
            .lock()
            .expect("control lock")
            .invalidate_observational_attachment();
    }
    /// Release this session's rendition from any handoff its preparation no
    /// longer backs (abort, rejection, settlement, tombstone, or a newer
    /// successor staged in its place).
    fn release_stale_handoff(&self) {
        let live = self
            .control
            .lock()
            .expect("control lock")
            .live_preparation_incarnation()
            .map(str::to_owned);
        if let Some(rendition) = self.rendition.as_ref() {
            rendition.release_handoff_unless(live.as_deref());
        }
    }

    /// Move any staged M6 successor to aborting, because this session is over.
    ///
    /// Called wherever a tombstone is written, under the same registry lock
    /// that writes it, so the slot and the session's liveness can never
    /// disagree. That is the rolling actor's shape — its `terminate` aborts
    /// the slot it is holding — and it is what lets
    /// `VodPreparationGate::may_commit_preparation` trust the slot instead of
    /// layering a second refusal on top of an untouched one.
    ///
    /// The durable row is not torn down here and is not this path's to reap:
    /// the executor's commit finds `may_commit` false and stops, and the
    /// preparation's own `deadline_ms` is the backstop for an owner that died
    /// holding a successor. What this does buy is that nothing afterwards
    /// believes the successor is still wanted.
    pub(super) fn abort_staged_preparation(&self) {
        {
            let mut control = self.control.lock().expect("control lock");
            control.invalidate_observational_attachment();
            if let Some(staged) = control.staged_incarnation_id().map(str::to_owned) {
                control.abort_preparation(&staged);
            }
        }
        self.release_stale_handoff();
    }

    pub(super) fn live_rendition(&self) -> Option<&Arc<Rendition>> {
        self.rendition.as_ref().filter(|_| self.renewable())
    }

    pub(super) fn renewable(&self) -> bool {
        self.tombstone.is_none() && self.passive_grant.as_ref().is_none_or(|grant| grant.live())
    }

    pub(super) fn owns_response_media(&self, owner: &ResponseOwner) -> bool {
        owner.media_child.as_ref().is_none_or(|target| {
            self.children.iter().any(|child| {
                child.reader_id == target.reader_id
                    && Arc::ptr_eq(&child.rendition, &target.rendition)
            })
        })
    }

    pub(super) fn encoded_split_only(&self) -> bool {
        self.vod_copy_layout
            .as_ref()
            .is_some_and(|layout| layout.encoded() && (layout.pending() || layout.split()))
    }

    pub(super) fn response_owner(&self) -> ResponseOwner {
        ResponseOwner {
            original_subtitle_catalog: self.original_subtitle_catalog,
            preferred_start_ms: self.preferred_start_ms,
            scalar_playlist: (self.children.is_empty()
                || matches!(
                    self.vod_copy_layout,
                    Some(crate::transcode::VodCopyLayout::EncodedMuxed)
                ))
                && !self.encoded_split_only(),
            encoded_split_only: self.encoded_split_only(),
            lifecycle: Arc::clone(&self.lifecycle),
            incarnation: Arc::clone(&self.incarnation),
            retained_output: self
                .retained_output
                .as_ref()
                .filter(|_| self.tombstone.is_none())
                .map(Arc::clone),
            rendition: self.rendition.as_ref().map(Arc::clone),
            media_child: None,
            rendition_key: self.rendition_key.clone(),
            file: Arc::clone(&self.file),
            tombstone: self.tombstone,
        }
    }

    /// A terminal control response remains part of the exact-owner replay
    /// contract until its commit receipt expires, even if the independent
    /// cleanup-retention window has already elapsed.
    pub(super) fn terminal_replay_expired(&self) -> bool {
        self.control_end
            .as_ref()
            .and_then(|result| result.terminal_commit.as_ref())
            .is_none_or(crate::playback_control::TerminalCommitReceipt::is_expired)
    }
}

/// This engine's half of [`crate::playback_control::PreparationGate`].
///
/// M6's preparation slot lives on `ControlState`, which both delivery engines
/// hold, precisely so it exists here — `into_request` sets `Presentation::Vod`
/// for every create, so this engine serves the sessions a staged successor is
/// actually for. What this type adds is the liveness half the slot cannot
/// answer for itself: a session that has vanished from the registry or carries
/// a tombstone takes no successor.
///
/// Holds `Arc<Shared>` and an id rather than a reference into the registry,
/// the same shape as [`VodPreparationGuard`], because `Session` lives inside
/// the `sessions` map by value and cannot be borrowed across an await. Each
/// call therefore takes the registry lock, holds it for one slot transition,
/// and releases it — never across durable I/O, which is what the executor's
/// three-phase order exists to keep true.
///
/// **The id alone is not the session.** A gate outlives a stage by however
/// long the successor takes to warm up, and in that window an idle reap can
/// remove this session — deliberately without a tombstone — and a reconnect
/// resurrect the same durable id with a fresh `ControlState`. The lifecycle
/// gate is stable across exactly that, on purpose, so it identifies nothing
/// here. So this pins `incarnation`, like every other operation in this file
/// that acts on a session it looked up earlier: without it a stale gate takes
/// the *replacement's* slot for a successor whose predecessor no longer holds
/// the pointer, leaving the store's CAS as the only thing between that and a
/// wrong commit — the second authority over one playback the executor exists
/// to prevent.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct VodPreparationGate {
    pub(super) shared: Arc<Shared>,
    pub(super) session_id: String,
    /// Weak so a held gate cannot keep a dead attachment's identity alive; a
    /// failed upgrade is simply a session that is gone.
    pub(super) incarnation: Weak<()>,
}

#[cfg_attr(not(test), allow(dead_code))]
impl VodPreparationGate {
    /// The live session this gate was made for, or `None` if it has been
    /// removed or replaced by a later incarnation.
    fn bound<'a>(&self, sessions: &'a mut HashMap<String, Session>) -> Option<&'a mut Session> {
        let mine = self.incarnation.upgrade()?;
        let session = sessions.get_mut(&self.session_id)?;
        Arc::ptr_eq(&session.incarnation, &mine).then_some(session)
    }
}

impl crate::playback_control::PreparationGate for VodPreparationGate {
    fn accepted_client_platform<'a>(
        &'a self,
        generation: String,
        owner_epoch: i64,
    ) -> crate::playback_control::ClientPlatformAnswer<'a> {
        Box::pin(async move {
            let mut sessions = self.shared.sessions.lock().await;
            let session = self.bound(&mut sessions)?;
            if session.tombstone.is_some() {
                return None;
            }
            let platform = session
                .control
                .lock()
                .ok()?
                .client_platform_for_owner(&generation, owner_epoch);
            platform
        })
    }

    fn accepted_capabilities<'a>(
        &'a self,
        generation: String,
        owner_epoch: i64,
    ) -> crate::playback_control::CapabilitiesAnswer<'a> {
        Box::pin(async move {
            let mut sessions = self.shared.sessions.lock().await;
            let session = self.bound(&mut sessions)?;
            if session.tombstone.is_some() {
                return None;
            }
            let capabilities = session
                .control
                .lock()
                .ok()?
                .accepted_capabilities_for_owner(&generation, owner_epoch)
                .cloned();
            capabilities
        })
    }

    fn staged_observation_is_current<'a>(
        &'a self,
        fence: crate::playback_control::AcceptedControlFence,
        incarnation: String,
        deadline: i64,
    ) -> crate::playback_control::StagedObservationAnswer<'a> {
        Box::pin(async move {
            let mut sessions = self.shared.sessions.lock().await;
            let session = self.bound(&mut sessions)?;
            if session.tombstone.is_some() {
                return None;
            }
            session
                .control
                .lock()
                .ok()
                .and_then(|state| state.staged_observation_token(&fence, &incarnation, deadline))
        })
    }
    fn accepted_observation<'a>(
        &'a self,
        identity: crate::playback_control::AcceptedControlIdentity,
    ) -> crate::playback_control::ObservationAnswer<'a> {
        Box::pin(async move {
            let mut sessions = self.shared.sessions.lock().await;
            let session = self.bound(&mut sessions)?;
            if session.tombstone.is_some() {
                return None;
            }
            let answer = session.control.lock().ok()?.accepted_observation(identity);
            answer
        })
    }

    fn observation_is_current<'a>(
        &'a self,
        fence: crate::playback_control::AcceptedControlFence,
    ) -> crate::playback_control::GateAnswer<'a> {
        Box::pin(async move {
            let mut sessions = self.shared.sessions.lock().await;
            let Some(session) = self.bound(&mut sessions) else {
                return false;
            };
            if session.tombstone.is_some() {
                return false;
            }
            session
                .control
                .lock()
                .map(|state| state.observation_is_current(&fence))
                .unwrap_or(false)
        })
    }
    fn stage_preparation_for_owner<'a>(
        &'a self,
        staged_incarnation_id: String,
        predecessor_incarnation_id: String,
        deadline_ms: i64,
        expected_owner_epoch: i64,
        desired_digest: Option<String>,
    ) -> crate::playback_control::GateAnswer<'a> {
        Box::pin(async move {
            let mut sessions = self.shared.sessions.lock().await;
            let Some(session) = self.bound(&mut sessions) else {
                return false;
            };
            // The liveness half, and the only place this engine asks it: a session
            // that has ended takes no successor. Past this point the slot answers
            // for itself, because `abort_staged_preparation` has already moved it
            // wherever a tombstone put it.
            if session.tombstone.is_some() {
                return false;
            }
            #[cfg(target_os = "linux")]
            if session
                .rendition
                .as_ref()
                .and_then(|rendition| rendition.finite_client_lease.as_ref())
                .is_some()
            {
                let growth = session
                    .control
                    .lock()
                    .expect("control lock")
                    .finite_stage_growth_bytes(
                        &staged_incarnation_id,
                        &predecessor_incarnation_id,
                        desired_digest.as_deref(),
                    );
                let Some(growth) = growth else { return false };
                if session.reserve_finite_control_growth(growth).is_err() {
                    return false;
                }
            }
            let staged = session
                .control
                .lock()
                .expect("control lock")
                .stage_preparation_for_owner(
                    staged_incarnation_id,
                    predecessor_incarnation_id,
                    deadline_ms,
                    expected_owner_epoch,
                    desired_digest,
                );
            if staged {
                // A successor primed before its slot was staged may already
                // have been refused with nothing to ask; let it ask now.
                let live = session
                    .control
                    .lock()
                    .expect("control lock")
                    .live_preparation_incarnation()
                    .map(str::to_owned);
                for successor in sessions.values() {
                    if successor.prepared_incarnation.is_some()
                        && successor.prepared_incarnation == live
                    {
                        if let Some(rendition) = successor.live_rendition() {
                            rendition.kick();
                        }
                    }
                }
            }
            staged
        })
    }

    fn may_commit_preparation_for_owner<'a>(
        &'a self,
        staged_incarnation_id: &'a str,
        expected_owner_epoch: i64,
    ) -> crate::playback_control::GateAnswer<'a> {
        Box::pin(async move {
            let mut sessions = self.shared.sessions.lock().await;
            let Some(session) = self.bound(&mut sessions) else {
                return false;
            };
            // Deliberately **not** a second tombstone check. The rolling actor
            // enforces liveness here by mutating the slot at termination and then
            // letting the slot answer, and layering a refusal on top of an
            // untouched slot would leave the two disagreeing indefinitely — the
            // gate saying no while `ControlState` still said the successor was
            // committable. This engine terminalizes the same way: every path that
            // writes a tombstone calls `abort_staged_preparation` under the same
            // registry lock.
            let may = session
                .control
                .lock()
                .expect("control lock")
                .may_commit_preparation_for_owner(staged_incarnation_id, expected_owner_epoch);
            may
        })
    }

    fn begin_abort_preparation_for_owner<'a>(
        &'a self,
        staged_incarnation_id: &'a str,
        expected_owner_epoch: i64,
    ) -> crate::playback_control::GateAnswer<'a> {
        Box::pin(async move {
            let mut sessions = self.shared.sessions.lock().await;
            let Some(session) = self.bound(&mut sessions) else {
                return false;
            };
            let reserved = session
                .control
                .lock()
                .expect("control lock")
                .begin_abort_preparation_for_owner(staged_incarnation_id, expected_owner_epoch);
            session.release_stale_handoff();
            reserved
        })
    }

    fn reject_preparation_commit_for_owner<'a>(
        &'a self,
        staged_incarnation_id: &'a str,
        expected_owner_epoch: i64,
    ) -> crate::playback_control::GateAnswer<'a> {
        Box::pin(async move {
            let mut sessions = self.shared.sessions.lock().await;
            let Some(session) = self.bound(&mut sessions) else {
                return false;
            };
            #[cfg(target_os = "linux")]
            if session
                .rendition
                .as_ref()
                .and_then(|rendition| rendition.finite_client_lease.as_ref())
                .is_some()
            {
                let Some(growth) = staged_incarnation_id.len().checked_mul(2) else {
                    return false;
                };
                if session.reserve_finite_control_growth(growth).is_err() {
                    return false;
                }
            }
            let rejected = session
                .control
                .lock()
                .expect("control lock")
                .reject_preparation_commit_for_owner(staged_incarnation_id, expected_owner_epoch);
            session.release_stale_handoff();
            rejected
        })
    }

    fn settle_preparation_for_owner<'a>(
        &'a self,
        staged_incarnation_id: &'a str,
        committed: bool,
        expected_owner_epoch: i64,
    ) -> crate::playback_control::GateAnswer<'a> {
        Box::pin(async move {
            let mut sessions = self.shared.sessions.lock().await;
            let Some(session) = self.bound(&mut sessions) else {
                // A settle nobody can hear is not a failure. The session is gone,
                // so its slot is gone with it, and the durable outcome the caller
                // is reporting has already been written either way.
                return false;
            };
            let settled = {
                let mut control = session.control.lock().expect("control lock");
                if !committed {
                    control.begin_abort_preparation_for_owner(
                        staged_incarnation_id,
                        expected_owner_epoch,
                    );
                }
                control.settle_preparation_for_owner(staged_incarnation_id, expected_owner_epoch)
            };
            if settled && committed {
                // The Store CAS has transferred the pointer, but predecessor
                // projection deliberately lets already admitted responses
                // drain. Retire only this exact attachment's proactive demand
                // before releasing the handoff wakes its old producer.
                if let Some(rendition) = session.rendition.as_ref() {
                    if let Some(reader) = rendition.readers.lock().await.get_mut(&self.session_id) {
                        reader.draining_after_prepared_commit = true;
                    }
                }
                for child in &session.children {
                    if let Some(reader) = child
                        .rendition
                        .readers
                        .lock()
                        .await
                        .get_mut(&child.reader_id)
                    {
                        reader.draining_after_prepared_commit = true;
                    }
                }
            }
            session.release_stale_handoff();
            settled
        })
    }
}

/// A prepared rendition plus the exact per-key build gate. The gate remains
/// held through the final reader/session registry transaction, so a dormant
/// purge cannot remove the handle between lookup and attachment. Slow build
/// ownership is cancellation-independent; if its requester disappears, the
/// detached owner finishes any child reap and drops this unused guard only at
/// the transaction boundary.
#[derive(Debug)]
pub(super) struct InitialHardwarePermit {
    pub(super) start: InitialHardwareStart,
    pub(super) permit: crate::vodencode::EncodePermit,
}

pub(super) struct InitialHardwareEntry {
    pub(super) entry: u32,
    pub(super) start: InitialHardwareStart,
    // Each Reader constructs its own marker ledger Arc and never replaces
    // it. Holding it can preserve identity, but only the table proves that
    // the original reader still owns this start.
    pub(super) reader_identity: Arc<StdMutex<MarkerPrewarmLedger>>,
}

impl InitialHardwareEntry {
    pub(super) fn reader_is_current(&self, readers: &ReaderTable) -> bool {
        readers.values().any(|reader| {
            Arc::ptr_eq(&self.reader_identity, &reader.marker_prewarm)
                && !reader.authority_only
                && !reader.draining_after_prepared_commit
                && reader.frontier == self.entry
        })
    }
}

pub(super) struct RenditionAttachment {
    pub(super) rendition: Arc<Rendition>,
    pub(super) initial_hardware: Option<InitialHardwarePermit>,
    pub(super) _build_guard: super::shared::RenditionBuildGuard,
}

pub(super) struct TerminalEvictionCandidate {
    pub(super) session_id: String,
    pub(super) lifecycle: Arc<Mutex<()>>,
    pub(super) incarnation: Arc<()>,
    pub(super) cleanup: Arc<TerminalCleanup>,
}

/// Exact, cancellation-safe marker for a VOD capability whose rendition is
/// prepared outside the short final attachment transaction. Lease loss must
/// be able to terminalize this stable capability even before it appears in
/// `sessions`; otherwise a request admitted just before the loss can attach
/// after the owner has self-fenced.
pub struct VodPreparationGuard {
    pub(super) shared: Arc<Shared>,
    pub(super) session_id: String,
}

impl Drop for VodPreparationGuard {
    fn drop(&mut self) {
        let mut preparing = self
            .shared
            .preparing_sessions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(holders) = preparing.get_mut(&self.session_id) {
            *holders = holders.saturating_sub(1);
            if *holders == 0 {
                preparing.remove(&self.session_id);
            }
        }
    }
}

#[cfg(test)]
#[derive(Clone, Copy)]
pub(super) enum TerminalRouteTestOutcome {
    Success,
    Timeout,
    Error,
}

pub(super) fn spawn_cancellation_independent<T, F>(future: F) -> tokio::sync::oneshot::Receiver<T>
where
    T: Send + 'static,
    F: std::future::Future<Output = T> + Send + 'static,
{
    let (result_tx, result_rx) = tokio::sync::oneshot::channel();
    tokio::spawn(async move {
        let result = future.await;
        let _ = result_tx.send(result);
    });
    result_rx
}

#[cfg(target_os = "linux")]
impl Session {
    /// Charge the fully constructed attachment before it replaces any prior
    /// session or reader. The inline Session and the separately cloned media
    /// metadata are included; reader and table slots have their own owners.
    pub(super) fn reserve_finite_session_state(&mut self, table_key: &str) -> Result<(), String> {
        let Some(rendition) = self.rendition.as_ref() else {
            return Ok(());
        };
        let Some(lease) = rendition.finite_client_lease.as_ref() else {
            return Ok(());
        };
        let mut bytes = std::mem::size_of::<Self>()
            .checked_add(table_key.len())
            .and_then(|value| {
                value.checked_add(
                    self.children
                        .capacity()
                        .checked_mul(std::mem::size_of::<ParentMediaReader>())?,
                )
            })
            .and_then(|value| {
                value.checked_add(
                    self.parked_children
                        .capacity()
                        .checked_mul(std::mem::size_of::<ParkedMediaReader>())?,
                )
            })
            .ok_or("finite session size overflow")?;
        // A parked child's request, recipe and viewer intent until it installs.
        for parked in &self.parked_children {
            bytes = parked
                .requested_heap_bytes()
                .and_then(|heap| bytes.checked_add(heap))
                .ok_or("finite parked child size overflow")?;
        }
        for text in [
            &self.rendition_key,
            &self.playback_id,
            &self.user_name,
            &self.item_title,
            &self.supersession_user,
        ] {
            bytes = bytes
                .checked_add(text.capacity())
                .ok_or("finite session size overflow")?;
        }
        for value in [&self.prepared_incarnation, &self.speaker_atmos_source]
            .into_iter()
            .flatten()
        {
            bytes = bytes
                .checked_add(value.capacity())
                .ok_or("finite session size overflow")?;
        }
        // Inline in Session; only its keys and refusal are separate heap.
        if let Some(state) = &self.succession {
            bytes = state
                .requested_heap_bytes()
                .and_then(|heap| bytes.checked_add(heap))
                .ok_or("finite session size overflow")?;
        }
        bytes = bytes
            .checked_add(
                self.marker_destinations
                    .capacity()
                    .checked_mul(std::mem::size_of::<MarkerDestination>())
                    .ok_or("finite marker capacity overflow")?,
            )
            .ok_or("finite session size overflow")?;
        bytes = bytes
            .checked_add(
                self.control
                    .lock()
                    .map_err(|_| "finite control lock poisoned")?
                    .requested_heap_bytes()
                    .ok_or("finite control size overflow")?,
            )
            .ok_or("finite session size overflow")?;
        bytes = bytes
            .checked_add(
                std::mem::size_of::<MediaFile>()
                    .checked_add(
                        self.file
                            .requested_heap_bytes()
                            .ok_or("finite media size overflow")?,
                    )
                    .and_then(|value| value.checked_add(2 * std::mem::size_of::<usize>()))
                    .ok_or("finite media size overflow")?,
            )
            .ok_or("finite session size overflow")?;
        let slot = super::client_state::ClientSlot(
            lease
                .reserve(bytes)
                .map_err(|error| format!("finite session capacity refused: {error}"))?,
        );
        slot.validate_actual(bytes)
            .map_err(|error| format!("finite session capacity refused: {error}"))?;
        self.finite_session_slot = Some(slot);
        Ok(())
    }

    /// Reserve a replacement state slot before a preparation or durable-ask
    /// mutation. The former slot stays alive through any marker-control alias.
    pub(super) fn reserve_finite_control_growth(&mut self, extra: usize) -> Result<(), String> {
        let Some(rendition) = self.rendition.as_ref() else {
            return Ok(());
        };
        let Some(lease) = rendition.finite_client_lease.as_ref() else {
            return Ok(());
        };
        let mut bytes = self
            .control
            .lock()
            .map_err(|_| "finite control lock poisoned")?
            .requested_heap_bytes()
            .ok_or("finite control size overflow")?;
        bytes = bytes
            .checked_add(extra)
            .ok_or("finite control size overflow")?;
        if let Some(snapshot) = &self.last_control_snapshot {
            bytes = bytes
                .checked_add(
                    snapshot
                        .requested_heap_bytes()
                        .ok_or("finite snapshot size overflow")?,
                )
                .ok_or("finite control size overflow")?;
        }
        if let Some(snapshot) = &self.control_end_snapshot {
            bytes = bytes
                .checked_add(
                    snapshot
                        .requested_heap_bytes()
                        .ok_or("finite snapshot size overflow")?,
                )
                .ok_or("finite control size overflow")?;
        }
        if let Some(result) = &self.control_end {
            bytes = bytes
                .checked_add(
                    result
                        .requested_vod_heap_bytes()
                        .ok_or("finite terminal size overflow")?,
                )
                .ok_or("finite control size overflow")?;
        }
        let slot = super::client_state::ClientSlot(
            lease
                .reserve(bytes)
                .map_err(|error| format!("finite control capacity refused: {error}"))?,
        );
        slot.validate_actual(bytes)
            .map_err(|error| format!("finite control capacity refused: {error}"))?;
        self.finite_control_slot = Some(slot);
        Ok(())
    }
}
