use super::*;

/// The two limits admission uses, resolved the way every path must: a saved
/// number counts unless the operator chose Automatic, which leaves that number
/// in the store only for older releases to fall back on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CapacityLimits {
    pub(crate) hardware: usize,
    pub(crate) software: usize,
    /// The limit is a number somebody saved, not this node's own default.
    pub(crate) hardware_saved: bool,
    pub(crate) software_saved: bool,
}

impl CapacityLimits {
    pub(crate) async fn read(store: &dyn plurx_core::store::Store) -> Self {
        let (hardware, software) = plurx_core::resource_settings::admission_pair(store)
            .await
            .unwrap_or_default();
        Self::resolve(hardware.as_deref(), software.as_deref())
    }

    /// The same limits from a snapshot a plan was accepted from. Its settings
    /// still hold the raw numbers; only its verified modes say which of them
    /// count.
    pub(crate) fn of_snapshot(
        capacity: &plurx_core::store::PlanningCapacity,
        settings: &std::collections::BTreeMap<String, String>,
    ) -> Self {
        Self::resolve(
            capacity.admission_value(settings, keys::MAX_HW_SESSIONS),
            capacity.admission_value(settings, keys::SW_POOL_THREADS),
        )
    }

    fn resolve(hardware: Option<&str>, software: Option<&str>) -> Self {
        let saved = |value: Option<&str>| -> Option<usize> {
            value.and_then(|value| value.trim().parse().ok())
        };
        let (hardware, software) = (saved(hardware), saved(software));
        Self {
            hardware: hardware.unwrap_or(DEFAULT_MAX_HW_SESSIONS),
            software: software.unwrap_or_else(crate::admission::software_budget),
            hardware_saved: hardware.is_some(),
            software_saved: software.is_some(),
        }
    }
}

impl TranscodeManager {
    /// Speaker-sidecar facts for one session this node serves: a muxed VOD
    /// session, else a live muxed rolling one. A split rendition, a failed
    /// rolling producer, an origin not known exactly, an unknown soundtrack
    /// and an unpinned session have none.
    pub async fn speaker_atmos_facts(
        &self,
        session_id: &str,
    ) -> Option<super::SpeakerAtmosSessionFacts> {
        if let Some(facts) = self.vod.speaker_atmos_facts(session_id).await {
            return Some(facts);
        }
        let session = self.sessions.lock().await.get(session_id).cloned()?;
        if session.native_split.is_some()
            || !session.media_origin_exact
            || session.failed.load(std::sync::atomic::Ordering::Acquire)
        {
            return None;
        }
        Some(super::SpeakerAtmosSessionFacts {
            file_id: session.file_id,
            source_version: session.speaker_atmos_source.get()?.clone(),
            audio_index: session.source_audio_index?,
            media_origin_seconds: session.media_origin_seconds,
        })
    }

    /// Facts from the exact primed attachment, fenced for their caller's
    /// synchronous projection. A durable response is not fresh processing
    /// authority; the guard keeps these owner-local facts bound to the
    /// requested preparation until that projection finishes.
    /// No release-transition lock may be held by the caller.
    pub async fn prepared_hls_facts(
        &self,
        session_id: &str,
        incarnation_id: &str,
    ) -> Option<(
        crate::vodserve::VodHlsFacts,
        tokio::sync::OwnedMutexGuard<()>,
    )> {
        let facts = self.vod.hls_facts(session_id).await?;
        let guard = self
            .vod
            .lock_preparation_owner(session_id, &facts.response_owner, incarnation_id)
            .await?;
        Some((facts, guard))
    }

    /// The VOD rendition's report with its display-target facts. A native
    /// split serves a reconstructed 8.1, which no display target applies to.
    pub async fn dv_effective_report_with_display(
        &self,
        session_id: &str,
        incarnation_id: &str,
    ) -> Option<(
        plurx_core::transcode::dv_processing::DvEffectiveProcessingReport,
        crate::vodserve::DvReportDisplay,
    )> {
        self.vod
            .dv_effective_report_with_display(session_id, incarnation_id)
            .await
    }

    pub async fn dv_effective_report(
        &self,
        session_id: &str,
        incarnation_id: &str,
    ) -> Option<plurx_core::transcode::dv_processing::DvEffectiveProcessingReport> {
        let vod = self
            .vod
            .dv_effective_report(session_id, incarnation_id)
            .await;
        if vod.is_some() {
            return vod;
        }
        let session = self.sessions.lock().await.get(session_id).cloned()?;
        let split = session.native_split.as_ref()?;
        split.active_ids()?;
        let lease = session.control.snapshot().await?;
        let demand = lease.demand.as_ref()?;
        if lease.retired || demand.render_state != crate::playback_control::RenderState::Rendering {
            return None;
        }
        let media_origin = (session.media_origin_seconds * 1_000.0).round() as i64;
        let position = demand.position_ms.saturating_sub(media_origin);
        let clock = session.publication.lock().await;
        let served = clock.served.as_ref().filter(|snapshot| {
            snapshot.producer_attempt == session.control.current_producer_attempt()
        })?;
        let index = session.segments.lock().await;
        let segment = index.segs.iter().find(|segment| {
            served.first_segment <= segment.index
                && segment.index <= served.last_segment
                && segment.start_ms <= position
                && position < segment.end_ms
        })?;
        let report = split.fel_at(
            u64::try_from(segment.index).ok()?,
            served.producer_attempt,
            incarnation_id,
        )?;
        if split.first_fel_presentation() {
            tracing::info!(target: "plurxd::transcode", session = %session_log_id(session_id),
                segment = segment.index, phase = "committed", mode = "native_server_splice",
                "prepared_replacement");
        }
        Some(report)
    }
    #[cfg(any(test, feature = "test-support"))]
    pub fn test_hold_source_software_capacity(&self) -> Option<crate::admission::SwPermit> {
        self.admissions
            .try_admit_software(4, 4, crate::admission::Priority::Live)
    }

