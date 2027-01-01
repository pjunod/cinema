//! Frozen encoded-VOD recipes and per-generation foreground capacity.

#[cfg(target_os = "linux")]
#[path = "dv_runtime.rs"]
pub mod dv_runtime;

#[cfg(any(target_os = "linux", test))]
#[path = "dv_report_lifetime.rs"]
pub(crate) mod dv_report_lifetime;

#[cfg(any(test, not(unix)))]
use plurx_core::transcode::audio_packets::source_audio_packet_evidence;
use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use plurx_core::domain::MediaFile;
use plurx_core::segplan::SourceIdentity;
use plurx_core::transcode::{
    vod_pipe_args_with_source_clock, Pacing, ResolvedTranscode, TranscodeExecution,
    TranscodeOptions, VodFrameGrid,
};
use sha2::{Digest, Sha256};

#[cfg(any(target_os = "linux", test))]
pub(crate) mod dv_failed_episode {
    use plurx_core::transcode::dv_processing::{DvDestination, DvDigest};
    use sha2::{Digest, Sha256};
    fn ledger() -> &'static std::sync::Mutex<std::collections::VecDeque<DvDigest>> {
        static LEDGER: std::sync::OnceLock<std::sync::Mutex<std::collections::VecDeque<DvDigest>>> =
            std::sync::OnceLock::new();
        LEDGER.get_or_init(|| std::sync::Mutex::new(std::collections::VecDeque::new()))
    }
    pub(crate) fn key(
        playback: &str,
        source: &str,
        backend: &DvDigest,
        settings: i64,
        destination: DvDestination,
    ) -> DvDigest {
        let bytes = serde_json::to_vec(&(
            "plurx.dv.failed-playback-episode.v1",
            playback,
            source,
            backend,
            settings,
            destination,
        ))
        .expect("DV episode identity");
        DvDigest::new(hex::encode(Sha256::digest(bytes))).expect("DV episode digest")
    }
    pub(crate) fn failed(key: &DvDigest) -> bool {
        ledger().lock().expect("DV failed episodes").contains(key)
    }
    pub(crate) fn refuse(key: &DvDigest) {
        let mut ledger = ledger().lock().expect("DV failed episodes");
        if !ledger.contains(key) {
            if ledger.len() == 128 {
                ledger.pop_front();
            }
            ledger.push_back(key.clone());
        }
    }
    #[cfg(test)]
    mod tests {
        use super::*;
        #[test]
        fn failed_later_window_excludes_fresh_create_without_predecessor_fields() {
            let backend = DvDigest::new("12".repeat(32)).expect("valid focused control");
            let first = key(
                "failure-after-first-window",
                "source-a",
                &backend,
                41,
                DvDestination::Hdr10,
            );
            assert!(
                !failed(&first),
                "the initial completed window can select processing"
            );
            refuse(&first);
            let fresh = key(
                "failure-after-first-window",
                "source-a",
                &backend,
                41,
                DvDestination::Hdr10,
            );
            assert!(
                failed(&fresh),
                "fresh creation must use the ordinary route after later refusal"
            );
            for changed in [
                key(
                    "new-playback",
                    "source-a",
                    &backend,
                    41,
                    DvDestination::Hdr10,
                ),
                key(
                    "failure-after-first-window",
                    "source-b",
                    &backend,
                    41,
                    DvDestination::Hdr10,
                ),
                key(
                    "failure-after-first-window",
                    "source-a",
                    &backend,
                    42,
                    DvDestination::Hdr10,
                ),
                key(
                    "failure-after-first-window",
                    "source-a",
                    &backend,
                    41,
                    DvDestination::Profile81,
                ),
                key(
                    "failure-after-first-window",
                    "source-a",
                    &DvDigest::new("34".repeat(32)).expect("valid focused control"),
                    41,
                    DvDestination::Hdr10,
                ),
            ] {
                assert!(!failed(&changed));
            }
        }
    }
}

#[cfg(test)]
use crate::seam_hooks::AsyncPause;
use crate::seam_hooks::{HookFuture, HookReady};

use crate::admission::{
    Admissions, HwSlot, LiveWait, PoolSnapshot, Priority, SwPermit, TranscodeResourceEstimate,
    Workload,
};

/// Freeze the encoder allowance without reducing whole-pipeline accounting.
pub(crate) fn frozen_software_threads(work: &Workload<'_>, budget: usize) -> u32 {
    work.software_threads().min(budget).max(1) as u32
}

/// The CPU threads a frozen encoder needs from the software budget before
/// any admission can succeed, whatever else the pool holds.
pub(crate) fn frozen_admission_floor(
    resources: &TranscodeResourceEstimate,
    software_threads: Option<u32>,
) -> usize {
    if resources.hardware_slot {
        // Hardware output ignores the software encoder cap. Its CPU decode
        // and filter estimate remains the operative policy floor.
        resources.cpu_threads
    } else {
        resources
            .cpu_threads
            .min(software_threads.map_or(resources.cpu_threads, |threads| threads as usize))
    }
}

/// Why a frozen plan got no permit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrozenRefusal {
    /// The plan alone needs more threads than the whole software budget; no
    /// release anywhere can admit it.
    OverBudget,
    /// The plan needs a GPU slot and this node's limit allows none.
    NoGpuAllowed,
    /// The caller's deadline passed, or its viewer's incumbent has not handed
    /// over yet. The pool itself refused nothing.
    NotReady,
    Pool(crate::admission::BundleRefusal),
}

impl FrozenRefusal {
    /// Whether no released permit on this node can ever answer it.
    #[cfg(any(target_os = "linux", test, feature = "test-support"))]
    pub fn never_fits(self) -> bool {
        matches!(self, Self::OverBudget | Self::NoGpuAllowed)
    }

    /// The reason one Dolby Vision graph did not start here: what it needs,
    /// which resource is short, and whether a saved limit is what binds it.
    #[cfg(any(target_os = "linux", test, feature = "test-support"))]
    pub(crate) fn processed_message(
        self,
        resources: &TranscodeResourceEstimate,
        renderer_threads: usize,
        limits: crate::transcode::CapacityLimits,
    ) -> String {
        use crate::admission::RefusalCause;
        let needs = format!(
            "DV processing needs a GPU slot and {} CPU threads ({renderer_threads} renderer, {} encoder)",
            resources.cpu_threads,
            resources.cpu_threads.saturating_sub(renderer_threads)
        );
        let saved = |names: &[(bool, &str)]| {
            names
                .iter()
                .filter(|(applies, _)| *applies)
                .map(|(_, name)| format!("; the {name} limit is a saved setting"))
                .collect::<String>()
        };
        match self {
            Self::OverBudget => format!(
                "{needs} and this server's software encoder budget is {}{}",
                limits.software,
                saved(&[(limits.software_saved, "CPU")])
            ),
            Self::NoGpuAllowed => format!(
                "{needs} and this server's hardware transcode limit is 0{}",
                saved(&[(limits.hardware_saved, "GPU session")])
            ),
            Self::NotReady => format!("{needs}; no capacity was handed over in time"),
            Self::Pool(refusal) => {
                let (hardware, software) = match refusal.cause {
                    RefusalCause::Capacity { hardware, software } => (hardware, software),
                    _ => (false, false),
                };
                format!(
                    "{needs}; {refusal}{}",
                    saved(&[
                        (hardware && limits.hardware_saved, "GPU session"),
                        (software && limits.software_saved, "CPU"),
                    ])
                )
            }
        }
    }
}

/// Current policy must still allow the frozen encoder. The shared admission
/// pool owns the conservative pipeline claim and its isolated oversize rule.
pub(crate) fn try_admit_frozen_bundle(
    admissions: &Admissions,
    hardware_limit: usize,
    software_budget: usize,
    resources: &TranscodeResourceEstimate,
    software_threads: Option<u32>,
    priority: Priority,
    claim: Option<u64>,
) -> Result<crate::admission::TranscodePermit, FrozenRefusal> {
    if frozen_admission_floor(resources, software_threads) > software_budget {
        return Err(FrozenRefusal::OverBudget);
    }
    admissions
        .admit_bundle_claiming(hardware_limit, software_budget, resources, priority, claim)
        .map_err(FrozenRefusal::Pool)
}

/// What a processed upgrade trial learned at, and brings to, its admission.
///
/// Scoped around one trial by the upgrade (task-local, the way source custody
/// carries its foreground request): the trial records the exact bundle it was
/// refused for, and a retried trial brings its own viewer's incumbent permit
/// claim (`crate::vodserve::IncumbentPermitClaim`) to admit with.
#[derive(Default)]
pub struct ProcessedTrialAdmission {
    // Written only by `with_claim` and read only by `claim`; both share this gate.
    #[cfg(any(target_os = "linux", test, feature = "test-support"))]
    _claim: std::sync::Mutex<Option<Arc<crate::vodserve::TrialClaim>>>,
    needed: std::sync::Mutex<Option<TranscodeResourceEstimate>>,
    never_fits: std::sync::atomic::AtomicBool,
}

tokio::task_local! {
    pub static PROCESSED_TRIAL_ADMISSION: Arc<ProcessedTrialAdmission>;
}

impl ProcessedTrialAdmission {
    #[cfg(any(target_os = "linux", test, feature = "test-support"))]
    pub fn with_claim(claim: Arc<crate::vodserve::TrialClaim>) -> Self {
        Self {
            _claim: std::sync::Mutex::new(Some(claim)),
            ..Self::default()
        }
    }

    /// The bundle a capacity refusal asked for, if the trial reached admission.
    pub fn needed(&self) -> Option<TranscodeResourceEstimate> {
        *self.needed.lock().expect("trial admission")
    }

    /// Whether the bundle is larger than this node's whole software budget,
    /// or needs a GPU slot on a node allowed none. These carry the same
    /// capacity code as a held permit, because a peer may still take either;
    /// but no released permit can ever answer them.
    pub fn never_fits(&self) -> bool {
        self.never_fits.load(std::sync::atomic::Ordering::Relaxed)
    }

    #[cfg(any(target_os = "linux", test, feature = "test-support"))]
    fn record_needed(&self, resources: TranscodeResourceEstimate) {
        *self.needed.lock().expect("trial admission") = Some(resources);
    }

    #[cfg(any(target_os = "linux", test, feature = "test-support"))]
    fn claim(&self) -> Option<Arc<crate::vodserve::TrialClaim>> {
        self._claim.lock().expect("trial admission").clone()
    }
}

/// Admit one processed trial's frozen bundle.
///
/// With a claim whose incumbent has yielded, the trial takes its bundle with
/// that reservation in one attempt and registers no pool waiter: it is owed
/// exactly the capacity its own viewer gave back, and a waiter would make
/// other viewers' stopped encoders yield to it. Otherwise it is the ordinary
/// [`admit_frozen_preparation`], and a capacity refusal records what it asked
/// for so the upgrade can claim it.
///
/// Unlike a voluntary Auto probe (`Encoding::nonpreemptive_trial`, which may
/// not borrow the incumbent's resources), a processed upgrade's claim is taken
/// only while the incumbent's published runway covers a failed hand-back, so
/// its viewer never waits on the trial: the incumbent is parked, not starved.
#[cfg(any(target_os = "linux", test, feature = "test-support"))]
pub async fn admit_processed_trial(
    admissions: &Admissions,
    hardware_limit: usize,
    software_budget: usize,
    resources: &TranscodeResourceEstimate,
    deadline: Instant,
) -> Result<crate::admission::TranscodePermit, FrozenRefusal> {
    let scoped = PROCESSED_TRIAL_ADMISSION.try_with(Arc::clone).ok();
    let claim = scoped.as_ref().and_then(|scope| scope.claim());
    let claimed = claim.as_ref().is_some_and(|claim| !claim.is_closed());
    let result = match claim.as_ref().filter(|claim| !claim.is_closed()) {
        // No release raises a limit of zero, so this is as final as a bundle
        // over the whole budget.
        _ if resources.hardware_slot && hardware_limit == 0 => Err(FrozenRefusal::NoGpuAllowed),
        Some(claim) => match claim.token() {
            Some(token) => try_admit_frozen_bundle(
                admissions,
                hardware_limit,
                software_budget,
                resources,
                Some(1),
                Priority::Live,
                Some(token),
            )
            .inspect(|_| claim.mark_admitted()),
            None => Err(FrozenRefusal::NotReady),
        },
        None => {
            admit_frozen_preparation(
                admissions,
                hardware_limit,
                software_budget,
                resources,
                Some(1),
                deadline,
            )
            .await
        }
    };
    let never_fits = result.as_ref().is_err_and(|refusal| refusal.never_fits());
    if let Some(scope) = scoped.as_ref().filter(|_| never_fits) {
        scope
            .never_fits
            .store(true, std::sync::atomic::Ordering::Relaxed);
    }
    // Only the immediate foreground refusal names an incumbent that could
    // yield. A deadline spent waiting for background work to yield is not
    // this viewer's incumbent's doing, and a claim for it would end that
    // incumbent for nothing.
    if !claimed && result.is_err() && !never_fits && !admissions.background_is_active() {
        if let Some(scope) = scoped.as_ref() {
            scope.record_needed(*resources);
        }
    }
    result
}

/// A first processed window is foreground preparation. Register its demand
/// before waiting so background producers actually yield their owned permits.
/// Never discount a still-running producer or extend the caller's deadline.
///
/// Waiting is only for capacity that was asked to yield: while background
/// work owns a permit, it is told to and the wait is for its release. When
/// nothing background holds capacity, what blocks is foreground work that
/// yields to nobody, and the answer is the immediate refusal it always was,
/// so the ordinary start this preparation would enhance keeps its budget.
#[cfg(any(target_os = "linux", test, feature = "test-support"))]
pub async fn admit_frozen_preparation(
    admissions: &Admissions,
    hardware_limit: usize,
    software_budget: usize,
    resources: &TranscodeResourceEstimate,
    software_threads: Option<u32>,
    deadline: Instant,
) -> Result<crate::admission::TranscodePermit, FrozenRefusal> {
    if Instant::now() >= deadline {
        return Err(FrozenRefusal::NotReady);
    }
    let mut waiting =
        admissions.queue_for_slot(crate::admission::demand_purpose::VOD_PROCESSED_WINDOW);
    let mut last = FrozenRefusal::NotReady;
    loop {
        if Instant::now() >= deadline {
            return Err(last);
        }
        match try_admit_frozen_bundle(
            admissions,
            hardware_limit,
            software_budget,
            resources,
            software_threads,
            Priority::Live,
            None,
        ) {
            Ok(permit) if Instant::now() < deadline => return Ok(permit),
            Ok(_) => return Err(FrozenRefusal::NotReady),
            Err(FrozenRefusal::OverBudget) => return Err(FrozenRefusal::OverBudget),
            Err(refusal) if Instant::now() >= deadline || !admissions.background_is_active() => {
                return Err(refusal)
            }
            Err(refusal) => {
                last = refusal;
                waiting.mark_capacity_blocked();
                tokio::time::sleep_until(
                    deadline
                        .min(Instant::now() + crate::transcode::ADMISSION_POLL)
                        .into(),
                )
                .await;
            }
        }
    }
}

/// Receipt shared with the exact predecessor handoff that reserved capacity.
#[derive(Clone)]
pub(crate) struct HandoffClaim {
    token: u64,
    admitted: Arc<std::sync::atomic::AtomicBool>,
}

