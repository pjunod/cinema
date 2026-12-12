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
pub(crate) const PRODUCER_POLL: Duration = Duration::from_millis(250);

/// Recheck whether an existing admission may keep running as demand changes.
pub(crate) trait FragmentWorker: Sync {
    fn fragment_worker_idle(&self, admission: &FragmentAdmission) -> bool;
    fn speech_capacity_available(&self, admission: &FragmentAdmission) -> bool;
}

/// Translation, transcription and model installation use the same live capacity pool.
#[async_trait::async_trait]
pub(crate) trait SubtitleCapacity: FragmentWorker {
    async fn admit_fragment(&self) -> Option<FragmentAdmission>;
    async fn admit_speech(&self) -> Option<FragmentAdmission>;
    async fn admit_speech_queued(
        &self,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Option<FragmentAdmission>;
    async fn admit_progressive_speech(
        &self,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Option<FragmentAdmission>;
    async fn admit_background_progressive_speech(&self) -> Option<FragmentAdmission>;
    async fn speech_capacity_observation(&self) -> (usize, usize, bool);
}

/// Read verification can reacquire a speculative slot, without job or producer authority.
#[async_trait::async_trait]
pub(crate) trait ReadCapacity: Send + Sync {
    async fn read_attestation_limits(&self) -> (usize, usize);
    fn admit_read_attestation(
        &self,
        limits: (usize, usize),
    ) -> Option<crate::admission::TranscodePermit>;
}

pub(crate) struct FragmentAdmission {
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
    // Release resources before handing the shared gate to the next waiter.
    // Both are absent only for a probe admission.
    _permit: Option<crate::admission::TranscodePermit>,
    _heavy: Option<tokio::sync::OwnedSemaphorePermit>,
    // Last: release original physical permits before the admission barrier.
    _restart_admission: plurxd_cluster::serving_fence::RestartAdmission,
}

impl plurx_core::process::bounded::OriginalWorkKeeper for FragmentAdmission {
    fn retain_uncertainty(&self, reason: plurx_core::process::bounded::OriginalWorkUncertainty) {
        self._restart_admission
            .retain_native_cleanup_uncertainty(reason);
    }
}

pub(crate) struct FragmentExtension {
    hardware: usize,
    threads: usize,
    // Held only for its Drop: the encode permit (crate::vodencode), whose
    // release returns the GPU slot and CPU threads.
    _permit: Box<dyn Send + Sync>,
}

impl FragmentAdmission {
    /// A heavy-lane admission holding `permit` and `heavy`.
    pub(crate) fn admitted(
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
            _permit: Some(permit),
            _heavy: Some(heavy),
            _restart_admission: restart_admission,
        }
    }

    /// Bounded qualification for an active playback successor.
    pub(crate) fn playback_qualification(&self) -> bool {
        self.playback_qualification
    }

    /// Maintenance work, which yields to playback-qualification demand.
    pub(crate) fn is_maintenance(&self) -> bool {
        self.maintenance
    }

    pub(crate) fn cpu_threads(&self) -> usize {
        self.threads
    }

    pub(crate) fn register_disposable_background(
        &self,
    ) -> Option<Arc<crate::admission::DisposableBackground>> {
        self._permit.as_ref()?.register_disposable_background()
    }

    /// The admission a targeted library request runs under: `stat` and
    /// `ffprobe` on the files a caller named, holding no heavy-lane permit
    /// and no CPU or GPU reservation, so it is never refused because the
    /// heavy lane is busy and dropping it releases nothing. Fragment index,
    /// Dolby Vision title scan and cache work for what it places still queue
    /// on the heavy lane as before.
    // pub(crate): its one caller, the transcode manager (admit_targeted_probe),
    // is outside this leaf, which has no narrower ancestor to name.
    pub(crate) fn probe_only(
        restart_admission: plurxd_cluster::serving_fence::RestartAdmission,
    ) -> Self {
        Self {
            threads: 1,
            coexist: false,
            playback_qualification: false,
            maintenance: false,
            extension: std::sync::Mutex::new(None),
            _permit: None,
            _heavy: None,
            _restart_admission: restart_admission,
        }
    }

    /// Whether this admission coexists with live sessions (see `coexist`).
    pub(crate) fn coexists(&self) -> bool {
        self.coexist
    }

    pub(crate) fn is_probe_only(&self) -> bool {
        self._heavy.is_none()
    }

    /// A batch shares the already-reserved CPU budget and heavy permit.
    pub(crate) fn probe_parallelism(&self) -> usize {
        self.threads.clamp(1, 2)
    }

    /// The hardware slots and CPU threads this job holds, its extension
    /// included.
    pub(crate) fn claimed(&self) -> (usize, usize) {
        let extension = self
            .extension
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        extension.as_ref().map_or((0, self.threads), |extension| {
            (extension.hardware, self.threads + extension.threads)
        })
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn has_extension(&self) -> bool {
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
    pub(crate) fn set_extension(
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

    /// Release the extension's capacity (the job's heavier step is over).
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn release_extension(&self) {
        self.extension
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take();
    }
}

/// One original encoded preparation claim retains both gates through its
/// publication/cleanup, even while the caller waits on a Store outcome.
pub(crate) struct EncodedPreparationAdmission {
    _heavy: tokio::sync::OwnedSemaphorePermit,
    _restart_admission: plurxd_cluster::serving_fence::RestartAdmission,
}

impl EncodedPreparationAdmission {
    pub(crate) fn new(
        heavy: tokio::sync::OwnedSemaphorePermit,
        restart_admission: plurxd_cluster::serving_fence::RestartAdmission,
    ) -> Self {
        Self {
            _heavy: heavy,
            _restart_admission: restart_admission,
        }
    }
}

pub(crate) struct OriginalDisposableSourceRead {
    admission: Arc<crate::fragment_admission::FragmentAdmission>,
    pressure: Arc<crate::admission::DisposableBackground>,
}

impl OriginalDisposableSourceRead {
    pub(crate) fn register(
        admission: Arc<crate::fragment_admission::FragmentAdmission>,
    ) -> Option<Arc<Self>> {
        let pressure = admission.register_disposable_background()?;
        Some(Arc::new(Self {
            admission,
            pressure,
        }))
    }

    pub(crate) fn cancellation(&self) -> tokio_util::sync::CancellationToken {
        self.pressure.cancel.clone()
    }

    #[cfg(test)]
    pub(crate) fn cleanup_unknown(&self) -> bool {
        self.pressure.cleanup_unknown()
    }

    /// The caller must join its original source and children before returning.
    /// An abandoned scope retains its exact admissions as unknown.
    pub(crate) async fn run<T>(self: Arc<Self>, work: impl std::future::Future<Output = T>) -> T {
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
pub(crate) struct OriginalSourceReadClose(
    Option<Arc<dyn plurx_core::process::bounded::OriginalWorkKeeper>>,
);

impl OriginalSourceReadClose {
    pub(crate) fn new(keeper: Arc<dyn plurx_core::process::bounded::OriginalWorkKeeper>) -> Self {
        Self(Some(keeper))
    }

    pub(crate) fn settled(mut self) {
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