    /// Describe a session that already exists, for an idempotent re-create.
    pub(super) async fn recover(&self, session_id: &str) -> Option<StartInfo> {
        if let Some(recovered) = self.vod.recovered_start(session_id).await {
            // An idempotent replay of a VOD create: repeat the persisted
            // answer, field for field, from the session record.
            let facts = self.vod.hls_facts(&recovered.start.session_id).await?;
            let encoding = facts.encoding.as_ref();
            return Some(StartInfo {
                hdr10plus_carried: facts.hdr10plus_generated_copy
                    || encoding.is_some_and(|encoding| encoding.hdr10plus.is_some()),
                hdr10plus_generated: facts.hdr10plus_generated_copy
                    || encoding.is_some_and(|encoding| encoding.hdr10plus_generated.is_some()),
                vod_copy_layout: recovered.start.vod_copy_layout,
                rolling_hls_layout: None,
                processed_dv_profile: encoding
                    .filter(|encoding| encoding.preserves_processed_dv())
                    .map(|_| 8),
                processed_fel: encoding.and_then(|encoding| encoding.processed_fel()),
                degraded_processing: None,
                retained_output: facts.response_owner.retained_output_facts(),
                audio_delivery: facts.audio_delivery,
                playlist_url: format!(
                    "/api/v1/hls/{}/{}.m3u8",
                    recovered.start.session_id,
                    if recovered.start.split {
                        "master"
                    } else {
                        "index"
                    },
                ),
                session_id: recovered.start.session_id,
                duration_ms: Some(recovered.start.duration_ms),
                start_seconds: 0.0,
                media_origin_seconds: 0.0,
                target_height: recovered.target_height,
                kind: recovered.kind,
                encoder: encoding.map_or("vod", |encoding| encoding.delivered_encoder_label()),
                grade: encoding.map_or_else(
                    || super::manager_candidates::copy_candidate_grade(&facts.file),
                    |encoding| encoding.delivered_output_grade(),
                ),
                vod: true,
                control_lease_timeout_ms: crate::playback_control::VOD_LEASE_TIMEOUT_MS,
            });
        }
        let session = self.sessions.lock().await.get(session_id).cloned()?;
        if session.failed.load(Relaxed) {
            return None;
        }
        let duration_ms = self
            .store
            .get_file(session.file_id)
            .await
            .ok()
            .flatten()
            .and_then(|f| f.duration_ms);
        let encoder = *session.encoder_label.lock().await;
        let rolling_hls_layout = session
            .native_split
            .as_ref()
            .and_then(|split| split.sealed_layout());
        // What the session's HDR10+ writer reports now, not at its start.
        let (hdr10plus_carried, hdr10plus_generated) =
            crate::hdr10plus_rolling::current(session_id);
        Some(StartInfo {
            hdr10plus_carried,
            hdr10plus_generated,
            vod_copy_layout: None,
            rolling_hls_layout: rolling_hls_layout.clone(),
            processed_dv_profile: None,
            processed_fel: None,
            degraded_processing: None,
            retained_output: None,
            audio_delivery: session.audio_delivery.clone(),
            playlist_url: format!(
                "/api/v1/hls/{session_id}/{}",
                rolling_hls_layout
                    .as_ref()
                    .map_or("index.m3u8", RollingHlsLayout::playlist_filename),
            ),
            session_id: session_id.to_owned(),
            duration_ms,
            start_seconds: session.start_seconds,
            media_origin_seconds: session.media_origin_seconds,
            target_height: session.target_height,
            kind: session.kind,
            encoder,
            grade: session.grade,
            vod: session.is_cached(),
            control_lease_timeout_ms: crate::playback_control::ROLLING_LEASE_TIMEOUT_MS,
        })
    }

    /// A numeric setting, or its default when unset or unparseable.
    pub(super) async fn num_setting<T>(&self, key: &str, default: T) -> T
    where
        T: std::str::FromStr + PartialOrd + Default,
    {
        match self.store.get_setting(key).await {
            Ok(value) => Self::parse_num_setting(value.as_deref(), default),
            Err(_) => default,
        }
    }

    /// A numeric setting's stored value, or `default` when absent,
    /// unparseable or negative: [`Self::num_setting`]'s rule for a value the
    /// caller already holds.
    pub(super) fn parse_num_setting<T>(value: Option<&str>, default: T) -> T
    where
        T: std::str::FromStr + PartialOrd + Default,
    {
        value
            .and_then(|v| v.trim().parse::<T>().ok())
            .filter(|n| *n >= T::default())
            .unwrap_or(default)
    }

    /// [`Self::num_setting`] over a settings map read with the rest of a plan.
    pub(super) fn num_from<T>(
        settings: &std::collections::BTreeMap<String, String>,
        key: &str,
        default: T,
    ) -> T
    where
        T: std::str::FromStr + PartialOrd + Default,
    {
        Self::parse_num_setting(settings.get(key).map(String::as_str), default)
    }

    /// How an HLS session's input should be paced, given the admin settings
    /// and what this ffmpeg build supports. `for_copy` picks the pre-5.1
    /// degradation (see [`crate::ffmpeg::PacingCaps::resolve`]). The settings
    /// come from the caller's one planning snapshot.
    pub(super) async fn pacing_from(rate: f64, burst: f64, for_copy: bool) -> Pacing {
        pacing_caps().await.resolve(rate, burst, for_copy)
    }

    /// Conservative shape guarantee for a peer whose serving contract may
    /// predate unconditional sliding playlists. Remote start v1 does not
    /// acknowledge the actual shape. Retain the old shared-setting guarantee
    /// for durable takeover recipes rather than claiming this binary's local
    /// behavior for an older worker. Local rolling serving never reads it.
    ///
    /// The two switches are read in one statement: the `||` they replace read
    /// the second only when the first was off, which is the common case, so
    /// one read is never more than it cost and usually one fewer.
    ///
    /// The create answers it from its plan (D3b), which carries both keys.
    pub async fn cluster_playlist_is_typeless(
        &self,
        plan: Option<&crate::transcode::start_plan::StartPlan>,
    ) -> bool {
        let on = |value: Option<&str>| value.is_some_and(|value| value.trim() == "1");
        if let Some(plan) = plan {
            return on(plan.setting(keys::HLS_TYPELESS_SLIDING))
                || on(plan.setting(keys::CLUSTER_SESSION_TAKEOVER_ENABLED));
        }
        let settings = self
            .store
            .get_settings(&[
                keys::HLS_TYPELESS_SLIDING,
                keys::CLUSTER_SESSION_TAKEOVER_ENABLED,
            ])
            .await
            .unwrap_or_default();
        let get = |key: &str| settings.get(key).map(String::as_str);
        on(get(keys::HLS_TYPELESS_SLIDING)) || on(get(keys::CLUSTER_SESSION_TAKEOVER_ENABLED))
    }

    /// Hardware slots in use, and the cap. The pair is the diagnostic: "2"
    /// alone says nothing, and a viewer being refused while the count sits at
    /// zero is a very different bug from one being refused at the cap.
    pub async fn hardware_slots(&self) -> (usize, usize) {
        (self.admissions.in_use(), self.max_hw_sessions().await)
    }

    /// The node's admission state, for background work outside the manager
    /// that must take and yield the same slots (the tone-map census).
    pub fn admissions(&self) -> crate::admission::Admissions {
        self.admissions.clone()
    }

    /// How many hardware transcodes this node will run at once.
    pub async fn max_hw_sessions(&self) -> usize {
        // A configured zero means "no hardware transcoding", which is a
        // legitimate thing to want on a box whose GPU is doing something else.
        self.capacity_limits().await.hardware
    }

    /// Both admission limits from one read, and which of them were saved.
    pub(crate) async fn capacity_limits(&self) -> CapacityLimits {
        CapacityLimits::read(&*self.store).await
    }

    /// Threads the software-encoder pool may hand out at once: every core
    /// but one unless the admin says otherwise ([`keys::SW_POOL_THREADS`]).
    /// The tests set the key, so the suite asserts policy rather than the
    /// build machine's core count.
    pub async fn software_budget(&self) -> usize {
        Self::software_budget_of(&*self.store).await
    }

    /// [`Self::software_budget`] read from `store`, for an owner that runs
    /// without the manager: a subtitle extraction flight admits its helper
    /// thread against this same budget.
    pub(crate) async fn software_budget_of(store: &dyn plurx_core::store::Store) -> usize {
        CapacityLimits::read(store).await.software
    }

    /// [`Self::software_budget`] from the create's plan (D3b), which carries
    /// [`keys::SW_POOL_THREADS`]; `None` reads it, as before.
    pub(crate) async fn software_budget_planned(
        &self,
        plan: Option<&crate::transcode::start_plan::StartPlan>,
    ) -> usize {
        match plan {
            Some(plan) => {
                CapacityLimits::of_snapshot(&plan.snapshot.capacity, &plan.snapshot.settings)
                    .software
            }
            None => self.software_budget().await,
        }
    }