#[cfg(test)]
#[test]
fn source_audio_copy_requires_contiguous_full_packets_on_the_held_clock() {
    let hash = format!("SHA256:{}", "12".repeat(32));
    let packet = |pts, duration| {
        serde_json::json!({
            "stream_index": 2, "pts": pts, "dts": pts,
            "duration": duration, "data_hash": hash, "size": "384", "flags": "K__",
        })
    };
    let evidence = |packets| {
        serde_json::to_vec(&serde_json::json!({"packets": packets})).expect("packet census fixture")
    };
    let valid = evidence(vec![packet(4_800, 1_536), packet(6_336, 1_536)]);
    assert_eq!(
        source_audio_packet_evidence(&valid, 2, "1/48000", 100_000, 1_536, 48000)
            .expect("exact clock")
            .packets,
        vec![([0x12; 32], 384); 2],
    );
    let cd = evidence(vec![packet(0, 1024), packet(1024, 1024)]);
    assert!(source_audio_packet_evidence(&cd, 2, "1/44100", 0, 1024, 44100).is_some());
    assert!(source_audio_packet_evidence(&cd, 2, "1/44100", 0, 1024, 48000).is_none());
    for (skip, padding) in [(1024, 0), (0, 208)] {
        let mut edited = packet(0, 1024);
        edited["side_data_list"] = serde_json::json!([{
            "side_data_type":"Skip Samples", "skip_samples":skip, "discard_padding":padding
        }]);
        assert!(source_audio_packet_evidence(
            &evidence(vec![edited]),
            2,
            "1/44100",
            0,
            1024,
            44100
        )
        .is_none());
    }
    let quantized = evidence(vec![packet(0, 21), packet(21, 21), packet(43, 21)]);
    assert_eq!(
        source_audio_packet_evidence(&quantized, 2, "1/1000", 0, 1024, 48000)
            .expect("coarse container clock")
            .clock_tolerance,
        48,
    );
    for invalid in [
        evidence(vec![packet(4_800, 1_536), packet(6_337, 1_536)]),
        evidence(vec![packet(4_800, 1_536), packet(6_336, 1_024)]),
        evidence(vec![packet(4_799, 1_536)]),
    ] {
        assert!(
            source_audio_packet_evidence(&invalid, 2, "1/48000", 100_000, 1_536, 48000).is_none()
        );
    }
}

/// Whether an encoding writes its source's HDR10+ metadata into its pictures.
///
/// No FFmpeg encoder wrapper forwards ST 2094-40 frame side data, so without
/// this every re-encode of an HDR10+ title delivered plain HDR10. It applies
/// where the encoded pictures are the source's PQ pictures, re-encoded: the
/// HDR10 passthrough grade of a source the scan found HDR10+. A tone
/// map, a Dolby Vision graph or an SDR grade changes the picture the metadata
/// describes, so those carry none; a soundtrack-only producer has no video.
/// HEVC sources carry it in SEI and AV1 sources in metadata OBUs; both are
/// read (`plurx_core::transcode::vod_hdr10plus::Hdr10PlusCodec`).
pub(crate) fn carries_hdr10plus(
    file: &MediaFile,
    options: &TranscodeOptions,
    dv_processing: &plurx_core::transcode::dv_processing::DvSelection,
    soundtrack_only: bool,
) -> bool {
    !soundtrack_only
        && !matches!(
            dv_processing,
            plurx_core::transcode::dv_processing::DvSelection::Selected(_)
        )
        && options.pipeline == plurx_core::transcode::Pipeline::Hdr10Passthrough
        && plurx_core::playback::is_hdr10plus(file)
        && plurx_core::transcode::vod_hdr10plus::Hdr10PlusCodec::from_scan(
            file.video_codec.as_deref(),
        )
        .is_some()
}

/// Whether an encoding may write HDR10+ generated from its Dolby Vision
/// title's scan (E-3EDECE2CA6 AC-4..AC-6): the HDR10 passthrough grade of
/// the base layer (Profile 7, or 8 with compatibility 1 or 6), for a display
/// whose peak is unknown, of a title checked to carry no HDR10+ of its own
/// (that one is carried instead, [`carries_hdr10plus`]; one not yet checked
/// waits). A known peak keeps the
/// delivery it has (AC-6). Whether a scan exists is the caller's read.
pub(crate) fn generates_hdr10plus(
    file: &MediaFile,
    options: &TranscodeOptions,
    dv_processing: &plurx_core::transcode::dv_processing::DvSelection,
    soundtrack_only: bool,
    display_peak_known: bool,
) -> bool {
    !soundtrack_only
        && !display_peak_known
        && !matches!(
            dv_processing,
            plurx_core::transcode::dv_processing::DvSelection::Selected(_)
        )
        && options.pipeline == plurx_core::transcode::Pipeline::Hdr10Passthrough
        && matches!(file.dolby_vision.profile, Some(7 | 8))
        && matches!(file.dolby_vision.bl_compat_id, Some(1 | 6))
        && plurx_core::playback::checked_without_own_hdr10plus(file)
        && file.video_codec.as_deref() == Some("hevc")
}

#[cfg(unix)]
pub(crate) struct PreparedTrueHdPlayback {
    pub(crate) reader: Arc<crate::copy_analysis::truehd_artifact::ReadyTrueHdReader>,
    pub(crate) witness: String,
    pub(crate) plan: Arc<plurx_core::segplan::SegmentPlan>,
}

/// Resolved once before attachment. A restart cannot silently change encoder,
/// grade, cadence, rate control, tracks, or burn pixels under an immutable URI.
pub struct Encoding {
    /// The original planning metadata owner follows every immutable Encoding
    /// alias. Last-alias Drop only signals core; known journal closure is the
    /// sole authority to release its separate M reservation.
    #[cfg(target_os = "linux")]
    pub planning_metadata:
        Option<plurx_core::adaptive_resources::runtime::planning_probe::FixedProbeMetadataLease>,
    /// Advisory placement identity of this original ordinary finite ask.
    #[cfg(target_os = "linux")]
    pub(crate) placement_request_digest: Option<[u8; 32]>,
    pub source_object_version: String,
    pub source_clock: plurx_core::transcode::VodSourceClock,
    pub plan: ResolvedTranscode,
    /// Worker-selected processing decision frozen with this rendition. A saved
    /// switch or catalog DV label cannot create a selected backend plan.
    pub dv_processing: plurx_core::transcode::dv_processing::DvSelection,
    #[cfg(target_os = "linux")]
    pub(crate) dv_runtime: Option<Arc<dv_runtime::RuntimeRecipe>>,
    /// A soundtrack producer owns its AAC recipe independently of video.
    pub shared_audio: Option<plurx_core::transcode::VodSharedAudioRecipe>,
    #[cfg(unix)]
    pub(crate) prepared_truehd: Option<Arc<PreparedTrueHdPlayback>>,
    pub resources: TranscodeResourceEstimate,
    pub options: TranscodeOptions,
    pub grid: VodFrameGrid,
    /// Saved operator choice, frozen for this rendition and hashed into identity.
    pub reorder_frames: bool,
    /// Write the source's HDR10+ (ST 2094-40) messages into the encoded
    /// pictures ([`carries_hdr10plus`]), counting them here for Playback
    /// info. Hashed into identity when set.
    pub hdr10plus: Option<Arc<crate::vodgen::Hdr10PlusReport>>,
    /// The title scan whose per-shot HDR10+ this encoding writes, when the
    /// metadata is generated rather than carried ([`generates_hdr10plus`]).
    /// Its version and digest are hashed into identity, so a re-scan is a
    /// new rendition and a session keeps the scan it started with.
    pub hdr10plus_generated:
        Option<Arc<plurx_core::store::hdr10plus_generated::Hdr10PlusGeneration>>,
    pub subtitle: Option<Arc<std::fs::File>>,
    pub subtitle_digest: Option<String>,
    pub ffmpeg_build: String,
    pub executable: crate::ffmpeg::EncodedExecutable,
    pub engine: crate::ffmpeg::EncodedEngine,
    pub admissions: Admissions,
    pub store: Arc<dyn plurx_core::store::Store>,
    /// True only while this rendition belongs to an uncommitted prepared
    /// successor. Admission reads it at each producer start so a committed VOD
    /// session becomes ordinary foreground work without rebuilding its recipe.
    pub speculative: std::sync::atomic::AtomicBool,
    /// Voluntary Auto probes cannot borrow the incumbent's resources.
    pub nonpreemptive_trial: bool,
    pub candidate_recipe: Option<[u8; 32]>,
    pub(crate) production_proofs: Arc<CandidateProductionProofs>,
    pub(crate) active_production: Mutex<ActiveProductionWindow>,

    pub queued: Mutex<Option<LiveWait>>,
    pub policy_retry: std::sync::atomic::AtomicBool,
    /// Set while a refused prepared successor has asked its own viewer's
    /// predecessor to give back an encoder permit. A speculative rendition
    /// registers no pool waiter, so without this its driver would not retry
    /// until the next GET arrived — after the permit it asked for had been
    /// released, and possibly after the client's request budget had expired.
    pub handoff_wait: std::sync::atomic::AtomicBool,
    /// Why the most recent admission attempt was refused, for attribution.
    pub(crate) last_refusal: Mutex<Option<PermitRefusal>>,
    /// The pool reservation a yielding predecessor made for this successor.
    /// Only this rendition's admission can claim it.
    pub(crate) handoff_claim: Mutex<Option<HandoffClaim>>,
    /// The admission point a race test can pause at; production installs
    /// [`NoopEncodingHooks`] (TRANSCODE-DECOMPOSITION-PLAN §3.9, M8).
    pub(crate) hooks: Box<dyn EncodingHooks>,
}

impl Encoding {
    /// Requested dynamic heap capacity retained by this immutable recipe.
    /// Mutable admission maps, production windows, and shared service pools
    /// are owned separately and are not covered by this metadata estimate.
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "Current finite/adaptive consumers are Linux-only; preserve this requested-capacity projection and portable metadata API for other platform callers."
        )
    )]
    pub(crate) fn requested_heap_bytes(&self) -> Option<usize> {
        // The fixed finite software profile has no runtime DV shader state.
        // Such state has independently growing ownership and is not counted
        // by the selected metadata lease.
        #[cfg(target_os = "linux")]
        if self.dv_runtime.is_some() {
            return None;
        }

        let mut bytes = std::mem::size_of::<Self>()
            .checked_add(self.source_object_version.capacity())?
            .checked_add(self.plan.requested_heap_bytes()?)?
            .checked_add(self.dv_processing.requested_heap_bytes()?)?
            .checked_add(self.options.requested_heap_bytes()?)?
            .checked_add(self.subtitle_digest.as_ref().map_or(0, String::capacity))?
            .checked_add(self.ffmpeg_build.capacity())?
            .checked_add(self.executable.requested_heap_bytes()?)?
            .checked_add(self.engine.requested_heap_bytes()?)?;
        if let Some(audio) = &self.shared_audio {
            bytes = bytes.checked_add(audio.requested_heap_bytes())?;
        }
        Some(bytes)
    }
}

/// Recent exact-recipe observations on this worker; this never grants a permit.
#[derive(Debug, Default)]
pub(crate) struct CandidateProductionProofs {
    rows: Mutex<HashMap<[u8; 32], ActiveProductionEvidence>>,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct ActiveProductionEvidence {
    pub milli_realtime: u32,
    pub active_ms: u32,
    pub completed_segments: u32,
    pub observed_at: Instant,
}

impl CandidateProductionProofs {
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn record_for_test(&self, recipe: [u8; 32], proof: ActiveProductionEvidence) {
        self.record(recipe, proof);
    }

    pub(crate) fn get(&self, recipe: [u8; 32]) -> Option<ActiveProductionEvidence> {
        let now = Instant::now();
        let mut rows = self.rows.lock().expect("candidate production proofs");
        rows.retain(|_, proof| {
            now.saturating_duration_since(proof.observed_at) <= Duration::from_secs(15)
        });
        rows.get(&recipe).copied()
    }

    fn remove(&self, recipe: Option<[u8; 32]>) {
        if let Some(recipe) = recipe {
            self.rows
                .lock()
                .expect("candidate production proofs")
                .remove(&recipe);
        }
    }

    fn record(&self, recipe: [u8; 32], proof: ActiveProductionEvidence) {
        let mut rows = self.rows.lock().expect("candidate production proofs");
        rows.retain(|_, value| {
            proof
                .observed_at
                .saturating_duration_since(value.observed_at)
                <= Duration::from_secs(15)
        });
        if rows.len() >= 256 && !rows.contains_key(&recipe) {
            if let Some(oldest) = rows
                .iter()
                .min_by_key(|(_, value)| value.observed_at)
                .map(|(key, _)| *key)
            {
                rows.remove(&oldest);
            }
        }
        rows.insert(recipe, proof);
    }
}

/// Points from one continuous unpaced producer interval. The first completed
/// video fragment establishes a baseline, excluding startup. Holds and retries
/// discard the interval rather than treating idle time as spare capacity.
#[derive(Debug, Default)]
pub(crate) struct ActiveProductionWindow {
    generation: u64,
    active: bool,
    /// One uninterrupted parent-held entitlement across bounded DV helpers.
    /// Weak ownership cannot keep cached capacity alive.
    #[cfg(any(target_os = "linux", test))]
    processed_reservation: std::sync::Weak<EncodeReservation>,
    points: VecDeque<(Instant, u32, i64)>,
    evidence: Option<ActiveProductionEvidence>,
    /// Instrumentation-only, dimensioned useful-output observations. Existing
    /// recipe proof and admission policy do not consume these diagnostics.
    service: plurx_core::resource_observation::ServiceWindow,
    service_entry: Option<u32>,
}

impl ActiveProductionWindow {
    #[cfg(any(target_os = "linux", test))]
    fn begin_processed_window(
        &mut self,
        generation: u64,
        entry: u32,
        permit: &EncodePermit,
    ) -> bool {
        let reservation = Arc::downgrade(&permit._reservation);
        let contiguous = self.active
            && self.processed_reservation.ptr_eq(&reservation)
            && self.points.back().is_some_and(|(at, previous, _)| {
                previous.checked_add(1) == Some(entry) && at.elapsed() <= Duration::from_secs(15)
            });
        if contiguous {
            // Keep the generation fence current without erasing measured
            // elapsed time between consecutive, physically reaped helpers.
            self.generation = generation;
        } else {
            *self = Self {
                generation,
                active: true,
                processed_reservation: reservation,
                ..Self::default()
            };
        }
        contiguous
    }

    fn observe_service_phase(
        &mut self,
        at: Instant,
        generation: u64,
        phase: plurx_core::resource_observation::WorkPhase,
    ) {
        use plurx_core::process::observation::{Metric, UnknownReason};
        use plurx_core::resource_observation::{ServiceUnit, WorkSample};
        let completed = self
            .service
            .snapshot_with_sample(at)
            .filter(|(event, _)| event.generation == generation)
            .map_or(0, |(event, _)| event.completed);
        self.service.observe(WorkSample {
            generation,
            phase,
            unit: ServiceUnit::MediaMilliseconds,
            completed,
            deadline_slack_ms: Metric::Unknown(UnknownReason::InsufficientEvidence),
            queued_bytes: Metric::Unknown(UnknownReason::InsufficientEvidence),
            at,
        });
    }

    fn reset_with_service_phase(
        &mut self,
        at: Instant,
        generation: u64,
        active: bool,
        phase: plurx_core::resource_observation::WorkPhase,
    ) {
        // Reset the recipe-proof interval, retaining the accepted diagnostic
        // history until the actual phase event is observed. This preserves
        // the same-generation frontier and does not freshen repeated phases
        // which the service cadence correctly refuses to accept again.
        self.reset_retaining_service(generation, active);
        self.observe_service_phase(at, generation, phase);
    }

    fn reset_retaining_service(&mut self, generation: u64, active: bool) {
        let service = std::mem::take(&mut self.service);
        let service_entry = (self.generation == generation)
            .then_some(self.service_entry)
            .flatten();
        *self = Self {
            generation,
            active,
            service,
            service_entry,
            ..Self::default()
        };
    }

    fn observe_service(&mut self, now: Instant, generation: u64, entry: u32, end_ms: i64) {
        if !self.active || self.generation != generation {
            return;
        }
        if self
            .service_entry
            .is_some_and(|previous| previous.checked_add(1) != Some(entry))
        {
            self.service = Default::default();
        }
        self.service_entry = Some(entry);
        let Ok(completed) = u64::try_from(end_ms) else {
            self.service = Default::default();
            self.service_entry = None;
            return;
        };
        {
            use plurx_core::process::observation::{Metric, UnknownReason};
            use plurx_core::resource_observation::{ServiceUnit, WorkPhase, WorkSample};
            if let Some(observation) = self.service.observe(WorkSample {
                generation,
                phase: WorkPhase::Producing,
                unit: ServiceUnit::MediaMilliseconds,
                completed,
                deadline_slack_ms: Metric::Unknown(UnknownReason::InsufficientEvidence),
                queued_bytes: Metric::Unknown(UnknownReason::InsufficientEvidence),
                at: now,
            }) {
                tracing::trace!(target: "plurxd::resources", generation,
                    phase = ?observation.phase, unit = ?observation.unit,
                    rate = ?observation.units_per_second,
                    interval_ms = observation.interval_ms,
                    "verified VOD output resource observation");
            }
        }
    }

