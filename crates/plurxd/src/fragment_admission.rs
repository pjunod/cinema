/// How often a running producer checks whether a viewer wants its slot.
///
/// Short, because this interval *is* the latency a viewer pays to preempt it:
/// a quarter-second of polling plus a kill is well inside the five seconds a
/// live start is willing to queue, and the poll itself costs nothing.
pub(crate) const PRODUCER_POLL: Duration = Duration::from_millis(250);

pub(crate) struct FragmentAdmission {
    /// Bounded qualification for an active playback successor, not maintenance.
    pub(super) playback_qualification: bool,
    /// Maintenance work yields to explicit playback-qualification demand.
    /// Captions and playback qualification share the lane but do not yield to
    /// this maintenance-only signal.
    pub(super) maintenance: bool,
    pub(super) threads: usize,
    /// Runs beside live sessions instead of only on an idle node (the F+
    /// fit): it yields when a viewer waits for capacity, not whenever one
    /// holds some ([`super::TranscodeManager::fragment_worker_idle`]).
    pub(super) coexist: bool,
    /// A second bundle the same background job admitted for a heavier step
    /// (the FEL qualification's GPU graph inside a title scan). It is the
    /// job's own capacity, so the idle check counts it as the job's.
    pub(super) extension: std::sync::Mutex<Option<FragmentExtension>>,
    // Release resources before handing the shared gate to the next waiter.
    // Both are absent only for a probe admission.
    pub(super) _permit: Option<crate::admission::TranscodePermit>,
    pub(super) _heavy: Option<tokio::sync::OwnedSemaphorePermit>,
    // Last: release original physical permits before the admission barrier.
    pub(super) _restart_admission: crate::serving_fence::RestartAdmission,
}

impl plurx_core::process::bounded::OriginalWorkKeeper for FragmentAdmission {
    fn retain_uncertainty(&self, reason: plurx_core::process::bounded::OriginalWorkUncertainty) {
        self._restart_admission
            .retain_native_cleanup_uncertainty(reason);
    }
}

pub(crate) struct FragmentExtension {
    pub(super) hardware: usize,
    pub(super) threads: usize,
    pub(super) _permit: crate::vodencode::EncodePermit,
}

impl FragmentAdmission {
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
    pub(super) fn probe_only(restart_admission: crate::serving_fence::RestartAdmission) -> Self {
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

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(super) fn install_extension(
        &self,
        permit: crate::admission::TranscodePermit,
    ) -> Option<crate::vodencode::EncodePermit> {
        let resources = permit.retained_resources();
        let hardware = usize::from(resources.hardware.is_some());
        let threads = resources
            .software
            .map_or(0, crate::admission::SwPermit::threads);
        let permit_handle = crate::vodencode::EncodePermit::from(permit);
        let extension = FragmentExtension {
            hardware,
            threads,
            _permit: permit_handle.clone(),
        };
        let mut slot = self
            .extension
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.is_some() {
            return None;
        }
        *slot = Some(extension);
        Some(permit_handle)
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
    pub(super) _heavy: tokio::sync::OwnedSemaphorePermit,
    pub(super) _restart_admission: crate::serving_fence::RestartAdmission,
}
