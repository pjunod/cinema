use super::*;

#[cfg(test)]
#[path = "attempt_child/settlement_tests.rs"]
mod settlement_tests;

/// Immutable publication identity for the cache location behind a session.
///
/// Integrity failures remove the row with all five fields as a compare-and-
/// delete. A request that started against generation A must never erase a
/// replacement generation B that another producer published meanwhile.
#[derive(Clone, PartialEq, Eq)]
pub(super) struct CachedLocationIdentity {
    pub(super) recipe_hash: String,
    pub(super) node_id: String,
    pub(super) storage_class: String,
    pub(super) generation_id: Option<String>,
    pub(super) relative_dir: String,
    pub(super) manifest_digest: Option<String>,
}

pub(super) enum CacheOfferVerdict {
    Pending {
        identity: CachedLocationIdentity,
        started_at: Instant,
    },
    Ready {
        identity: CachedLocationIdentity,
        verified: bool,
        observed_at: Instant,
    },
}

pub(super) struct CacheOfferVerification {
    pub(super) verified: bool,
    pub(super) revoke_shared_member: bool,
}

/// Immutable master-playlist inputs for one rolling generation. A mutable
/// library row or a later probe refresh must never change the advertised
/// presentation behind an already-issued capability.
#[derive(Clone)]
pub(super) struct FrozenHlsPresentation {
    pub(super) file: plurx_core::domain::MediaFile,
    pub(super) context: HlsContext,
    pub(super) contract_fingerprint: String,
    /// Present when the frozen source/session facts completely determine the
    /// master. AVC and other non-init-derived codec families are stable
    /// generation metadata; HEVC/Dolby Vision masters remain attempt media
    /// because their exact tier/profile may be normalized from `init.mp4`.
    pub(super) sealed_stable_master_contract: Option<String>,
}

impl FrozenHlsPresentation {
    #[cfg_attr(
        not(target_os = "linux"),
        allow(
            dead_code,
            reason = "Current finite/adaptive consumers are Linux-only; preserve this requested-capacity projection and portable metadata API for other platform callers."
        )
    )]
    pub(in crate::transcode) fn requested_heap_bytes(&self) -> Option<usize> {
        self.file
            .requested_heap_bytes()?
            .checked_add(self.context.requested_heap_bytes()?)?
            .checked_add(self.contract_fingerprint.capacity())?
            .checked_add(
                self.sealed_stable_master_contract
                    .as_ref()
                    .map_or(0, String::capacity),
            )
    }
}

impl FrozenHlsPresentation {
    pub(super) fn new(
        file: plurx_core::domain::MediaFile,
        context: HlsContext,
        kind: &SessionKind,
    ) -> Self {
        Self::from_contract(file, context, kind, None)
    }

    pub(super) fn from_contract(
        file: plurx_core::domain::MediaFile,
        context: HlsContext,
        kind: &SessionKind,
        contract: Option<&plurx_core::transcode::PresentationContract>,
    ) -> Self {
        Self::from_contract_and_rolling(file, context, kind, contract, None)
    }

    pub(super) fn from_rolling_artifact(
        file: plurx_core::domain::MediaFile,
        context: HlsContext,
        kind: &SessionKind,
        contract: Option<&plurx_core::transcode::PresentationContract>,
        artifact: &crate::vodserve::retained::RollingArtifact,
    ) -> Self {
        Self::from_contract_and_rolling(file, context, kind, contract, Some(artifact))
    }