    fn observe(
        &mut self,
        now: Instant,
        generation: u64,
        entry: u32,
        end_ms: i64,
    ) -> Option<ActiveProductionEvidence> {
        if !self.active || self.generation != generation {
            return None;
        }
        if self.points.back().is_some_and(|(_, previous, end)| {
            previous.checked_add(1) != Some(entry) || *end >= end_ms
        }) {
            self.points.clear();
            self.evidence = None;
        }
        while self
            .points
            .front()
            .is_some_and(|(at, _, _)| now.saturating_duration_since(*at) > Duration::from_secs(15))
        {
            self.points.pop_front();
        }
        self.points.push_back((now, entry, end_ms));
        while self.points.len() > 64 {
            self.points.pop_front();
        }
        let (first_at, first_entry, first_end) = *self.points.front()?;
        let elapsed = now.saturating_duration_since(first_at).as_millis();
        let completed_segments = entry.saturating_sub(first_entry);
        if completed_segments < 2 || elapsed < 2000 {
            return None;
        }
        let media_ms = end_ms.checked_sub(first_end)?;
        let speed = u128::try_from(media_ms)
            .ok()?
            .checked_mul(1000)?
            .checked_div(elapsed)?;
        let evidence = ActiveProductionEvidence {
            milli_realtime: u32::try_from(speed).ok()?,
            active_ms: u32::try_from(elapsed).ok()?,
            completed_segments,
            observed_at: now,
        };
        self.evidence = Some(evidence);
        Some(evidence)
    }
}

/// The longest one admission waits for the node's pool policy.
pub(crate) const POLICY_READ_DEADLINE: std::time::Duration = std::time::Duration::from_secs(1);

/// The points of an encoding's admission that a test can pause at
/// (TRANSCODE-DECOMPOSITION-PLAN §3.9, M8).
///
/// Every [`Encoding`] holds one of these in every build, so its layout and the
/// await points of [`Encoding::try_permit`] are the same in the test and
/// release binaries. The hooks are chosen where the encoding is built:
/// production (`TranscodeManager::prepare_vod_encoding`) installs
/// [`NoopEncodingHooks`], and the test fixtures, which build their own
/// encodings, install `EncodingAdmissionPause`. A paused hook's timing is still
/// a test artefact: what this makes identical is the struct and the set of
/// await points, not scheduling.
///
/// `Any` is a supertrait only so a test can reach the pause it installed on an
/// encoding it handed to a rendition.
pub(crate) trait EncodingHooks: std::any::Any + Send + Sync {
    /// How long one admission waits for the node's pool policy before it
    /// closes and leaves the retry to its driver.
    fn policy_read_deadline(&self) -> std::time::Duration {
        POLICY_READ_DEADLINE
    }

    /// A producer start asked for an encoder permit, before admission reads
    /// the node's pool policy.
    fn before_admission(&self) -> HookFuture<'_>;
}

/// What production installs: the admission point is already ready.
pub(crate) struct NoopEncodingHooks;

impl EncodingHooks for NoopEncodingHooks {
    fn before_admission(&self) -> HookFuture<'_> {
        Box::pin(HookReady)
    }
}

/// What the test fixtures install: nothing pauses until a test arms the next
/// admission with [`Encoding::pause_next_admission`]; the armed pause is taken
/// by that one admission.
///
/// Its policy read is bounded by a hang guard instead of the production
/// deadline. A stalled test host can hold the store's read thread past one
/// second, and that refusal is indistinguishable from the pool's to a test
/// asking what the pool decides. The test of the deadline itself installs
/// [`NoopEncodingHooks`].
#[cfg(test)]
#[derive(Default)]
pub(crate) struct EncodingAdmissionPause {
    armed: Mutex<Option<Arc<AsyncPause>>>,
}

#[cfg(test)]
impl EncodingHooks for EncodingAdmissionPause {
    fn policy_read_deadline(&self) -> std::time::Duration {
        std::time::Duration::from_secs(60)
    }

    fn before_admission(&self) -> HookFuture<'_> {
        let pause = self.armed.lock().expect("admission test pause").take();
        Box::pin(async move {
            if let Some(pause) = pause {
                pause.hold().await;
            }
        })
    }
}

impl std::fmt::Debug for Encoding {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Encoding")
            .field("dv_processing", &self.dv_processing)
            .field("decoder", &self.plan.decode().backend())
            .field("encoder", &self.plan.encoder())
            .field("resources", &self.resources())
            .field("options", &self.options)
            .field("grid", &self.grid)
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InitialHardwareRefusal {
    Busy,
    Unavailable,
}

/// One refused encoder admission, with the pool state that refused it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PermitRefusal {
    pub priority: Priority,
    pub hardware_limit: usize,
    pub software_budget: usize,
    /// The frozen plan needs more threads than the whole software budget; no
    /// release anywhere can admit it.
    pub over_budget: bool,
    pub pool: PoolSnapshot,
}

impl std::fmt::Display for PermitRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "{:?} priority; hardware {}/{} in use; software {}/{} threads in use; \
             {} live waiter(s); background {}; {} reservation(s){}",
            self.priority,
            self.pool.hardware_used,
            self.hardware_limit,
            self.pool.software_used,
            self.software_budget,
            self.pool.live_waiting,
            if self.pool.background_active {
                "holds a permit"
            } else {
                "idle"
            },
            self.pool.reservations,
            if self.over_budget {
                "; the plan needs more threads than the whole software budget"
            } else {
                ""
            }
        )
    }
}

/// Ordinary producers retain this until their exact process is reaped.
/// A bounded family may additionally retain the same reservation for its
/// attachment lifetime; a retiring worker's clone keeps capacity owned even
/// when its parent has already ended.
#[derive(Debug, Clone)]
pub struct EncodePermit {
    _reservation: Arc<EncodeReservation>,
}

#[cfg(target_os = "linux")]
impl EncodePermit {
    pub(crate) fn bind_processed_owner(
        &self,
        original: &Arc<crate::vodserve::OriginalProcessedRoot>,
    ) -> Result<(), String> {
        original.bind_owner(
            &self._reservation.processed_release,
            crate::vodserve::ProcessedOwner::Admission,
        )
    }

    /// Whether this exact reservation is a software-only claim of at least
    /// `threads`, the entitlement a finite build must hold.
    fn covers_software_threads(&self, threads: usize) -> bool {
        self._reservation._hardware.is_none()
            && self
                ._reservation
                ._software
                .as_ref()
                .is_some_and(|software| software.threads() >= threads)
    }
}

#[derive(Debug)]
struct EncodeReservation {
    _hardware: Option<HwSlot>,
    _software: Option<SwPermit>,
    worker_claimed: std::sync::atomic::AtomicBool,
    // Last field. Software and hardware permits return before this receipt.
    #[cfg(target_os = "linux")]
    processed_release: std::sync::OnceLock<crate::vodserve::ProcessedOwnerRelease>,
}

/// Weak link from one immutable rendition to its exact retained capacity.
/// A cached rendition owns no admission by itself. Parents may adopt the
/// running worker's credit, and later workers borrow that same entitlement.
#[derive(Debug, Default)]
pub struct RetainedEncodeAdmission {
    reservation: Mutex<std::sync::Weak<EncodeReservation>>,
}
/// Stabilize the weak binding during a family's one atomic pool decision.
/// This synchronous guard is held only after all asynchronous policy reads.
pub(crate) struct RetainedEncodeBinding<'a> {
    reservation: std::sync::MutexGuard<'a, std::sync::Weak<EncodeReservation>>,
}

impl RetainedEncodeAdmission {
    #[cfg(feature = "test-support")]
    pub fn current_for_test(&self) -> Option<EncodePermit> {
        self.current()
    }

    #[cfg(feature = "test-support")]
    pub fn bind_for_test(&self, admitted: EncodePermit) -> EncodePermit {
        self.bind(admitted)
    }

    pub(crate) fn lock_binding(&self) -> RetainedEncodeBinding<'_> {
        RetainedEncodeBinding {
            reservation: self
                .reservation
                .lock()
                .expect("retained rendition admission"),
        }
    }

    pub(crate) fn current(&self) -> Option<EncodePermit> {
        self.lock_binding().current()
    }

    pub(crate) fn bind(&self, admitted: EncodePermit) -> EncodePermit {
        self.lock_binding().bind(admitted)
    }
}

impl RetainedEncodeBinding<'_> {
    pub(crate) fn current(&self) -> Option<EncodePermit> {
        self.reservation.upgrade().map(|reservation| EncodePermit {
            _reservation: reservation,
        })
    }

    pub(crate) fn bind(&mut self, admitted: EncodePermit) -> EncodePermit {
        if let Some(existing) = self.reservation.upgrade() {
            // An attachment arriving while ordinary admission was in flight
            // already owns this rendition's exact credit. Release the newly
            // admitted duplicate and preserve the existing worker claim.
            EncodePermit {
                _reservation: existing,
            }
        } else {
            *self.reservation = Arc::downgrade(&admitted._reservation);
            admitted
        }
    }
}

/// Exclusive process ownership, retained by the producer slot until reap.
/// Retaining a family reservation never grants concurrent use of its capacity.
#[derive(Debug)]
pub(crate) struct EncodeWorkerPermit {
    reservation: Arc<EncodeReservation>,
}

impl EncodePermit {
    #[cfg(feature = "test-support")]
    pub fn try_claim_worker_for_test(self) -> Option<impl Sized> {
        self.try_claim_worker()
    }

    #[cfg(feature = "test-support")]
    pub fn family_id_for_test(&self) -> Option<u64> {
        self.family_id()
    }

    #[cfg(feature = "test-support")]
    pub fn retained_resources_for_test(&self) -> crate::admission::RetainedTranscodePermit<'_> {
        self.retained_resources()
    }

    pub(crate) fn same_reservation(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self._reservation, &other._reservation)
    }
    pub(crate) fn retained_resources(&self) -> crate::admission::RetainedTranscodePermit<'_> {
        crate::admission::RetainedTranscodePermit {
            hardware: self._reservation._hardware.as_ref(),
            software: self._reservation._software.as_ref(),
        }
    }

    pub(crate) fn family_id(&self) -> Option<u64> {
        self.retained_resources().family_id()
    }

    pub(crate) fn try_claim_worker(self) -> Option<EncodeWorkerPermit> {
        self._reservation
            .worker_claimed
            .compare_exchange(
                false,
                true,
                std::sync::atomic::Ordering::AcqRel,
                std::sync::atomic::Ordering::Acquire,
            )
            .ok()?;
        Some(EncodeWorkerPermit {
            reservation: self._reservation,
        })
    }
}

impl EncodeWorkerPermit {
    #[cfg(target_os = "linux")]
    pub(crate) fn reservation(&self) -> EncodePermit {
        EncodePermit {
            _reservation: Arc::clone(&self.reservation),
        }
    }
    /// Borrow the reservation owned by this exclusive generation worker.
    pub(crate) fn retained_resources(&self) -> crate::admission::RetainedTranscodePermit<'_> {
        crate::admission::RetainedTranscodePermit {
            hardware: self.reservation._hardware.as_ref(),
            software: self.reservation._software.as_ref(),
        }
    }
}

impl Drop for EncodeWorkerPermit {
    fn drop(&mut self) {
        self.reservation
            .worker_claimed
            .store(false, std::sync::atomic::Ordering::Release);
    }
}

impl From<crate::admission::TranscodePermit> for EncodePermit {
    fn from(bundle: crate::admission::TranscodePermit) -> Self {
        let (hardware, software) = bundle.into_parts();
        Self {
            _reservation: Arc::new(EncodeReservation {
                _hardware: hardware,
                _software: software,
                worker_claimed: std::sync::atomic::AtomicBool::new(false),
                #[cfg(target_os = "linux")]
                processed_release: std::sync::OnceLock::new(),
            }),
        }
    }
}

/// Compatibility alias of one selected finite production request. Its CPU
/// service is already charged once by core; never add this pool entitlement
/// as another NodeResourceRuntime role. This retains the existing exclusive
/// worker claim, so family aliases cannot start a second worker with it.
#[cfg(target_os = "linux")]
#[derive(Debug)]
pub(crate) struct FiniteSoftwareCompatibility {
    original: Option<EncodeWorkerPermit>,
    possible_entry: bool,
    trial_lane: Option<crate::admission::PlaybackTrialLane>,
}
#[cfg(target_os = "linux")]
impl FiniteSoftwareCompatibility {
    pub(crate) fn idle_trial_qualification_window(
        &self,
    ) -> Option<plurx_core::adaptive_resources::runtime::finite_vod::FiniteQualificationWindow>
    {
        let reservation = self.original.as_ref()?.reservation();
        reservation
            ._reservation
            ._software
            .as_ref()?
            .idle_qualification_window()
    }

    pub(crate) fn try_acquire_trial_lane(
        &mut self,
        capture: crate::admission::CaptureTrialProof,
    ) -> Option<crate::admission::PlaybackTrialStop> {
        let reservation = self.original.as_ref()?.reservation();
        let lane = reservation
            ._reservation
            ._software
            .as_ref()?
            .try_acquire_playback_trial_lane(capture)?;
        let stop = lane.stop_token();
        self.trial_lane = Some(lane);
        Some(stop)
    }

    pub(crate) fn begin_trial_adoption(&self, claim: impl FnOnce() -> bool) -> bool {
        self.trial_lane
            .as_ref()
            .is_some_and(|lane| lane.begin_adoption(claim))
    }

    pub(crate) fn promote_trial_lane(&mut self) {
        if let Some(lane) = self.trial_lane.take() {
            lane.known_finished();
        }
    }

    pub(crate) fn enter(mut self) -> Self {
        self.possible_entry = true;
        if let Some(lane) = self.trial_lane.as_mut() {
            lane.arm_native();
        }
        self
    }
    pub(crate) fn reservation(&self) -> EncodePermit {
        self.original
            .as_ref()
            .expect("original finite worker claim")
            .reservation()
    }
    /// Only exact pre-R provenance, known original R-to-S, or successful
    /// original close with its driver/application barriers authorizes this.
    pub(crate) fn known_retired(mut self) {
        self.promote_trial_lane();
        drop(self.original.take());
    }
    /// The wrapper itself is included in each owner's size_of projection.
    /// Shared pool/BTree/allocator peaks remain Unknown, not this Arc size.
    pub(crate) fn requested_heap_bytes() -> Option<usize> {
        std::mem::size_of::<EncodeReservation>()
            .checked_add(2 * std::mem::size_of::<usize>())?
            .checked_add(crate::admission::PlaybackTrialLane::requested_heap_bytes()?)
    }
}
#[cfg(target_os = "linux")]
impl Drop for FiniteSoftwareCompatibility {
    fn drop(&mut self) {
        if self.possible_entry {
            if let Some(original) = self.original.take() {
                // A lost selector is not evidence that native work stopped.
                // Retain THIS claim/reservation, never an invented replacement.
                std::mem::forget(original);
            }
        }
    }
}

/// What one attachment brings to the finite build it may cause: the
/// admission priority of that attachment's own demand, and the prepared root
/// credit it transfers, if any.
#[derive(Clone, Debug)]
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) struct FiniteAdmissionRequest {
    pub(crate) priority: Priority,
    /// A prepared root's exact reservation, admitted for this same recipe
    /// before the attachment. The build claims its one worker instead of
    /// asking the pool for a second bundle.
    pub(crate) prepared: Option<EncodePermit>,
    /// Where the request's first demand points. A fresh finite producer
    /// starts at the video entry containing it, not at the title's start.
    pub start_seconds: f64,
    /// A successor generation's handover from its predecessor's close.
    #[cfg(target_os = "linux")]
    pub(crate) successor: Option<std::sync::Arc<crate::vodserve::succession::SuccessorBuild>>,
}

#[cfg(target_os = "linux")]
#[derive(Debug)]
pub(crate) enum FiniteCompatibilityRefusal {
    Capacity,
    Deadline,
    BackgroundYieldDeadline,
    BackgroundCleanupUnknown,
}

#[cfg(target_os = "linux")]
impl std::fmt::Display for FiniteCompatibilityRefusal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let reason = match self {
            Self::Capacity => "finite software compatibility pool is occupied",
            Self::Deadline => "the original finite software prepare deadline elapsed",
            Self::BackgroundYieldDeadline => {
                "the original fragment index still owns capacity at the prepare deadline"
            }
            Self::BackgroundCleanupUnknown => {
                "the original fragment index has unresolved cleanup and still owns capacity"
            }
        };
        formatter.write_str(reason)
    }
}

