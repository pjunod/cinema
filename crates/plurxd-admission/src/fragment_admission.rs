//! Capacity admissions a background job holds while it runs on the heavy
//! lane: the fragment admission (with an optional second bundle for a
//! heavier step), the encoded-preparation admission, and the producer poll
//! interval. A leaf below transcode: the transcode manager admits them;
//! background, subtitle, probe and library work only carries them.

use std::sync::Arc;
use std::time::Duration;

/// How often a running producer checks whether a viewer wants its slot.
///
/// Short, because this interval *is* the latency a viewer pays to preempt it:
/// a quarter-second of polling plus a kill is well inside the five seconds a
/// live start is willing to queue, and the poll itself costs nothing.
pub const PRODUCER_POLL: Duration = Duration::from_millis(250);

/// Recheck whether an existing admission may keep running as demand changes.
#[async_trait::async_trait]
pub trait FragmentWorker: Sync {
    fn background_park_refused(&self) -> bool;
    fn park_fragment(&self, admission: &FragmentAdmission) -> bool;
    async fn try_unpark_fragment(&self, admission: &FragmentAdmission) -> bool;
    fn fragment_worker_idle(&self, admission: &FragmentAdmission) -> bool;
    fn speech_capacity_available(&self, admission: &FragmentAdmission) -> bool;
    /// Whether new work could take a restart admission now: false once a
    /// planned-restart drain has started. Work carried on an admission it
    /// already holds checks this before starting another job.
    fn restart_admission_open(&self) -> bool;
}