    fn from_contract_and_rolling(
        mut file: plurx_core::domain::MediaFile,
        mut context: HlsContext,
        kind: &SessionKind,
        contract: Option<&plurx_core::transcode::PresentationContract>,
        artifact: Option<&crate::vodserve::retained::RollingArtifact>,
    ) -> Self {
        let normalized = contract.filter(|contract| contract.normalized_geometry().is_some());
        if let Some(contract) = normalized {
            context.bandwidth = context
                .codec_facts
                .as_ref()
                .and_then(FrozenHlsCodecFacts::retained_bandwidth)
                .or_else(|| contract.output_bandwidth());
            if let Some(codecs) = contract.hls_codecs() {
                // The normalized contract owns video identity. The producer's
                // frozen context already owns the actual delivered audio.
                let video = codecs.split(',').next().unwrap_or(&codecs);
                context.codecs = match context.codecs.split_once(',') {
                    Some((_, audio)) => format!("{video},{audio}"),
                    None => video.to_owned(),
                };
            }
        }
        if let SessionKind::Transcode { height } = kind {
            let geometry = if let Some(contract) = normalized {
                contract
                    .effective_width()
                    .zip(contract.effective_height())
                    .map(|(width, height)| (i64::from(width), i64::from(height)))
            } else {
                plurx_core::transcode::output_size(&file, *height)
            };
            file.width = geometry.map(|(width, _)| width);
            file.height = geometry.map(|(_, height)| height);
        }
        if let Some(artifact) = artifact {
            // Preserve qualified geometry/video/audio shaping; only the
            // privately acquired complete full-mux cost replaces prediction,
            // before fingerprint/hash sealing. No received rate grants this.
            context.bandwidth = artifact.bandwidth();
        }
        let mut identity = serde_json::json!({
            "version": 2,
            "file": &file,
            "kind": kind,
            "start_seconds": context.start_seconds,
            "media_origin_seconds": context.media_origin_seconds,
            "codecs": &context.codecs,
            "supplemental_codecs": &context.supplemental_codecs,
            "frame_rate": context.frame_rate,
        });
        if context.film_zero_seconds > 0 {
            identity["film_zero_seconds"] = serde_json::json!(context.film_zero_seconds);
        }
        // Preserve the exact legacy shape when component evidence is absent.
        if let Some(facts) = &context.codec_facts {
            identity["codec_facts"] = serde_json::json!(facts);
        }
        if let Some(bandwidth) = context.bandwidth {
            identity["output_bandwidth"] = serde_json::json!(bandwidth);
        }
        let contract_fingerprint = hex::encode(Sha256::digest(identity.to_string().as_bytes()));
        let master_requires_attempt_media = normalized.is_some()
            || context.codecs.split(',').next().is_some_and(|video| {
                let video = video.trim();
                ["hvc1", "hev1", "dvh1", "dvhe"]
                    .into_iter()
                    .any(|entry| video.starts_with(entry))
                    || (matches!(kind, SessionKind::Copy { .. }) && video.starts_with("avc1"))
            });
        let sealed_stable_master_contract =
            (!master_requires_attempt_media).then(|| contract_fingerprint.clone());
        Self {
            file,
            context,
            contract_fingerprint,
            sealed_stable_master_contract,
        }
    }
}

/// Shape the source row into the bytes an encoded-VOD recipe emits.
///
/// Width and height come from the same `output_size` decision. Carrying one
/// resolved coordinate with the requested height would advertise an aspect
/// ratio the encoder never produced, and an unprobed source must omit both.
pub(super) fn encoded_vod_presentation_file(
    mut file: plurx_core::domain::MediaFile,
    target_height: i64,
    grade: OutputGrade,
    contract: Option<&plurx_core::transcode::PresentationContract>,
) -> plurx_core::domain::MediaFile {
    let geometry = if let Some(contract) =
        contract.filter(|contract| contract.normalized_geometry().is_some())
    {
        contract
            .effective_width()
            .zip(contract.effective_height())
            .map(|(width, height)| (i64::from(width), i64::from(height)))
    } else {
        plurx_core::transcode::output_size(&file, target_height)
    };
    file.width = geometry.map(|(width, _)| width);
    file.height = geometry.map(|(_, height)| height);
    file.hdr = (grade == OutputGrade::Hdr10).then(|| "hdr10".to_owned());
    file.hdr_format = (grade == OutputGrade::Hdr10).then(|| "HDR10".to_owned());
    file.dolby_vision = Default::default();
    // Transfer/gamut and coded representation are independent. In particular,
    // completed SDR reconstruction retains the carrier's HEVC/Main10 encoder.
    file.bit_depth = Some(contract.map_or_else(
        || if grade == OutputGrade::Hdr10 { 10 } else { 8 },
        |contract| match contract.output_pixel_format() {
            "yuv420p10le" | "p010le" => 10,
            _ => 8,
        },
    ));
    file.video_codec = Some(
        contract
            .map_or_else(
                || {
                    if grade == OutputGrade::Hdr10 {
                        "hevc"
                    } else {
                        "h264"
                    }
                },
                |contract| contract.output_codec(),
            )
            .to_owned(),
    );
    file
}

/// The nominal cadence a measured average stands for.
///
/// `avg_frame_rate` is frames over duration, so a container with rounded
/// timestamps or a long last frame reports 23.992 for a 24 fps title. HLS
/// `FRAME-RATE` picks the TV's display mode, and no mode is 23.992. The
/// tolerance is half the 24000/1001-to-24 gap, so the two never swap; a rate
/// near no standard cadence is reported as measured.
fn nominal_frame_rate(measured: f64) -> f64 {
    const TOLERANCE: f64 = 0.000_499;
    const CADENCES: [f64; 13] = [
        24_000.0 / 1_001.0,
        24.0,
        25.0,
        30_000.0 / 1_001.0,
        30.0,
        48_000.0 / 1_001.0,
        48.0,
        50.0,
        60_000.0 / 1_001.0,
        60.0,
        100.0,
        120_000.0 / 1_001.0,
        120.0,
    ];
    CADENCES
        .into_iter()
        .find(|cadence| (measured / cadence - 1.0).abs() < TOLERANCE)
        .unwrap_or(measured)
}