#[cfg(target_os = "linux")]
impl Encoding {
    /// Call only after the finite command is finalized under this same saved
    /// software policy. Unlike the legacy frozen-command floor, the selected
    /// compiler caps encoder creation itself; zero/undersized policies retain
    /// the pool's original one-saturating-job exception. The pipeline estimate
    /// remains whole, independently of the encoder's thread creation cap.
    ///
    /// `admission` is the demand of the attachment whose build this is: its
    /// own priority decides whether it may wait for background work to
    /// yield. The recipe's trial and speculative markers describe possible
    /// Auto trials of this recipe, not the purpose of this attachment.
    pub(crate) async fn admit_finite_compatibility(
        &self,
        software_pool_threads: u64,
        finalized_encoder_threads: u32,
        admission: &FiniteAdmissionRequest,
        deadline: Instant,
        continuous: Option<&plurx_core::cluster::clock::ContinuousDeadline>,
    ) -> Result<FiniteSoftwareCompatibility, FiniteCompatibilityRefusal> {
        use crate::admission::BackgroundYield;
        use FiniteCompatibilityRefusal as Refusal;

        let software_budget =
            usize::try_from(software_pool_threads).map_err(|_| Refusal::Capacity)?;
        let mut resources = self.resources();
        if finalized_encoder_threads == 0
            || resources.hardware_slot
            || self.plan.encoder() != plurx_core::transcode::Encoder::Software
        {
            return Err(Refusal::Capacity);
        }
        // The actual finite compiler can choose more encoder threads than
        // the old whole-pipeline estimate (e.g. inherited None on a large
        // node). Never adopt a smaller entitlement. This max is compatibility
        // arithmetic, not a measured sumless decoder/filter/native peak.
        resources.cpu_threads = resources
            .cpu_threads
            .max(usize::try_from(finalized_encoder_threads).map_err(|_| Refusal::Capacity)?);
        let priority = admission.priority;
        let expired = || {
            Instant::now() >= deadline || continuous.is_some_and(|d| d.entry_remaining().is_err())
        };
        if let Some(prepared) = &admission.prepared {
            // The transferred credit is this build's whole entitlement. It
            // must already cover the finalized command; it is never topped up
            // from the pool, and a claimed worker is never shared.
            if expired() {
                return Err(Refusal::Deadline);
            }
            if !prepared.covers_software_threads(resources.cpu_threads) {
                return Err(Refusal::Capacity);
            }
            let original = prepared
                .clone()
                .try_claim_worker()
                .ok_or(Refusal::Capacity)?;
            return Ok(FiniteSoftwareCompatibility {
                original: Some(original),
                possible_entry: false,
                trial_lane: None,
            });
        }
        let mut waiting = (priority == Priority::Live).then(|| {
            self.admissions
                .queue_for_slot(crate::admission::demand_purpose::VOD_PRODUCER_GENERATION)
        });
        let mut requested_yield = false;
        loop {
            if expired() {
                return Err(if requested_yield {
                    Refusal::BackgroundYieldDeadline
                } else {
                    Refusal::Deadline
                });
            }
            let background_before_attempt =
                waiting.is_some() && self.admissions.background_is_active();
            if let Some(bundle) =
                self.admissions
                    .try_admit_bundle(0, software_budget, &resources, priority)
            {
                if expired() {
                    return Err(Refusal::Deadline);
                }
                let original = EncodePermit::from(bundle)
                    .try_claim_worker()
                    .ok_or(Refusal::Capacity)?;
                return Ok(FiniteSoftwareCompatibility {
                    original: Some(original),
                    possible_entry: false,
                    trial_lane: None,
                });
            }
            let Some(waiting) = waiting.as_mut().filter(|_| background_before_attempt) else {
                return Err(Refusal::Capacity);
            };
            waiting.mark_capacity_blocked();
            match waiting.request_disposable_background_yield() {
                BackgroundYield::Requested => requested_yield = true,
                BackgroundYield::CleanupUnknown => return Err(Refusal::BackgroundCleanupUnknown),
                BackgroundYield::None => {}
            }
            // A release between the failed admission and this observation
            // still merits one real reservation attempt under the same cap.
            if !self.admissions.background_is_active() {
                continue;
            }
            tokio::time::sleep_until(
                deadline
                    .min(Instant::now() + crate::transcode::ADMISSION_POLL)
                    .into(),
            )
            .await;
        }
    }
}

/// Conservative Source copy pipeline estimate: bounded input codec, audio
/// encoder, filter and mux/fragment work. This is the existing governor's
/// reservation, not a process CPU quota or a one-thread profiling claim.
pub(crate) const SOURCE_COPY_CPU_THREADS: usize = 4;

/// How long a start may read a soundtrack's packets to prove a source copy.
/// A fresh start gives up early because it can deliver another form. An
/// issued layout has no other form: its proof is mandatory, so it may use a
/// whole start deadline. Recovery and preparation end sooner, at their own.
pub(crate) fn source_audio_probe_window(
    layout: Option<&crate::transcode::VodCopyLayout>,
) -> Duration {
    if layout.is_some_and(|layout| !layout.pending()) {
        crate::media_sessions::START_DEADLINE
    } else {
        Duration::from_secs(2)
    }
}

#[allow(dead_code)] // The owned Source actor retains and consumes the actual permit.
pub enum SourceCopyPermitRead {
    Admitted(EncodePermit),
    Capacity,
    Unavailable,
}
impl EncodePermit {
    /// One Source copy attempt, as a live start: a single admission against
    /// the node's current pool policy. Later generations of an attached
    /// rendition use this; a first start waits with [`Self::admit_source_copy`].
    #[allow(dead_code)] // The owned Source actor acquires before first activation.
    pub(crate) async fn try_source_copy(
        admissions: &Admissions,
        store: &dyn plurx_core::store::Store,
    ) -> SourceCopyPermitRead {
        Self::try_source_copy_as(
            admissions,
            store,
            Priority::Live,
            crate::admission::DemandOwner::current(),
        )
        .await
    }

    /// [`Self::try_source_copy`] at `priority`, for `owner`. Only a live
    /// attempt registers a wait: a copy admitted for a speculative prime must
    /// never register foreground pressure, which would cancel the very
    /// successor it is preparing.
    pub async fn try_source_copy_as(
        admissions: &Admissions,
        store: &dyn plurx_core::store::Store,
        priority: Priority,
        owner: crate::admission::DemandOwner,
    ) -> SourceCopyPermitRead {
        let mut waiting = (priority == Priority::Live).then(|| {
            admissions.queue_for_slot_as(crate::admission::LiveDemand::owned(
                owner,
                crate::admission::demand_purpose::SOURCE_COPY,
            ))
        });
        let Some((hardware_limit, software_budget)) = source_copy_policy(store).await else {
            return SourceCopyPermitRead::Unavailable;
        };
        if software_budget < SOURCE_COPY_CPU_THREADS {
            return SourceCopyPermitRead::Capacity;
        }
        let result =
            Self::try_source_copy_under(admissions, hardware_limit, software_budget, priority);
        if matches!(result, SourceCopyPermitRead::Capacity) {
            if let Some(waiting) = waiting.as_mut() {
                waiting.mark_capacity_blocked();
            }
        }
        result
    }

    /// Wait for a Source copy permit until `deadline`, as a live start.
    ///
    /// The waiter is registered for the whole wait, the way `admit_live`
    /// holds its queue guard: background work is told to yield for as long as
    /// this start is queuing, and cannot take the capacity back between two
    /// attempts. Pool policy is node state read once per wait, under the same
    /// bound every encoder admission uses. A budget below the copy's own
    /// estimate cannot change during that wait and is refused at once;
    /// anything else is retried on the manager's admission cadence, clamped
    /// to the deadline.
    pub(crate) async fn admit_source_copy(
        admissions: &Admissions,
        store: &dyn plurx_core::store::Store,
        deadline: Instant,
    ) -> SourceCopyPermitRead {
        let mut waiting = admissions.queue_for_slot(crate::admission::demand_purpose::SOURCE_COPY);
        let Some((hardware_limit, software_budget)) = source_copy_policy(store).await else {
            return SourceCopyPermitRead::Unavailable;
        };
        if software_budget < SOURCE_COPY_CPU_THREADS {
            return SourceCopyPermitRead::Capacity;
        }
        loop {
            if let admitted @ SourceCopyPermitRead::Admitted(_) = Self::try_source_copy_under(
                admissions,
                hardware_limit,
                software_budget,
                Priority::Live,
            ) {
                return admitted;
            }
            waiting.mark_capacity_blocked();
            let now = Instant::now();
            if now >= deadline {
                return SourceCopyPermitRead::Capacity;
            }
            tokio::time::sleep(crate::transcode::ADMISSION_POLL.min(deadline - now)).await;
        }
    }

    fn try_source_copy_under(
        admissions: &Admissions,
        hardware_limit: usize,
        software_budget: usize,
        priority: Priority,
    ) -> SourceCopyPermitRead {
        let resources = TranscodeResourceEstimate {
            hardware_slot: false,
            cpu_threads: SOURCE_COPY_CPU_THREADS,
            decoder_threads: Some(1),
        };
        if software_budget < SOURCE_COPY_CPU_THREADS {
            return SourceCopyPermitRead::Capacity;
        }
        let Some(bundle) =
            admissions.try_admit_bundle(hardware_limit, software_budget, &resources, priority)
        else {
            return SourceCopyPermitRead::Capacity;
        };
        SourceCopyPermitRead::Admitted(bundle.into())
    }
}

/// The node's pool policy for a Source copy: hardware cap and software
/// budget, defaulted exactly as encoder admission defaults them. A read that
/// fails or outlives its bound closes admission.
pub(crate) async fn source_copy_policy(
    store: &dyn plurx_core::store::Store,
) -> Option<(usize, usize)> {
    let Ok(Ok((hardware, software))) = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        plurx_core::resource_settings::admission_pair(store),
    )
    .await
    else {
        return None;
    };
    let hardware_limit = hardware
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(crate::admission::DEFAULT_MAX_HW_SESSIONS);
    let software_budget = software
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or_else(crate::admission::software_budget);
    Some((hardware_limit, software_budget))
}

impl Encoding {
    #[cfg(test)]
    pub(crate) async fn clone_with_admissions_for_test(
        &self,
        admissions: Admissions,
    ) -> Arc<Encoding> {
        Arc::new(Encoding {
            #[cfg(target_os = "linux")]
            planning_metadata: self.planning_metadata.clone(),
            #[cfg(target_os = "linux")]
            placement_request_digest: self.placement_request_digest,
            source_object_version: self.source_object_version.clone(),
            source_clock: self.source_clock,
            plan: self.plan.clone(),
            dv_processing: self.dv_processing.clone(),
            #[cfg(target_os = "linux")]
            dv_runtime: self.dv_runtime.clone(),
            shared_audio: self.shared_audio.clone(),
            #[cfg(unix)]
            prepared_truehd: self.prepared_truehd.clone(),
            resources: self.resources,
            options: self.options.clone(),
            grid: self.grid,
            reorder_frames: self.reorder_frames,
            hdr10plus: self.hdr10plus.as_ref().map(|_| Arc::default()),
            hdr10plus_generated: self.hdr10plus_generated.clone(),
            subtitle: self.subtitle.clone(),
            subtitle_digest: self.subtitle_digest.clone(),
            ffmpeg_build: self.ffmpeg_build.clone(),
            executable: crate::ffmpeg::EncodedExecutable::capture()
                .await
                .expect("test encoder executable remains available"),
            engine: self.engine.clone(),
            admissions,
            store: Arc::clone(&self.store),
            nonpreemptive_trial: self.nonpreemptive_trial,
            candidate_recipe: self.candidate_recipe,
            production_proofs: Arc::clone(&self.production_proofs),
            active_production: Mutex::new(ActiveProductionWindow::default()),

            speculative: std::sync::atomic::AtomicBool::new(
                self.speculative.load(std::sync::atomic::Ordering::Acquire),
            ),
            queued: Mutex::new(None),
            policy_retry: std::sync::atomic::AtomicBool::new(false),
            handoff_wait: std::sync::atomic::AtomicBool::new(false),
            last_refusal: Mutex::new(None),
            handoff_claim: Mutex::new(None),
            hooks: Box::new(EncodingAdmissionPause::default()),
        })
    }

    /// Arm a pause at this encoding's next admission, before it reads the pool
    /// policy. Only test-built encodings carry the pausing hooks.
    #[cfg(test)]
    pub(crate) fn pause_next_admission(&self) -> Arc<AsyncPause> {
        let hooks: &dyn std::any::Any = &*self.hooks;
        let pauses = hooks
            .downcast_ref::<EncodingAdmissionPause>()
            .expect("test encodings install EncodingAdmissionPause");
        let pause = AsyncPause::new("encoding admission");
        *pauses.armed.lock().expect("admission test pause") = Some(Arc::clone(&pause));
        pause
    }

    pub(crate) fn mark_speculative(&self) {
        self.speculative
            .store(true, std::sync::atomic::Ordering::Release);
    }

    /// The physical executor records state changes independently of encoder
    /// speed. This diagnostic does not alter recipe proofs or admission.
    #[cfg(target_os = "linux")]
    pub(crate) fn note_resource_phase(
        &self,
        generation: u64,
        phase: plurx_core::resource_observation::WorkPhase,
    ) {
        let mut window = self.active_production.lock().expect("active production");
        // This timestamp belongs to an actual executor phase event, never a
        // diagnostic poll or a reconstructed output-frontier observation.
        window.observe_service_phase(Instant::now(), generation, phase);
        tracing::trace!(target: "plurxd::resources", generation, ?phase,
            "VOD producer resource phase");
    }

    /// Record one actually performed driver transition and its legacy proof
    /// reset under the same lock. The diagnostic event survives that reset.
    /// Processed Start/Restart pass None because their original entitlement
    /// window remains with begin_processed_window, as before. The effect comes
    /// from the actual slot-locked outcome; no-signal replay retains event.at.
    pub(crate) fn note_performed_resource_phase(
        &self,
        generation: u64,
        phase: plurx_core::resource_observation::WorkPhase,
        reset_active: Option<bool>,
        effect: crate::prodrun::StepEffect,
    ) {
        let mut window = self.active_production.lock().expect("active production");
        let event_at = match effect {
            crate::prodrun::StepEffect::Performed => Some(Instant::now()),
            crate::prodrun::StepEffect::Unchanged => None,
        };
        match (reset_active, event_at) {
            (Some(active), Some(at)) => {
                window.reset_with_service_phase(at, generation, active, phase)
            }
            (Some(active), None) => window.reset_retaining_service(generation, active),
            (None, Some(at)) => window.observe_service_phase(at, generation, phase),
            (None, None) => {}
        }
        // Replayed Done acknowledgments preserve the original diagnostic
        // sample, while retaining the same legacy reset/proof behavior.
        if reset_active.is_some() && self.shared_audio.is_none() {
            self.production_proofs.remove(self.candidate_recipe);
        }
        tracing::trace!(target: "plurxd::resources", generation, ?phase, ?event_at,
            "VOD producer resource phase");
    }