/// Translation, transcription and model installation use the same live capacity pool.
#[async_trait::async_trait]
pub trait SubtitleCapacity: FragmentWorker {
    async fn admit_fragment(&self, threads: usize) -> Option<FragmentAdmission>;
    async fn admit_speech(&self) -> Option<FragmentAdmission>;
    async fn admit_speech_queued(
        &self,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Option<FragmentAdmission>;
    async fn admit_progressive_speech(
        &self,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Option<FragmentAdmission>;
    /// The same preempting viewer admission for a text translation a viewer
    /// waits on, sized to the text engine's thread pool.
    async fn admit_viewer_text(
        &self,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Option<FragmentAdmission>;
    /// A text translation a viewer watches is asking for its next slice, so
    /// whole-file soundtrack preparation leaves it the turns.
    fn note_viewer_text(&self);
    /// Queue a requested finish (no viewer) for the next safe heavy turn.
    async fn admit_background_progressive_speech_queued(
        &self,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Option<FragmentAdmission>;
    async fn speech_capacity_observation(&self) -> (usize, usize, bool);
    /// Whether this node's one heavy lane, and the idle node it needs, are
    /// free right now. Takes nothing.
    fn heavy_turn_is_free(&self) -> bool;
    /// Take one of the node's hardware sessions for `admission`, so its
    /// speech attempt can run on the GPU. It never waits: a refusal carries
    /// why and the attempt runs on the CPU engine. The session gives way to
    /// any other holder and is released with the admission.
    async fn claim_speech_gpu(&self, admission: &FragmentAdmission) -> Result<(), &'static str>;
    /// Why [`Self::claim_speech_gpu`] would be refused right now, if it
    /// would be.
    async fn speech_gpu_refusal(&self) -> Option<&'static str>;
}

/// Read verification can reacquire a speculative slot, without job or producer authority.
#[async_trait::async_trait]
pub trait ReadCapacity: Send + Sync {
    async fn read_attestation_limits(&self) -> (usize, usize);
    fn admit_read_attestation(
        &self,
        limits: (usize, usize),
    ) -> Option<crate::admission::TranscodePermit>;
}
/// The demand of idle-node maintenance whose children have no thread bound,
/// or whose bound has not been measured: the whole software budget, so the
/// uncertain cost stays charged (`TranscodeManager::admit_fragment` clamps
/// a demand to the budget).
pub const UNBOUNDED_MAINTENANCE_THREADS: usize = usize::MAX;

pub struct FragmentAdmission {
    /// Bounded qualification for an active playback successor, not maintenance.
    playback_qualification: bool,
    /// Maintenance work yields to explicit playback-qualification demand.
    /// Captions and playback qualification share the lane but do not yield to
    /// this maintenance-only signal.
    maintenance: bool,
    threads: usize,
    /// Runs beside live sessions instead of only on an idle node (the F+
    /// fit): it yields when a viewer waits for capacity, not whenever one
    /// holds some (`TranscodeManager::fragment_worker_idle`).
    coexist: bool,
    /// A second bundle the same background job admitted for a heavier step
    /// (the FEL qualification's GPU graph inside a title scan). It is the
    /// job's own capacity, so the idle check counts it as the job's.
    extension: std::sync::Mutex<Option<FragmentExtension>>,
    /// The hardware session a speech job's GPU engine runs under.
    speech_gpu: std::sync::Mutex<Option<crate::admission::YieldingHwSlot>>,
    // Release resources before handing the shared gate to the next waiter.
    // Both are absent only for a probe admission.
    // A parked admission keeps its heavy lane while lending the CPU bundle.
    _permit: std::sync::Mutex<Option<crate::admission::TranscodePermit>>,
    _heavy: Option<tokio::sync::OwnedSemaphorePermit>,
    /// The place of pictures that have the heavy lane among all the pictures
    /// a viewer waits for (`TranscodeManager::admit_wanted_artwork`).
    _beside: Option<tokio::sync::OwnedSemaphorePermit>,
    // Last: release original physical permits before the admission barrier.
    _restart_admission: plurxd_cluster::serving_fence::RestartAdmission,
}

impl plurx_core::process::bounded::OriginalWorkKeeper for FragmentAdmission {
    fn retain_uncertainty(&self, reason: plurx_core::process::bounded::OriginalWorkUncertainty) {
        self._restart_admission
            .retain_native_cleanup_uncertainty(reason);
    }
}

pub struct FragmentExtension {
    hardware: usize,
    threads: usize,
    // Held only for its Drop: the encode permit (crate::vodencode), whose
    // release returns the GPU slot and CPU threads.
    _permit: Box<dyn Send + Sync>,
}

fn locked<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl FragmentAdmission {
    /// A heavy-lane admission holding `permit` and `heavy`.
    pub fn admitted(
        restart_admission: plurxd_cluster::serving_fence::RestartAdmission,
        permit: crate::admission::TranscodePermit,
        heavy: tokio::sync::OwnedSemaphorePermit,
        threads: usize,
        playback_qualification: bool,
        maintenance: bool,
        coexist: bool,
    ) -> Self {
        Self {
            playback_qualification,
            maintenance,
            threads,
            coexist,
            extension: std::sync::Mutex::new(None),
            speech_gpu: std::sync::Mutex::new(None),
            _permit: Some(permit).into(),
            _heavy: Some(heavy),
            _beside: None,
            _restart_admission: restart_admission,
        }
    }

    /// Also hold `beside` for as long as this admission runs.
    #[must_use]
    pub fn beside(mut self, beside: tokio::sync::OwnedSemaphorePermit) -> Self {
        self._beside = Some(beside);
        self
    }

    /// Bounded qualification for an active playback successor.
    pub fn playback_qualification(&self) -> bool {
        self.playback_qualification
    }

    /// Maintenance work, which yields to playback-qualification demand.
    pub fn is_maintenance(&self) -> bool {
        self.maintenance
    }

    pub fn cpu_threads(&self) -> usize {
        self.threads
    }

    pub fn register_disposable_background(
        &self,
    ) -> Option<Arc<crate::admission::DisposableBackground>> {
        locked(&self._permit)
            .as_ref()?
            .register_disposable_background()
    }

    /// The admission a targeted library request runs under: `stat` and
    /// `ffprobe` on the files a caller named, holding no heavy-lane permit
    /// and no CPU or GPU reservation, so it is never refused because the
    /// heavy lane is busy and dropping it releases nothing. Fragment index,
    /// Dolby Vision title scan and cache work for what it places still queue
    /// on the heavy lane as before.
    pub fn probe_only(restart_admission: plurxd_cluster::serving_fence::RestartAdmission) -> Self {
        Self {
            threads: 1,
            coexist: false,
            playback_qualification: false,
            maintenance: false,
            extension: std::sync::Mutex::new(None),
            speech_gpu: std::sync::Mutex::new(None),
            _permit: std::sync::Mutex::new(None),
            _heavy: None,
            _beside: None,
            _restart_admission: restart_admission,
        }
    }

    /// Whether this admission coexists with live sessions (see `coexist`).
    pub fn coexists(&self) -> bool {
        self.coexist
    }

    pub fn is_probe_only(&self) -> bool {
        self._heavy.is_none()
    }

    /// Whether this admission is parked (see [`Self::park`]): it holds the
    /// heavy lane without its CPU permit.
    pub fn is_parked(&self) -> bool {
        self._heavy.is_some() && locked(&self._permit).is_none()
    }

    /// Give this job's CPU permit back while its children are verified
    /// stopped, so a viewer gets the capacity without the job losing what it
    /// has read. The heavy lane stays held: a stopped scanner is still the
    /// node's one resident heavy worker, and no other background job may
    /// start into the capacity lent to the viewer, so this job resumes
    /// first. Refused for a probe admission and while an extension (a GPU
    /// step) is installed, whose permit a child may share.
    pub fn park(&self) -> bool {
        if self.is_probe_only() || locked(&self.extension).is_some() {
            return false;
        }
        drop(locked(&self._permit).take());
        true
    }

    /// Reinstall the CPU permit a parked admission gave up.
    pub fn unpark(&self, permit: crate::admission::TranscodePermit) {
        *locked(&self._permit) = Some(permit);
    }

    /// A batch shares the already-reserved CPU budget and heavy permit.
    /// Whether this admission holds the background share of the pool
    /// exclusively (idle-node maintenance); false while parked.
    pub fn holds_background_exclusively(&self) -> bool {
        locked(&self._permit)
            .as_ref()
            .is_some_and(crate::admission::TranscodePermit::holds_background_exclusively)
    }

    pub fn probe_parallelism(&self) -> usize {
        self.threads.clamp(1, 2)
    }

    /// The hardware slots and CPU threads this job holds, its extension
    /// included.
    pub fn claimed(&self) -> (usize, usize) {
        if self.is_parked() {
            return (0, 0);
        }
        let extension = self
            .extension
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        extension.as_ref().map_or((0, self.threads), |extension| {
            (extension.hardware, self.threads + extension.threads)
        })
    }

    #[cfg(all(any(test, feature = "test-support"), target_os = "linux"))]
    pub fn has_extension(&self) -> bool {
        self.extension
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    }

    /// Record a second bundle this job admitted for a heavier step.
    /// `keeper` holds the bundle until [`Self::release_extension`] or until
    /// the admission drops. Returns false, dropping `keeper`, when the job
    /// already holds one.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub fn set_extension(
        &self,
        hardware: usize,
        threads: usize,
        keeper: Box<dyn Send + Sync>,
    ) -> bool {
        let extension = FragmentExtension {
            hardware,
            threads,
            _permit: keeper,
        };
        let mut slot = self
            .extension
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.is_some() {
            return false;
        }
        *slot = Some(extension);
        true
    }

    /// Whether the speech session this job holds still stands: `None` when
    /// it holds none, false once another holder has taken it.
    pub fn speech_gpu_standing(&self) -> Option<bool> {
        locked(&self.speech_gpu)
            .as_ref()
            .map(|slot| !slot.displaced())
    }

    /// Keep `slot` until this admission drops.
    pub fn hold_speech_gpu(&self, slot: crate::admission::YieldingHwSlot) {
        *locked(&self.speech_gpu) = Some(slot);
    }

    /// Release the extension's capacity (the job's heavier step is over).
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub fn release_extension(&self) {
        self.extension
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }

    /// An owned handle that releases the job's extension when dropped. It
    /// keeps the admission alive with it, so a detached reaper can hold it
    /// until the heavier step's children are reaped.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub fn extension_guard(self: &Arc<Self>) -> ExtensionGuard {
        ExtensionGuard(Arc::clone(self))
    }
}

/// Releases a job's admission extension ([`FragmentAdmission::set_extension`])
/// when dropped. Owned rather than borrowed, so whoever reaps the heavier
/// step's children can carry it past the step's own future.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub struct ExtensionGuard(Arc<FragmentAdmission>);

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl Drop for ExtensionGuard {
    fn drop(&mut self) {
        self.0.release_extension();
    }
}

/// One original encoded preparation claim retains both gates through its
/// publication/cleanup, even while the caller waits on a Store outcome.
pub struct EncodedPreparationAdmission {
    _heavy: tokio::sync::OwnedSemaphorePermit,
    _restart_admission: plurxd_cluster::serving_fence::RestartAdmission,
}

impl EncodedPreparationAdmission {
    pub fn new(
        heavy: tokio::sync::OwnedSemaphorePermit,
        restart_admission: plurxd_cluster::serving_fence::RestartAdmission,
    ) -> Self {
        Self {
            _heavy: heavy,
            _restart_admission: restart_admission,
        }
    }
}

pub struct OriginalDisposableSourceRead {
    admission: Arc<crate::fragment_admission::FragmentAdmission>,
    pressure: Arc<crate::admission::DisposableBackground>,
}

impl OriginalDisposableSourceRead {
    pub fn register(
        admission: Arc<crate::fragment_admission::FragmentAdmission>,
    ) -> Option<Arc<Self>> {
        let pressure = admission.register_disposable_background()?;
        Some(Arc::new(Self {
            admission,
            pressure,
        }))
    }

    pub fn cancellation(&self) -> tokio_util::sync::CancellationToken {
        self.pressure.cancel.clone()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn cleanup_unknown(&self) -> bool {
        self.pressure.cleanup_unknown()
    }

    /// The caller must join its original source and children before returning.
    /// An abandoned scope retains its exact admissions as unknown.
    pub async fn run<T>(self: Arc<Self>, work: impl std::future::Future<Output = T>) -> T {
        let keeper: Arc<dyn plurx_core::process::bounded::OriginalWorkKeeper> = self;
        let close = OriginalSourceReadClose::new(Arc::clone(&keeper));
        let result = plurx_core::process::bounded::with_original_work_keeper(keeper, work).await;
        close.settled();
        result
    }
}

impl plurx_core::process::bounded::OriginalWorkKeeper for OriginalDisposableSourceRead {
    fn retain_uncertainty(&self, reason: plurx_core::process::bounded::OriginalWorkUncertainty) {
        plurx_core::process::bounded::OriginalWorkKeeper::retain_uncertainty(
            self.admission.as_ref(),
            reason,
        );
        if self.pressure.mark_cleanup_unknown() {
            // Keep the exact CPU, heavy-lane and restart admissions charged
            // when this read loses its positive cleanup evidence.
            std::mem::forget((Arc::clone(&self.admission), Arc::clone(&self.pressure)));
        }
    }

    #[cfg(target_os = "linux")]
    fn requires_group_quiescence(&self) -> bool {
        true
    }
}

/// Preserve the exact original keeper until its caller positively settles.
pub struct OriginalSourceReadClose(
    Option<Arc<dyn plurx_core::process::bounded::OriginalWorkKeeper>>,
);

impl OriginalSourceReadClose {
    pub fn new(keeper: Arc<dyn plurx_core::process::bounded::OriginalWorkKeeper>) -> Self {
        Self(Some(keeper))
    }

    pub fn settled(mut self) {
        self.0 = None;
    }
}

impl Drop for OriginalSourceReadClose {
    fn drop(&mut self) {
        if let Some(original) = self.0.take() {
            original.retain_uncertainty(
                plurx_core::process::bounded::OriginalWorkUncertainty::CollectorDropped,
            );
        }
    }
}

/// The Developer switch for complete-output preparation queued by a VOD
/// start (`vod.output_preparation`). Off by default: one play must not start
/// a whole-title background encode nobody asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OutputPreparation {
    #[default]
    Off,
    /// Copy (remux) preparation only.
    Copy,
    /// Copy and encoded preparation.
    CopyAndEncoded,
}

impl OutputPreparation {
    pub const OFF: &'static str = "off";
    pub const COPY: &'static str = "copy";
    pub const COPY_AND_ENCODED: &'static str = "copy_and_encoded";

    /// Anything but the two enabling spellings is off.
    pub fn parse(value: Option<&str>) -> Self {
        match value.map(str::trim) {
            Some(Self::COPY) => Self::Copy,
            Some(Self::COPY_AND_ENCODED) => Self::CopyAndEncoded,
            _ => Self::Off,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => Self::OFF,
            Self::Copy => Self::COPY,
            Self::CopyAndEncoded => Self::COPY_AND_ENCODED,
        }
    }

    /// Whether a start may queue preparation of this kind.
    pub fn admits(self, encoded: bool) -> bool {
        match self {
            Self::Off => false,
            Self::Copy => !encoded,
            Self::CopyAndEncoded => true,
        }
    }

    /// The durable job kinds this mode lets a node claim.
    pub fn job_kinds(self) -> &'static [plurx_core::store::background_jobs::JobKind] {
        use plurx_core::store::background_jobs::JobKind;
        match self {
            Self::Off => &[],
            Self::Copy => &[JobKind::CopyOutputPrepare],
            Self::CopyAndEncoded => &[JobKind::CopyOutputPrepare, JobKind::EncodedOutputPrepare],
        }
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;

    fn admission() -> Arc<FragmentAdmission> {
        let restart = plurxd_cluster::serving_fence::ServingAuthority::always_ready()
            .try_restart_admission_now()
            .expect("restart admission");
        Arc::new(FragmentAdmission::probe_only(restart))
    }

    #[test]
    fn fragment_admission_extension_guard_releases_the_extension_only_when_dropped() {
        let admission = admission();
        let weak = Arc::downgrade(&admission);
        assert!(admission.set_extension(1, 2, Box::new(())));
        let guard = admission.extension_guard();
        assert_eq!(admission.claimed(), (1, 3));
        // The guard keeps the admission alive past its job's own handle,
        // as a detached reaper holds it.
        drop(admission);
        let admission = weak.upgrade().expect("held by the guard");
        assert_eq!(admission.claimed(), (1, 3), "still charged while held");
        drop(guard);
        assert_eq!(admission.claimed(), (0, 1), "released with the guard");
        drop(admission);
        assert!(weak.upgrade().is_none());
    }
}