pub(super) fn frozen_video_frame_rate(probe_json: Option<&str>) -> Option<f64> {
    fn fraction(raw: &str) -> Option<f64> {
        let (numerator, denominator) = raw.split_once('/')?;
        let numerator = numerator.parse::<f64>().ok()?;
        let denominator = denominator.parse::<f64>().ok()?;
        (numerator.is_finite() && denominator.is_finite() && denominator > 0.0)
            .then_some(numerator / denominator)
            .filter(|value| value.is_finite() && *value > 0.0)
    }

    let probe: serde_json::Value = serde_json::from_str(probe_json?).ok()?;
    probe.get("streams")?.as_array()?.iter().find_map(|stream| {
        (stream.get("codec_type")?.as_str()? == "video")
            .then(|| {
                stream
                    .get("avg_frame_rate")
                    .and_then(serde_json::Value::as_str)
                    .and_then(fraction)
                    .or_else(|| {
                        stream
                            .get("r_frame_rate")
                            .and_then(serde_json::Value::as_str)
                            .and_then(fraction)
                    })
                    .map(nominal_frame_rate)
            })
            .flatten()
    })
}

/// A process handle paired permanently with the actor attempt that installed
/// it. The attempt cannot be reconstructed from current session state: actor
/// admission advances before a replacement kills its predecessor, and that
/// exact overlap is where an untagged exit gets blamed on the successor.
#[cfg(test)]
pub(super) struct LifecycleTestPause {
    pub(super) reached: tokio::sync::Notify,
    pub(super) release: tokio::sync::Notify,
}

#[cfg(test)]
impl LifecycleTestPause {
    pub(super) fn new() -> Self {
        Self {
            reached: tokio::sync::Notify::new(),
            release: tokio::sync::Notify::new(),
        }
    }
}

/// The points of an attempt child's process supervisor that a test can pause
/// at (TRANSCODE-DECOMPOSITION-PLAN §3.9, M8).
///
/// The child holds one of these in every build and its supervisor task runs
/// through a clone of it, so the child's layout and the supervisor's await
/// points are the same in the test and release binaries. Production installs
/// [`NoopAttemptChildHooks`]; the test constructor installs
/// [`AttemptChildPauses`]. A paused hook's timing is still a test artefact:
/// what this makes identical is the struct and the set of await points, not
/// scheduling.
///
/// `Any` is a supertrait only so a test can reach the pauses it installed on
/// a child it did not construct itself.
pub(super) trait AttemptChildHooks: std::any::Any + Send + Sync {
    /// A signal command has re-authorized its exact attempt under the producer
    /// transition fence, before a flow signal reserves its applied slot. The
    /// fence is held here, so the point is synchronous in every build: it is
    /// not an await point in either.
    fn after_signal_authorization(&self);

    /// A flow signal (suspend or resume) holds its reserved applied slot, before
    /// the syscall. The fence is held, so this point is synchronous too.
    fn after_flow_reservation(&self);

    /// The exact attempt was sent its termination signal, before the
    /// supervisor can observe and publish the reap.
    fn before_reap_after_terminate(&self) -> HookFuture<'_>;
}

/// What production installs: every point does nothing, and the one
/// asynchronous point is already ready.
pub(super) struct NoopAttemptChildHooks;

impl AttemptChildHooks for NoopAttemptChildHooks {
    fn after_signal_authorization(&self) {}

    fn after_flow_reservation(&self) {}

    fn before_reap_after_terminate(&self) -> HookFuture<'_> {
        Box::pin(HookReady)
    }
}

/// How long either side of a [`SupervisorPause`] waits for the other before
/// giving up. Every race test meets its pause within milliseconds; the bound
/// only decides how long a broken one takes to report.
#[cfg(test)]
const SUPERVISOR_PAUSE_BOUND: Duration = Duration::from_secs(10);

/// A synchronous rendezvous between a race test and a supervisor held at one
/// of the fence points, where the transition fence is held and there is no
/// await point to park on.
///
/// The supervisor blocks a runtime worker thread here, which a runtime drop
/// cannot cancel, so both sides are bounded: a test that fails an assertion
/// while the supervisor is held must report that assertion rather than leave
/// the binary waiting forever on a thread nobody will release (PR #556
/// review). The test side releases through a [`SupervisorPauseHeld`] guard,
/// whose drop also runs while the test unwinds; the supervisor side lets
/// itself go after [`SUPERVISOR_PAUSE_BOUND`] in case the test never arrives.
#[cfg(test)]
pub(super) struct SupervisorPause {
    point: &'static str,
    bound: Duration,
    state: std::sync::Mutex<SupervisorPauseState>,
    changed: std::sync::Condvar,
}

#[cfg(test)]
#[derive(Default)]
struct SupervisorPauseState {
    reached: bool,
    released: bool,
}