    /// Durable finite output updates service diagnostics independently of the
    /// legacy recipe-proof window. It cannot mint compatibility or admission.
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "Durable finite publication currently reports service progress only from Linux workers; retain the same diagnostic window update without minting admission or compatibility evidence."
        )
    )]
    pub(crate) fn note_finite_resource_segment(
        &self,
        generation: u64,
        entry: u32,
        end_ms: i64,
        phase: plurx_core::resource_observation::WorkPhase,
    ) {
        use plurx_core::process::observation::{Metric, UnknownReason};
        use plurx_core::resource_observation::{ServiceUnit, WorkSample};
        let mut window = self.active_production.lock().expect("active production");
        if window
            .service_entry
            .is_some_and(|previous| previous.checked_add(1) != Some(entry))
        {
            window.service = Default::default();
        }
        window.service_entry = Some(entry);
        let Ok(completed) = u64::try_from(end_ms) else {
            window.service = Default::default();
            window.service_entry = None;
            return;
        };
        window.service.observe(WorkSample {
            generation,
            phase,
            unit: ServiceUnit::MediaMilliseconds,
            completed,
            deadline_slack_ms: Metric::Unknown(UnknownReason::InsufficientEvidence),
            queued_bytes: Metric::Unknown(UnknownReason::InsufficientEvidence),
            at: Instant::now(),
        });
    }

    pub(crate) fn resource_service_observation(
        &self,
    ) -> Option<plurx_core::resource_observation::ServiceObservation> {
        self.resource_service_sample(Instant::now())
            .map(|(_, observation)| observation)
    }

    /// Retain the original accepted generation/phase/frontier event time for
    /// future policy consumers. The existing serving metric projects only the
    /// observation, so this does not change its serialized wire shape.
    pub(crate) fn resource_service_sample(
        &self,
        now: Instant,
    ) -> Option<(
        plurx_core::resource_observation::WorkSample,
        plurx_core::resource_observation::ServiceObservation,
    )> {
        self.active_production
            .lock()
            .ok()?
            .service
            .snapshot_with_sample(now)
    }

    pub(crate) fn reset_active_production(&self, generation: u64, active: bool) {
        let mut window = self.active_production.lock().expect("active production");
        *window = ActiveProductionWindow {
            generation,
            active,
            ..ActiveProductionWindow::default()
        };
        if self.shared_audio.is_none() {
            self.production_proofs.remove(self.candidate_recipe);
        }
    }

    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn begin_processed_window(
        &self,
        generation: u64,
        entry: u32,
        permit: &EncodePermit,
    ) {
        let mut window = self.active_production.lock().expect("active production");
        window.begin_processed_window(generation, entry, permit);
        if window.evidence.is_none() {
            self.production_proofs.remove(self.candidate_recipe);
        }
    }

    pub(crate) fn note_active_segment(&self, generation: u64, entry: u32, end_ms: i64) {
        let mut window = self.active_production.lock().expect("active production");
        let now = Instant::now();
        window.observe_service(now, generation, entry, end_ms);
        if self.shared_audio.is_some() {
            // Audio's useful service belongs in resource diagnostics, never
            // in video recipe/compatibility proof or an enhancement badge.
            return;
        }
        let proof = window.observe(now, generation, entry, end_ms);

        if let (Some(recipe), Some(proof)) = (self.candidate_recipe, proof) {
            self.production_proofs.record(recipe, proof);
        } else if window.evidence.is_none() {
            self.production_proofs.remove(self.candidate_recipe);
        }
    }

    pub(crate) fn active_production_evidence(&self) -> Option<ActiveProductionEvidence> {
        if self.shared_audio.is_some() {
            return None;
        }
        self.active_production
            .lock()
            .expect("active production")
            .evidence
            .filter(|proof| proof.observed_at.elapsed() <= Duration::from_secs(15))
    }

    pub(crate) fn promote(&self) {
        self.speculative
            .store(false, std::sync::atomic::Ordering::Release);
    }

    pub(crate) fn is_speculative(&self) -> bool {
        self.speculative.load(std::sync::atomic::Ordering::Acquire)
    }

    /// The priority this encoding's own admissions run at.
    pub fn priority(&self) -> Priority {
        if self.is_speculative() {
            Priority::Speculative
        } else {
            Priority::Live
        }
    }

    /// Admit the frozen recipe before a cold rendition has a reader or producer.
    /// A background owner can observe foreground demand and yield while this
    /// call keeps its waiter registered. Genuine live contention still returns
    /// Busy to the placement owner.
    pub(crate) async fn try_initial_hardware_permit(
        &self,
        start: &crate::vodserve::InitialHardwareStart,
    ) -> Result<EncodePermit, InitialHardwareRefusal> {
        if !start.entry_is_live() {
            return Err(InitialHardwareRefusal::Unavailable);
        }
        self.hooks.before_admission().await;
        let (hardware, software) = tokio::time::timeout(
            self.hooks.policy_read_deadline(),
            plurx_core::resource_settings::admission_pair(self.store.as_ref()),
        )
        .await
        .ok()
        .and_then(Result::ok)
        .ok_or(InitialHardwareRefusal::Unavailable)?;
        let (hardware_limit, software_budget) = Self::admission_limits(hardware, software);
        let resources = self.resources();
        let yield_until = start
            .deadline()
            .min(tokio::time::Instant::now() + crate::transcode::INITIAL_HARDWARE_BACKGROUND_YIELD);
        if !start.entry_is_live() {
            return Err(InitialHardwareRefusal::Unavailable);
        }
        let mut waiting = self
            .admissions
            .queue_for_slot(crate::admission::demand_purpose::VOD_FIRST_START);
        loop {
            if !start.entry_is_live() {
                return Err(InitialHardwareRefusal::Unavailable);
            }
            // No new background permit can enter while this waiter is held.
            // Observe the holder first so a concurrent release between the
            // failed attempt and the next poll does not turn into Busy.
            let background_active = self.admissions.background_is_active();
            match try_admit_frozen_bundle(
                &self.admissions,
                hardware_limit,
                software_budget,
                &resources,
                self.admission_software_threads(),
                Priority::Live,
                None,
            ) {
                Ok(permit) => return Ok(EncodePermit::from(permit)),
                Err(FrozenRefusal::OverBudget) => return Err(InitialHardwareRefusal::Unavailable),
                Err(_) if !background_active => return Err(InitialHardwareRefusal::Busy),
                Err(_) => {}
            }
            let now = tokio::time::Instant::now();
            if now >= yield_until {
                return Err(InitialHardwareRefusal::Busy);
            }
            waiting.mark_capacity_blocked();
            tokio::time::sleep(crate::transcode::ADMISSION_POLL.min(yield_until - now)).await;
        }
    }

    fn admission_limits(hardware: Option<String>, software: Option<String>) -> (usize, usize) {
        (
            hardware
                .and_then(|value| value.trim().parse().ok())
                .unwrap_or(crate::admission::DEFAULT_MAX_HW_SESSIONS),
            software
                .and_then(|value| value.trim().parse().ok())
                .unwrap_or_else(crate::admission::software_budget),
        )
    }

    pub async fn try_permit(&self) -> Option<EncodePermit> {
        self.hooks.before_admission().await;
        self.try_permit_after(plurx_core::resource_settings::admission_pair(
            self.store.as_ref(),
        ))
        .await
    }

    /// Revalidate demand after the asynchronous policy read. The returned
    /// guard remains held while registering the queue and attempting admission.
    /// The demand names the playback its live wait serves, so a viewer's own
    /// producer generation is never mistaken for another viewer's pressure.
    pub(crate) async fn try_permit_guarded<G>(
        &self,
        demand: impl std::future::Future<Output = Option<(Priority, crate::admission::DemandOwner, G)>>,
    ) -> Option<EncodePermit> {
        self.hooks.before_admission().await;
        self.try_permit_with_priority(
            plurx_core::resource_settings::admission_pair(self.store.as_ref()),
            None,
            async {
                demand
                    .await
                    .map(|(priority, owner, guard)| (Some(priority), Some(owner), guard))
            },
        )
        .await
    }

    /// The policy-read future is injected only to test the same production
    /// deadline without making an unresolved backend strand a test runner.
    pub(crate) async fn try_permit_after(
        &self,
        policy: impl std::future::Future<
            Output = Result<(Option<String>, Option<String>), plurx_core::error::StoreError>,
        >,
    ) -> Option<EncodePermit> {
        self.try_permit_with_priority(policy, None, async { Some((None, None, ())) })
            .await
    }

    /// The finite output-preparation owner uses real background resources;
    /// it never registers foreground demand or borrows a handoff claim.
    pub(crate) async fn try_background_permit(&self) -> Option<EncodePermit> {
        self.try_permit_with_priority(
            plurx_core::resource_settings::admission_pair(self.store.as_ref()),
            Some(Priority::Background),
            async { Some((None, None, ())) },
        )
        .await
    }

    async fn try_permit_with_priority<G>(
        &self,
        policy: impl std::future::Future<
            Output = Result<(Option<String>, Option<String>), plurx_core::error::StoreError>,
        >,
        preparation_priority: Option<Priority>,
        demand: impl std::future::Future<
            Output = Option<(Option<Priority>, Option<crate::admission::DemandOwner>, G)>,
        >,
    ) -> Option<EncodePermit> {
        // Pool policy is current node state, not immutable media identity.
        // A failed policy read closes admission; an existing child's permit
        // remains owned until reap and is never confiscated underneath it.
        let Ok(Ok((hardware, software))) =
            tokio::time::timeout(self.hooks.policy_read_deadline(), policy).await
        else {
            self.cancel_wait();
            self.last_refusal
                .lock()
                .expect("VOD encoder refusal")
                .take();
            self.policy_retry
                .store(true, std::sync::atomic::Ordering::Relaxed);
            return None;
        };
        let Some((demand_priority, demand_owner, _demand_guard)) = demand.await else {
            self.cancel_wait();
            self.last_refusal
                .lock()
                .expect("VOD encoder refusal")
                .take();
            return None;
        };
        self.policy_retry
            .store(false, std::sync::atomic::Ordering::Relaxed);
        let (hardware_limit, software_budget) = Self::admission_limits(hardware, software);
        let mut queued = self.queued.lock().expect("VOD encoder admission");
        // Preserve ordinary promotion's post-policy-read observation.
        let priority = demand_priority
            .or(preparation_priority)
            .unwrap_or_else(|| self.priority());
        if priority == Priority::Live {
            // Whom the wait serves is current demand, not whoever first queued.
            let live = crate::admission::LiveDemand::owned(
                demand_owner.unwrap_or_else(crate::admission::DemandOwner::current),
                crate::admission::demand_purpose::VOD_PRODUCER_GENERATION,
            );
            match queued.as_mut() {
                Some(waiting) => waiting.set_demand(live),
                None => *queued = Some(self.admissions.queue_for_slot_as(live)),
            }
        } else {
            // A previous consumer may have left a Live wait on this cached
            // encoding. Its replacement's preparation must not inherit it.
            queued.take();
        }
        let refuse = |over_budget: bool| {
            *self.last_refusal.lock().expect("VOD encoder refusal") = Some(PermitRefusal {
                priority,
                hardware_limit,
                software_budget,
                over_budget,
                pool: self.admissions.snapshot(),
            });
            None
        };
        // A soundtrack producer admits its own bounded estimate and waits
        // with the foreground queue regardless of its copy or AAC mode.
        let claim = (priority != Priority::Background)
            .then(|| {
                self.handoff_claim
                    .lock()
                    .expect("VOD handoff claim")
                    .clone()
            })
            .flatten();
        let bundle = match try_admit_frozen_bundle(
            &self.admissions,
            hardware_limit,
            software_budget,
            &self.resources(),
            self.admission_software_threads(),
            priority,
            claim.as_ref().map(|claim| claim.token),
        ) {
            Ok(bundle) => bundle,
            Err(refusal) => {
                let over_budget = refusal == FrozenRefusal::OverBudget;
                if !over_budget {
                    if let Some(waiting) = queued.as_mut() {
                        waiting.mark_capacity_blocked();
                    }
                }
                return refuse(over_budget);
            }
        };
        let permit = EncodePermit::from(bundle);
        queued.take();
        if let Some(claim) = claim {
            claim
                .admitted
                .store(true, std::sync::atomic::Ordering::Release);
            let mut pending = self.handoff_claim.lock().expect("VOD handoff claim");
            if pending
                .as_ref()
                .is_some_and(|current| current.token == claim.token)
            {
                pending.take();
            }
        }
        self.handoff_wait
            .store(false, std::sync::atomic::Ordering::Relaxed);
        self.last_refusal
            .lock()
            .expect("VOD encoder refusal")
            .take();
        Some(permit)
    }

    /// A soundtrack's own resource estimate supplies its whole floor.
    fn admission_software_threads(&self) -> Option<u32> {
        self.shared_audio
            .is_none()
            .then_some(self.options.software_threads)
            .flatten()
    }

    /// `Some(floor)` when no permit can ever be granted under
    /// `software_budget`: the frozen plan alone needs more CPU threads than
    /// the whole budget. The same rule admission applies, asked before a
    /// rendition is named, so such a plan is refused at create instead of
    /// parking demand on the materialize deadline.
    pub(crate) fn unadmittable_software_floor(&self, software_budget: usize) -> Option<usize> {
        let floor = frozen_admission_floor(&self.resources(), self.admission_software_threads());
        (floor > software_budget).then_some(floor)
    }

    pub fn cancel_wait(&self) {
        self.queued.lock().expect("VOD encoder admission").take();
        self.policy_retry
            .store(false, std::sync::atomic::Ordering::Relaxed);
        self.handoff_wait
            .store(false, std::sync::atomic::Ordering::Relaxed);
        if let Some(claim) = self.handoff_claim.lock().expect("VOD handoff claim").take() {
            self.admissions.release_reservation(claim.token);
        }
    }

    /// Install the reservation a yielding predecessor made for this rendition,
    /// releasing any earlier one it replaces.
    pub(crate) fn accept_handoff_claim(
        &self,
        token: u64,
        admitted: Arc<std::sync::atomic::AtomicBool>,
    ) {
        if let Some(earlier) = self
            .handoff_claim
            .lock()
            .expect("VOD handoff claim")
            .replace(HandoffClaim { token, admitted })
        {
            self.admissions.release_reservation(earlier.token);
        }
    }

    pub fn is_waiting(&self) -> bool {
        self.policy_retry.load(std::sync::atomic::Ordering::Relaxed)
            || self.handoff_wait.load(std::sync::atomic::Ordering::Relaxed)
            || self.has_live_wait()
    }

    pub(crate) fn last_refusal(&self) -> Option<PermitRefusal> {
        *self.last_refusal.lock().expect("VOD encoder refusal")
    }

    /// Whether returning a permit of `released`'s size would let this exact
    /// speculative plan start, under the limits its last refusal read.
    pub(crate) fn fits_after_release(&self, released: &TranscodeResourceEstimate) -> bool {
        let Some(refusal) = self.last_refusal() else {
            return false;
        };
        !refusal.over_budget
            && self.admissions.speculative_fits_after_release(
                refusal.hardware_limit,
                refusal.software_budget,
                &self.resources(),
                released,
            )
    }

    /// Whether this rendition is queued as a live start that returning a
    /// permit of `released`'s size would admit, under the limits its last
    /// refusal read. False for a plan no release can admit.
    pub(crate) fn live_start_fits_after_release(
        &self,
        released: &TranscodeResourceEstimate,
    ) -> bool {
        if !self.has_live_wait() {
            return false;
        }
        let Some(refusal) = self.last_refusal() else {
            return false;
        };
        !refusal.over_budget
            && self.admissions.live_fits_after_release(
                refusal.hardware_limit,
                refusal.software_budget,
                &self.resources(),
                released,
            )
    }

    /// Whether this exact rendition has registered a foreground pool waiter.
    /// Kept separate from policy retry so only a real capacity wait wakes
    /// other renditions to consider yielding their permit.
    pub fn has_live_wait(&self) -> bool {
        self.queued.lock().expect("VOD encoder admission").is_some()
    }

    pub(crate) fn verified_soundtrack(
        &self,
        init: &plurx_core::fmp4::Init,
        rendition: &str,
    ) -> Result<plurx_core::transcode::VodSharedAudioRendition, plurx_core::fmp4::Fmp4Error> {
        use plurx_core::transcode::VodSharedAudioRendition;
        #[cfg(unix)]
        if let Some(prepared) = &self.prepared_truehd {
            if init.bytes != prepared.reader.init().bytes {
                return Err(plurx_core::fmp4::Fmp4Error::Unsupported(
                    "prepared TrueHD init changed".into(),
                ));
            }
            return VodSharedAudioRendition::from_prepared_truehd(
                init,
                rendition,
                &self.source_object_version,
                &prepared.witness,
                Arc::clone(&prepared.plan),
            );
        }
        let recipe = self.shared_audio.as_ref().ok_or_else(|| {
            plurx_core::fmp4::Fmp4Error::Unsupported("rendition has no soundtrack recipe".into())
        })?;
        VodSharedAudioRendition::from_verified_init(
            &self.plan,
            recipe,
            init,
            rendition,
            &self.source_object_version,
        )
    }

    pub(crate) fn needs_generation_child(&self) -> bool {
        #[cfg(unix)]
        if self.prepared_truehd.is_some() {
            return false;
        }
        true
    }

    pub(crate) fn is_source_copy(&self) -> bool {
        #[cfg(unix)]
        if self.prepared_truehd.is_some() {
            return true;
        }
        self.shared_audio
            .as_ref()
            .is_some_and(plurx_core::transcode::VodSharedAudioRecipe::is_source_copy)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn prefer_split_source_audio(
        &mut self,
        source: &std::fs::File,
        held_probe: &str,
        stream: &plurx_core::domain::AudioStream,
        manager: &crate::transcode::TranscodeManager,
        file: &plurx_core::domain::MediaFile,
        reporter: &str,
        layout: Option<&crate::transcode::VodCopyLayout>,
    ) -> bool {
        self.probe_split_source_audio(source, held_probe, stream, manager, file, reporter, layout)
            .await
            .is_some()
    }

    #[allow(clippy::too_many_arguments)]
    async fn probe_split_source_audio(
        &mut self,
        source: &std::fs::File,
        held_probe: &str,
        stream: &plurx_core::domain::AudioStream,
        manager: &crate::transcode::TranscodeManager,
        file: &plurx_core::domain::MediaFile,
        reporter: &str,
        layout: Option<&crate::transcode::VodCopyLayout>,
    ) -> Option<()> {
        let track = self.shared_audio.as_mut()?;
        let probe: serde_json::Value = serde_json::from_str(held_probe).ok()?;
        let ordinal = usize::try_from(stream.index).ok()?;
        let observed = probe
            .get("streams")?
            .as_array()?
            .iter()
            .filter(|value| {
                value.get("codec_type").and_then(serde_json::Value::as_str) == Some("audio")
            })
            .nth(ordinal)?;
        let codec = stream.codec.as_str();
        let packet_ticks = match codec {
            "aac"
                if observed.get("profile")?.as_str()? == "LC"
                    && (observed.get("codec_tag_string")?.as_str()? == "mp4a"
                        || probe
                            .get("format")?
                            .get("format_name")?
                            .as_str()?
                            .split(',')
                            .any(|name| name == "matroska")) =>
            {
                1024
            }
            "ac3" | "eac3" => 1536,
            _ => return None,
        };
        let channels = u16::try_from(stream.channels?).ok()?;
        let rate = u32::try_from(stream.sample_rate?).ok()?;
        if !plurx_core::transcode::VodSourceAudio::supports_format(codec, channels, rate)
            || observed.get("codec_name")?.as_str()? != codec
            || observed.get("sample_rate")?.as_str()?.parse::<u32>().ok()? != rate
            || observed.get("channels")?.as_u64()? != u64::from(channels)
        {
            return None;
        }
        let index = u32::try_from(observed.get("index")?.as_u64()?).ok()?;
        let time_base = observed.get("time_base")?.as_str()?;
        let window = source_audio_probe_window(layout);
        // An issued layout has no other form, so its read runs to the end of
        // its window. A fresh start stops one that cannot finish in time.
        let expected = layout
            .is_none_or(crate::transcode::VodCopyLayout::pending)
            .then(|| {
                crate::copy_analysis::packet_scan::expected_packets(
                    file.duration_ms,
                    rate,
                    packet_ticks,
                )
            })
            .flatten();
        let probe = |remaining| async move {
            const MAX_BYTES: usize = 64 * 1024 * 1024;
            match expected {
                Some(expected) => {
                    crate::ffmpeg::held_source_audio_packets_in_time(
                        source, index, remaining, MAX_BYTES, expected,
                    )
                    .await
                }
                None => {
                    crate::ffmpeg::held_source_audio_packets(
                        source,
                        index,
                        remaining,
                        MAX_BYTES as u64,
                    )
                    .await
                }
            }
        };
        #[cfg(unix)]
        let evidence = crate::copy_analysis::packet_work::foreground(
            manager,
            self.store.as_ref(),
            file,
            &self.source_object_version,
            crate::copy_analysis::packet_work::Contract {
                stream: index,
                ordinal: stream.index,
                codec: codec.into(),
                channels,
                rate,
                time_base: time_base.into(),
                origin: self.source_clock.origin_microseconds(),
                ticks: packet_ticks,
                clock_reporter: reporter.to_owned(),
                scanner: String::new(),
            },
            window,
            probe,
        )
        .await?;
        #[cfg(not(unix))]
        let evidence = {
            let _ = (manager, file, reporter);
            source_audio_packet_evidence(
                &probe(window).await.ok()?,
                index,
                time_base,
                self.source_clock.origin_microseconds(),
                packet_ticks,
                rate,
            )?
        };
        track
            .select_source_copy(plurx_core::transcode::VodSourceAudio::at_rate(
                codec,
                channels,
                rate,
                evidence.clock_tolerance,
                evidence.packets.clone(),
            )?)
            .then_some(())
    }

    pub(crate) fn resources(&self) -> TranscodeResourceEstimate {
        if self.shared_audio.is_some() {
            TranscodeResourceEstimate {
                hardware_slot: false,
                cpu_threads: if self.is_source_copy() {
                    SOURCE_COPY_CPU_THREADS
                } else {
                    plurx_core::transcode::VOD_SHARED_AUDIO_CPU_THREADS
                },
                decoder_threads: Some(1),
            }
        } else {
            self.resources
        }
    }

    pub(crate) fn media_plan(&self, duration_ms: i64) -> plurx_core::segplan::SegmentPlan {
        #[cfg(unix)]
        if let Some(prepared) = &self.prepared_truehd {
            return (*prepared.plan).clone();
        }
        if let Some(audio) = &self.shared_audio {
            audio.plan_on_grid(duration_ms, self.grid)
        } else {
            // Typed audio delivery owns the budget; a copied or downmixed
            // track is never planned at the transitional scalar rate.
            let audio_rate = if self.plan.options().input_has_audio {
                self.options.audio_budget_kbps()
            } else {
                0
            };
            self.grid.plan(
                duration_ms,
                u64::from(self.options.video_bitrate_kbps.saturating_add(audio_rate)) * 1000,
            )
        }
    }

    /// Container-inclusive delivery ceiling, enforced before publication and
    /// again on cached child delivery. Average rate stays unknown for JIT media.
    pub(crate) fn continuous_peak_bps(
        &self,
        plan: &plurx_core::segplan::SegmentPlan,
    ) -> Option<u64> {
        #[cfg(unix)]
        if self.prepared_truehd.is_some() {
            return plan
                .entries
                .iter()
                .map(|entry| {
                    let bits = u128::from(entry.est_bytes) * 8 * u128::from(plan.timescale);
                    u64::try_from(bits.div_ceil(u128::from(entry.duration_ticks)))
                        .unwrap_or(u64::MAX)
                })
                .max();
        }
        if self.shared_audio.is_none()
            && (self.plan.options().input_has_audio
                || self.options.video_sample_envelope
                    != plurx_core::transcode::VideoSampleEnvelope::ContinuousAvcHigh50)
        {
            return None;
        }
        if self.is_source_copy() {
            return self
                .shared_audio
                .as_ref()?
                .source_copy_rates()
                .map(|rates| rates.0);
        }
        let shortest = plan
            .entries
            .iter()
            .map(|entry| entry.duration_ticks)
            .min()?;
        if shortest == 0 || plan.timescale == 0 {
            return None;
        }
        let (rate, burst) = if self.shared_audio.is_some() {
            (
                u128::from(self.options.audio_bitrate_kbps) * 2_000,
                64 * 1024 * 8,
            )
        } else {
            let nominal = u128::from(self.options.video_bitrate_kbps) * 1_000;
            (nominal * 3, nominal * 2 + 256 * 1024 * 8)
        };
        u64::try_from(rate + (burst * u128::from(plan.timescale)).div_ceil(u128::from(shortest)))
            .ok()
    }

    /// Container-inclusive budget for both roles of one encoded VOD producer.
    pub(crate) fn projected_vod_peak_bps(
        &self,
        plan: &plurx_core::segplan::SegmentPlan,
    ) -> Option<u64> {
        let shortest = plan
            .entries
            .iter()
            .map(|entry| entry.duration_ticks)
            .min()?;
        if shortest == 0 || plan.timescale == 0 || !self.plan.options().input_has_audio {
            return None;
        }
        let video_rate = u128::from(self.options.video_bitrate_kbps) * 1_000;
        let audio_rate = u128::from(self.options.audio_budget_kbps()) * 1_000;
        let burst = video_rate * 2 + 512 * 1024 * 8;
        let risk = video_rate * 3 + audio_rate * 2;
        u64::try_from(risk + (burst * u128::from(plan.timescale)).div_ceil(u128::from(shortest)))
            .ok()
    }

    /// The rate this continuous rendition needs from a link: the encoder's
    /// VBV cap for video, the configured rate for the shared soundtrack. It is
    /// the same figure the candidate catalog advertises for the encode route,
    /// split by role. [`Self::continuous_peak_bps`] stays the publication
    /// ceiling; nothing enforces this value, and it is always below it.
    pub(crate) fn continuous_sustained_bps(&self) -> Option<u64> {
        #[cfg(unix)]
        if self.prepared_truehd.is_some() {
            return None;
        }
        if self.is_source_copy() {
            let recipe = self.shared_audio.as_ref()?;
            return recipe.source_copy_rates().map(|rates| rates.1);
        }
        if self.shared_audio.is_some() {
            return Some(u64::from(self.options.audio_bitrate_kbps) * 1000);
        }
        if self.plan.options().input_has_audio
            || self.options.video_sample_envelope
                != plurx_core::transcode::VideoSampleEnvelope::ContinuousAvcHigh50
        {
            return None;
        }
        Some(plurx_core::transcode::vbv_maxrate_bps(
            self.options.video_bitrate_kbps,
        ))
    }

    pub(crate) fn continuous_object_fits(
        &self,
        plan: &plurx_core::segplan::SegmentPlan,
        index: u32,
        bytes: u64,
    ) -> Option<bool> {
        let peak = self.continuous_peak_bps(plan)?;
        let entry = plan.entry(index)?;
        Some(
            u128::from(bytes) * 8 * u128::from(plan.timescale)
                <= u128::from(peak) * u128::from(entry.duration_ticks),
        )
    }

    pub fn args(&self, file: &MediaFile, start_seconds: f64, duration_seconds: f64) -> Vec<String> {
        let mut options = self.options.clone();
        options.start_seconds = start_seconds;
        let execution = TranscodeExecution::from_options(file, &options, Pacing::unpaced(), ".")
            .expect("frozen VOD execution remains valid");
        #[cfg(target_os = "linux")]
        if let Some(runtime) = &self.dv_runtime {
            return runtime
                .window_encoder_args(file, &self.plan, &execution, self.grid, duration_seconds)
                .expect("verified reconstructed VOD recipe remains valid");
        }
        if let Some(audio) = &self.shared_audio {
            // This input is the source duration, not an already rounded plan
            // end. Re-rounding the latter could add another whole video frame.
            let duration_ms = (duration_seconds * 1_000.0).round() as i64;
            let end_seconds = audio.end_ticks_on_grid(duration_ms, self.grid) as f64
                / f64::from(audio.source_copy().map_or(
                    plurx_core::transcode::VOD_AUDIO_RATE,
                    plurx_core::transcode::VodSourceAudio::sample_rate,
                ));
            audio
                .args_with_source_clock(&execution, end_seconds, self.source_clock)
                .expect("frozen soundtrack execution remains valid")
        } else {
            vod_pipe_args_with_source_clock(
                file,
                &self.plan,
                &execution,
                self.grid,
                duration_seconds,
                self.reorder_frames,
                self.source_clock,
            )
        }
    }

    /// The encoder that produces this encoding's bytes when it is an admitted,
    /// permitted processing graph: the graph's window encoder, never the
    /// software source-decode plan that only built its input contract. `None`
    /// for every ordinary encoding, whose plan encoder is the delivered one.
    /// The one place that distinction is made; every report derives from it.
    pub(crate) fn processed_window_encoder(&self) -> Option<plurx_core::transcode::Encoder> {
        #[cfg(target_os = "linux")]
        if let Some(runtime) = &self.dv_runtime {
            if matches!(&self.dv_processing,
                plurx_core::transcode::dv_processing::DvSelection::Selected(plan)
                    if plurx_core::transcode::dv_processing::DvProductionRegistry.permits(plan))
            {
                return Some(runtime.encoder);
            }
        }
        None
    }

    /// Human label of the delivered encoder, for `StartInfo::encoder`.
    pub(crate) fn delivered_encoder_label(&self) -> &'static str {
        match self.processed_window_encoder() {
            Some(plurx_core::transcode::Encoder::Software) => "software (x265)",
            Some(encoder) => encoder.label(),
            None => self.plan.encoder().label(),
        }
    }

    /// FFmpeg name of the delivered video encoder, for the stream format a
    /// session publishes: the processing graph's completed-window encoder
    /// (`hevc_vaapi`, `hevc_nvenc`, `libx265`) when one is admitted, otherwise
    /// the frozen plan's output encoder.
    pub(crate) fn delivered_output_encoder(&self) -> String {
        self.processed_window_encoder()
            .and_then(|encoder| {
                self.plan
                    .completed_reconstructed_output(encoder)
                    .map(|output| output.encoder_name().to_owned())
            })
            .unwrap_or_else(|| self.plan.output_contract().output_encoder().to_owned())
    }

    pub fn preserves_processed_dv(&self) -> bool {
        matches!(&self.dv_processing,
            plurx_core::transcode::dv_processing::DvSelection::Selected(plan)
                if plurx_core::transcode::dv_processing::DvProductionRegistry.permits(plan)
                    && plan.destination() == plurx_core::transcode::dv_processing::DvDestination::Profile81)
    }
    /// Whether the admitted processing plan reconstructs the FEL; `None`
    /// when no plan is selected.
    pub fn delivered_output_grade(&self) -> plurx_core::transcode::OutputGrade {
        if matches!(&self.dv_processing, plurx_core::transcode::dv_processing::DvSelection::Selected(plan) if plan.destination() == plurx_core::transcode::dv_processing::DvDestination::Sdr)
        {
            plurx_core::transcode::OutputGrade::Sdr
        } else {
            self.options.pipeline.output_grade()
        }
    }
    pub fn processed_fel(&self) -> Option<bool> {
        match &self.dv_processing {
            plurx_core::transcode::dv_processing::DvSelection::Selected(plan)
                if plurx_core::transcode::dv_processing::DvProductionRegistry.permits(plan) =>
            {
                Some(plan.reconstructs_fel())
            }
            _ => None,
        }
    }
    /// Whether every segment opens on a picture that needs nothing before it.
    /// A processed window has its own encoder (`dv_segment`), and
    /// `validate_encoded_grid` refuses one that opens on anything but a clean
    /// random-access picture or reorders across it. Other recipes write many segments from one
    /// encoder and prove no join here.
    pub(crate) fn segments_start_closed(&self) -> bool {
        self.processed_fel().is_some()
    }
    pub(crate) fn processed_dv_supplemental(&self) -> Option<String> {
        if !self.preserves_processed_dv() {
            return None;
        }
        let plurx_core::transcode::dv_processing::DvSelection::Selected(plan) = &self.dv_processing
        else {
            return None;
        };
        plan.profile81_level()
            // Profile 8.1 is HDR10-compatible. Apple requires the compatibility
            // brand alongside VIDEO-RANGE=PQ to recognize the DV enhancement.
            .map(|level| format!("dvhe.08.{level:02}/db1p"))
    }

    pub(crate) fn processed_candidate_digest(
        &self,
        file: &MediaFile,
        planning: &crate::media_pool::PlanningBinding,
    ) -> Result<[u8; 32], String> {
        use plurx_core::transcode::dv_processing::{DvDestination, DvSelection};
        // HDR10-E and the reconstructed Profile 8.1 are both processed
        // candidates; the destination is part of their identity.
        let tag = match &self.dv_processing {
            DvSelection::Selected(plan) if plan.destination() == DvDestination::Sdr => {
                "plurx:processed-sdr-candidate:v1"
            }
            DvSelection::Selected(plan) if plan.destination() == DvDestination::Hdr10 => {
                "plurx:processed-hdr10-candidate:v1"
            }
            DvSelection::Selected(plan) if plan.destination() == DvDestination::Profile81 => {
                "plurx:processed-profile81-candidate:v1"
            }
            _ => return Err("candidate is not a completed processed recipe".into()),
        };
        if self.options.pipeline.output_grade() != plurx_core::transcode::OutputGrade::Hdr10
            || self.shared_audio.is_some()
        {
            return Err("candidate is not a completed processed recipe".into());
        }
        let duration = file
            .duration_ms
            .filter(|duration| *duration > 0)
            .ok_or("processed candidate requires the full source duration")?;
        let identity = self.identity(file, duration as f64 / 1000.0);
        let bytes = serde_json::to_vec(&(
            tag,
            planning,
            identity.size,
            identity.mtime_ms,
            identity.argv_fingerprint,
        ))
        .map_err(|error| error.to_string())?;
        Ok(Sha256::digest(bytes).into())
    }

    pub fn identity(&self, file: &MediaFile, duration_seconds: f64) -> SourceIdentity {
        #[cfg(unix)]
        if let Some(prepared) = &self.prepared_truehd {
            let mut hash = Sha256::new();
            hash.update(b"immutable-vod-prepared-truehd-v1\0");
            hash.update(prepared.witness.as_bytes());
            return SourceIdentity::new(
                file.size.max(0) as u64,
                file.mtime,
                hex::encode(hash.finalize()),
            );
        }
        let domain = if self.shared_audio.is_some() {
            b"immutable-vod-shared-aac-v1\0".as_slice()
        } else {
            b"immutable-vod-encoded-v1\0".as_slice()
        };
        self.identity_with_engine(file, duration_seconds, domain, &self.engine.digest)
    }

    /// The fixed Linux software finite profile binds a same-boot attested
    /// engine. Its namespace cannot collide with old process-scoped outputs.
    #[cfg(target_os = "linux")]
    pub(crate) fn finite_software_identity(
        &self,
        file: &MediaFile,
        duration_seconds: f64,
    ) -> Result<SourceIdentity, String> {
        let engine = self
            .engine
            .stable_software_digest()
            .ok_or("same-boot finite software engine identity unavailable")?;
        Ok(self.identity_with_engine(
            file,
            duration_seconds,
            b"immutable-vod-finite-software-v1\0",
            engine,
        ))
    }

    fn identity_with_engine(
        &self,
        file: &MediaFile,
        duration_seconds: f64,
        domain: &[u8],
        engine_digest: &str,
    ) -> SourceIdentity {
        let mut hash = Sha256::new();
        hash.update(domain);
        hash.update((self.source_object_version.len() as u64).to_le_bytes());
        hash.update(self.source_object_version.as_bytes());
        hash.update(self.source_clock.identity());
        hash.update(self.ffmpeg_build.as_bytes());
        hash.update(self.executable.digest.as_bytes());
        hash.update(engine_digest.as_bytes());
        if let plurx_core::transcode::dv_processing::DvSelection::Selected(plan) =
            &self.dv_processing
        {
            // Only a byte-changing qualified graph enters the output key.
            // Disabled/unavailable preferences keep the existing cache identity.
            hash.update(b"plurx.vod.dv-processing.v1\0");
            hash.update(plan.semantic_digest().as_str().as_bytes());
        }
        hash.update(
            self.shared_audio
                .as_ref()
                .map_or_else(
                    || self.plan.plan_digest(),
                    |audio| audio.digest().to_owned(),
                )
                .as_bytes(),
        );
        if self.shared_audio.is_none() {
            hash.update(b"vod-reorder-choice-v1\0");
            hash.update([u8::from(self.reorder_frames)]);
        }
        if self.hdr10plus.is_some() {
            // Only a carrying encoding changes its key; every other keeps
            // the identity it had.
            hash.update(plurx_core::transcode::vod_hdr10plus::HDR10PLUS_CARRIAGE_IDENTITY);
        }
        if let Some(generated) = &self.hdr10plus_generated {
            hash.update(b"plurx.vod.hdr10plus-generated.v1\0");
            hash.update(generated.version.as_bytes());
            hash.update(generated.digest.as_bytes());
        }
        for argument in self.args(file, 0.0, duration_seconds) {
            hash.update((argument.len() as u64).to_le_bytes());
            hash.update(argument.as_bytes());
        }
        // The same descriptor path may hold different selected subtitle
        // streams; argv alone cannot name their source-stream identity.
        if self.shared_audio.is_none() {
            if let Some(burn) = &self.options.subtitle_burn {
                hash.update(burn.subtitle_index.to_le_bytes());
                hash.update([u8::from(burn.bitmap)]);
            }
            if let Some(digest) = &self.subtitle_digest {
                hash.update(digest.as_bytes());
            }
        }
        SourceIdentity::new(
            file.size.max(0) as u64,
            file.mtime,
            hex::encode(hash.finalize()),
        )
    }
}