    /// The encoder this node's capabilities resolve `prefer` (the stored
    /// [`keys::HWACCEL`] value; empty = auto) to, without a store read.
    pub fn encoder_for_preference(&self, prefer: &str) -> Encoder {
        self.caps
            .choose(self.encoder_override.as_deref().unwrap_or(prefer))
    }

    pub fn with_encoder_override(mut self, preference: Option<String>) -> Self {
        self.encoder_override = preference;
        self
    }

    super::errors::export_for_test_support! {
        /// Benchmarks share the background lane and reserve the software budget so
        /// production demand can preempt them before it waits for an encode slot.
        pub(crate) async fn admit_transcoder_benchmark(
            &self,
        ) -> Option<(
            tokio::sync::OwnedMutexGuard<()>,
            tokio::sync::OwnedSemaphorePermit,
            crate::admission::TranscodePermit,
        )> {
            if !self.pretranscode_worker_idle() {
                return None;
            }
            let lane = Arc::clone(&self.background_producer)
                .try_lock_owned()
                .ok()?;
            let heavy = Arc::clone(&self.background_heavy)
                .try_acquire_owned()
                .ok()?;
            let budget = self.software_budget().await;
            let estimate = crate::admission::TranscodeResourceEstimate {
                hardware_slot: self.caps.nvenc
                    || self.caps.qsv
                    || self.caps.vaapi
                    || self.caps.videotoolbox,
                cpu_threads: budget.max(crate::admission::benchmark_threads()),
                decoder_threads: None,
            };
            let permit = self.admissions.try_admit_bundle(
                self.max_hw_sessions().await,
                budget,
                &estimate,
                Priority::Background,
            )?;
            Some((lane, heavy, permit))
        }
    }

    pub(crate) fn transcoder_benchmark_must_yield(&self) -> bool {
        self.pretranscode_publication_yield_reason().is_some()
    }

    /// Choose the encoder given the admin preference setting (empty = auto).
    pub(super) async fn encoder(&self) -> Encoder {
        self.encoder_for_preference(&self.hwaccel_preference().await)
    }