/// The test's hold on a supervisor that reached its [`SupervisorPause`]. The
/// supervisor stays paused until this is released or dropped.
#[cfg(test)]
#[must_use = "dropping the hold releases the supervisor at once"]
pub(super) struct SupervisorPauseHeld<'a>(&'a SupervisorPause);

#[cfg(test)]
impl SupervisorPause {
    pub(super) fn new(point: &'static str) -> Arc<Self> {
        Self::with_bound(point, SUPERVISOR_PAUSE_BOUND)
    }

    pub(super) fn with_bound(point: &'static str, bound: Duration) -> Arc<Self> {
        Arc::new(Self {
            point,
            bound,
            state: std::sync::Mutex::new(SupervisorPauseState::default()),
            changed: std::sync::Condvar::new(),
        })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, SupervisorPauseState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The supervisor's side: announce the point, then wait to be released.
    /// Returns whether the test released it, as opposed to the bound running
    /// out.
    pub(super) fn hold(&self) -> bool {
        let mut state = self.state();
        state.reached = true;
        self.changed.notify_all();
        let (state, wait) = self
            .changed
            .wait_timeout_while(state, self.bound, |state| !state.released)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if wait.timed_out() {
            eprintln!(
                "attempt-child supervisor left the {} pause after {:?}: the test never released it",
                self.point, self.bound
            );
        }
        state.released
    }

    /// The test's side: wait until the supervisor holds this pause, and hold
    /// it there until the returned guard is released or dropped. Panics, so
    /// the test fails with the point's name, when the supervisor does not
    /// arrive within the bound.
    pub(super) fn wait_reached(&self) -> SupervisorPauseHeld<'_> {
        let state = self.state();
        let (state, _) = self
            .changed
            .wait_timeout_while(state, self.bound, |state| !state.reached)
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let reached = state.reached;
        drop(state);
        assert!(
            reached,
            "the attempt-child supervisor did not reach the {} pause within {:?}",
            self.point, self.bound
        );
        SupervisorPauseHeld(self)
    }

    fn release(&self) {
        self.state().released = true;
        self.changed.notify_all();
    }
}

#[cfg(test)]
impl SupervisorPauseHeld<'_> {
    /// Let the held supervisor continue.
    pub(super) fn release(self) {}
}

#[cfg(test)]
impl Drop for SupervisorPauseHeld<'_> {
    fn drop(&mut self) {
        self.0.release();
    }
}

/// The pauses the attempt-child race tests install: each point takes its slot
/// once, so only the first supervisor to reach it meets the test.
#[cfg(test)]
#[derive(Default)]
pub(super) struct AttemptChildPauses {
    signal_after_authorization: std::sync::Mutex<Option<Arc<SupervisorPause>>>,
    signal_after_flow_reservation: std::sync::Mutex<Option<Arc<SupervisorPause>>>,
    terminate_before_reap: std::sync::Mutex<Option<Arc<LifecycleTestPause>>>,
}

#[cfg(test)]
impl AttemptChildPauses {
    pub(super) fn pause_signal_after_authorization(&self, pause: Arc<SupervisorPause>) {
        Self::install(&self.signal_after_authorization, pause);
    }

    pub(super) fn pause_signal_after_flow_reservation(&self, pause: Arc<SupervisorPause>) {
        Self::install(&self.signal_after_flow_reservation, pause);
    }

    /// Pause the supervisor after exact-attempt termination has been
    /// requested but before it can observe and publish the terminal wait.
    pub(super) fn pause_terminate_before_reap(&self, pause: Arc<LifecycleTestPause>) {
        Self::install(&self.terminate_before_reap, pause);
    }

    fn take<T>(slot: &std::sync::Mutex<Option<T>>) -> Option<T> {
        slot.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    fn install<T>(slot: &std::sync::Mutex<Option<T>>, pause: T) {
        *slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(pause);
    }
}

#[cfg(test)]
impl AttemptChildHooks for AttemptChildPauses {
    fn after_signal_authorization(&self) {
        if let Some(pause) = Self::take(&self.signal_after_authorization) {
            pause.hold();
        }
    }

    fn after_flow_reservation(&self) {
        if let Some(pause) = Self::take(&self.signal_after_flow_reservation) {
            pause.hold();
        }
    }

    fn before_reap_after_terminate(&self) -> HookFuture<'_> {
        let pause = Self::take(&self.terminate_before_reap);
        Box::pin(async move {
            if let Some(pause) = pause {
                pause.reached.notify_one();
                pause.release.notified().await;
            }
        })
    }
}

pub(super) struct AttemptChild {
    pub(super) producer_attempt: u64,
    pid: Option<u32>,
    /// The reader that decides whether this attempt's output can be trusted.
    ///
    /// It lives with the child rather than with the session because it is
    /// scoped to one attempt: a successor gets its own counters, and a
    /// predecessor's fault must not follow the attempt that replaced it.
    terminal: Arc<std::sync::Mutex<Option<AttemptChildTerminal>>>,
    /// Actual supervisor ownership is separate from its early process latch.
    /// Cleanup must join this task, including its diagnostic drain and job
    /// lifetime, before dropping the slot or returning legacy admission.
    supervisor: tokio::sync::Mutex<AttemptSupervisorJoin>,
    join_runtime: tokio::runtime::Handle,
    commands: tokio::sync::mpsc::UnboundedSender<AttemptChildCommand>,
    pub(super) source_observer: Option<crate::source_custody::SourceObserver>,
}