/// Hash the actual retained extraction output before handing its capability
/// to an encoder. The descriptor is rewound before publication to a recipe.
pub(crate) async fn digest_subtitle(file: &std::fs::File) -> Result<String, String> {
    use tokio::io::{AsyncReadExt, AsyncSeekExt};
    let mut input = tokio::fs::File::from_std(file.try_clone().map_err(|error| error.to_string())?);
    let read = async {
        input.rewind().await?;
        let mut hash = Sha256::new();
        // On the heap: an array here would sit inside this future and inside
        // every future that awaits it, and each of those is copied onto the
        // stack of the frame that polls it.
        let mut buffer = vec![0u8; 64 * 1024];
        let mut total = 0u64;
        loop {
            let count = input.read(&mut buffer).await?;
            if count == 0 {
                break;
            }
            total += count as u64;
            if total > 64 * 1024 * 1024 {
                return Err(std::io::Error::other("burn sidecar exceeds its size bound"));
            }
            hash.update(&buffer[..count]);
        }
        input.rewind().await?;
        Ok::<_, std::io::Error>(hex::encode(hash.finalize()))
    };
    tokio::time::timeout(std::time::Duration::from_secs(5), read)
        .await
        .map_err(|_| "hashing the held burn sidecar exceeded five seconds".to_owned())?
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod digest_subtitle_tests {
    /// The read buffer stays on the heap: inline it was 64 KiB of this future
    /// and of every future that awaits it.
    #[test]
    fn digest_subtitle_keeps_its_read_buffer_out_of_its_future() {
        let sidecar = tempfile::tempfile().expect("sidecar");
        let future = super::digest_subtitle(&sidecar);
        assert!(
            std::mem::size_of_val(&future) < 8 * 1024,
            "digest_subtitle future is {} bytes",
            std::mem::size_of_val(&future)
        );
    }
}

/// Pick a declared output cadence from probe evidence. VFR is deliberately
/// normalized by the production fps filter; this does not infer that the
/// source has constant inter-frame intervals.
pub(crate) fn frame_grid(probe: Option<&str>) -> Option<VodFrameGrid> {
    let probe: serde_json::Value = serde_json::from_str(probe?).ok()?;
    probe.get("streams")?.as_array()?.iter().find_map(|stream| {
        if stream.get("codec_type")?.as_str()? != "video" {
            return None;
        }
        ["avg_frame_rate", "r_frame_rate"].iter().find_map(|key| {
            let (numerator, denominator) = stream.get(key)?.as_str()?.split_once('/')?;
            VodFrameGrid::new(numerator.parse().ok()?, denominator.parse().ok()?)
        })
    })
}

#[cfg(test)]
mod resource_service_tests {
    use super::*;
    use plurx_core::process::observation::{Metric, UnknownReason};

    #[test]
    fn service_phase_polling_keeps_event_time_and_generation_frontier_boundary() {
        use plurx_core::resource_observation::WorkPhase;
        let now = Instant::now();
        let mut window = ActiveProductionWindow {
            generation: 7,
            active: true,
            ..Default::default()
        };
        for (seconds, entry, frontier) in [(0, 0, 4_000), (1, 1, 8_000), (2, 2, 12_000)] {
            window.observe_service(now + Duration::from_secs(seconds), 7, entry, frontier);
        }
        let phase_at = now + Duration::from_secs(3);
        window.reset_with_service_phase(phase_at, 7, false, WorkPhase::Paused);
        window.reset_with_service_phase(
            phase_at + Duration::from_millis(100),
            7,
            false,
            WorkPhase::Paused,
        );
        for second in [4, 10, 20] {
            let (event, _) = window
                .service
                .snapshot_with_sample(now + Duration::from_secs(second))
                .expect("accepted paused service sample remains available while polling");
            assert_eq!(
                (event.at, event.generation, event.phase, event.completed),
                (phase_at, 7, WorkPhase::Paused, 12_000)
            );
        }
        let successor_at = now + Duration::from_secs(21);
        window.reset_with_service_phase(successor_at, 8, true, WorkPhase::Preparing);
        let (event, observation) = window
            .service
            .snapshot_with_sample(successor_at)
            .expect("accepted successor generation service sample is available");
        assert_eq!(
            (event.at, event.generation, event.phase, event.completed),
            (successor_at, 8, WorkPhase::Preparing, 0)
        );
        assert_eq!(observation.interval_ms, 0);
        assert_eq!(observation.advancing_samples, 0);
        assert_eq!(
            observation.units_per_second,
            Metric::Unknown(UnknownReason::InsufficientEvidence)
        );
        assert!(window.evidence.is_none());
        assert!(
            window.points.is_empty(),
            "service diagnostics create no recipe/capacity proof"
        );
    }

    #[test]
    fn audio_service_observation_cannot_mint_video_recipe_proof() {
        let now = Instant::now();
        let mut window = ActiveProductionWindow {
            generation: 7,
            active: true,
            ..Default::default()
        };
        for (seconds, entry, frontier) in [(0, 0, 4_000), (1, 1, 8_000), (2, 2, 12_000)] {
            window.observe_service(now + Duration::from_secs(seconds), 7, entry, frontier);
        }
        assert_eq!(
            window
                .service
                .snapshot(now + Duration::from_secs(2))
                .expect("audio service")
                .units_per_second,
            Metric::Known(4_000)
        );
        assert!(window.evidence.is_none());
        assert!(window.points.is_empty());
    }

    #[test]
    fn service_window_rejects_wrong_generation_and_resets_at_missing_segments() {
        let now = Instant::now();
        let mut window = ActiveProductionWindow {
            generation: 7,
            active: true,
            ..Default::default()
        };
        window.observe_service(now, 8, 0, 4_000);
        assert!(window.service.snapshot(now).is_none());
        window.observe_service(now, 7, 0, 4_000);
        window.observe_service(now + Duration::from_secs(1), 7, 2, 12_000);
        let observation = window
            .service
            .snapshot(now + Duration::from_secs(1))
            .expect("reset");
        assert_eq!(observation.interval_ms, 0);
        assert_eq!(
            observation.units_per_second,
            Metric::Unknown(UnknownReason::InsufficientEvidence)
        );
        window.active = false;
        window.observe_service(now + Duration::from_secs(2), 7, 3, 16_000);
        assert_eq!(
            window
                .service
                .snapshot(now + Duration::from_secs(2))
                .expect("held")
                .completed,
            12_000
        );
    }
}

#[cfg(test)]
mod production_evidence_tests {
    use super::*;

    #[test]
    fn processed_helpers_measure_contiguous_windows_only_under_uninterrupted_exact_credit() {
        let admissions = Admissions::new();
        let reserve = || -> EncodePermit {
            admissions
                .try_admit_bundle(
                    2,
                    4,
                    &TranscodeResourceEstimate {
                        hardware_slot: true,
                        cpu_threads: 2,
                        decoder_threads: None,
                    },
                    Priority::Live,
                )
                .expect("bounded processing reservation")
                .into()
        };
        let first_credit = reserve();
        let other_credit = reserve();
        let now = Instant::now();
        let mut window = ActiveProductionWindow::default();
        window.begin_processed_window(1, 10, &first_credit);
        assert!(window
            .observe(now - Duration::from_secs(2), 1, 10, 44_000)
            .is_none());
        window.begin_processed_window(2, 11, &first_credit);
        assert!(
            window
                .observe(now - Duration::from_secs(1), 1, 11, 48_000)
                .is_none(),
            "old generation is fenced"
        );
        assert!(window
            .observe(now - Duration::from_secs(1), 2, 11, 48_000)
            .is_none());
        window.begin_processed_window(3, 12, &first_credit);
        let proof = window
            .observe(now, 3, 12, 52_000)
            .expect("two real contiguous intervals");
        assert_eq!(proof.milli_realtime, 4000);
        assert_eq!(proof.active_ms, 2000);
        assert_eq!(proof.completed_segments, 2);
        window.begin_processed_window(4, 13, &other_credit);
        assert!(
            window.evidence.is_none(),
            "different entitlement resets proof"
        );
        assert!(window.points.is_empty());
        window.observe(now, 4, 13, 56_000);
        window.begin_processed_window(5, 80, &other_credit);
        assert!(window.points.is_empty(), "seek resets proof");
        window.observe(now, 5, 80, 324_000);
        window.active = false;
        window.begin_processed_window(6, 81, &other_credit);
        assert!(window.points.is_empty(), "hold resets proof");
        window.observe(now - Duration::from_secs(16), 6, 81, 328_000);
        window.begin_processed_window(7, 82, &other_credit);
        assert!(window.points.is_empty(), "expired episode resets proof");
        drop(first_credit);
        drop(other_credit);
        assert_eq!(
            admissions.software_in_use(),
            0,
            "weak continuity cannot retain capacity"
        );
    }

    #[test]
    fn active_rate_excludes_startup_and_requires_two_complete_intervals() {
        let now = Instant::now();
        let mut window = ActiveProductionWindow {
            generation: 7,
            active: true,
            ..Default::default()
        };
        assert!(window.observe(now, 7, 10, 44_000).is_none());
        assert!(window
            .observe(now + Duration::from_secs(1), 7, 11, 48_000)
            .is_none());
        let proof = window
            .observe(now + Duration::from_secs(2), 7, 12, 52_000)
            .expect("two completed active intervals");
        assert_eq!(proof.milli_realtime, 4000);
        assert_eq!(proof.active_ms, 2000);
        assert_eq!(proof.completed_segments, 2);
    }

    #[test]
    fn production_proof_cannot_bridge_generation_hold_or_noncontiguous_seek() {
        let now = Instant::now();
        let mut window = ActiveProductionWindow {
            generation: 3,
            active: true,
            ..Default::default()
        };
        window.observe(now, 3, 1, 8_000);
        window.observe(now + Duration::from_secs(1), 3, 2, 12_000);
        assert!(window
            .observe(now + Duration::from_secs(2), 4, 3, 16_000)
            .is_none());
        assert!(window
            .observe(now + Duration::from_secs(3), 3, 50, 204_000)
            .is_none());
        assert!(window.evidence.is_none());
        assert_eq!(window.points.len(), 1);
        window.active = false;
        assert!(window
            .observe(now + Duration::from_secs(5), 3, 51, 208_000)
            .is_none());
        assert_eq!(window.points.len(), 1);
    }

    #[test]
    fn exact_recipe_production_proof_expires_without_refresh() {
        let proofs = CandidateProductionProofs::default();
        let recipe = [7; 32];
        proofs.record(
            recipe,
            ActiveProductionEvidence {
                milli_realtime: 1600,
                active_ms: 2500,
                completed_segments: 2,
                observed_at: Instant::now(),
            },
        );
        assert!(proofs.get(recipe).is_some());
        assert!(proofs.get([8; 32]).is_none());
        proofs.record(
            recipe,
            ActiveProductionEvidence {
                milli_realtime: 1600,
                active_ms: 2500,
                completed_segments: 2,
                observed_at: Instant::now() - Duration::from_secs(16),
            },
        );
        assert!(proofs.get(recipe).is_none());
    }
}

#[cfg(test)]
mod source_copy_admission_tests {
    use super::*;
    use plurx_core::store::SettingsStore;

    #[tokio::test]
    async fn processed_preparation_requests_background_yield_and_owns_actual_capacity() {
        let admissions = Admissions::new();
        let resources = TranscodeResourceEstimate {
            hardware_slot: true,
            cpu_threads: 5,
            decoder_threads: Some(1),
        };
        let background = admissions
            .try_admit_bundle(2, 5, &resources, Priority::Background)
            .expect("background occupies the pool");
        let pending = {
            let admissions = admissions.clone();
            tokio::spawn(async move {
                admit_frozen_preparation(
                    &admissions,
                    2,
                    5,
                    &resources,
                    Some(1),
                    Instant::now() + Duration::from_secs(2),
                )
                .await
            })
        };
        tokio::time::timeout(Duration::from_secs(1), async {
            while !admissions.live_capacity_is_waiting() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("foreground demand reaches background owner");
        assert!(
            !pending.is_finished(),
            "a running background owner is never discounted"
        );
        assert_eq!(admissions.software_in_use(), 5);
        drop(background);
        let owned = pending
            .await
            .expect("preparation task")
            .expect("reaped capacity admitted");
        assert_eq!(admissions.snapshot().live_waiting, 0);
        assert!(!admissions.live_capacity_is_waiting());
        assert_eq!(admissions.software_in_use(), 5);
        assert!(admissions
            .try_admit_bundle(2, 5, &resources, Priority::Background)
            .is_none());
        drop(owned);
        assert_eq!(admissions.software_in_use(), 0);
    }

    #[tokio::test]
    async fn processed_preparation_deadline_and_cancellation_release_foreground_demand() {
        let admissions = Admissions::new();
        let resources = TranscodeResourceEstimate {
            hardware_slot: false,
            cpu_threads: 5,
            decoder_threads: Some(1),
        };
        assert!(
            admit_frozen_preparation(&admissions, 2, 5, &resources, Some(1), Instant::now())
                .await
                .is_err(),
            "an idle pool cannot admit an expired preparation"
        );
        assert_eq!(admissions.software_in_use(), 0);
        assert_eq!(admissions.snapshot().live_waiting, 0);
        assert!(!admissions.live_capacity_is_waiting());
        let immediate = admit_frozen_preparation(
            &admissions,
            2,
            5,
            &resources,
            Some(1),
            Instant::now() + Duration::from_secs(1),
        )
        .await
        .expect("idle capacity admits without pressure");
        assert!(!admissions.live_capacity_is_waiting());
        assert_eq!(admissions.snapshot().live_waiting, 0);
        assert!(!admissions.live_capacity_is_waiting());
        drop(immediate);
        let held = admissions
            .try_admit_bundle(2, 5, &resources, Priority::Live)
            .expect("live owner");
        assert!(
            admit_frozen_preparation(&admissions, 2, 5, &resources, Some(1), Instant::now())
                .await
                .is_err()
        );
        assert_eq!(admissions.snapshot().live_waiting, 0);
        assert!(!admissions.live_capacity_is_waiting());
        assert!(admit_frozen_preparation(
            &admissions,
            2,
            4,
            &resources,
            Some(5),
            Instant::now() + Duration::from_secs(60)
        )
        .await
        .is_err());
        assert_eq!(admissions.snapshot().live_waiting, 0);
        assert!(!admissions.live_capacity_is_waiting());
        // Foreground work holds the capacity and nothing background can
        // yield: the preparation is refused at once, however long its
        // deadline, and registers no capacity demand.
        let started = Instant::now();
        assert!(admit_frozen_preparation(
            &admissions,
            2,
            5,
            &resources,
            Some(1),
            Instant::now() + Duration::from_secs(60),
        )
        .await
        .is_err());
        assert!(started.elapsed() < Duration::from_millis(500));
        assert_eq!(admissions.snapshot().live_waiting, 0);
        assert!(!admissions.live_capacity_is_waiting());
        assert_eq!(admissions.software_in_use(), 5);
        drop(held);
    }

    /// The reason names the resource that is short and only a saved limit
    /// that binds, never both resources because both were asked for.
    #[tokio::test]
    async fn a_processed_refusal_names_what_is_short_and_which_limit_was_saved() {
        let graph = TranscodeResourceEstimate {
            hardware_slot: true,
            cpu_threads: 9,
            decoder_threads: Some(1),
        };
        let hold = |hardware_slot, cpu_threads| TranscodeResourceEstimate {
            hardware_slot,
            cpu_threads,
            decoder_threads: None,
        };
        let needs = "DV processing needs a GPU slot and 9 CPU threads (4 renderer, 5 encoder)";
        for (held, hardware_limit, budget, saved, expected) in [
            (
                hold(true, 0),
                1,
                11,
                (true, true),
                "; 1 of 1 GPU sessions are in use; the GPU session limit is a saved setting",
            ),
            (
                hold(false, 6),
                1,
                11,
                (true, false),
                "; 6 of 11 CPU threads are in use",
            ),
            (
                hold(true, 6),
                1,
                11,
                (false, true),
                "; 1 of 1 GPU sessions are in use and 6 of 11 CPU threads are in use\
                 ; the CPU limit is a saved setting",
            ),
            (
                hold(false, 1),
                0,
                11,
                (true, false),
                " and this server's hardware transcode limit is 0\
                 ; the GPU session limit is a saved setting",
            ),
        ] {
            let admissions = Admissions::new();
            let _held = admissions
                .try_admit_bundle(1, 11, &held, Priority::Live)
                .expect("holder");
            let refusal = admit_processed_trial(
                &admissions,
                hardware_limit,
                budget,
                &graph,
                Instant::now() + Duration::from_secs(1),
            )
            .await
            .expect_err("refused");
            assert_eq!(
                refusal.processed_message(
                    &graph,
                    4,
                    crate::transcode::CapacityLimits {
                        hardware: hardware_limit,
                        software: budget,
                        hardware_saved: saved.0,
                        software_saved: saved.1,
                    }
                ),
                format!("{needs}{expected}")
            );
        }
    }

    /// The one case the wait exists for: background work owns the capacity,
    /// so the preparation registers its foreground demand (which tells that
    /// work to yield) and waits for the release, inside its deadline.
    #[tokio::test]
    async fn processed_preparation_waits_only_for_background_work_that_can_yield() {
        let admissions = Admissions::new();
        let resources = TranscodeResourceEstimate {
            hardware_slot: false,
            cpu_threads: 5,
            decoder_threads: Some(1),
        };
        let background = admissions
            .try_admit_bundle(2, 5, &resources, Priority::Background)
            .expect("background owner");
        assert!(admissions.background_is_active());
        let cancelled = tokio::time::timeout(
            Duration::from_millis(20),
            admit_frozen_preparation(
                &admissions,
                2,
                5,
                &resources,
                Some(1),
                Instant::now() + Duration::from_secs(60),
            ),
        )
        .await;
        assert!(cancelled.is_err(), "held background capacity is waited for");
        assert_eq!(admissions.snapshot().live_waiting, 0);
        assert!(!admissions.live_capacity_is_waiting());
        let releasing = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(30)).await;
            drop(background);
        });
        let admitted = admit_frozen_preparation(
            &admissions,
            2,
            5,
            &resources,
            Some(1),
            Instant::now() + Duration::from_secs(5),
        )
        .await
        .expect("the yielded capacity admits the preparation");
        releasing.await.expect("release task");
        assert_eq!(admissions.software_in_use(), 5);
        drop(admitted);
        assert_eq!(admissions.software_in_use(), 0);
        assert!(!admissions.live_capacity_is_waiting());
    }

    /// A split soundtrack's copy admitted under a speculative prime registers
    /// no live wait, so it can never be foreground pressure that cancels the
    /// successor it is preparing; the same copy as live demand does.
    #[tokio::test]
    async fn a_speculative_source_copy_registers_no_live_wait_under_background() {
        let store = plurx_core::store::SqliteStore::open_in_memory().expect("policy store");
        store
            .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "4")
            .await
            .expect("policy");
        let admissions = Admissions::new();
        let held = admissions
            .try_admit_software(4, 4, Priority::Background)
            .expect("background owns the pool");
        let before = admissions.live_waits_registered();
        assert!(matches!(
            EncodePermit::try_source_copy_as(
                &admissions,
                &store,
                Priority::Speculative,
                crate::admission::DemandOwner::playback("successor"),
            )
            .await,
            SourceCopyPermitRead::Capacity
        ));
        assert_eq!(
            admissions.live_waits_registered(),
            before,
            "a speculative copy must not register foreground demand"
        );
        assert!(matches!(
            EncodePermit::try_source_copy_as(
                &admissions,
                &store,
                Priority::Live,
                crate::admission::DemandOwner::playback("viewer"),
            )
            .await,
            SourceCopyPermitRead::Capacity
        ));
        assert_eq!(admissions.live_waits_registered(), before + 1);
        assert!(!admissions.live_is_waiting());
        drop(held);
    }

    /// The handoff gap `admit_live` closes. A copy start waiting for CPU must
    /// stay queued across its attempts, or background work is not told to
    /// yield and may take the capacity back in the gap between two of them.
    #[tokio::test]
    async fn a_source_copy_wait_stays_queued_until_capacity_frees() {
        let store = plurx_core::store::SqliteStore::open_in_memory().expect("policy store");
        store
            .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "4")
            .await
            .expect("policy");
        let admissions = Admissions::new();
        let copy = TranscodeResourceEstimate {
            hardware_slot: false,
            cpu_threads: SOURCE_COPY_CPU_THREADS,
            decoder_threads: Some(1),
        };
        let held = admissions
            .try_admit_bundle(1, 4, &copy, Priority::Live)
            .expect("the whole software pool");
        let waiting = {
            let admissions = admissions.clone();
            tokio::spawn(async move {
                EncodePermit::admit_source_copy(
                    &admissions,
                    &store,
                    Instant::now() + Duration::from_secs(10),
                )
                .await
            })
        };
        tokio::time::timeout(Duration::from_secs(5), async {
            while !admissions.live_is_waiting() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("the copy start queues");
        // Several refused attempts later, it is still the one queued start.
        tokio::time::sleep(crate::transcode::ADMISSION_POLL * 3).await;
        assert_eq!(admissions.snapshot().live_waiting, 1);
        assert!(
            admissions.live_capacity_is_waiting(),
            "a genuinely blocked source copy still preempts preparation"
        );
        assert!(!waiting.is_finished());
        drop(held);
        let admitted = tokio::time::timeout(Duration::from_secs(5), waiting)
            .await
            .expect("the freed capacity admits the waiter")
            .expect("admission task");
        assert!(matches!(admitted, SourceCopyPermitRead::Admitted(_)));
        assert_eq!(admissions.snapshot().live_waiting, 0);
        assert!(
            !admissions.live_capacity_is_waiting(),
            "grant releases capacity pressure"
        );
        assert_eq!(admissions.software_in_use(), SOURCE_COPY_CPU_THREADS);
        drop(admitted);
        assert_eq!(admissions.software_in_use(), 0);
    }

    #[tokio::test]
    async fn source_copy_policy_consumes_modes_without_treating_rollback_cache_as_intent() {
        use plurx_core::resource_settings::{CapacityUpdate, LimitChoice};
        use plurx_core::store::keys;
        let store = plurx_core::store::SqliteStore::open_in_memory().expect("policy store");
        store
            .put_settings(&[(keys::MAX_HW_SESSIONS, "0"), (keys::SW_POOL_THREADS, "0")])
            .await
            .expect("legacy conservative zeros");
        assert_eq!(source_copy_policy(&store).await, Some((0, 0)));
        let snapshot = store
            .resource_capacity_snapshot()
            .await
            .expect("snapshot")
            .expect("schema");
        assert!(store
            .put_resource_capacity(&CapacityUpdate {
                expected_revision: snapshot.revision,
                hardware_sessions: Some(LimitChoice::Automatic),
                software_pool_threads: Some(LimitChoice::Automatic),
            })
            .await
            .expect("explicit Automatic choice"));
        assert_eq!(
            source_copy_policy(&store).await,
            Some((
                crate::admission::DEFAULT_MAX_HW_SESSIONS,
                crate::admission::software_budget()
            ))
        );
        assert_eq!(
            crate::transcode::TranscodeManager::software_budget_of(&store).await,
            crate::admission::software_budget(),
            "every other path ignores the rollback cache too"
        );
        assert_eq!(
            store
                .get_setting(keys::SW_POOL_THREADS)
                .await
                .expect("rollback cache"),
            Some("0".into())
        );
        store
            .put_setting(keys::SW_POOL_THREADS, "0")
            .await
            .expect("old same-value writer");
        assert_eq!(
            source_copy_policy(&store).await,
            Some((crate::admission::DEFAULT_MAX_HW_SESSIONS, 0))
        );
    }

    /// A budget below the copy's own estimate cannot change during one wait,
    /// which reads policy once, so it is refused without waiting out the
    /// deadline or leaving a queued start behind.
    #[tokio::test]
    async fn a_source_copy_wait_refuses_an_insufficient_budget_at_once() {
        let store = plurx_core::store::SqliteStore::open_in_memory().expect("policy store");
        store
            .put_setting(plurx_core::store::keys::SW_POOL_THREADS, "3")
            .await
            .expect("policy");
        let admissions = Admissions::new();
        let read = tokio::time::timeout(
            Duration::from_secs(2),
            EncodePermit::admit_source_copy(
                &admissions,
                &store,
                Instant::now() + Duration::from_secs(30),
            ),
        )
        .await
        .expect("refused without waiting for the deadline");
        assert!(matches!(read, SourceCopyPermitRead::Capacity));
        assert_eq!(admissions.snapshot().live_waiting, 0);
        assert_eq!(admissions.software_in_use(), 0);
    }

    /// The Air (Profile 5) refusal: the viewer's own incumbent (6 threads and
    /// a slot) leaves too little of an 11-thread budget for the trial (9 and a
    /// slot). The trial records the bundle it was refused for; retried with
    /// the reservation its incumbent left, it admits in one attempt and never
    /// registers a pool waiter.
    #[tokio::test]
    async fn a_processed_trial_records_its_refusal_and_admits_with_its_claim() {
        let admissions = Admissions::new();
        let trial = TranscodeResourceEstimate {
            hardware_slot: true,
            cpu_threads: 9,
            decoder_threads: Some(1),
        };
        let incumbent = admissions
            .try_admit_bundle(
                2,
                11,
                &TranscodeResourceEstimate {
                    hardware_slot: true,
                    cpu_threads: 6,
                    decoder_threads: None,
                },
                Priority::Live,
            )
            .expect("the viewer's incumbent");
        let scope = Arc::new(ProcessedTrialAdmission::default());
        let refused = PROCESSED_TRIAL_ADMISSION
            .scope(
                Arc::clone(&scope),
                admit_processed_trial(
                    &admissions,
                    2,
                    11,
                    &trial,
                    Instant::now() + std::time::Duration::from_secs(1),
                ),
            )
            .await;
        assert!(
            matches!(
                refused,
                Err(FrozenRefusal::Pool(crate::admission::BundleRefusal {
                    cause: crate::admission::RefusalCause::Capacity {
                        hardware: false,
                        software: true,
                    },
                    software_used: 6,
                    ..
                }))
            ),
            "foreground capacity is refused at once, for the CPU alone"
        );
        assert_eq!(
            scope.needed(),
            Some(trial),
            "the refusal names the exact bundle"
        );
        assert!(!scope.never_fits(), "held capacity can still be released");
        let small = Arc::new(ProcessedTrialAdmission::default());
        let refused = PROCESSED_TRIAL_ADMISSION
            .scope(
                Arc::clone(&small),
                admit_processed_trial(
                    &admissions,
                    2,
                    8,
                    &trial,
                    Instant::now() + std::time::Duration::from_secs(1),
                ),
            )
            .await;
        assert!(matches!(refused, Err(FrozenRefusal::OverBudget)));
        assert!(small.never_fits(), "a budget below the bundle is final");
        let no_gpu = Arc::new(ProcessedTrialAdmission::default());
        let refused = PROCESSED_TRIAL_ADMISSION
            .scope(
                Arc::clone(&no_gpu),
                admit_processed_trial(
                    &admissions,
                    0,
                    11,
                    &trial,
                    Instant::now() + std::time::Duration::from_secs(1),
                ),
            )
            .await;
        assert!(matches!(refused, Err(FrozenRefusal::NoGpuAllowed)));
        assert!(no_gpu.never_fits(), "a node allowed no GPU slot is final");
        assert!(
            no_gpu.needed().is_none(),
            "no incumbent is asked to yield for it"
        );
        drop(incumbent);
        let token = admissions.reserve_for_handoff(&trial, std::time::Duration::from_secs(5));
        assert!(
            admissions
                .try_admit_bundle(2, 11, &trial, Priority::Live)
                .is_none(),
            "reserved"
        );
        let claim = crate::vodserve::TrialClaim::reserved_for_test(token);
        let scope = Arc::new(ProcessedTrialAdmission::with_claim(Arc::clone(&claim)));
        let admitted = PROCESSED_TRIAL_ADMISSION
            .scope(
                scope,
                admit_processed_trial(
                    &admissions,
                    2,
                    11,
                    &trial,
                    Instant::now() + std::time::Duration::from_secs(1),
                ),
            )
            .await
            .expect("the trial admits with its own viewer's reservation");
        assert_eq!(
            admissions.snapshot().live_waiting,
            0,
            "no pool waiter at any point"
        );
        assert_eq!(
            admissions.snapshot().reservations,
            0,
            "the reservation was consumed"
        );
        drop(admitted);
    }
}