    /// The stored [`keys::HWACCEL`] preference; empty (auto) when unset or
    /// unreadable.
    async fn hwaccel_preference(&self) -> String {
        self.store
            .get_setting(keys::HWACCEL)
            .await
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    /// The conservative whole-node projection retained for legacy readers.
    ///
    /// Production planning additionally intersects this with the exact
    /// resolved decode path; this accessor remains for the direct-identity
    /// test seam and startup transition logging.
    pub fn artifact_qualification(&self) -> plurx_core::transcode::ArtifactQualification {
        self.artifact_qualification
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .effective
    }

    /// The answer this node published, exactly as it published it.
    pub fn published_artifact_qualification(&self) -> ArtifactQualificationReadiness {
        self.artifact_qualification
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Whether newly created producer attempts may use the one-shot
    /// hardware-to-software decoder fallback.
    pub fn automatic_decoder_recovery_enabled(&self) -> bool {
        self.automatic_decoder_recovery.load(Acquire)
    }

    pub fn macos_video_processing_enabled(&self) -> bool {
        self.macos_video_processing_enabled.load(Acquire)
    }

    super::errors::export_for_test_support! {
        pub(crate) fn set_macos_video_processing_enabled(&self, enabled: bool) {
            self.macos_video_processing_enabled.store(enabled, Release);
        }
    }

    pub fn macos_hevc_output_enabled(&self) -> bool {
        self.macos_hevc_output_enabled.load(Acquire)
    }

    pub(crate) fn set_macos_hevc_output_enabled(&self, enabled: bool) {
        self.macos_hevc_output_enabled.store(enabled, Release);
    }

    pub fn macos_video_report(&self) -> Arc<crate::macos_video::MacosVideoReport> {
        self.macos_video_probe.snapshot()
    }

    pub fn macos_video_diagnostics(&self) -> serde_json::Value {
        let mut report = self.macos_video_report().diagnostics();
        report["enabled"] = serde_json::json!(self.macos_video_processing_enabled());
        report["hevc_output_enabled"] = serde_json::json!(self.macos_hevc_output_enabled());
        report
    }

    /// The saved choice always publishes, including with pending/unavailable
    /// runtime observations. Other workers observe replicated writes through
    /// the existing two-second settings refresh owner.
    pub async fn publish_macos_video_processing(&self) {
        let _serial = self.macos_video_preference_update.lock().await;
        match self
            .store
            .get_setting(keys::MACOS_VIDEO_PROCESSING_ENABLED)
            .await
        {
            Ok(value) => self.set_macos_video_processing_enabled(plurx_core::store::stored_switch(
                value.as_deref(),
                false,
            )),
            Err(error) => tracing::warn!(target: "plurxd::transcode", %error,
                "could not refresh saved Mac processing preference; retaining published choice"),
        }
        match self
            .store
            .get_setting(keys::MACOS_HEVC_OUTPUT_ENABLED)
            .await
        {
            Ok(value) => self.set_macos_hevc_output_enabled(plurx_core::store::stored_switch(
                value.as_deref(),
                false,
            )),
            Err(error) => tracing::warn!(target: "plurxd::transcode", %error,
                "could not refresh saved Mac HEVC output preference; retaining published choice"),
        }
    }

    pub async fn apply_macos_video_processing_setting(
        &self,
        enabled: bool,
    ) -> Result<(), plurx_core::error::StoreError> {
        let _serial = self.macos_video_preference_update.lock().await;
        self.store
            .put_setting(
                keys::MACOS_VIDEO_PROCESSING_ENABLED,
                if enabled { "1" } else { "0" },
            )
            .await?;
        self.set_macos_video_processing_enabled(enabled);
        Ok(())
    }

    pub async fn apply_macos_hevc_output_setting(
        &self,
        enabled: bool,
    ) -> Result<(), plurx_core::error::StoreError> {
        let _serial = self.macos_video_preference_update.lock().await;
        self.store
            .put_setting(
                keys::MACOS_HEVC_OUTPUT_ENABLED,
                if enabled { "1" } else { "0" },
            )
            .await?;
        self.set_macos_hevc_output_enabled(enabled);
        Ok(())
    }

    pub fn linux_dolby_diagnostics(&self) -> serde_json::Value {
        self.macos_video_probe.linux_diagnostics()
    }

    pub async fn reprobe_video_processing(&self, cancelled: &tokio_util::sync::CancellationToken) {
        self.macos_video_probe
            .reprobe_video_processing(cancelled)
            .await;
        tracing::info!(target: "plurxd::transcode", "completed node-local video processing compatibility probe");
    }

    pub async fn reprobe_macos_video(&self, cancelled: &tokio_util::sync::CancellationToken) {
        let report = self.macos_video_probe.reprobe(cancelled).await;
        tracing::info!(target: "plurxd::transcode", generation = report.generation,
            sdr = report.sdr_scale.reason.as_str(), hdr10 = report.hdr10_metal.reason.as_str(),
            "completed node-local Mac processing compatibility probe");
    }

    /// Apply the Developer switch immediately. It changes only whether a new
    /// attempt may act on diagnostics; it does not rotate cache identities or
    /// mutate work already in flight.
    pub fn set_automatic_decoder_recovery(&self, enabled: bool) {
        self.automatic_decoder_recovery.store(enabled, Release);
    }

    /// Publish the persisted switch before the listener accepts sessions.
    pub async fn publish_automatic_decoder_recovery(&self) {
        let enabled = match self
            .store
            .get_setting(plurx_core::store::keys::AUTOMATIC_DECODER_RECOVERY)
            .await
        {
            Ok(value) => plurx_core::store::stored_switch(value.as_deref(), false),
            Err(error) => {
                tracing::warn!(target: "plurxd::transcode", %error, "could not read automatic decoder recovery setting; keeping it off");
                false
            }
        };
        self.set_automatic_decoder_recovery(enabled);
        tracing::info!(
            target: "plurxd::transcode",
            enabled, "published automatic decoder recovery setting"
        );
    }

    /// What this node measured, and what it may therefore honour.
    ///
    /// Reads no setting: it answers "could this node do it", which the
    /// settings surface needs in order to explain a refusal *before* an
    /// operator asks for one and gets it.
    pub fn artifact_qualification_readiness(
        &self,
        requested: bool,
    ) -> ArtifactQualificationReadiness {
        let selectable_paths = self.selectable_decode_paths();
        artifact_qualification_readiness(
            requested,
            &self.diagnostic_policy,
            &self.measured_decoders,
            &selectable_paths,
        )
    }

    /// Every `(codec, backend)` the manager can select under its boot-time
    /// encoder capabilities. Failed probes stay in this denominator: their
    /// absence is evidence that whole-node qualification cannot be proven,
    /// not evidence that the route disappeared.
    fn selectable_decode_paths(&self) -> Vec<(String, plurx_core::transcode::DecodeBackend)> {
        use plurx_core::transcode::{DecodeBackend, Encoder};

        let backends = [
            (Encoder::Software, DecodeBackend::Software),
            (Encoder::VideoToolbox, DecodeBackend::VideoToolbox),
            (Encoder::Nvenc, DecodeBackend::Cuda),
            (Encoder::Qsv, DecodeBackend::Qsv),
            (Encoder::Vaapi, DecodeBackend::Vaapi),
        ];
        self.decoders
            .iter()
            .flat_map(|codec| {
                backends
                    .iter()
                    .filter(|(encoder, _)| self.caps.available(*encoder))
                    .map(|(_, backend)| (codec.clone(), *backend))
            })
            .collect()
    }

    /// Read and publish the operator's requested path-scoped policy.
    ///
    /// **Called once, at start.** Not on every write, and that is the whole
    /// design rather than an omission. This value can change the cache key for
    /// every covered path, so moving it on a live node moves those key spaces
    /// under work that is already running: a session that resolved its plan a
    /// second ago publishes into a directory the next lookup will not name, a
    /// resumable production cannot find its own earlier parts and — under the
    /// qualified identity — those parts carry no receipt, so the film it
    /// restarts can never be kept. A control that quietly did that to a busy
    /// node would be a worse failure than the one this effort exists to fix,
    /// because it would be caused by the fix.
    ///
    /// So the request is stored when it is written and read when the node next
    /// starts, which is also how a fleet rolls one out. Each later plan applies
    /// that stable request only to an exact path with one covering contract.
    /// The settings surface reports the stored request and the published
    /// answer as separate facts, so an operator can see that a restart is owed.
    ///
    /// A store that cannot be read is not an excuse to guess, and it is also
    /// not a reason to refuse to start a media server. The node keeps the
    /// identity every deployed node already has and says it could not read the
    /// setting, which is true and is visible on the settings surface.
    pub async fn publish_artifact_qualification(&self) -> ArtifactQualificationReadiness {
        self.hooks.get().artifact_qualification_published();
        let stored = self
            .store
            .get_setting(plurx_core::store::keys::DECODER_HEALTH_QUALIFIED_ARTIFACTS)
            .await;
        let readiness = match stored {
            Ok(value) => self.artifact_qualification_readiness(value.as_deref() == Some("1")),
            Err(error) => {
                tracing::warn!(
                    target: "plurxd::transcode",
                    %error,
                    "could not read the verified-decode request; keeping the unqualified identity"
                );
                ArtifactQualificationReadiness::unreadable()
            }
        };
        let requested = readiness.requested;
        let previous = self.artifact_qualification();
        *self
            .artifact_qualification
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = readiness.clone();
        if previous != readiness.effective {
            tracing::warn!(
                target: "plurxd::transcode",
                namespace = readiness.effective.namespace(),
                previous = previous.namespace(),
                requested,
                covered = readiness.covered_decoders.len(),
                refusal = readiness.refusal.map(QualificationRefusal::name),
                "the verified-artifact policy changed; uniquely covered decode paths use its identity"
            );
        } else {
            tracing::info!(
                target: "plurxd::transcode",
                namespace = readiness.effective.namespace(),
                requested,
                covered = readiness.covered_decoders.len(),
                refusal = readiness.refusal.map(QualificationRefusal::name),
                "published the effective artifact identity"
            );
        }
        readiness
    }

    /// Publish an identity directly, without per-path contract selection.
    ///
    /// Test-only, and it must stay that way. Every test of the enforcement
    /// behind this control runs on a host no diagnostic contract covers, so
    /// the real publisher would — correctly — refuse them all. This says
    /// "pretend the prerequisites are met"; the real publisher is what decides
    /// whether they are.
    #[cfg(test)]
    pub(crate) fn test_publish_artifact_qualification(
        &self,
        qualification: plurx_core::transcode::ArtifactQualification,
    ) {
        {
            let mut published = self
                .artifact_qualification
                .write()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            published.effective = qualification;
            published.requested = qualification.enforces_receipt();
            published.refusal = None;
        }
        self.test_hooks().force_artifact_qualification.store(
            qualification.enforces_receipt(),
            std::sync::atomic::Ordering::Relaxed,
        );
        tracing::info!(
            target: "plurxd::transcode",
            namespace = qualification.namespace(),
            "published the effective artifact identity"
        );
    }

    /// Replace real offline production with deterministic outcomes and retain
    /// the exact recipe reference each attempt received.
    #[cfg(test)]
    pub(crate) fn test_script_offline_production(
        &self,
        outcomes: impl IntoIterator<Item = OfflineProduceOutcome>,
    ) {
        self.test_hooks()
            .offline_produce_script
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .extend(outcomes);
    }

    #[cfg(test)]
    pub(crate) fn test_offline_produced_recipes(&self) -> Vec<String> {
        self.test_hooks()
            .offline_produced_recipes
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    #[cfg(test)]
    pub(crate) fn test_fail_next_offline_recovery_begin(&self) {
        self.test_hooks()
            .fail_next_offline_recovery_begin
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// How many generation manifests this manager has published.
    #[cfg(test)]
    pub(crate) fn test_manifests_published(&self) -> usize {
        self.test_hooks()
            .manifests_published
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// How many VOD rebuilds from a durable recipe public requests began.
    #[cfg(any(test, feature = "test-support"))]
    pub fn test_vod_recipe_resurrections(&self) -> usize {
        self.test_hooks()
            .vod_recipe_resurrections
            .load(std::sync::atomic::Ordering::Relaxed)
    }

    pub(super) fn rate_control_snapshot(&self) -> RateControlSnapshot {
        *self
            .rate_control
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The effective value a newly normalized session on `encoder` receives.
    pub fn effective_rate_control(&self, encoder: Encoder) -> EffectiveRateControl {
        self.rate_control_snapshot().effective_for(encoder)
    }

    /// Capture the exact effective mode selected for a new resumable package.
    /// Callers persist this value before queueing any encoder work.
    pub async fn effective_rate_control_for_new_offline_package(
        &self,
        file: &plurx_core::domain::MediaFile,
        target_height: i64,
        subtitle_burn: bool,
    ) -> Result<EffectiveRateControl, String> {
        // This captures queued package configuration; it is not an actual
        // source-reading operation. The durable package owner proves pixels
        // when its cache-miss worker starts.
        let preference = self
            .store
            .get_setting(keys::HWACCEL)
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        let encoder = if Self::needs_dovi_reshape(file)? {
            self.dovi_reshape_encoder_advisory_with_preference(file, &preference)
                .await
        } else {
            self.encoder_for_preference(&preference)
        };
        let baseline = self.effective_rate_control(encoder);
        if subtitle_burn {
            return Ok(baseline);
        }
        let opts = self.speculative_producer_options(
            self.rate_control_snapshot(),
            encoder,
            file,
            target_height,
            None,
            None,
        );
        Ok(self
            .measured_content_rate(file, &opts, encoder)
            .await
            .unwrap_or(baseline))
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn test_mark_live_waiting(&self) -> crate::admission::LiveWait {
        self.admissions.wait_for_slot()
    }

    /// Encoder threads the software pool has reserved right now.
    #[cfg(any(test, feature = "test-support"))]
    pub fn test_software_threads_in_use(&self) -> usize {
        self.admissions.software_in_use()
    }

    #[cfg(any(test, feature = "test-support"))]
    pub async fn test_publish_supported_quality(&self, quality: u8) -> Encoder {
        let encoder = self.encoder().await;
        let mut quality_rc = QualityRc::default();
        quality_rc.set_supported(encoder, true);
        self.publish_rate_control(
            RateControlSnapshot {
                requested_mode: Some(RateMode::Quality),
                requested_quality: Some(quality),
                quality_rc,
            },
            encoder,
        );
        encoder
    }

    async fn validate_rate_control_snapshot(
        &self,
        mode: Option<RateMode>,
        quality: Option<u8>,
        policy: RateControlProbePolicy,
    ) -> RateControlValidation {
        let needs_quality_probe = [
            Encoder::Software,
            Encoder::Nvenc,
            Encoder::Qsv,
            Encoder::Vaapi,
            Encoder::VideoToolbox,
        ]
        .into_iter()
        .any(|encoder| {
            self.caps.available(encoder)
                && mode.unwrap_or_else(|| encoder.default_rate_mode()) == RateMode::Quality
        });
        if !needs_quality_probe {
            return RateControlValidation::Complete(RateControlSnapshot {
                requested_mode: mode,
                requested_quality: quality,
                quality_rc: self.caps.quality_rc,
            });
        }

        // Runtime validation is background encoder work, not an exception to
        // the background-work contract. Sharing this gate means it cannot run
        // beside an active speculative or offline encode. If an offline job
        // queues after the probe wins the gate, `offline_waiting` below is its
        // cancellation signal and the probe gives the lane back promptly.
        // Each probe below keeps the lane, with its own permit, until its
        // child is reaped, so a dropped refresh does not free either early.
        // Should a probe's reap fail (or the runtime be gone), the keeper
        // keeps the lane and the probe's permit (the whole software budget,
        // for the software probe) charged until restart: fail closed.
        let background_lane = match policy {
            RateControlProbePolicy::Boot => None,
            RateControlProbePolicy::YieldingBackground => {
                let Ok(guard) = Arc::clone(&self.background_producer).try_lock_owned() else {
                    return RateControlValidation::Deferred;
                };
                Some(Arc::new(guard))
            }
        };

        let mut quality_rc = QualityRc::default();
        for encoder in [
            Encoder::Software,
            Encoder::Nvenc,
            Encoder::Qsv,
            Encoder::Vaapi,
            Encoder::VideoToolbox,
        ] {
            if !self.caps.available(encoder) {
                continue;
            }
            if mode.unwrap_or_else(|| encoder.default_rate_mode()) == RateMode::Bitrate {
                continue;
            }
            let q = quality.unwrap_or_else(|| encoder.default_quality());
            if matches!(policy, RateControlProbePolicy::Boot) {
                quality_rc.set_supported(
                    encoder,
                    transcode::validate_quality_rate_control(
                        &ffmpeg_bin(),
                        encoder,
                        q,
                        self.caps.forced_idr.wanted_by(encoder),
                    )
                    .await,
                );
                continue;
            }
            let should_yield = || {
                self.admissions.live_is_waiting()
                    || self
                        .offline_waiting
                        .load(std::sync::atomic::Ordering::Acquire)
            };
            if should_yield() {
                return RateControlValidation::Deferred;
            }
            let validation = if encoder == Encoder::Software {
                let budget = self.software_budget().await;
                // Even a misconfigured zero-thread budget must account for
                // the process. The software pool's empty-pool exception lets
                // one oversized job run, and a positive weight makes the next
                // live waiter visible so this probe can yield to it.
                let probe_weight = budget.max(1);
                let Some(permit) =
                    self.admissions
                        .try_admit_software(budget, probe_weight, Priority::Background)
                else {
                    return RateControlValidation::Deferred;
                };
                plurxd_admission::request_helpers::PermitKeeper::scope(
                    (background_lane.clone(), permit),
                    transcode::validate_quality_rate_control_yielding(
                        &ffmpeg_bin(),
                        encoder,
                        q,
                        self.caps.forced_idr.wanted_by(encoder),
                        should_yield,
                    ),
                )
                .await
            } else {
                let Some(slot) = self
                    .admissions
                    .try_acquire(self.max_hw_sessions().await, Priority::Background)
                else {
                    return RateControlValidation::Deferred;
                };
                plurxd_admission::request_helpers::PermitKeeper::scope(
                    (background_lane.clone(), slot),
                    transcode::validate_quality_rate_control_yielding(
                        &ffmpeg_bin(),
                        encoder,
                        q,
                        self.caps.forced_idr.wanted_by(encoder),
                        should_yield,
                    ),
                )
                .await
            };
            match validation {
                QualityRateControlValidation::Supported => quality_rc.set_supported(encoder, true),
                QualityRateControlValidation::Refused => quality_rc.set_supported(encoder, false),
                QualityRateControlValidation::Deferred => return RateControlValidation::Deferred,
            }
        }
        RateControlValidation::Complete(RateControlSnapshot {
            requested_mode: mode,
            requested_quality: quality,
            quality_rc,
        })
    }

    pub(super) fn publish_rate_control(&self, snapshot: RateControlSnapshot, selected: Encoder) {
        let effective = snapshot.effective_for(selected);
        *self
            .rate_control
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = snapshot;
        tracing::info!(
            target: "plurxd::transcode",
            requested_mode = snapshot
                .requested_mode
                .map_or("family_default", RateMode::as_str),
            requested_quality = snapshot.requested_quality,
            encoder = selected.label(),
            effective = %effective.snapshot_value(),
            "published validated rate-control snapshot"
        );
    }

    pub(super) async fn requested_rate_control(
        &self,
    ) -> Result<(Option<RateMode>, Option<u8>), plurx_core::error::StoreError> {
        let (raw_mode, raw_quality) = self
            .store
            .get_setting_pair(keys::TRANSCODE_RATE_MODE, keys::TRANSCODE_QUALITY)
            .await?;
        let (mode, quality, corrupt) =
            normalize_rate_control_request(raw_mode.as_deref(), raw_quality.as_deref());
        if corrupt {
            tracing::warn!(
                target: "plurxd::transcode",
                rate_mode = raw_mode.as_deref().unwrap_or_default(),
                quality = raw_quality.as_deref().unwrap_or_default(),
                "invalid durable rate-control pair — using bitrate"
            );
        }
        Ok((mode, quality))
    }

    async fn refresh_rate_control_locked(
        &self,
    ) -> Result<Option<RateControlSnapshot>, plurx_core::error::StoreError> {
        loop {
            let (mode, quality) = self.requested_rate_control().await?;
            let current = self.rate_control_snapshot();
            if current.requested_mode == mode && current.requested_quality == quality {
                return Ok(Some(current));
            }
            let candidate = match self
                .validate_rate_control_snapshot(
                    mode,
                    quality,
                    RateControlProbePolicy::YieldingBackground,
                )
                .await
            {
                RateControlValidation::Complete(snapshot) => snapshot,
                RateControlValidation::Deferred => return Ok(None),
            };
            // A different node may have committed another complete pair while
            // this node exercised its driver. Publish only a still-current
            // request; otherwise validate the newer pair instead.
            if self.requested_rate_control().await? != (mode, quality) {
                continue;
            }
            let selected = self.encoder().await;
            self.publish_rate_control(candidate, selected);
            return Ok(Some(candidate));
        }
    }

    /// Refresh this node's validated effective state from the replicated
    /// requested pair. Each voter owns different hardware, so requested values
    /// replicate while validation remains deliberately node-local.
    pub(super) async fn refresh_rate_control(
        &self,
    ) -> Result<Option<RateControlSnapshot>, plurx_core::error::StoreError> {
        let _serial = self.rate_control_update.lock().await;
        self.refresh_rate_control_locked().await
    }

    async fn rate_control_refresh_loop_inner(self: Arc<Self>, stop_after_first: bool) {
        let start = tokio::time::Instant::now() + RATE_CONTROL_REFRESH;
        let mut interval = tokio::time::interval_at(start, RATE_CONTROL_REFRESH);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            interval.tick().await;
            self.publish_macos_video_processing().await;
            match self.refresh_rate_control().await {
                Ok(Some(_)) => {}
                Ok(None) => tracing::debug!(
                    target: "plurxd::transcode",
                    "rate-control refresh deferred for live/offline work or occupied encoder capacity"
                ),
                Err(error) => {
                    tracing::warn!(
                        target: "plurxd::transcode",
                        %error, "could not refresh replicated rate-control settings"
                    )
                }
            }
            if stop_after_first {
                return;
            }
        }
    }

    /// Keep the in-memory hot-path snapshot within the plan's two-second TTL.
    /// Store reads and behavioral probes stay entirely off session creation;
    /// live/producer paths only copy the already-published snapshot.
    pub async fn rate_control_refresh_loop(self: Arc<Self>) {
        self.rate_control_refresh_loop_inner(false).await;
    }

    #[cfg(test)]
    pub(super) async fn rate_control_refresh_once(self: Arc<Self>) {
        self.rate_control_refresh_loop_inner(true).await;
    }

    /// Load the durable request at boot, exercise the real production args,
    /// and publish only the effective result. Invalid legacy/corrupt values
    /// fall back to bitrate rather than preventing the server from starting.
    pub async fn initialize_rate_control(&self) -> Result<(), plurx_core::error::StoreError> {
        let _serial = self.rate_control_update.lock().await;
        let (mode, quality) = self.requested_rate_control().await?;
        let RateControlValidation::Complete(snapshot) = self
            .validate_rate_control_snapshot(mode, quality, RateControlProbePolicy::Boot)
            .await
        else {
            unreachable!("boot rate-control validation never defers")
        };
        if self.requested_rate_control().await? == (mode, quality) {
            let selected = self.encoder().await;
            self.publish_rate_control(snapshot, selected);
        } else {
            // Startup settings changed during the probe. The runtime refresher
            // will validate the new complete pair under background admission.
            tracing::info!(
                target: "plurxd::transcode",
                "rate-control settings changed during boot validation; deferring refresh"
            );
        }
        Ok(())
    }

    /// Validate and durably apply one complete requested setting pair.
    /// Sessions keep the old effective snapshot until every probe and both
    /// writes succeed, then all new sessions see the new one at once.
    ///
    /// `mode: None` clears the request: the stored mode becomes empty, which
    /// [`normalize_rate_control_request`] reads back as "use each encoder
    /// family's code default", distinct from an explicit `bitrate`.
    pub async fn apply_rate_control_settings(
        &self,
        mode: Option<RateMode>,
        quality: Option<u8>,
    ) -> Result<(), ApplyRateControlError> {
        let _serial = self.rate_control_update.lock().await;
        let snapshot = match self
            .validate_rate_control_snapshot(
                mode,
                quality,
                RateControlProbePolicy::YieldingBackground,
            )
            .await
        {
            RateControlValidation::Complete(snapshot) => snapshot,
            RateControlValidation::Deferred => return Err(ApplyRateControlError::Busy),
        };
        let stored_quality = quality.map(|value| value.to_string()).unwrap_or_default();
        let stored_mode = mode.map_or("", RateMode::as_str);
        self.store
            .put_settings(&[
                (keys::TRANSCODE_QUALITY, stored_quality.as_str()),
                (keys::TRANSCODE_RATE_MODE, stored_mode),
            ])
            .await?;
        if self.requested_rate_control().await? == (mode, quality) {
            let selected = self.encoder().await;
            self.publish_rate_control(snapshot, selected);
        } else {
            // A concurrent writer on another voter won after our transaction.
            // Bring this process to the replicated winner before returning
            // when a safe probe window exists. If it does not, the write has
            // already completed and must not be mislabeled as the pre-write
            // Busy/409 case; the background loop will retry while the HTTP
            // response reports the replicated winner's requested pair.
            if self.refresh_rate_control_locked().await?.is_none() {
                tracing::info!(
                    target: "plurxd::transcode",
                    "concurrent rate-control winner will be validated by the background refresher"
                );
            }
        }
        Ok(())
    }

    /// The Auto rung for a source height, reading the HWACCEL preference.
    #[cfg(test)]
    pub async fn auto_height(
        &self,
        source_height: Option<i64>,
        prior: Option<&plurx_core::domain::NetworkPrior>,
    ) -> i64 {
        let prefer = self.hwaccel_preference().await;
        self.auto_height_with_preference(source_height, prior, &prefer)
    }

    /// The rung "Auto" means, given what this server can actually encode with.
    ///
    /// Auto was 720p for everything, which was the right answer when every
    /// transcode was software: 1080p on x264 is a session that cannot hold
    /// realtime on a NUC, and a stream that stutters at 1080p is worse than one
    /// that plays at 720p. A hardware encoder changes the arithmetic: a known
    /// SDR source follows its own resolution through the validated hardware
    /// path, while an unprobed source keeps the 1080p fallback.
    ///
    /// Link quality is not guessed here. A node-local network prior may step
    /// the result down after this capability choice, but the absence of a
    /// prior is not evidence that a 4K route cannot carry 20 Mb/s. Never
    /// upscales: a 480p source transcodes at 480p.
    ///
    /// The server decides this, not the player, because only the server knows
    /// which encoder won — the player learns that from the response it gets
    /// back *after* the height has been chosen (PERF-PLAN §4.7).
    ///
    /// The caller holds the [`keys::HWACCEL`] preference, so this reads
    /// nothing.
    fn auto_height_with_preference(
        &self,
        source_height: Option<i64>,
        prior: Option<&plurx_core::domain::NetworkPrior>,
        prefer: &str,
    ) -> i64 {
        // Software's ceiling is lower; the shape is the same. It used to
        // return its ceiling unconditionally, which never *upscaled* — the
        // filter caps at the source — but advertised 720p bitrate and
        // response metadata for a 480p stream (review §3.1). The rung is a
        // promise about the output; it follows the source on both encoders.
        let encoder = self.encoder_for_preference(prefer);
        let max = if encoder == Encoder::Software {
            AUTO_SOFTWARE_HEIGHT
        } else {
            MAX_HEIGHT
        };
        let fallback = if encoder == Encoder::Software {
            AUTO_SOFTWARE_HEIGHT
        } else {
            AUTO_HARDWARE_PROBED_HEIGHT
        };
        let current = source_height
            .filter(|h| *h > 0)
            .unwrap_or(fallback)
            .clamp(MIN_HEIGHT, max);
        auto_height_from_prior(current, source_height, prior, unix_ms())
    }

    #[cfg(test)]
    pub async fn auto_height_for_file(
        &self,
        file: Option<&plurx_core::domain::MediaFile>,
        prior: Option<&plurx_core::domain::NetworkPrior>,
    ) -> i64 {
        self.auto_height_for_request(file, prior, false).await
    }

    /// Grade-aware Auto. A web client that asked for HDR10 leaves its first
    /// height unset so this node, which alone knows the boot-proved encoder,
    /// can start at the highest measured rung.
    pub async fn auto_height_for_request(
        &self,
        file: Option<&plurx_core::domain::MediaFile>,
        prior: Option<&plurx_core::domain::NetworkPrior>,
        hdr10_requested: bool,
    ) -> i64 {
        let prefer = self.hwaccel_preference().await;
        self.auto_height_for_preference(file, prior, hdr10_requested, &prefer)
            .await
    }

    /// [`Self::auto_height_for_request`] for a caller that already holds the
    /// [`keys::HWACCEL`] preference — a create's own planning snapshot — so
    /// the preference is not read again.
    pub async fn auto_height_for_preference(
        &self,
        file: Option<&plurx_core::domain::MediaFile>,
        prior: Option<&plurx_core::domain::NetworkPrior>,
        hdr10_requested: bool,
        prefer: &str,
    ) -> i64 {
        let Some(file) = file else {
            return self.auto_height_with_preference(None, prior, prefer);
        };
        let source_height = file.height;
        // Follow the encoder and filter graph this exact file can reach. This
        // used to apply only to Dolby Vision reshapes, leaving every ordinary
        // 4K SDR hardware transcode under a global 1080p policy cap.
        let max = self
            .capability_height_ceiling_for_preference(Some(file), hdr10_requested, prefer)
            .await;
        let current = source_height
            .filter(|height| *height > 0)
            .unwrap_or(max.min(AUTO_HARDWARE_PROBED_HEIGHT))
            .clamp(MIN_HEIGHT, max);
        auto_height_from_prior(current, source_height, prior, unix_ms())
    }

    /// The highest rung this node can actually sustain for this file, before
    /// any network prior is applied.
    ///
    /// This exists because the advertised ladder was built from the source
    /// height alone while Auto was capped by the pipeline — so on a
    /// software-only node, or for a Dolby Vision source that must go through
    /// the software reshape, the response promised a 1080p rung the server
    /// would never serve. The web ABR controller believed it: it started at
    /// the 720p Auto answer, measured a JIT delivery estimate far above the
    /// 1080p bar, upgraded on schedule, got `session_failed`, took the
    /// emergency downgrade back to 720p, and repeated on a ~2 minute period.
    /// A ladder that lists a rung is a promise that the rung can be served.
    ///
    /// Deliberately excludes `auto_height_from_prior`: a network prior is a
    /// judgement about one link at one moment, and hiding rungs on that basis
    /// would keep a recovered link from ever being offered them again. This
    /// is the capability ceiling only.
    #[cfg(test)]
    pub async fn capability_height_ceiling(
        &self,
        file: Option<&plurx_core::domain::MediaFile>,
    ) -> i64 {
        self.capability_height_ceiling_for_request(file, false)
            .await
    }

    pub async fn capability_height_ceiling_for_request(
        &self,
        file: Option<&plurx_core::domain::MediaFile>,
        hdr10_requested: bool,
    ) -> i64 {
        let prefer = self.hwaccel_preference().await;
        self.capability_height_ceiling_for_preference(file, hdr10_requested, &prefer)
            .await
    }

    /// [`Self::capability_height_ceiling_for_request`] for a caller that
    /// already holds the [`keys::HWACCEL`] preference. One preference decides
    /// every encoder question below; this used to read it once per question.
    pub async fn capability_height_ceiling_for_preference(
        &self,
        file: Option<&plurx_core::domain::MediaFile>,
        hdr10_requested: bool,
        prefer: &str,
    ) -> i64 {
        let preferred = self.encoder_for_preference(prefer);
        let hdr10_renderer_proved =
            match (file.and_then(plurx_core::playback::hdr_route), preferred) {
                (Some(plurx_core::playback::HdrRoute::DolbyVisionRpu), Encoder::Qsv) => {
                    self.dovi_passthrough && self.dovi_passthrough_qsv
                }
                (Some(plurx_core::playback::HdrRoute::DolbyVisionRpu), Encoder::Vaapi) => {
                    self.dovi_passthrough
                        && self.hdr10_passthrough_vaapi()
                        && self
                            .vaapi_hdr10_source_fits(
                                file.expect("the matched route has a file"),
                                HDR10_HEIGHT,
                            )
                            .await
                }
                (Some(plurx_core::playback::HdrRoute::Passthrough), Encoder::Qsv) => {
                    self.hdr10_passthrough && self.hdr10_passthrough_qsv
                }
                (Some(plurx_core::playback::HdrRoute::Passthrough), Encoder::Vaapi) => {
                    self.hdr10_passthrough_vaapi()
                        && self
                            .vaapi_hdr10_source_fits(
                                file.expect("the matched route has a file"),
                                HDR10_HEIGHT,
                            )
                            .await
                }
                _ => false,
            };
        if hdr10_requested && hdr10_renderer_proved {
            if let Some(file) = file {
                if hdr10_rung_fits(file, HDR10_4K_HEIGHT, preferred) {
                    return HDR10_4K_HEIGHT;
                }
                if hdr10_rung_fits(file, HDR10_HEIGHT, preferred) {
                    return HDR10_HEIGHT;
                }
            }
        }
        // A Dolby Vision reshape is capped by whichever encoder it can
        // actually reach — hardware when the pairing is proved, software
        // otherwise — not unconditionally by the software rung. This answer
        // runs ahead of the session start in the same create, so it reads
        // the remembered pixel verdict and never opens the proof itself.
        let encoder = match file {
            Some(file) if Self::needs_dovi_reshape(file) == Ok(true) => {
                self.dovi_reshape_encoder_advisory_with_preference(file, prefer)
                    .await
            }
            _ => preferred,
        };
        capability_height_for_encoder(file, encoder)
    }

    /// The admin's playback language preferences (Settings → Playback
    /// defaults), falling back to English/English/Auto.
    pub async fn lang_prefs(&self) -> plurx_core::tracks::LangPrefs {
        self.try_lang_prefs().await.unwrap_or_default()
    }

    pub(super) async fn try_lang_prefs(
        &self,
    ) -> Result<plurx_core::tracks::LangPrefs, plurx_core::error::StoreError> {
        let settings = self
            .store
            .get_settings(&[keys::AUDIO_LANG, keys::SUB_LANG, keys::SUB_MODE])
            .await?;
        Ok(Self::lang_prefs_from(&settings))
    }

    /// The settings item detail needs, read once through
    /// [`plurx_core::store::CatalogueReader::display_settings`].
    pub const DETAIL_DISPLAY_SETTING_KEYS: [&'static str; 4] = [
        keys::AUDIO_LANG,
        keys::SUB_LANG,
        keys::SUB_MODE,
        keys::DV_CONVERT,
    ];

    /// Item detail's track-language defaults and Dolby Vision conversion
    /// choice from that one read, degrading exactly as [`Self::lang_prefs`]
    /// and [`Self::dv_convert_enabled`] do when it fails.
    pub fn detail_display_from(
        &self,
        settings: Result<std::collections::BTreeMap<String, String>, plurx_core::error::StoreError>,
    ) -> DetailDisplay {
        match settings {
            Ok(settings) => DetailDisplay {
                prefs: Self::lang_prefs_from(&settings),
                dv_convert: plurx_core::store::stored_switch(
                    settings.get(keys::DV_CONVERT).map(String::as_str),
                    true,
                ),
            },
            Err(_) => DetailDisplay {
                prefs: plurx_core::tracks::LangPrefs::default(),
                dv_convert: self.dv_convertible,
            },
        }
    }

    /// The server-wide language preferences from settings a caller holds.
    pub(super) fn lang_prefs_from(
        settings: &std::collections::BTreeMap<String, String>,
    ) -> plurx_core::tracks::LangPrefs {
        let mut prefs = plurx_core::tracks::LangPrefs::default();
        if let Some(v) = settings.get(keys::AUDIO_LANG) {
            if !v.trim().is_empty() {
                prefs.audio_lang = v.trim().to_owned();
            }
        }
        if let Some(v) = settings.get(keys::SUB_LANG) {
            if !v.trim().is_empty() {
                prefs.sub_lang = v.trim().to_owned();
            }
        }
        if let Some(v) = settings.get(keys::SUB_MODE) {
            prefs.sub_mode = plurx_core::tracks::SubMode::parse(v.trim());
        }
        prefs
    }

    /// Kill any session belonging to the same player instance.
    ///
    /// A seek is a *new* session: the client asks for a playlist starting at the
    /// new position and abandons the old one without telling anyone. Nothing in
    /// the protocol says the old session is finished, so it was left to the idle
    /// reaper — 60s idle, noticed by a 15s ticker, so up to ~75 seconds of a
    /// second ffmpeg still writing segments nobody will fetch. Scrub along a
    /// timeline and those stack: ten seeks in a minute is ten encoders (or ten
    /// remuxes reading the source flat-out), all competing for the same CPU,
    /// GPU, disk and link. That is enough on its own to starve a Wi-Fi client
    /// badly enough to cost it its DHCP lease.
    ///
    /// The key is the *player instance*, not the viewer. It used to be
    /// (viewer, file), which made two devices signed in to one account fight
    /// over the same film — each new session killing the other's — and
    /// automatic quality restarts would have turned that from a rare
    /// annoyance into a loop. A player instance restarts its own stream all
    /// the time and never anyone else's, which is exactly the scope wanted.
    async fn reap_superseded_until(
        &self,
        deadline: Option<tokio::time::Instant>,
        supersession_user: &str,
        playback_id: &str,
    ) -> Result<(), String> {
        let mut doomed: Vec<(String, Arc<Session>)> = {
            let sessions = match deadline {
                Some(deadline) => tokio::time::timeout_at(deadline, self.sessions.lock())
                    .await
                    .map_err(|_| replacement_deadline_error())?,
                None => self.sessions.lock().await,
            };
            if deadline.is_some_and(|deadline| tokio::time::Instant::now() >= deadline) {
                return Err(replacement_deadline_error());
            }
            sessions
                .iter()
                .filter(|(_, s)| {
                    s.supersession_user == supersession_user && s.playback_id == playback_id
                })
                .map(|(id, session)| (id.clone(), Arc::clone(session)))
                .collect()
        };
        // Stable ordering is not a correctness dependency, but makes the
        // first irreversible rolling victim deterministic for diagnostics and
        // for cancellation regressions that pause exactly that boundary.
        doomed.sort_by(|left, right| left.0.cmp(&right.0));
        // Transfer the complete cross-presentation victim set before entering
        // VOD or actor lifecycle waits. Cancellation of this create request
        // cannot strand a VOD-only or first-rolling-only partial sweep.
        let (settled, result) = tokio::sync::oneshot::channel();
        let vod = Arc::clone(&self.vod);
        let sessions = Arc::clone(&self.sessions);
        let retired_presentations = Arc::clone(&self.retired_presentations);
        let active_session_count = Arc::clone(&self.active_session_count);
        let store = Arc::clone(&self.store);
        let recent_marker_ambiguities = Arc::clone(&self.recent_marker_ambiguities);
        let supersession_user = supersession_user.to_owned();
        let owned_playback_id = playback_id.to_owned();
        tokio::spawn(async move {
            let outcome = own_supersession_convergence(
                vod,
                sessions,
                retired_presentations,
                active_session_count,
                store,
                recent_marker_ambiguities,
                doomed,
                deadline,
                supersession_user,
                owned_playback_id,
            )
            .await;
            let _ = settled.send(outcome);
        });
        let removed = result.await.unwrap_or_else(|_| {
            Err("supersession convergence owner exited before settlement".to_owned())
        })?;
        for (session_id, _session) in removed {
            tracing::info!(
                target: "plurxd::transcode",
                session = %session_log_id(&session_id),
                playback = %session_log_id(playback_id),
                "reaped superseded transcode session (this player started a new one)"
            );
        }
        Ok(())
    }

    /// Bound the retained legacy/process-local supersession sweep. Cluster
    /// replacements skip this break-before-make path and keep their
    /// predecessor serving until the later durable activation CAS succeeds.
    pub(super) async fn reap_superseded_before(
        &self,
        deadline: Option<tokio::time::Instant>,
        supersession_user: &str,
        playback_id: &str,
    ) -> Result<(), String> {
        self.reap_superseded_until(deadline, supersession_user, playback_id)
            .await
    }
}

/// The settings item detail reads once, as [`TranscodeManager::detail_display_from`]
/// resolves them.
pub struct DetailDisplay {
    pub prefs: plurx_core::tracks::LangPrefs,
    pub dv_convert: bool,
}