enum AttemptSupervisorJoin {
    Running(tokio::task::JoinHandle<()>),
    Joined(Result<(), String>),
}

impl AttemptSupervisorJoin {
    async fn settle(&mut self) -> std::io::Result<()> {
        if let Self::Running(task) = self {
            // Borrow, never take, across the await. A cancelled or timed-out
            // cleanup leaves the same actual task available for the next try.
            let result = task.await.map_err(|error| error.to_string());
            *self = Self::Joined(result);
        }
        match self {
            Self::Joined(Ok(())) => Ok(()),
            Self::Joined(Err(error)) => Err(std::io::Error::other(format!(
                "producer supervisor failed before task settlement: {error}"
            ))),
            Self::Running(_) => unreachable!("supervisor join has completed"),
        }
    }
}

#[derive(Clone)]
enum AttemptChildTerminal {
    Exited(std::process::ExitStatus, Instant),
    WaitFailed(std::io::ErrorKind, String),
}

enum AttemptChildCommand {
    Signal {
        signal: crate::process_control::ProcessSignal,
        reply: tokio::sync::oneshot::Sender<std::io::Result<bool>>,
    },
    Terminate {
        reply: Option<tokio::sync::oneshot::Sender<std::io::Result<()>>>,
    },
}

impl AttemptChildTerminal {
    fn wait_result(&self) -> std::io::Result<()> {
        match self {
            Self::Exited(_, _) => Ok(()),
            Self::WaitFailed(kind, message) => Err(std::io::Error::new(*kind, message.clone())),
        }
    }
}

impl AttemptChild {
    /// Construct the child and, with it, the reader that decides whether its
    /// output can be trusted.
    ///
    /// The reader is a constructor argument rather than something attached
    /// afterwards, because the supervisor is spawned inside this function and
    /// takes the reader when the process ends: a child that is already dead
    /// when construction returns could otherwise reach that take before the
    /// reader was stored, and settle nothing at all.
    #[cfg(any(test, feature = "test-support"))]
    pub(super) fn new(
        producer_attempt: u64,
        mut child: Child,
        control: crate::playback_control::RollingControlHandle,
        diagnostics: Option<crate::decoder_health::ObservedDiagnostics>,
    ) -> Self {
        let child_job = Self::attach_fixture_job(&mut child);
        Self::new_with_source_job(
            producer_attempt,
            child,
            child_job,
            control,
            diagnostics,
            None,
            None,
        )
    }

    #[cfg(any(test, feature = "test-support"))]
    fn attach_fixture_job(child: &mut Child) -> Option<crate::process_control::ChildJob> {
        match crate::process_control::ChildJob::attach(child) {
            Ok(job) => Some(job),
            Err(error) => {
                let _ = child.start_kill();
                tracing::error!(
                    target: "plurxd::transcode",
                    %error, "child could not be assigned to its process job"
                );
                None
            }
        }
    }

    /// [`Self::new`], returning the pause points its supervisor runs through.
    /// A race test keeps this handle; the child stores no test-only copy.
    #[cfg(test)]
    pub(super) fn new_with_pauses(
        producer_attempt: u64,
        mut child: Child,
        control: crate::playback_control::RollingControlHandle,
        diagnostics: Option<crate::decoder_health::ObservedDiagnostics>,
    ) -> (Self, Arc<AttemptChildPauses>) {
        let child_job = Self::attach_fixture_job(&mut child);
        let pauses = Arc::new(AttemptChildPauses::default());
        let child = Self::new_with_hooks(
            producer_attempt,
            child,
            child_job,
            control,
            diagnostics,
            Arc::clone(&pauses) as Arc<dyn AttemptChildHooks>,
            None,
            None,
        );
        (child, pauses)
    }

    #[cfg(test)]
    pub(super) fn new_with_job(
        producer_attempt: u64,
        child: Child,
        child_job: Option<crate::process_control::ChildJob>,
        control: crate::playback_control::RollingControlHandle,
        diagnostics: Option<crate::decoder_health::ObservedDiagnostics>,
    ) -> Self {
        Self::new_with_hooks(
            producer_attempt,
            child,
            child_job,
            control,
            diagnostics,
            Arc::new(NoopAttemptChildHooks),
            None,
            None,
        )
    }

    pub(super) fn new_with_source_job(
        producer_attempt: u64,
        child: Child,
        child_job: Option<crate::process_control::ChildJob>,
        control: crate::playback_control::RollingControlHandle,
        diagnostics: Option<crate::decoder_health::ObservedDiagnostics>,
        custody: Option<crate::source_input::SourceInput>,
        object_render: Option<crate::object_render_stage::ObjectRenderStage>,
    ) -> Self {
        Self::new_with_hooks(
            producer_attempt,
            child,
            child_job,
            control,
            diagnostics,
            Arc::new(NoopAttemptChildHooks),
            custody,
            object_render,
        )
    }

    #[allow(clippy::too_many_arguments)] // everything one attempt owns
    fn new_with_hooks(
        producer_attempt: u64,
        mut child: Child,
        child_job: Option<crate::process_control::ChildJob>,
        control: crate::playback_control::RollingControlHandle,
        diagnostics: Option<crate::decoder_health::ObservedDiagnostics>,
        hooks: Arc<dyn AttemptChildHooks>,
        custody: Option<crate::source_input::SourceInput>,
        object_render: Option<crate::object_render_stage::ObjectRenderStage>,
    ) -> Self {
        let pid = child.id();
        // Owned by the supervisor alone. Nothing else may take it: two owners
        // would race for one handle, and whoever won would decide whether the
        // attempt got a receipt at all.
        let supervisor_diagnostics = std::sync::Mutex::new(diagnostics);
        let supervisor_control = control.clone();
        let terminal = Arc::new(std::sync::Mutex::new(None));
        let (commands, mut command_receiver) = tokio::sync::mpsc::unbounded_channel();
        let supervisor_terminal = Arc::clone(&terminal);
        let source_observer = custody.as_ref().map(|custody| custody.observer());
        let supervisor_hooks = Arc::clone(&hooks);
        let supervisor = tokio::spawn(async move {
            let _child_job = child_job;
            // The render feeds this child alone and stops with it.
            let object_render = object_render;
            let mut source_custody = custody;
            let mut command_open = true;
            let mut terminate_replies = Vec::new();
            let mut terminal = loop {
                if !command_open {
                    break Self::record_wait_result(&control, producer_attempt, child.wait().await);
                }
                tokio::select! {
                    // `Child::wait` is cancel safe. Poll it first so a ready
                    // reap always wins over a simultaneous signal command;
                    // the cached pid therefore cannot have been reused when
                    // the command branch runs.
                    biased;
                    result = child.wait() => {
                        break Self::record_wait_result(&control, producer_attempt, result);
                    }
                    command = command_receiver.recv() => {
                        let Some(command) = command else {
                            command_open = false;
                            continue;
                        };
                        match command {
                            AttemptChildCommand::Signal { signal, reply } => {
                                let flow_signal = matches!(
                                    signal,
                                    crate::process_control::ProcessSignal::Suspend
                                        | crate::process_control::ProcessSignal::Resume
                                );
                                let result = loop {
                                    let deferred = {
                                        let transition = control.lock_producer_transition();
                                        if control.current_producer_attempt() != producer_attempt
                                            || !control
                                                .producer_transition_is_live(&transition)
                                        {
                                            break Ok(false);
                                        }
                                        supervisor_hooks.after_signal_authorization();
                                        if flow_signal
                                            && !control.reserve_producer_flow_applied(
                                                &transition,
                                                producer_attempt,
                                            )
                                        {
                                            // Attempt changes and retirement
                                            // use this same fence, so after
                                            // the liveness check `false`
                                            // means only bounded capacity.
                                            true
                                        } else {
                                            if flow_signal {
                                                supervisor_hooks.after_flow_reservation();
                                            }
                                            // The syscall and successful
                                            // acknowledgement publication are
                                            // one exact-attempt transaction.
                                            // A failed syscall only releases
                                            // the reserved barrier slot.
                                            let result =
                                                signal_owned_pid(pid, producer_attempt, signal);
                                            if flow_signal {
                                                control.finish_producer_flow_applied(
                                                    &transition,
                                                    producer_attempt,
                                                    signal
                                                        == crate::process_control::ProcessSignal::Suspend,
                                                    matches!(&result, Ok(true)),
                                                );
                                            }
                                            break result;
                                        }
                                    };
                                    debug_assert!(deferred);
                                    // Never wait while holding the transition
                                    // fence: the actor needs that fence to
                                    // drain the barriers that make capacity.
                                    // After waking, re-authorize the attempt;
                                    // retirement or replacement may have won.
                                    if !control.wait_for_producer_flow_capacity().await {
                                        break Ok(false);
                                    }
                                };
                                let _ = reply.send(result);
                            }
                            AttemptChildCommand::Terminate { reply } => {
                                match signal_owned_pid(
                                    pid,
                                    producer_attempt,
                                    crate::process_control::ProcessSignal::Terminate,
                                ) {
                                    Ok(_) => {
                                        if let Some(reply) = reply {
                                            terminate_replies.push(reply);
                                        }
                                        supervisor_hooks.before_reap_after_terminate().await;
                                    }
                                    Err(error) => {
                                        if let Some(reply) = reply {
                                            let _ = reply.send(Err(error));
                                        } else {
                                            tracing::error!(
                                                target: "plurxd::transcode",
                                                producer_attempt,
                                                %error,
                                                "dropped producer could not be terminated"
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            };
            // Before anything else settles: a render still running would read its
            // closed pipe as a failure and signal a process already reaped.
            drop(object_render);
            if matches!(terminal, AttemptChildTerminal::WaitFailed(_, _)) {
                if let Some(custody) = source_custody.take() {
                    custody.cleanup_pending();
                }
            }
            // Process wait alone is not the original-input read join. A body
            // read may still be blocked in the daemon after FFmpeg died.
            if let Some(input) = source_custody.take() {
                if let Err(error) = input.close_and_wait().await {
                    terminal = AttemptChildTerminal::WaitFailed(
                        error.kind(),
                        format!("source input settlement: {error}"),
                    );
                }
            }
            *supervisor_terminal
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(terminal.clone());
            for reply in terminate_replies {
                let _ = reply.send(terminal.wait_result());
            }
            // The one place that knows how this attempt's process actually
            // ended, and the one place with no session lock held. §7.4 keeps
            // diagnostic completion separate from process exit: the receipt is
            // settled *after* the terminal is published, because a process can
            // exit long before its stderr reaches EOF and "the process
            // finished" is not "we saw everything it said".
            let diagnostics = supervisor_diagnostics
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take();
            if let Some(diagnostics) = diagnostics {
                let receipt = diagnostics
                    .settle(
                        crate::decoder_health::DIAGNOSTIC_DRAIN_BUDGET,
                        Self::attempt_exit_disposition(&terminal),
                    )
                    .await;
                report_producer_health(&format!("attempt {producer_attempt}"), &receipt);
                supervisor_control.observe_producer_diagnostics_complete(producer_attempt, receipt);
            }
        });
        Self {
            producer_attempt,
            pid,
            terminal,
            supervisor: tokio::sync::Mutex::new(AttemptSupervisorJoin::Running(supervisor)),
            join_runtime: tokio::runtime::Handle::current(),
            commands,
            source_observer,
        }
    }

    /// How this attempt's process ended, in the receipt's vocabulary.
    ///
    /// Only a process that exited zero on its own ran to the end of its input.
    /// Everything else — a non-zero exit, a signal, a wait this daemon could
    /// not perform — is a failed termination, and a failed termination never
    /// qualifies whatever its stream looked like.
    fn attempt_exit_disposition(
        terminal: &AttemptChildTerminal,
    ) -> crate::decoder_health::ExitDisposition {
        match terminal {
            AttemptChildTerminal::Exited(status, _) if status.success() => {
                crate::decoder_health::ExitDisposition::CleanEnd
            }
            AttemptChildTerminal::Exited(_, _) | AttemptChildTerminal::WaitFailed(_, _) => {
                crate::decoder_health::ExitDisposition::FailedTermination
            }
        }
    }

    fn record_wait_result(
        control: &crate::playback_control::RollingControlHandle,
        producer_attempt: u64,
        result: std::io::Result<std::process::ExitStatus>,
    ) -> AttemptChildTerminal {
        match result {
            Ok(status) => {
                Self::observe_status(control, producer_attempt, &status);
                AttemptChildTerminal::Exited(status, Instant::now())
            }
            Err(error) => {
                tracing::error!(
                    target: "plurxd::transcode",
                    producer_attempt,
                    %error,
                    "producer process exit could not be observed"
                );
                AttemptChildTerminal::WaitFailed(error.kind(), error.to_string())
            }
        }
    }

    pub(super) fn observe_status(
        control: &crate::playback_control::RollingControlHandle,
        producer_attempt: u64,
        status: &std::process::ExitStatus,
    ) {
        #[cfg(unix)]
        let signal = {
            use std::os::unix::process::ExitStatusExt as _;
            status.signal()
        };
        #[cfg(not(unix))]
        let signal = None;
        control.observe_producer_exit(producer_attempt, status.success(), status.code(), signal);
    }

    pub(super) fn try_wait_observed(
        &mut self,
        _control: &crate::playback_control::RollingControlHandle,
    ) -> std::io::Result<Option<std::process::ExitStatus>> {
        self.try_wait()
    }

    pub(super) fn try_wait(&mut self) -> std::io::Result<Option<std::process::ExitStatus>> {
        match self
            .terminal
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            None => Ok(None),
            Some(AttemptChildTerminal::Exited(status, _)) => Ok(Some(status)),
            Some(AttemptChildTerminal::WaitFailed(kind, message)) => {
                Err(std::io::Error::new(kind, message))
            }
        }
    }

    pub(super) fn id(&self) -> Option<u32> {
        self.terminal
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_none()
            .then_some(self.pid)
            .flatten()
    }

    pub(super) async fn signal(
        &self,
        signal: crate::process_control::ProcessSignal,
    ) -> std::io::Result<bool> {
        if self
            .terminal
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
        {
            return Ok(false);
        }
        let (reply, response) = tokio::sync::oneshot::channel();
        if self
            .commands
            .send(AttemptChildCommand::Signal { signal, reply })
            .is_err()
        {
            return self.signal_result_or_broken_pipe("producer exited before signal request");
        }
        match response.await {
            Ok(result) => result,
            Err(_) => {
                self.signal_result_or_broken_pipe("producer supervisor stopped before signaling")
            }
        }
    }

    #[cfg(test)]
    pub(super) async fn kill(&mut self) -> std::io::Result<()> {
        if let Some(terminal) = self
            .terminal
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            return terminal.wait_result();
        }
        let (reply, response) = tokio::sync::oneshot::channel();
        if self
            .commands
            .send(AttemptChildCommand::Terminate { reply: Some(reply) })
            .is_err()
        {
            return self.terminal_result_or_broken_pipe("producer exited before terminate request");
        }
        match response.await {
            Ok(result) => result,
            Err(_) => {
                self.terminal_result_or_broken_pipe("producer supervisor stopped before reaping")
            }
        }
    }

    /// Request SIGKILL without registering a response sender in the process
    /// supervisor. Prepublication repair observes the shared terminal latch,
    /// so a D-state child cannot accumulate one abandoned oneshot per retry.
    pub(super) fn request_termination(&self) -> std::io::Result<()> {
        if let Some(terminal) = self
            .terminal
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
        {
            return terminal.wait_result();
        }
        if self
            .commands
            .send(AttemptChildCommand::Terminate { reply: None })
            .is_err()
        {
            return self.terminal_result_or_broken_pipe("producer exited before terminate request");
        }
        Ok(())
    }

    /// Join the actual supervisor, not just its earlier process-exit notice.
    /// This proves only task/drain settlement and the root's observed wait;
    /// it is not a descendant-containment or physical-ledger close receipt.
    pub(super) async fn wait_for_settlement(&self) -> std::io::Result<()> {
        self.supervisor.lock().await.settle().await?;
        self.terminal_result_or_broken_pipe("producer supervisor joined without a terminal result")
    }

    fn terminal_result_or_broken_pipe(&self, message: &'static str) -> std::io::Result<()> {
        self.terminal
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .map_or_else(
                || Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, message)),
                |terminal| terminal.wait_result(),
            )
    }

    fn signal_result_or_broken_pipe(&self, message: &'static str) -> std::io::Result<bool> {
        if self
            .terminal
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
        {
            Ok(false)
        } else {
            Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, message))
        }
    }

    pub(super) fn terminal_exit_snapshot(
        &self,
    ) -> Option<crate::playback_control::RollingProducerExitSnapshot> {
        let terminal = self
            .terminal
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()?;
        let AttemptChildTerminal::Exited(status, observed_at) = terminal else {
            return None;
        };
        #[cfg(unix)]
        let signal = {
            use std::os::unix::process::ExitStatusExt as _;
            status.signal()
        };
        #[cfg(not(unix))]
        let signal = None;
        Some(crate::playback_control::RollingProducerExitSnapshot {
            success: status.success(),
            code: status.code(),
            signal,
            observed_idle_ms: observed_at.elapsed().as_millis().min(i64::MAX as u128) as i64,
        })
    }
}

impl Drop for AttemptChild {
    fn drop(&mut self) {
        let _ = self
            .commands
            .send(AttemptChildCommand::Terminate { reply: None });
        // Abandonment transfers the actual join to a cancellation-independent
        // owner; it never mints a settlement result or returns admission.
        let supervisor = std::mem::replace(
            self.supervisor.get_mut(),
            AttemptSupervisorJoin::Joined(Err("producer owner dropped".to_owned())),
        );
        if let AttemptSupervisorJoin::Running(supervisor) = supervisor {
            self.join_runtime.spawn(async move {
                if let Err(error) = supervisor.await {
                    tracing::error!(target: "plurxd::transcode", %error, "abandoned producer supervisor failed during join");
                }
            });
        }
    }
}

/// Signal a pid only from the task that owns and has not reaped its Child.
/// A biased, cancel-safe `Child::wait` select proves the pid is still reserved
/// before the command branch can reach this call.
fn signal_owned_pid(
    pid: Option<u32>,
    producer_attempt: u64,
    signal: crate::process_control::ProcessSignal,
) -> std::io::Result<bool> {
    let Some(pid) = pid else {
        return Ok(false);
    };
    crate::source_custody::signal_group(pid, signal).map_err(|error| {
        std::io::Error::new(
            error.kind(),
            format!("signaling producer attempt {producer_attempt}: {error}"),
        )
    })
}
