use super::*;

struct HeavyTurnWait<'a>(&'a tokio::sync::watch::Sender<usize>);

impl Drop for HeavyTurnWait<'_> {
    fn drop(&mut self) {
        self.0.send_modify(|waiters| *waiters -= 1);
    }
}

#[async_trait::async_trait]
impl crate::fragment_admission::FragmentWorker for TranscodeManager {
    fn background_park_refused(&self) -> bool {
        TranscodeManager::background_park_refused(self)
    }

    fn park_fragment(&self, admission: &FragmentAdmission) -> bool {
        TranscodeManager::park_fragment(self, admission)
    }

    async fn try_unpark_fragment(&self, admission: &FragmentAdmission) -> bool {
        TranscodeManager::try_unpark_fragment(self, admission).await
    }

    fn fragment_worker_idle(&self, admission: &FragmentAdmission) -> bool {
        TranscodeManager::fragment_worker_idle(self, admission)
    }

    fn speech_capacity_available(&self, admission: &FragmentAdmission) -> bool {
        TranscodeManager::speech_capacity_available(self, admission)
    }

    fn restart_admission_open(&self) -> bool {
        self.serving_authority.try_restart_admission_now().is_some()
    }
}

#[async_trait::async_trait]
impl crate::fragment_admission::SubtitleCapacity for TranscodeManager {
    async fn admit_fragment(&self, threads: usize) -> Option<FragmentAdmission> {
        TranscodeManager::admit_fragment(self, threads).await
    }

    async fn admit_speech(&self) -> Option<FragmentAdmission> {
        TranscodeManager::admit_speech(self).await
    }

    async fn admit_speech_queued(
        &self,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Option<FragmentAdmission> {
        TranscodeManager::admit_speech_queued(self, cancel).await
    }

    async fn admit_progressive_speech(
        &self,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Option<FragmentAdmission> {
        TranscodeManager::admit_progressive_speech(self, cancel).await
    }

    async fn admit_viewer_text(
        &self,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Option<FragmentAdmission> {
        TranscodeManager::admit_viewer_text(self, cancel).await
    }

    fn note_viewer_text(&self) {
        self.viewer_text_asked
            .send_replace(Some(std::time::Instant::now()));
    }

    async fn admit_background_progressive_speech_queued(
        &self,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Option<FragmentAdmission> {
        TranscodeManager::admit_background_progressive_speech_queued(self, cancel).await
    }

    fn heavy_turn_is_free(&self) -> bool {
        self.fragment_worker_may_start()
    }

    async fn speech_capacity_observation(&self) -> (usize, usize, bool) {
        TranscodeManager::speech_capacity_observation(self).await
    }

    async fn claim_speech_gpu(&self, admission: &FragmentAdmission) -> Result<(), &'static str> {
        TranscodeManager::claim_speech_gpu(self, admission).await
    }

    async fn speech_gpu_refusal(&self) -> Option<&'static str> {
        match self.max_hw_sessions().await {
            0 => Some("hardware_sessions_disabled"),
            max if !self.admissions.yielding_hardware_fits(max) => {
                Some("hardware_session_unavailable")
            }
            _ => None,
        }
    }
}

#[async_trait::async_trait]
impl crate::fragment_admission::ReadCapacity for TranscodeManager {
    async fn read_attestation_limits(&self) -> (usize, usize) {
        TranscodeManager::read_attestation_limits(self).await
    }

    fn admit_read_attestation(
        &self,
        limits: (usize, usize),
    ) -> Option<crate::admission::TranscodePermit> {
        TranscodeManager::admit_read_attestation(self, limits)
    }
}

#[async_trait::async_trait]
impl crate::dv_disk::DvDiskCapacity for TranscodeManager {
    async fn try_admit_probe(&self) -> Option<plurxd_cluster::serving_fence::RestartAdmission> {
        if self.admissions.background_paused() {
            return None;
        }
        self.serving_authority.try_restart_admission().await
    }

    async fn try_admit_threads(&self, threads: usize) -> Option<crate::admission::TranscodePermit> {
        let hardware_max = self.max_hw_sessions().await;
        let software_budget = self.software_budget().await;
        if self.background_yield_reason().is_some() {
            return None;
        }
        self.admissions.try_admit_bundle(
            hardware_max,
            software_budget,
            &TranscodeResourceEstimate {
                hardware_slot: false,
                cpu_threads: threads.min(software_budget).max(1),
                decoder_threads: None,
            },
            Priority::Background,
        )
    }

    async fn demand(&self) -> crate::dv_disk::ToolDemand {
        use crate::dv_disk::ToolDemand;
        // Both wait for every restart admission, so parking would hold them up.
        if self.admissions.background_paused() {
            return ToolDemand::End("upgrade_preparing");
        }
        if self
            .serving_authority
            .current_planned_outage()
            .await
            .is_some()
        {
            return ToolDemand::End("planned_outage");
        }
        self.background_yield_reason()
            .map_or(ToolDemand::None, ToolDemand::Park)
    }
}

impl crate::background_jobs::BackgroundAdmission for TranscodeManager {
    type Permit = PretranscodeAdmission;
    type Fence = PretranscodeFence;

    async fn admit_pretranscode(
        &self,
        file: &plurx_core::domain::MediaFile,
        target_height: i64,
    ) -> Result<Option<Self::Permit>, String> {
        self.admit_pretranscode(file, target_height).await
    }

    fn fence_pretranscode(
        job: plurx_core::domain::PretranscodeJob,
        durable: crate::background_jobs::JobFence,
        admission: Self::Permit,
        original_claim: plurx_core::store::background_jobs::JobToken,
    ) -> Self::Fence {
        PretranscodeFence::new(job, durable, admission, original_claim)
    }

    async fn admit_encoded_preparation(&self) -> Option<EncodedPreparationAdmission> {
        TranscodeManager::admit_encoded_preparation(self).await
    }

    async fn admit_copy_preparation(&self, threads: usize) -> Option<FragmentAdmission> {
        TranscodeManager::admit_copy_preparation(self, threads).await
    }

    async fn admit_fragment(&self, threads: usize) -> Option<FragmentAdmission> {
        self.admit_fragment(threads).await
    }

    async fn admit_interactive_library(&self) -> Option<FragmentAdmission> {
        self.admit_interactive_library().await
    }

    async fn admit_targeted_probe(&self) -> Option<FragmentAdmission> {
        self.admit_targeted_probe().await
    }

    fn background_worker_in_use(&self) -> bool {
        self.background_worker_in_use()
    }

    fn background_yield_reason(&self) -> Option<&'static str> {
        self.background_yield_reason()
    }

    fn fragment_worker_may_start(&self) -> bool {
        self.fragment_worker_may_start()
    }
}

impl TranscodeManager {
    /// A predecessor's accepted typed control platform. First play has none.
    pub async fn refit_platform_for_session(
        &self,
        session_id: &str,
    ) -> Option<crate::playback_control::ClientPlatform> {
        self.vod.client_platform_for_session(session_id).await
    }
    pub fn candidate_production_proof(&self, recipe: [u8; 32]) -> Option<u32> {
        self.candidate_production_proofs
            .get(recipe)
            .map(|proof| proof.milli_realtime)
    }

    /// Marks a recipe as produced faster than real time. It does not expire
    /// during a slow test run.
    #[cfg(feature = "test-support")]
    pub fn prove_candidate_production_for_test(&self, recipe: [u8; 32]) {
        self.candidate_production_proofs.record_for_test(
            recipe,
            crate::vodencode::ActiveProductionEvidence {
                milli_realtime: 1500,
                active_ms: 2000,
                completed_segments: 2,
                observed_at: std::time::Instant::now() + std::time::Duration::from_secs(600),
            },
        );
    }

    pub(super) fn rolling_retirement_context(&self) -> RollingRetirementContext {
        RollingRetirementContext {
            sessions: Arc::downgrade(&self.sessions),
            retired_presentations: Arc::downgrade(&self.retired_presentations),
            #[cfg(target_os = "linux")]
            retired_copy_tickets: Arc::downgrade(&self.retired_copy_tickets),
            active_session_count: Arc::clone(&self.active_session_count),
            store: Arc::clone(&self.store),
            recent_marker_ambiguities: Arc::clone(&self.recent_marker_ambiguities),
            terminal_producer_failures: Arc::clone(&self.terminal_producer_failures),
            serving_authority: self.serving_authority.clone(),
        }
    }

    /// `pipeline` is the tone-map graph this node proved at boot — see
    /// [`crate::pipeprobe`]. It is fixed for the manager's life because it is
    /// a fact about the hardware, not a setting; the per-session filtering
    /// that decides whether a given stream may actually use it lives in
    /// [`Pipeline::for_session`].
    pub fn new(
        store: Arc<dyn Store>,
        work_dir: PathBuf,
        caps: EncoderCaps,
        pipeline: Pipeline,
    ) -> Self {
        // Managers without a finished-transcode cache (mainly tests and
        // embedded uses) still get a writable location without reaching
        // outside their scratch root. `with_cache` moves this beside the
        // persistent caches in a normal daemon.
        let runtime_cache = work_dir.join(".runtime-cache");
        let subtitle_cache = work_dir.join(".subtitle-cache");
        if let Err(err) = std::fs::create_dir_all(&runtime_cache) {
            tracing::warn!(
                target: "plurxd::transcode",
                path = %runtime_cache.display(),
                "could not create ffmpeg runtime cache: {err}"
            );
        }
        let macos_video_probe = Arc::new(crate::macos_video::MacosVideoProbe::new(
            runtime_cache.clone(),
        ));
        TranscodeManager {
            build_label: "unknown",
            #[cfg(target_os = "linux")]
            adaptive_attempts: adaptive_attempts::AdaptiveAttemptRegistry::default(),
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            finite_planner_decode_policy: DecodePolicySnapshot::new(
                DecodePlanPolicy::Legacy,
                super::manager_plan::hardware_decode_compatibility().as_deref(),
            ),
            #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
            finite_planner_software_threads: crate::admission::software_budget(),
            #[cfg(target_os = "linux")]
            static_artifact_runs: background_static::StaticArtifactRuns::default(),
            source_identity: None,
            source_workers: source_actor::SourceWorkerRegistry::default(),
            #[cfg(target_os = "linux")]
            local_direct_owners: local_direct::LocalDirectOwners::default(),
            vod: crate::vodserve::VodServe::new(work_dir.join("renditions"), Arc::clone(&store)),
            #[cfg(target_os = "linux")]
            resource_runtime: None,
            store,
            work_dir,
            #[cfg(target_os = "linux")]
            native_fel_head: Mutex::new(None),
            #[cfg(target_os = "linux")]
            native_fel_target: std::sync::Mutex::new(
                super::manager_native_fel::FelHeadTarget::load(&runtime_cache),
            ),
            #[cfg(target_os = "linux")]
            native_fel_backend: std::sync::Mutex::new(None),
            runtime_cache,
            subtitle_cache,
            subtitle_calls: None,
            subtitle_directory: None,
            subtitle_jobs: None,
            rate_control: std::sync::RwLock::new(RateControlSnapshot::bitrate(caps.quality_rc)),
            artifact_qualification: std::sync::RwLock::new(ArtifactQualificationReadiness {
                requested: false,
                measured_build: None,
                measured_decoders: Vec::new(),
                covered_decoders: Vec::new(),
                effective: plurx_core::transcode::ArtifactQualification::Unqualified,
                refusal: Some(QualificationRefusal::NotRequested),
            }),
            rate_control_update: Mutex::new(()),
            caps,
            decoders: Vec::new(),
            diagnostic_policy: std::sync::Arc::new(
                crate::decoder_health::DiagnosticPolicy::default(),
            ),
            measured_decoders: plurx_core::transcode::decoder_inventory::MeasuredDecoders::default(
            ),
            automatic_decoder_recovery: AtomicBool::new(false),
            macos_video_processing_enabled: Arc::new(AtomicBool::new(false)),
            macos_hevc_output_enabled: AtomicBool::new(false),
            macos_video_preference_update: Mutex::new(()),
            macos_video_probe,
            hooks: crate::seam_hooks::HookSlot::new(&NoopTranscodeManagerHooks),
            decode_facts: Arc::new(crate::decode_facts::DecodeFactCache::new()),
            decode_probe_identity: Default::default(),
            source_scans: Default::default(),
            #[cfg(unix)]
            proven_packets: Default::default(),
            candidate_production_proofs: Arc::new(
                crate::vodencode::CandidateProductionProofs::default(),
            ),
            #[cfg(any(target_os = "linux", test, feature = "test-support"))]
            processed_candidate_hints: super::manager_candidates::ProcessedCandidateHints::default(
            ),
            #[cfg(target_os = "linux")]
            processed_preparation_slot: Arc::new(tokio::sync::Semaphore::new(1)),
            processed_upgrade_roots: Arc::default(),
            #[cfg(target_os = "linux")]
            processed_instance_slots: Arc::new(tokio::sync::Semaphore::new(4)),
            #[cfg(target_os = "linux")]
            processed_reconstruction_slots: Arc::new(tokio::sync::Semaphore::new(
                super::LIVE_RECONSTRUCTION_SLOTS,
            )),
            #[cfg(target_os = "linux")]
            reconstruction_qualification: Arc::new(std::sync::Mutex::new(None)),
            #[cfg(target_os = "linux")]
            fel_requalification: std::sync::Mutex::new(Default::default()),
            #[cfg(target_os = "linux")]
            fel_stale_pass_at: std::sync::Mutex::new(None),
            pipeline,
            encoder_override: None,
            admissions: Admissions::new(),
            cache: None,
            shared_cache: None,
            scratch_bytes_free: AtomicI64::new(0),
            scratch_sampled_at_unix_ms: AtomicI64::new(0),
            scratch_sample_generation: AtomicU64::new(0),
            scratch_ledger: crate::scratch_ledger::ScratchLedger::new(),
            scratch_cap: Arc::new(AtomicI64::new(HLS_SCRATCH_MAX_BYTES_DEFAULT)),
            scratch_starved: Arc::new(tokio::sync::Notify::new()),
            cache_readers: crate::cachekeep::ActiveCacheReaders::default(),
            cache_offer_verdicts: Arc::new(std::sync::Mutex::new(HashMap::new())),
            cache_offer_verifier: Arc::new(tokio::sync::Semaphore::new(1)),
            sessions: Arc::new(Mutex::new(HashMap::new())),
            retired_presentations: Arc::new(Mutex::new(std::collections::BTreeMap::new())),
            #[cfg(target_os = "linux")]
            retired_copy_tickets: Arc::new(
                std::sync::Mutex::new(std::collections::BTreeMap::new()),
            ),
            #[cfg(target_os = "linux")]
            retired_copy_cursor: std::sync::Mutex::new(None),
            recent_marker_ambiguities: Arc::new(std::sync::Mutex::new(
                RecentMarkerAmbiguityLedger::default(),
            )),
            terminal_producer_failures: Arc::default(),
            terminal_controls: std::sync::Mutex::new(HashMap::new()),
            cluster_replacement_gates: Arc::new(ClusterReplacementGates::default()),
            session_release_gates: Arc::new(SessionReleaseGates::default()),
            serving_authority: crate::serving_fence::ServingAuthority::always_ready(),
            serving_ready: AtomicBool::new(true),
            serving_loss_generation: AtomicU64::new(0),
            outage_resolution: tokio::sync::watch::Sender::new(
                crate::serving_fence::OutageResolution::initial(),
            ),
            outage_owner_active: AtomicBool::new(false),
            active_session_count: Arc::new(AtomicUsize::new(0)),
            codec_qualification: Arc::new(CodecQualificationMetrics::default()),
            requests: std::sync::Mutex::new(HashMap::new()),
            producer: ProducerTuning::default(),
            background_producer: Arc::new(Mutex::new(())),
            background_heavy: Arc::new(tokio::sync::Semaphore::new(BACKGROUND_HEAVY_LIMIT)),
            interactive_library_waiters: tokio::sync::watch::Sender::new(0),
            playback_qualification_waiters: tokio::sync::watch::Sender::new(0),
            progressive_speech_waiters: tokio::sync::watch::Sender::new(0),
            pictures_beside: Arc::new(tokio::sync::Semaphore::new(Self::PICTURES_BESIDE)),
            pictures_admission: std::sync::Mutex::new(()),
            pictures_asked_aside: tokio::sync::watch::Sender::new(0),
            viewer_text_asked: tokio::sync::watch::Sender::new(None),
            offline_waiting: AtomicBool::new(false),
            dv_strippable: false,
            dv_convertible: false,
            dovi_reshape: false,
            dovi_reshape_hardware: Vec::new(),
            dovi_passthrough: false,
            dovi_passthrough_qsv: false,
            hdr10_passthrough: false,
            hdr10_passthrough_qsv: false,
            hdr10_passthrough_vaapi: AtomicBool::new(false),
            dovi_proofs: DoviProofs::default(),
            cached_limits: std::sync::RwLock::new(None),
            playlist_wait_override_ms: std::sync::atomic::AtomicU64::new(0),
            output_enqueue: OutputEnqueueQueue::new(),
            retain_output: std::sync::Mutex::new(RetainOutputLedger::default()),
        }
    }

    /// Point the manager at a cache root, and tell it what this node's output
    /// is identified by.
    ///
    /// Separate from the constructor because both pieces come from elsewhere:
    /// the ffmpeg build from the startup probe, the node id from the store.
    /// Chaining keeps every existing call site — and every test that does not
    /// care about caching — unchanged.
    /// Record what the boot probe found out about this daemon's ffmpeg.
    /// Independent of the cache: the capabilities it gates are the daemon's,
    /// not the cache's.
    pub fn with_dv_strippable(mut self, dv_strippable: bool) -> Self {
        self.dv_strippable = dv_strippable;
        self
    }

    pub fn with_dv_convertible(mut self, dv_convertible: bool) -> Self {
        self.dv_convertible = dv_convertible;
        self
    }

    pub fn with_dovi_passthrough(mut self, dovi_passthrough: bool) -> Self {
        self.dovi_passthrough = dovi_passthrough;
        self
    }

    pub fn with_dovi_passthrough_qsv(mut self, proved: bool) -> Self {
        self.dovi_passthrough_qsv = proved;
        self
    }

    pub fn with_hdr10_passthrough(mut self, proved: bool) -> Self {
        self.hdr10_passthrough = proved;
        self
    }

    pub fn with_hdr10_passthrough_qsv(mut self, proved: bool) -> Self {
        self.hdr10_passthrough_qsv = proved;
        self
    }

    pub fn with_hdr10_passthrough_vaapi(self, proved: bool) -> Self {
        self.hdr10_passthrough_vaapi
            .store(proved, std::sync::atomic::Ordering::Release);
        self
    }

    /// Whether this node has proved the VA-API Main10 encode, by now.
    pub fn hdr10_passthrough_vaapi(&self) -> bool {
        self.hdr10_passthrough_vaapi
            .load(std::sync::atomic::Ordering::Acquire)
    }

    /// Whether this VA-API node lacks the Main10 proof and its probe may run
    /// again (`ffmpeg::hdr10_passthrough_vaapi_due` paces the retries).
    #[cfg(target_os = "linux")]
    pub(crate) fn hdr10_passthrough_vaapi_recheck_due(&self) -> bool {
        self.caps.vaapi
            && !self.hdr10_passthrough_vaapi()
            && crate::ffmpeg::hdr10_passthrough_vaapi_due(self.caps.vaapi_hdr_policy)
    }

    /// Ask again for that proof. Once held it is kept.
    #[cfg(target_os = "linux")]
    pub(crate) async fn recheck_hdr10_passthrough_vaapi(&self) {
        if crate::ffmpeg::has_hdr10_passthrough_vaapi(self.caps.vaapi_hdr_policy).await {
            self.hdr10_passthrough_vaapi_proved();
            tracing::info!(
                target: "plurxd::transcode",
                "ffmpeg proved the VA-API Main10 encode after an earlier failure"
            );
        }
    }

    /// This node can now measure FEL: its last stale-FEL pass, if it ran while
    /// it could not, listed nothing, so the next is due at once.
    #[cfg(target_os = "linux")]
    pub(crate) fn hdr10_passthrough_vaapi_proved(&self) {
        self.hdr10_passthrough_vaapi
            .store(true, std::sync::atomic::Ordering::Release);
        *self
            .fel_stale_pass_at
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    }

    /// The tallest frame this node can actually encode HDR10 at, or 0.
    ///
    /// `/decision` needs this and cannot derive it: the renderer proofs answer
    /// "can this graph run", while the rungs are measured per
    /// (height, encoder) pair — 1080p on software or QSV, 2160p on QSV only
    /// (`hdr10_rung_fits`). Without it the negotiation promised HDR10 to every
    /// HDR title on a software-only node, whose Auto ceiling is 720p, and the
    /// session tone-mapped every one of them.
    ///
    /// The Dolby Vision route's own QSV proof is deliberately not consulted
    /// here: this is the ceiling a plain PQ source can reach, and a node that
    /// proved only the Dolby half still cannot encode one.
    pub async fn hdr10_ceiling(&self) -> i64 {
        self.hdr10_ceiling_with_preference(
            &self
                .store
                .get_setting(keys::HWACCEL)
                .await
                .ok()
                .flatten()
                .unwrap_or_default(),
        )
    }

    pub fn hdr10_ceiling_with_preference(&self, preference: &str) -> i64 {
        match self.encoder_for_preference(preference) {
            Encoder::Vaapi if self.hdr10_passthrough_vaapi() => HDR10_HEIGHT,
            _ if !self.hdr10_passthrough => 0,
            Encoder::Qsv if self.hdr10_passthrough_qsv => HDR10_4K_HEIGHT,
            Encoder::Qsv | Encoder::Software => HDR10_HEIGHT,
            _ => 0,
        }
    }

    /// Whether an HDR10 encode here can carry a burned subtitle. The Mac's
    /// HDR10 graphs are proved without one.
    pub async fn hdr10_burn_with_preference(&self, preference: &str) -> bool {
        self.encoder_for_preference(preference) != Encoder::VideoToolbox
            && crate::pipeprobe::burn_filters().await.hdr10
    }

    /// [`Self::hdr10_burn_with_preference`] without waiting for the filter
    /// probe: false until it has run once in this process.
    pub fn hdr10_burn_in_snapshot(&self, preference: &str) -> bool {
        self.encoder_for_preference(preference) != Encoder::VideoToolbox
            && crate::pipeprobe::burn_filters_if_probed().is_some_and(|filters| filters.hdr10)
    }

    /// [`Self::hdr10_burn_with_preference`] under the stored preference.
    pub async fn hdr10_burn(&self) -> bool {
        let preference = self
            .store
            .get_setting(keys::HWACCEL)
            .await
            .ok()
            .flatten()
            .unwrap_or_default();
        self.hdr10_burn_with_preference(&preference).await
    }

    /// The boot probe's CPU-parity finding for the Metal tone-map. The macOS
    /// compatibility context offers its PQ Metal graphs only when it passed.
    pub fn with_metal_tone_map_parity(self, parity: crate::pipeprobe::CpuParity) -> Self {
        self.macos_video_probe.set_pq_tone_map_parity(parity);
        self
    }

    pub fn with_dovi_reshape(mut self, dovi_reshape: bool) -> Self {
        self.dovi_reshape = dovi_reshape;
        self
    }

    pub fn with_dovi_reshape_hardware(
        mut self,
        proved: Vec<plurx_core::transcode::Encoder>,
    ) -> Self {
        self.dovi_reshape_hardware = proved;
        self
    }

    pub fn with_decoders(mut self, decoders: Vec<String>) -> Self {
        self.decoders = decoders;
        self
    }

    /// Install the boot measurement of which decoder this build selects.
    /// The contracts this node resolved for its own FFmpeg.
    #[must_use]
    pub fn with_diagnostic_policy(
        mut self,
        policy: std::sync::Arc<crate::decoder_health::DiagnosticPolicy>,
    ) -> Self {
        self.diagnostic_policy = policy;
        self
    }

    pub fn with_measured_decoders(
        mut self,
        measured: plurx_core::transcode::decoder_inventory::MeasuredDecoders,
    ) -> Self {
        self.measured_decoders = measured;
        self
    }

    pub fn with_decode_probe(
        self,
        identity: Option<crate::decode_facts::DecodeProbeIdentity>,
    ) -> Self {
        let binding = identity.map(crate::system_info::DecodeProbeBinding::bound);
        self.with_decode_probe_binding(binding.unwrap_or_default())
    }

    pub fn with_decode_probe_binding(
        mut self,
        binding: crate::system_info::DecodeProbeBinding,
    ) -> Self {
        self.decode_probe_identity = binding;
        self
    }

    #[cfg(test)]
    pub(super) fn with_decode_source_final_identity_delay(self, delay: Duration) -> Self {
        *self
            .test_hooks()
            .decode_source_final_identity_delay
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(delay);
        self
    }

    /// Whether this build can strip a Dolby Vision configuration
    /// (`dovi_rpu`, ffmpeg 7.1+).
    pub fn dv_strippable(&self) -> bool {
        self.dv_strippable
    }

    /// Whether a Profile 7 source on this node can be indexed and served as a
    /// conversion. The fragment indexer asks it: an operator who turned the
    /// conversion off has no converting sessions to serve, and indexing for
    /// them would spend a third full pass over every Profile 7 remux in the
    /// library on a stream nothing can ask for.
    /// Whether this node converts Profile 7 to 8.1 right now.
    ///
    /// The builder value above is what this boot was configured with; the
    /// setting is what an operator has since answered, and it wins. Absent
    /// means on, which is the default the environment variable this replaced
    /// also had: a Profile 7 title reaching a Dolby Vision client as HDR10 is
    /// what the conversion exists to stop, so it should not need enabling.
    ///
    /// A store that cannot be read falls back to the boot value rather than to
    /// a constant. Losing the setting is not a reason to start or stop doing
    /// work on somebody's GPU.
    pub async fn dv_convert_enabled(&self) -> bool {
        match self
            .store
            .get_setting(plurx_core::store::keys::DV_CONVERT)
            .await
        {
            Ok(stored) => plurx_core::store::stored_switch(stored.as_deref(), true),
            Err(_) => self.dv_convertible,
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn with_cache(self, cache_dir: PathBuf, ffmpeg_build: String, node_id: String) -> Self {
        let cache_parent = cache_dir.parent().unwrap_or(cache_dir.as_path()).to_owned();
        self.with_cache_layout(
            cache_dir,
            cache_parent.join("runtime"),
            cache_parent.join("subs"),
            cache_parent.join("renditions"),
            ffmpeg_build,
            node_id,
            None,
            None,
            None,
        )
    }

    /// Configure every managed cache path explicitly. Startup canonicalizes
    /// and validates these paths before scratch cleanup; deriving siblings
    /// from a canonicalized `transcode` leaf would move them when only that
    /// legacy child is a relocation symlink.
    #[allow(clippy::too_many_arguments)]
    pub fn with_cache_layout(
        mut self,
        cache_dir: PathBuf,
        runtime_cache: PathBuf,
        subtitle_cache: PathBuf,
        rendition_cache: PathBuf,
        ffmpeg_build: String,
        node_id: String,
        cluster_calls: Option<crate::cluster::calls::PeerTransport>,
        cluster_directory: Option<crate::cluster::Directory>,
        resource_runtime: Option<Arc<plurx_core::adaptive_resources::runtime::NodeResourceRuntime>>,
    ) -> Self {
        self.runtime_cache = runtime_cache;
        self.macos_video_probe =
            Arc::new(self.macos_video_probe.rebuilt(self.runtime_cache.clone()));
        self.subtitle_cache = subtitle_cache;
        self.subtitle_calls = cluster_calls.clone();
        self.subtitle_directory = cluster_directory.clone();
        #[cfg(target_os = "linux")]
        {
            self.resource_runtime = resource_runtime.clone();
        }
        // Renditions are durable state — admitted ones are the copy cache the
        // plan promises — so they live beside the persistent caches rather
        // than in scratch. Replaced before serving starts, like the caches.
        self.vod = crate::vodserve::VodServe::new_cluster_with_runtime(
            rendition_cache,
            self.runtime_cache.clone(),
            Arc::clone(&self.store),
            node_id.clone(),
            crate::fragment_index_cluster::cache_root(&self.runtime_cache),
            cluster_calls,
            cluster_directory,
            resource_runtime,
        );
        if let Err(err) = std::fs::create_dir_all(&self.runtime_cache) {
            tracing::warn!(
                target: "plurxd::transcode",
                path = %self.runtime_cache.display(),
                "could not create ffmpeg runtime cache: {err}"
            );
        }
        if let Some(identity) = &self.source_identity {
            self.vod.set_source_identity(identity.clone());
        }
        self.cache = Some(CacheConfig {
            dir: cache_dir,
            ffmpeg_build,
            node_id,
        });
        self
    }

    /// Use the host's build stamp in transcode diagnostics.
    /// Managers created without a stamp report `unknown`.
    pub fn with_build_label(mut self, build_label: &'static str) -> Self {
        self.build_label = build_label;
        self
    }

    pub fn with_source_identity(mut self, node_id: String, boot_id: uuid::Uuid) -> Self {
        let identity = crate::source_custody::SourceIdentity { node_id, boot_id };
        self.vod.set_source_identity(identity.clone());
        if let Some(jobs) = &self.subtitle_jobs {
            jobs.configure_source_identity(identity.clone());
        }
        self.source_identity = Some(identity);
        self
    }

    pub fn foreground_source_request(
        &self,
        file: &plurx_core::domain::MediaFile,
        lifetime: &str,
        incarnation: uuid::Uuid,
        policy: plurx_core::store::background_jobs_resources::ForegroundSourcePolicy,
    ) -> Option<crate::source_custody::SourceRequest> {
        self.source_identity.as_ref().map(|identity| {
            identity.request(Arc::clone(&self.store), file, lifetime, incarnation, policy)
        })
    }

    /// The source request of a rolling session's producer. Each producer it
    /// opens reads `burst_secs` of film at source speed, and only then settles
    /// to the transfer epochs. A client that has not declared film telemetry is a
    /// transfer reader until its first control, which cannot arrive before the
    /// first playlist does.
    pub(super) fn rolling_source_request(
        &self,
        file: &plurx_core::domain::MediaFile,
        session_id: &str,
        source_telemetry: bool,
        burst_secs: f64,
    ) -> Option<crate::source_custody::SourceRequest> {
        use plurx_core::store::background_jobs_resources::ForegroundSourcePolicy;
        let policy = if source_telemetry {
            ForegroundSourcePolicy::Rolling
        } else {
            ForegroundSourcePolicy::RollingOrTransfer
        };
        self.foreground_source_request(file, session_id, uuid::Uuid::new_v4(), policy)
            .map(|request| request.with_startup_burst(burst_secs))
    }

    pub fn with_subtitle_jobs(mut self, jobs: Arc<dyn SubtitleJobs>) -> Self {
        jobs.share_subtitle_admissions(self.admissions.clone());
        if let Some(identity) = &self.source_identity {
            jobs.configure_source_identity(identity.clone());
        }
        self.subtitle_jobs = Some(jobs);
        self
    }

    pub(super) fn subtitle_source_access(&self) -> crate::subtitle_source::StoreAccess {
        let access = crate::subtitle_source::StoreAccess::from_setting(
            Arc::clone(&self.store),
            &self.runtime_cache,
        )
        .on_node(self.cache_location().map(|(_, node_id)| node_id));
        let access = match (&self.subtitle_calls, &self.subtitle_directory) {
            (Some(calls), Some(directory)) => access.with_cluster(calls.clone(), directory.clone()),
            _ => access,
        };
        let access = access.with_flight_admission(crate::subtitle_source::FlightAdmission::new(
            self.admissions.clone(),
            Arc::clone(&self.store),
        ));
        match &self.subtitle_jobs {
            Some(jobs) => access.with_jobs(jobs.clone()),
            None => access,
        }
    }

    pub fn with_shared_cache(
        mut self,
        shared_cache: Arc<crate::shared_cache::SharedCacheCoordinator>,
    ) -> Self {
        self.shared_cache = Some(shared_cache);
        self
    }

    pub fn with_serving_authority(
        mut self,
        serving_authority: crate::serving_fence::ServingAuthority,
    ) -> Self {
        self.serving_authority = serving_authority;
        self
    }

    /// Give VOD planning the Analysis worker's inbox for v3 copy-index
    /// defects.
    pub fn attach_copy_analysis(&self, registry: Arc<crate::copy_analysis::CopyAnalysisRegistry>) {
        self.vod.attach_copy_analysis(registry);
    }

    pub fn register_playback_cache(
        self: &Arc<Self>,
        budget: &Arc<crate::playback_cache::PlaybackCacheBudget>,
    ) {
        if let Some(cache) = self.cache.as_ref() {
            crate::cachekeep::register_playback_cache(
                budget,
                Arc::clone(&self.store),
                cache.dir.clone(),
                cache.node_id.clone(),
                self.cache_readers.clone(),
            );
        }
        self.vod.register_playback_cache(budget);
    }

    pub fn cache_readers(&self) -> &crate::cachekeep::ActiveCacheReaders {
        &self.cache_readers
    }

    /// Pin a shared-cache-backed worker before its durable route is exposed.
    /// Non-cache and node-local sessions need no distributed pin and succeed
    /// immediately.
    pub async fn pin_shared_session(
        &self,
        session_id: &str,
        incarnation_id: &str,
        owner_epoch: i64,
        expires_at_ms: i64,
    ) -> Result<bool, StoreError> {
        let session = self.sessions.lock().await.get(session_id).cloned();
        let Some(location) = session
            .as_ref()
            .and_then(|session| session.cache_location.as_ref())
            .filter(|location| location.storage_class == "shared")
        else {
            return Ok(true);
        };
        let Some(generation_id) = location.generation_id.as_ref() else {
            return Ok(false);
        };
        self.store
            .acquire_cache_consumer_pin(
                &CacheConsumerPin {
                    storage_id: location.node_id.clone(),
                    recipe_hash: location.recipe_hash.clone(),
                    generation_id: generation_id.clone(),
                    consumer_kind: CacheConsumerKind::MediaSession,
                    consumer_id: incarnation_id.to_owned(),
                    consumer_epoch: owner_epoch,
                    expires_at_ms,
                },
                crate::media_sessions::unix_ms(),
            )
            .await
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn begin_cache_eviction_for_test(&self, recipe: &str) -> impl Drop {
        self.cache_readers
            .begin_eviction(recipe)
            .expect("test eviction claim")
    }

    /// Blocked-GET admission counters for the operator surfaces.
    ///
    /// Read through `self.vod` at call time rather than captured once. This
    /// manager replaces its own `VodServe` on the cluster boot path, so a
    /// handle taken at construction can address a pool nothing serves from —
    /// and an admission counter that quietly stops moving is worse than no
    /// counter, because it reads as a quiet node.
    pub fn blocked_get_metrics_handle(&self) -> std::sync::Arc<crate::waitpool::BlockedGetMetrics> {
        self.vod.blocked_get_metrics_handle()
    }

    pub fn metrics_handle(&self) -> TranscodeMetrics {
        TranscodeMetrics {
            active_sessions: Arc::clone(&self.active_session_count),
            active_cache: self.cache_readers.metrics(),
            decode_facts: self.decode_facts.metrics_handle(),
            caps: self.caps.clone(),
            codec_qualification: Arc::clone(&self.codec_qualification),
            macos_video_probe: Arc::clone(&self.macos_video_probe),
            macos_video_processing_enabled: Arc::clone(&self.macos_video_processing_enabled),
        }
    }

    /// Record one accepted encoding start after its serving owner is
    /// registered. For rolling this is manager registration, for VOD it is
    /// the reader attachment returned by `try_create`, and Live TV calls it
    /// only after the first publishable scratch inventory crosses its serving
    /// fence. Callers that do not execute a video pipeline (copy/remux) must
    /// not call this method.
    pub(crate) fn record_codec_qualification_session(
        &self,
        encoder: Encoder,
        grade: OutputGrade,
        pipeline: Option<Pipeline>,
    ) {
        self.codec_qualification.record_encoder(encoder, grade);
        if let Some(pipeline) = pipeline {
            self.codec_qualification.record_pipeline(pipeline);
        }
    }

    #[cfg(test)]
    pub(crate) fn codec_qualification_encoder_count(
        &self,
        encoder: Encoder,
        grade: OutputGrade,
    ) -> u64 {
        self.codec_qualification.encoder_sessions[CodecQualificationMetrics::encoder_slot(encoder)]
            [CodecQualificationMetrics::grade_slot(grade)]
        .load(Relaxed)
    }

    #[cfg(test)]
    pub(super) fn codec_qualification_pipeline_count(&self, pipeline: Pipeline) -> u64 {
        self.codec_qualification.pipeline_sessions
            [CodecQualificationMetrics::pipeline_slot(pipeline)]
        .load(Relaxed)
    }

    /// Override [`ProducerTuning`]. Tests only — there is deliberately no
    /// production path that reaches this, so the daemon cannot be configured
    /// into pacing a producer or into a shorter retry by accident.
    #[cfg(test)]
    pub(super) fn with_producer_tuning(mut self, producer: ProducerTuning) -> Self {
        self.producer = producer;
        self
    }

    /// Where finished transcodes live and what this node is called there, or
    /// `None` when no cache root is configured.
    ///
    /// Handed out rather than duplicated in the caller: the housekeeping sweep
    /// and the serving path have to agree about both, and two copies of "the
    /// cache root" is how they come to disagree after somebody makes one
    /// configurable.
    /// Where ffmpeg's own caches go, so a background child gets the same
    /// environment a session's does — an unset `XDG_CACHE_HOME` makes
    /// fontconfig rebuild its cache on every spawn.
    pub fn runtime_cache_dir(&self) -> &std::path::Path {
        self.runtime_cache.as_path()
    }

    /// Prepare the evidence copies of `file`'s audio are verified with.
    #[cfg(any(test, feature = "test-support"))]
    pub async fn prepare_copied_audio_fixture(&self, file: &plurx_core::domain::MediaFile) {
        self.vod.prepare_copied_audio_fixture(file).await;
    }

    /// How this node asks another member for a derived object, when clustered.
    #[cfg(unix)]
    pub(crate) fn cluster_peers(
        &self,
    ) -> Option<(
        &crate::cluster::calls::PeerTransport,
        &crate::cluster::Directory,
    )> {
        self.subtitle_calls
            .as_ref()
            .zip(self.subtitle_directory.as_ref())
    }

    pub fn cache_location(&self) -> Option<(&std::path::Path, &str)> {
        self.cache
            .as_ref()
            .map(|c| (c.dir.as_path(), c.node_id.as_str()))
    }

    /// Refresh free cache space outside Tokio's blocking pool.
    ///
    /// Only one OS call exists at a time. If a dead mount never returns, this
    /// loop consumes interval ticks without submitting another call, while
    /// request paths keep using the last completed (or fail-closed zero)
    /// sample only until its maximum age.
    pub async fn scratch_space_loop(self: Arc<Self>) {
        // A node with no pre-transcode cache root still samples the retained
        // namespace: rolling retention's headroom needs a sample whether or
        // not there is a cache, and without one retention refuses forever.
        // The cache's own free-space fields are left exactly as before
        // (never written) on such a node.
        let cache_dir = self.cache.as_ref().map(|cache| cache.dir.clone());
        let mut interval = tokio::time::interval(SCRATCH_SAMPLE_INTERVAL);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            interval.tick().await;
            let (sender, mut receiver) = tokio::sync::oneshot::channel();
            let sample_path = cache_dir.clone();
            // The retained namespace holds rolling retention's hard links;
            // its filesystem is the one their headroom is about. Sampled in
            // the same OS-call slot, so a dead mount still blocks one thread.
            let retained_path = self.vod.retained_base();
            if let Err(error) = std::thread::Builder::new()
                .name("plurx-scratch-sample".to_owned())
                .spawn(move || {
                    let cache = sample_path
                        .as_deref()
                        .and_then(available_cache_scratch_bytes);
                    let retained = if retained_path.exists() {
                        available_cache_scratch_bytes(&retained_path)
                    } else if sample_path.is_some() {
                        cache
                    } else {
                        // The namespace is created by the first collection;
                        // its parent is the filesystem it will live on.
                        retained_path
                            .parent()
                            .filter(|parent| parent.exists())
                            .and_then(available_cache_scratch_bytes)
                    };
                    let _ = sender.send((cache, retained));
                })
            {
                tracing::debug!(
                    target: "plurxd::transcode",
                    %error, "could not start cache scratch sampler"
                );
            }
            loop {
                tokio::select! {
                    sample = &mut receiver => {
                        let (cache, retained) = sample.unwrap_or((None, None));
                        if cache_dir.is_some() {
                            let sample = cache.unwrap_or(0).max(0);
                            self.scratch_sample_generation.fetch_add(1, AcqRel);
                            self.scratch_bytes_free.store(sample, Relaxed);
                            self.scratch_sampled_at_unix_ms.store(unix_ms(), Relaxed);
                            self.scratch_sample_generation.fetch_add(1, Release);
                        }
                        if let Some(free) = retained {
                            self.record_retained_headroom(free);
                        }
                        break;
                    }
                    _ = interval.tick() => {
                        // The outstanding OS call is deliberately left alone.
                        // Do not submit another one until it actually returns.
                    }
                }
            }
        }
    }

    /// Publish one retained-headroom sample: free bytes on the retained
    /// filesystem against everything scratch is authorised to write, from a
    /// ledger snapshot and cap read in the same pass. When it fails, every
    /// unpublished rolling collection is abandoned at once.
    pub(crate) fn record_retained_headroom(&self, free_bytes: i64) {
        let headroom = self.scratch_ledger.headroom();
        headroom.record_against(
            free_bytes,
            &self.scratch_ledger.snapshot(),
            &self.scratch_cap,
        );
        if headroom.admits(Duration::from_secs(60)).is_err() {
            let shed = self.vod.shed_rolling_collections();
            if shed > 0 {
                tracing::warn!(
                    target: "plurxd::transcode",
                    shed,
                    slack = headroom.slack(),
                    "rolling retention shed: free-space headroom below the reserve"
                );
            }
        }
    }

    /// Bounded claim filter for the distributed speculative queue.
    pub fn pretranscode_capabilities(&self) -> PretranscodeWorkerCapabilities {
        let mut encoder_families = vec!["software".to_owned()];
        for (available, family) in [
            (self.caps.nvenc, "nvenc"),
            (self.caps.qsv, "qsv"),
            (self.caps.vaapi, "vaapi"),
            (self.caps.videotoolbox, "videotoolbox"),
        ] {
            if available {
                encoder_families.push(family.to_owned());
            }
        }
        // A saved node preference is an execution policy, not just inventory.
        // Do not claim a pinned job through a detected GPU this node will not
        // use, or advertise a hardware ceiling while running in CPU mode.
        if let Some(preference) = &self.encoder_override {
            encoder_families = vec![self
                .encoder_for_preference(preference)
                .family_name()
                .to_owned()];
        }
        let uses_hardware = encoder_families.iter().any(|family| family != "software");
        PretranscodeWorkerCapabilities {
            version: plurx_core::domain::PretranscodeRequirements::VERSION,
            decoders: self.decoders.clone(),
            encoder_families,
            max_target_height: if uses_hardware {
                MAX_HEIGHT
            } else {
                AUTO_SOFTWARE_HEIGHT
            },
            output_contracts: vec!["hls-mpegts-v1".to_owned()],
            // The selected graph is a boot-proved pipeline (with CPU as the
            // explicit fallback), but an operator can still disable mapping.
            tone_map: self.pipeline.handles(Some("hdr10")) && tone_map_pref() != ToneMap::None,
            output_grades: vec!["sdr".to_owned()],
            scratch_bytes: {
                let (bytes, sampled_at) = read_scratch_sample(
                    &self.scratch_sample_generation,
                    &self.scratch_bytes_free,
                    &self.scratch_sampled_at_unix_ms,
                );
                fresh_scratch_bytes(bytes, sampled_at, unix_ms())
            },
        }
    }

    /// Snapshot media capacity without probing a source mount.
    pub async fn media_node_runtime(&self) -> MediaNodeRuntime {
        const SCRATCH_TARGET_BYTES: u64 = 2 * 1024 * 1024 * 1024;
        let capabilities = self.pretranscode_capabilities();
        let (hardware_slots_used, hardware_slots_max) = self.hardware_slots().await;
        let software_threads_max = self.software_budget().await;
        let software_threads_used = self
            .admissions
            .software_in_use_for_live(software_threads_max);
        let (copy_memory_used, copy_memory_max) = self.admissions.copy_memory().usage();
        let mut tone_map_pipelines = if capabilities.tone_map {
            vec![self.pipeline.name().to_owned()]
        } else {
            Vec::new()
        };
        if self.dovi_passthrough {
            tone_map_pipelines.push(Pipeline::DoviPassthrough.name().to_owned());
        }
        // Advertised for the same reason as the Dolby rung: the cluster picks
        // a node for HDR work off this list, and a node that proved only the
        // plain HDR10 encode -- no tone-map graph, no Dolby filter -- would
        // otherwise publish an empty list and be filtered out of the work it
        // is the best answer for.
        if self.hdr10_passthrough {
            tone_map_pipelines.push(Pipeline::Hdr10Passthrough.name().to_owned());
        }
        // Separate classes remain separate worker-local claims. A passing SDR
        // scaler never advertises HDR, HLG, Dolby or HEVC output support.
        if self.macos_video_processing_enabled() {
            let report = self.macos_video_report();
            for (pipeline, observation) in [
                (Pipeline::VtScaleSdr, &report.sdr_scale),
                (Pipeline::VtToneMapMetal, &report.hdr10_metal),
            ] {
                if observation.availability
                    == plurx_core::transcode::MacosProcessingAvailability::Available
                {
                    tone_map_pipelines.push(pipeline.name().to_owned());
                }
            }
        }
        if self.macos_hevc_output_enabled() {
            use plurx_core::transcode::{MacosProcessingAvailability, MacosProcessingGraph};
            if self
                .macos_video_report()
                .context(false)
                .is_some_and(|context| {
                    context.graph(MacosProcessingGraph::HevcHdr10Host)
                        == MacosProcessingAvailability::Available
                })
                && !tone_map_pipelines
                    .iter()
                    .any(|name| name == Pipeline::Hdr10Passthrough.name())
            {
                tone_map_pipelines.push(Pipeline::Hdr10Passthrough.name().to_owned());
            }
        }
        if self.macos_video_processing_enabled() && self.macos_hevc_output_enabled() {
            use plurx_core::transcode::{MacosProcessingAvailability, MacosProcessingGraph};
            if self
                .macos_video_report()
                .context(true)
                .is_some_and(|context| {
                    context.graph(MacosProcessingGraph::HevcHdr10)
                        == MacosProcessingAvailability::Available
                })
            {
                tone_map_pipelines.push(Pipeline::VtScaleHdr10.name().to_owned());
            }
        }
        if self.macos_video_processing_enabled() {
            use plurx_core::transcode::{MacosProcessingAvailability, MacosProcessingGraph};
            if let Some(context) = self.macos_video_report().context(true) {
                for (graph, pipeline) in [
                    (
                        MacosProcessingGraph::P5SoftwareCpu,
                        Pipeline::DoviStrictTonemapx,
                    ),
                    (MacosProcessingGraph::P5VtTonemapx, Pipeline::VtDoviTonemapx),
                    (MacosProcessingGraph::P5VtMetal, Pipeline::VtDoviMetal),
                    (MacosProcessingGraph::P5SoftwareMetal, Pipeline::DoviMetal),
                ] {
                    if context.graph(graph) == MacosProcessingAvailability::Available {
                        tone_map_pipelines.push(pipeline.name().to_owned());
                    }
                }
            }
        }
        MediaNodeRuntime {
            scratch_bytes_free: u64::try_from(capabilities.scratch_bytes.max(0)).unwrap_or(0),
            scratch_target_bytes: SCRATCH_TARGET_BYTES,
            encoder_families: capabilities.encoder_families,
            max_target_height: capabilities.max_target_height,
            decoders: capabilities.decoders,
            tone_map_pipelines,
            hardware_slots_used,
            hardware_slots_max,
            software_threads_used,
            software_threads_max,
            copy_memory_used,
            copy_memory_max,
            live_waiting: self.admissions.live_is_waiting(),
            // Placement asks whether a start could begin now. Companion work
            // (a chapter thumbnail, a qualification) runs beside a start that
            // fits, so only background a start must wait out counts here.
            background_active: self.admissions.preempting_background_is_active(),
        }
    }

    /// Inspect whether this node could service one request. Offers are
    /// intentionally non-reserving and never stat/open `file.path`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn media_offer_probe(
        &self,
        file: &plurx_core::domain::MediaFile,
        target_height: i64,
        start_seconds: f64,
        audio_override: Option<i64>,
        subtitle_override: Option<i64>,
        hdr10: bool,
        snapshot: Option<&plurx_core::store::PlaybackPlanningSnapshot>,
    ) -> Result<MediaOfferProbe, &'static str> {
        let needs_source_proof =
            Self::needs_dovi_reshape(file).map_err(|_| "unsupported_source")?;
        if needs_source_proof {
            if !self.dovi_reshape {
                return Err("incapable");
            }
            let proof = self.dovi_proofs.verdict(&Self::dovi_proof_key(file));
            if proof != Some(true) {
                // The authoritative live path may create this proof for the
                // selected node. Diagnostics fan-out must never be what opens
                // every candidate's source mount.
                return Err("source_proof_unavailable");
            }
        }
        let capabilities = self.pretranscode_capabilities();
        let decoder_supported = crate::media_pool::decoder_contract(file).is_some_and(|decoder| {
            capabilities
                .decoders
                .iter()
                .any(|candidate| candidate == decoder || candidate == "*")
        });
        let geometry_supported =
            (MIN_HEIGHT..=capabilities.max_target_height).contains(&target_height);
        // The grade with no burn, read before the tracks are chosen, because
        // it is what decides whether an implicit burn may be chosen at all.
        let preference = snapshot.map(|snapshot| {
            snapshot
                .settings
                .get(keys::HWACCEL)
                .map(String::as_str)
                .unwrap_or_default()
        });
        let base_grade = match preference {
            Some(preference) => {
                self.grade_preview_with_preference(file, hdr10, target_height, None, preference)
                    .await
            }
            None => self.grade_preview(file, hdr10, target_height, None).await,
        };
        let burn_costs_hdr = base_grade == OutputGrade::Hdr10
            && !match preference {
                Some(preference) => self.hdr10_burn_with_preference(preference).await,
                None => self.hdr10_burn().await,
            };
        let Tracks {
            audio_index,
            subtitle_burn,
        } = match snapshot {
            Some(snapshot) => Self::select_tracks_with_prefs(
                file,
                audio_override,
                subtitle_override,
                &Self::lang_prefs_from(&snapshot.settings),
                burn_costs_hdr,
            ),
            None => {
                self.select_tracks(file, audio_override, subtitle_override, burn_costs_hdr)
                    .await
            }
        };
        let (encoder, grade) = self
            .encoder_and_grade_preferring(
                file,
                hdr10,
                target_height,
                subtitle_burn.is_some(),
                preference,
            )
            .await
            .map_err(|_| "incapable")?;
        let target_supported = geometry_supported && (!hdr10 || grade == OutputGrade::Hdr10);
        let opts = self.live_lookup_options(
            self.rate_control_snapshot(),
            encoder,
            file,
            target_height,
            start_seconds,
            audio_index,
            subtitle_burn,
            None,
            grade,
        );
        // An offer cannot bind or stat the source, and it does not need to:
        // the artifact key is the catalog identity plus stored probe facts,
        // both of which this node already has. `cache_hit` is an *eligibility*
        // input downstream, not a preference — a node holding a complete
        // byte-verified generation whose source is momentarily unreadable is
        // exactly the node that should serve, and answering `false` here would
        // refuse it. Plan resolution failing means we cannot name the artifact,
        // so we claim nothing and fail closed.
        let plan = match snapshot {
            Some(snapshot) => self.resolve_movie_plan_from_probe(
                file,
                &opts,
                encoder,
                snapshot.probe_json.as_deref(),
            ),
            None => self.resolve_movie_plan(file, &opts, encoder).await,
        };
        let (cache_hit, pipeline) = match plan {
            Ok(plan) => (
                self.verified_cache_hit(&plan).await,
                plan.options().pipeline.name().to_owned(),
            ),
            Err(reason) => {
                tracing::debug!(
                    target: "plurxd::transcode",
                    file_id = file.id, %reason, "offer cannot name an artifact"
                );
                // Keep the existing offer fallback without claiming that
                // an unresolved candidate is the graph that will run.
                (false, String::new())
            }
        };
        let (hardware_used, hardware_max, software_max) = match snapshot {
            Some(snapshot) => {
                let limits =
                    super::CapacityLimits::of_snapshot(&snapshot.capacity, &snapshot.settings);
                (self.admissions.in_use(), limits.hardware, limits.software)
            }
            None => {
                let (used, max) = self.hardware_slots().await;
                (used, max, self.software_budget().await)
            }
        };
        let software_used = self.admissions.software_in_use_for_live(software_max);
        let workload = Workload::of(file, target_height);
        Ok(MediaOfferProbe {
            scratch_bytes_free: u64::try_from(capabilities.scratch_bytes.max(0)).unwrap_or(0),
            decoder_supported,
            target_supported,
            cache_hit,
            free_hardware_slots: hardware_max.saturating_sub(hardware_used),
            free_software_threads: software_max.saturating_sub(software_used),
            encoder: encoder.family_name().to_owned(),
            pipeline,
            recent_speed: self
                .admissions
                .recent_speed(&workload.class(encoder.family_name())),
        })
    }

    /// Identity for every mutable input that can change a speculative recipe
    /// without changing the source snapshot or target height.
    #[cfg(test)]
    pub async fn pretranscode_policy_generation(&self) -> String {
        self.pretranscode_policy_snapshot().await.generation
    }

    #[cfg(test)]
    pub async fn pretranscode_policy_snapshot(&self) -> PretranscodePolicySnapshot {
        self.try_pretranscode_policy_snapshot()
            .await
            .unwrap_or_else(|_| {
                let rate_control = self.rate_control_snapshot();
                let prefs = plurx_core::tracks::LangPrefs::default();
                let requested_encoder = String::new();
                PretranscodePolicySnapshot {
                    generation: Self::pretranscode_policy_generation_for(
                        rate_control,
                        &requested_encoder,
                        &prefs,
                    ),
                    requested_encoder,
                    rate_control,
                    prefs,
                }
            })
    }

    pub async fn try_pretranscode_policy_snapshot(
        &self,
    ) -> Result<PretranscodePolicySnapshot, plurx_core::error::StoreError> {
        let rate_control = self.rate_control_snapshot();
        let prefs = self.try_lang_prefs().await?;
        let requested_encoder = self
            .store
            .get_setting(keys::HWACCEL)
            .await?
            .unwrap_or_default();
        let generation =
            Self::pretranscode_policy_generation_for(rate_control, &requested_encoder, &prefs);
        Ok(PretranscodePolicySnapshot {
            generation,
            requested_encoder,
            rate_control,
            prefs,
        })
    }

    pub(super) async fn pretranscode_policy_interruption(
        &self,
        expected: &str,
    ) -> Option<OfflineProduceOutcome> {
        match self.try_pretranscode_policy_snapshot().await {
            Ok(policy) if policy.generation == expected => None,
            Ok(_) => Some(OfflineProduceOutcome::PolicyChanged),
            Err(error) => {
                tracing::warn!(
                    target: "plurxd::transcode",
                    %error, "speculative publication could not verify transcode policy"
                );
                Some(OfflineProduceOutcome::Yielded("policy_unavailable"))
            }
        }
    }

    /// Cluster-stable speculative output geometry.
    ///
    /// Candidate generation must not inherit the scheduler node's local GPU.
    /// Automatic/unknown policy therefore chooses the universally claimable
    /// software rung, while an explicit hardware-family request may queue the
    /// source rung (HDR remains at the broadly proved 1080p tone-map ceiling).
    /// Claiming independently enforces each worker's proved height ceiling.
    pub(super) fn pretranscode_target_height_for(
        file: &plurx_core::domain::MediaFile,
        requested_encoder: &str,
    ) -> i64 {
        let explicit_hardware = matches!(
            requested_encoder,
            "nvenc" | "qsv" | "vaapi" | "videotoolbox"
        );
        let ceiling = if !explicit_hardware {
            AUTO_SOFTWARE_HEIGHT
        } else if file.hdr.is_some() {
            AUTO_HARDWARE_PROBED_HEIGHT
        } else {
            MAX_HEIGHT
        };
        ladder(file.height)
            .into_iter()
            .find(|rung| rung.height <= ceiling)
            .map_or(MIN_HEIGHT, |rung| rung.height)
    }

    /// Speculative dedupe must cover the same mutable policy inputs as track
    /// selection and recipe construction. Normalize language aliases so a
    /// spelling-only settings edit does not create useless replacement work.
    pub(super) fn pretranscode_policy_generation_for(
        snapshot: RateControlSnapshot,
        requested_encoder: &str,
        prefs: &plurx_core::tracks::LangPrefs,
    ) -> String {
        Self::pretranscode_policy_generation_with(
            snapshot,
            requested_encoder,
            prefs,
            Encoder::default_rate_mode,
        )
    }

    /// [`Self::pretranscode_policy_generation_for`] with the family-default
    /// table as a parameter, so a test can show what a default flip moves
    /// without flipping one.
    pub(super) fn pretranscode_policy_generation_with(
        snapshot: RateControlSnapshot,
        requested_encoder: &str,
        prefs: &plurx_core::tracks::LangPrefs,
        default_rate_mode: fn(Encoder) -> RateMode,
    ) -> String {
        let audio_lang =
            plurx_core::tracks::bcp47_tag(Some(&prefs.audio_lang)).to_ascii_lowercase();
        let sub_lang = plurx_core::tracks::bcp47_tag(Some(&prefs.sub_lang)).to_ascii_lowercase();
        let mut hasher = Sha256::new();
        for value in [
            format!("recipe:{CACHE_RECIPE_VERSION}"),
            "contract:hls-mpegts-v1".to_owned(),
            format!("requested-encoder:{requested_encoder}"),
            Self::speculative_rate_policy(
                snapshot.requested_mode,
                speculative_encoder_families(requested_encoder),
                default_rate_mode,
            ),
            format!("quality:{:?}", snapshot.requested_quality),
            format!("audio-lang:{audio_lang}"),
            format!("subtitle-lang:{sub_lang}"),
            format!("subtitle-mode:{}", prefs.sub_mode.as_str()),
            // The audio claim producers plan under is part of every producer
            // key, so a row planned under another claim is another artifact.
            format!(
                "audio-claim:{}",
                serde_json::to_string(&plurx_core::playback::audio::canonical_producer_claim())
                    .expect("the producer audio claim serializes")
            ),
        ] {
            hasher.update((value.len() as u64).to_be_bytes());
            hasher.update(value.as_bytes());
        }
        format!("speculative-auto-v2:{}", hex::encode(hasher.finalize()))
    }

    /// The rate-control entry of the speculative dedupe key: the *effective*
    /// requested mode on every encoder family that may claim the row.
    ///
    /// This is durable state. It is stored on every speculative queue row and
    /// a mismatch is a hard `cancel_job(.., "policy_changed")`, so it must move
    /// exactly when the policy those rows would be produced under moves:
    ///
    /// - An explicit mode spells itself (`requested:bitrate`,
    ///   `requested:quality`), the pre-tri-state literal. A family default
    ///   flip never reaches it, so queued rows under an explicit operator
    ///   choice keep their identity.
    /// - An unset mode resolves through each claimable family's code default.
    ///   When those all agree it spells the agreed mode — byte-identical to
    ///   the explicit request of that mode, because the two produce the same
    ///   recipes — so today, with every default Bitrate, an unset pair keeps
    ///   the key every queued row already carries (no deploy or boot churn).
    ///   When they differ, it spells each family's mode, so a flip of one
    ///   family moves the rows that family may claim and no others.
    ///
    /// The families come from the requested encoder (one family when pinned,
    /// all of them for auto), never from this node's local pick: the key is
    /// compared by whichever node claims the row, so a node-local answer
    /// would cancel rows across a mixed-hardware cluster.
    pub(super) fn speculative_rate_policy(
        requested_mode: Option<RateMode>,
        families: &[Encoder],
        default_rate_mode: fn(Encoder) -> RateMode,
    ) -> String {
        if let Some(mode) = requested_mode {
            return format!("requested:{}", mode.as_str());
        }
        let resolved = families
            .iter()
            .map(|family| (*family, default_rate_mode(*family)))
            .collect::<Vec<_>>();
        match resolved.first() {
            Some((_, first)) if resolved.iter().all(|(_, mode)| mode == first) => {
                format!("requested:{}", first.as_str())
            }
            // An empty family list is not produced by
            // `speculative_encoder_families`; spell it as the legacy literal.
            None => format!("requested:{}", RateMode::Bitrate.as_str()),
            Some(_) => format!(
                "requested:{}",
                resolved
                    .iter()
                    .map(|(family, mode)| format!("{}={}", family.family_name(), mode.as_str()))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
        }
    }

    /// Speculative work never reserves a queue row while foreground/offline
    /// encoding already owns or is waiting for this node's capacity. A race
    /// after this observation is still resolved by admission before ffmpeg.
    /// Acquire real media capacity before durable ownership. The decoder is
    /// not resolved yet, so reserve the conservative whole-pipeline CPU share
    /// as well as the selected hardware session. Planning cannot oversubscribe
    /// a viewer's admission pool.
    pub(crate) async fn admit_pretranscode(
        &self,
        file: &plurx_core::domain::MediaFile,
        target_height: i64,
    ) -> Result<Option<PretranscodeAdmission>, String> {
        let Some(restart_admission) = self.serving_authority.try_restart_admission().await else {
            return Ok(None);
        };
        if !self.pretranscode_worker_idle() {
            return Ok(None);
        }
        let Ok(heavy) = Arc::clone(&self.background_heavy).try_acquire_owned() else {
            return Ok(None);
        };
        let policy = self
            .try_pretranscode_policy_snapshot()
            .await
            .map_err(|error| error.to_string())?;
        // Selection from the boot inventory performs no source probes. The
        // later bound-source planner may fall back to software, for which the
        // same conservative CPU reservation is already held.
        let encoder = self.encoder_for_preference(&policy.requested_encoder);
        if !policy
            .acceptable_encoder_families()
            .iter()
            .any(|family| family == encoder.family_name())
        {
            return Err("node backend does not satisfy the speculative encoder policy".to_owned());
        }
        let threads = Workload::of(file, target_height).software_threads();
        let estimate = TranscodeResourceEstimate {
            hardware_slot: encoder != Encoder::Software,
            cpu_threads: threads,
            decoder_threads: None,
        };
        Ok(self
            .admissions
            .try_admit_bundle(
                self.max_hw_sessions().await,
                self.software_budget().await,
                &estimate,
                Priority::Background,
            )
            .map(|permit| PretranscodeAdmission {
                _heavy: heavy,
                encoder,
                threads,
                _permit: permit,
                _restart_admission: restart_admission,
            }))
    }

    /// Source read attestation has no producer/job authority. It consumes one
    /// ordinary speculative CPU slot and never uses the oversized exception.
    pub(crate) async fn read_attestation_limits(&self) -> (usize, usize) {
        (self.max_hw_sessions().await, self.software_budget().await)
    }
    pub(crate) fn admit_read_attestation(
        &self,
        limits: (usize, usize),
    ) -> Option<crate::admission::TranscodePermit> {
        if self.admissions.live_is_waiting()
            || self
                .offline_waiting
                .load(std::sync::atomic::Ordering::Acquire)
            || self.admissions.software_in_use().checked_add(1)? > limits.1
        {
            return None;
        }
        self.admissions.try_admit_bundle(
            limits.0,
            limits.1,
            &TranscodeResourceEstimate {
                hardware_slot: false,
                cpu_threads: 1,
                decoder_threads: None,
            },
            Priority::Speculative,
        )
    }

    /// Caption inference supports the current playback using two bounded CPU
    /// threads. It shares the heavy lane and the normal resource pool, but an
    /// already-running hardware/video session does not make spare CPU unusable.
    pub(crate) async fn admit_speech(&self) -> Option<FragmentAdmission> {
        self.admit_background_speech_with_limit(2).await
    }

    async fn admit_background_speech_with_limit(&self, limit: usize) -> Option<FragmentAdmission> {
        if self.admissions.background_paused()
            || self.admissions.live_is_waiting()
            || self
                .offline_waiting
                .load(std::sync::atomic::Ordering::Acquire)
        {
            return None;
        }
        let heavy = Arc::clone(&self.background_heavy)
            .try_acquire_owned()
            .ok()?;
        self.admit_speech_with_heavy(heavy, limit).await
    }

    /// A currently demanded progressive caption operation asks background work
    /// to yield, while reserving only the available software budget.
    /// Model installation and self-tests continue to use speculative admission.
    pub(crate) async fn admit_progressive_speech(
        &self,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Option<FragmentAdmission> {
        self.admit_viewer_captions(cancel, 8).await
    }

    /// A text translation a viewer waits on takes the same preempting viewer
    /// admission, reserving only the text engine's fixed thread pool rather
    /// than the up-to-eight threads inference can use.
    pub(crate) async fn admit_viewer_text(
        &self,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Option<FragmentAdmission> {
        // Upgrade preparation parks background work; a text slice is not
        // playback, so it waits out the pause like the single try does.
        if self.admissions.background_paused() {
            return None;
        }
        self.admit_viewer_captions(cancel, crate::subtitle_text_translation::engine::THREADS)
            .await
    }

    async fn admit_viewer_captions(
        &self,
        cancel: &tokio_util::sync::CancellationToken,
        max_threads: usize,
    ) -> Option<FragmentAdmission> {
        // Retain the original restart admission through the capacity wait and
        // the admitted native work, as ordinary speech admission does.
        let restart_admission = self.serving_authority.try_restart_admission().await?;
        // Resolve the same configured budget as ordinary speech admission
        // before starting the bounded resource wait.
        let budget = self.software_budget().await;
        if budget < 2 {
            return None;
        }
        let mut waiting = self.admissions.software_pool().queue_for_capacity();
        self.progressive_speech_waiters.send_modify(|n| *n += 1);
        let _heavy_wait = HeavyTurnWait(&self.progressive_speech_waiters);
        let deadline = tokio::time::Instant::now() + crate::admission::QUEUE_WAIT;
        loop {
            if cancel.is_cancelled()
                || self
                    .offline_waiting
                    .load(std::sync::atomic::Ordering::Acquire)
            {
                return None;
            }
            if let Ok(heavy) = Arc::clone(&self.background_heavy).try_acquire_owned() {
                // Never use the lone-job oversized exception for inference.
                let threads = budget
                    .saturating_sub(self.admissions.software_in_use())
                    .min(max_threads);
                if threads >= 2 {
                    if let Some(permit) = self.admissions.try_admit_bundle(
                        0,
                        budget,
                        &TranscodeResourceEstimate {
                            hardware_slot: false,
                            cpu_threads: threads,
                            decoder_threads: None,
                        },
                        Priority::Live,
                    ) {
                        let admission = FragmentAdmission::admitted(
                            restart_admission,
                            permit,
                            heavy,
                            threads,
                            /* playback_qualification */ false,
                            /* maintenance */ false,
                            /* coexist */ false,
                        );
                        // Our registration may not reject its own reservation.
                        // A remaining viewer/offline waiter still takes priority.
                        drop(waiting);
                        return (!cancel.is_cancelled()
                            && self.speech_capacity_available(&admission))
                        .then_some(admission);
                    }
                }
            }
            waiting.mark_capacity_blocked();
            let now = tokio::time::Instant::now();
            if now >= deadline {
                return None;
            }
            tokio::select! {
                biased;
                () = cancel.cancelled() => return None,
                () = tokio::time::sleep(crate::transcode::ADMISSION_POLL.min(deadline - now)) => {}
            }
        }
    }

    pub(crate) async fn admit_speech_queued(
        &self,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Option<FragmentAdmission> {
        let heavy = tokio::select! {
            biased;
            () = cancel.cancelled() => return None,
            permit = self.queued_maintenance_turn() => permit?,
        };
        if cancel.is_cancelled() {
            return None;
        }
        self.admit_speech_with_heavy(heavy, 2).await
    }

    /// A requested finish has no viewer, so it never asks running background
    /// work to yield. A single try at the lone heavy slot loses every time to
    /// a producer that re-takes the slot at each title boundary, so the finish
    /// queues for the next safe heavy turn as other queued maintenance does.
    /// Awaiting the turn holds no CPU reservation; live and offline demand
    /// still win, both before queueing and when the turn is granted. So does
    /// a watched text translation, whose later slices only try the slot once.
    pub(crate) async fn admit_background_progressive_speech_queued(
        &self,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Option<FragmentAdmission> {
        if self.admissions.live_is_waiting()
            || self.viewer_text_recent()
            || self
                .offline_waiting
                .load(std::sync::atomic::Ordering::Acquire)
        {
            return None;
        }
        let heavy = tokio::select! {
            biased;
            () = cancel.cancelled() => return None,
            permit = self.queued_maintenance_turn() => permit?,
        };
        if cancel.is_cancelled() || self.viewer_text_recent() {
            return None;
        }
        self.admit_speech_with_heavy(heavy, 4).await
    }

    async fn admit_speech_with_heavy(
        &self,
        heavy: tokio::sync::OwnedSemaphorePermit,
        limit: usize,
    ) -> Option<FragmentAdmission> {
        let restart_admission = self.serving_authority.try_restart_admission().await?;
        let _aside = self.pictures_aside().await;
        let budget = self.software_budget().await;
        let threads = budget
            .checked_sub(self.admissions.software_in_use())?
            .min(limit);
        let max_hw_sessions = self.max_hw_sessions().await;
        // An upgrade can pause background work while we wait for the heavy
        // turn or admission inputs. Check again after the last await.
        // This work may never use the pool's lone-job oversized exception.
        if threads < 2
            || self.admissions.background_paused()
            || self.admissions.live_is_waiting()
            || self
                .offline_waiting
                .load(std::sync::atomic::Ordering::Acquire)
        {
            return None;
        }
        self.admissions
            .try_admit_bundle(
                max_hw_sessions,
                budget,
                &TranscodeResourceEstimate {
                    hardware_slot: false,
                    cpu_threads: threads,
                    decoder_threads: None,
                },
                Priority::Speculative,
            )
            .map(|permit| {
                FragmentAdmission::admitted(
                    restart_admission,
                    permit,
                    heavy,
                    threads,
                    /* playback_qualification */ false,
                    /* maintenance */ false,
                    /* coexist */ false,
                )
            })
    }

    /// A speech attempt on a GPU engine holds a yielding hardware session:
    /// a speculative single try within the node's session count that never
    /// queues and never goes past a waiting viewer, is not advertised as
    /// used, and is taken back by any other request for it.
    pub(crate) async fn claim_speech_gpu(
        &self,
        admission: &FragmentAdmission,
    ) -> Result<(), &'static str> {
        if let Some(standing) = admission.speech_gpu_standing() {
            return standing.then_some(()).ok_or("hardware_session_unavailable");
        }
        admission.hold_speech_gpu(self.speech_gpu_slot().await?);
        Ok(())
    }

    async fn speech_gpu_slot(&self) -> Result<crate::admission::YieldingHwSlot, &'static str> {
        let hardware_max = self.max_hw_sessions().await;
        if hardware_max == 0 {
            return Err("hardware_sessions_disabled");
        }
        self.admissions
            .try_admit_yielding_hardware(hardware_max)
            .ok_or("hardware_session_unavailable")
    }

    pub async fn speech_capacity_observation(&self) -> (usize, usize, bool) {
        let budget = self.software_budget().await;
        let used = self.admissions.software_in_use();
        let available = used.checked_add(2).is_some_and(|total| total <= budget)
            && !self.admissions.live_is_waiting()
            && !self
                .offline_waiting
                .load(std::sync::atomic::Ordering::Acquire)
            && self.background_heavy.available_permits() > 0;
        (budget, used, available)
    }

    pub(crate) fn speech_capacity_available(&self, admission: &FragmentAdmission) -> bool {
        (2..=8).contains(&admission.cpu_threads())
            && admission.speech_gpu_standing() != Some(false)
            && !self.admissions.live_is_waiting()
            && !self
                .offline_waiting
                .load(std::sync::atomic::Ordering::Acquire)
    }

    /// Admit one idle-node maintenance job for the CPU threads its own work
    /// is bounded to: the explicit `-threads` of the children it spawns, or
    /// its in-process pool. Work with no such bound passes
    /// `fragment_admission::UNBOUNDED_MAINTENANCE_THREADS` and is charged
    /// the whole budget.
    /// The idle-node start, the one heavy lane, the live-start refusal
    /// (`PermitState::preempting_background_active`) and exclusive use of
    /// the background share of the pool still keep it alone; the honest
    /// count leaves room only for bounded companion work beside it.
    pub async fn admit_fragment(&self, threads: usize) -> Option<FragmentAdmission> {
        let threads = threads.min(self.software_budget().await).max(1);
        self.admit_source_work(threads).await
    }

    /// The queued leaf probe runs one reporter or one single-threaded
    /// media inspection at a time, under the idle-only source-work lane.
    #[cfg(target_os = "linux")]
    pub(crate) async fn admit_leaf_media_probe(&self) -> Option<FragmentAdmission> {
        self.admit_source_work(1).await
    }

    /// Soundtrack preparation waits for the next heavy turn. A single try at
    /// the slot keeps losing to a producer that re-takes it after each yield.
    /// It leaves the turns to a text translation a viewer is watching: one
    /// preparation can read a whole file, and the next cues wait on the slot.
    #[cfg(unix)]
    pub(crate) async fn admit_split_truehd(&self) -> Option<FragmentAdmission> {
        if self.viewer_text_recent() {
            return None;
        }
        let heavy = self.queued_maintenance_turn().await?;
        if self.viewer_text_recent() {
            return None;
        }
        self.admit_source_work_with_heavy(1, heavy).await
    }

    /// Whether [`Self::admit_split_truehd`] would answer right now, evaluated
    /// without taking anything.
    #[cfg(unix)]
    pub(crate) fn soundtrack_may_start(&self) -> bool {
        !self.viewer_text_recent() && self.fragment_worker_may_start()
    }

    /// A watched text translation asked for a slice within the last minute.
    fn viewer_text_recent(&self) -> bool {
        self.viewer_text_asked
            .borrow()
            .is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(60))
    }

    /// Whether soundtrack preparation running since `started` must give its
    /// turn back: to a viewer, or to a watched text translation that has
    /// asked for a slice while this preparation held the slot.
    #[cfg(unix)]
    pub(crate) fn soundtrack_must_yield(
        &self,
        admission: &FragmentAdmission,
        started: std::time::Instant,
    ) -> bool {
        self.fragment_must_yield(admission)
            || self
                .viewer_text_asked
                .borrow()
                .is_some_and(|at| at > started)
    }

    /// The standalone subtitle pass probes and decodes with one configured
    /// codec thread. The same heavy lane and idle policy still cover its
    /// wider source, parser, and native costs.
    pub async fn admit_subtitle_source(&self) -> Option<FragmentAdmission> {
        self.admit_source_work(1).await
    }

    pub(crate) async fn admit_targeted_probe(&self) -> Option<FragmentAdmission> {
        let restart_admission = self.serving_authority.try_restart_admission().await?;
        if self.admissions.background_paused() {
            return None;
        }
        Some(FragmentAdmission::probe_only(restart_admission))
    }

    /// Queue for the next safe heavy turn after the Store verifies interactive
    /// interest. Awaiting this permit holds no CPU, GPU or source reservation.
    pub(crate) async fn admit_interactive_library(&self) -> Option<FragmentAdmission> {
        if self.background_yield_reason().is_some() {
            return None;
        }
        self.interactive_library_waiters.send_modify(|n| *n += 1);
        let waiting = HeavyTurnWait(&self.interactive_library_waiters);
        let heavy = Arc::clone(&self.background_heavy)
            .acquire_owned()
            .await
            .ok()?;
        drop(waiting);
        self.admit_source_work_with_heavy(self.software_budget().await.max(1), heavy)
            .await
    }

    /// Ordinary FIFO waiters already in the semaphore queue can be woken
    /// first. Pass the empty lane to a waiting manual scan before reserving CPU.
    async fn queued_maintenance_turn(&self) -> Option<tokio::sync::OwnedSemaphorePermit> {
        if self.admissions.background_paused() {
            return None;
        }
        let mut waiters = self.interactive_library_waiters.subscribe();
        let mut qualification_waiters = self.playback_qualification_waiters.subscribe();
        loop {
            while *waiters.borrow() > 0 || *qualification_waiters.borrow() > 0 {
                let (library_idle, qualification_idle) = tokio::join!(
                    async { waiters.wait_for(|n| *n == 0).await.map(|_| ()) },
                    async {
                        qualification_waiters
                            .wait_for(|n| *n == 0)
                            .await
                            .map(|_| ())
                    },
                );
                library_idle.ok()?;
                qualification_idle.ok()?;
            }
            let heavy = Arc::clone(&self.background_heavy)
                .acquire_owned()
                .await
                .ok()?;
            if *waiters.borrow() == 0 && *qualification_waiters.borrow() == 0 {
                return Some(heavy);
            }
        }
    }

    /// Observe current pressure as well as future changes, so admission cannot
    /// lose a registration made before this future receives its first poll.
    #[cfg(target_os = "linux")]
    pub(crate) async fn playback_qualification_requested(&self) {
        let mut waiters = self.playback_qualification_waiters.subscribe();
        let _ = waiters.wait_for(|count| *count > 0).await;
    }

    /// The scrub preview sweep decodes one frame at a time on one thread, and
    /// only on a node with nothing else to do.
    pub(crate) async fn admit_scrub_previews(&self) -> Option<FragmentAdmission> {
        self.admit_source_work(1).await
    }

    /// Make the pictures that run beside the heavy lane leave, for a job that
    /// just got the lane: it may need every thread, or time what it plays.
    /// They stay away until the permit is dropped, which is after the job took
    /// its capacity. Answers at once when none run. They leave within a tenth
    /// of a second, or after a second more if the storage keeps a frame, so
    /// `None` is for a node too busy to notice, and the job then tries anyway.
    async fn pictures_aside(&self) -> Option<tokio::sync::OwnedSemaphorePermit> {
        self.pictures_asked_aside.send_modify(|n| *n += 1);
        let _asked = HeavyTurnWait(&self.pictures_asked_aside);
        tokio::time::timeout(
            Duration::from_secs(2),
            Arc::clone(&self.pictures_beside).acquire_many_owned(Self::PICTURES_BESIDE as u32),
        )
        .await
        .ok()?
        .ok()
    }

    /// A turn on the heavy lane for the pictures of a video somebody opened,
    /// behind the job that has it, for at most `wait`. Without one they run
    /// beside that job, which may be an encode that takes hours. The turn
    /// holds no capacity, so no stream waits for it.
    pub(crate) async fn wanted_scrub_previews_turn(
        &self,
        wait: Duration,
    ) -> Option<tokio::sync::OwnedSemaphorePermit> {
        if self.wanted_scrub_previews_must_wait() {
            return None;
        }
        tokio::time::timeout(wait, self.queued_maintenance_turn())
            .await
            .ok()?
    }

    /// Pictures for a video somebody opened, beside whatever that viewer or
    /// another one is playing. One thread of companion work: it takes only a
    /// thread nobody holds, never delays a start that fits beside it, and
    /// leaves as soon as one does not fit.
    pub(crate) async fn admit_wanted_scrub_previews(
        &self,
        heavy: Option<tokio::sync::OwnedSemaphorePermit>,
    ) -> Option<FragmentAdmission> {
        let restart_admission = self.serving_authority.try_restart_admission().await?;
        let hardware_max = self.max_hw_sessions().await;
        let software_budget = self.software_budget().await;
        let _admitting = self.pictures_admission.lock().expect("picture admission");
        let beside = Arc::clone(&self.pictures_beside).try_acquire_owned().ok()?;
        let (turn, beside) = match heavy {
            Some(heavy) => (heavy, Some(beside)),
            None if self.only_pictures_accompany() => (beside, None),
            None => return None,
        };
        if self.wanted_scrub_previews_must_wait() {
            return None;
        }
        let admission =
            self.admit_picture_thread(restart_admission, turn, hardware_max, software_budget)?;
        Some(match beside {
            Some(beside) => admission.beside(beside),
            None => admission,
        })
    }

    /// How many kinds of picture may run beside the heavy lane at once.
    pub(crate) const PICTURES_BESIDE: usize = 2;

    /// Whether every companion running now is a picture a viewer waits for.
    /// The caller holds its own place but no thread yet. Another companion may
    /// be a qualification that a viewer waits for and that times what it
    /// plays, so pictures keep off it.
    fn only_pictures_accompany(&self) -> bool {
        let (hardware, threads) = self.admissions.in_use_beside_companions();
        let others = Self::PICTURES_BESIDE - 1 - self.pictures_beside.available_permits();
        hardware == self.admissions.in_use()
            && self.admissions.software_in_use() <= threads + others
    }

    /// Artwork somebody is looking at a blank space for: a poster made to size,
    /// or fetched from the node that made it. It holds one thread for about a
    /// second, beside playback and beside the job that has the heavy lane,
    /// which may be a scan that takes hours. It takes only a thread nobody
    /// holds and leaves when [`Self::wanted_artwork_must_yield`] says so.
    pub async fn admit_wanted_artwork(&self) -> Option<FragmentAdmission> {
        let restart_admission = self.serving_authority.try_restart_admission().await?;
        let hardware_max = self.max_hw_sessions().await;
        let software_budget = self.software_budget().await;
        let _admitting = self.pictures_admission.lock().expect("picture admission");
        let beside = Arc::clone(&self.pictures_beside).try_acquire_owned().ok()?;
        if !self.only_pictures_accompany() || self.wanted_scrub_previews_must_wait() {
            return None;
        }
        self.admit_picture_thread(restart_admission, beside, hardware_max, software_budget)
    }

    /// Whether artwork admitted by [`Self::admit_wanted_artwork`] must stop.
    pub fn wanted_artwork_must_yield(&self, admission: &FragmentAdmission) -> bool {
        self.fragment_must_yield(admission) || self.wanted_scrub_previews_must_wait()
    }

    fn admit_picture_thread(
        &self,
        restart_admission: crate::serving_fence::RestartAdmission,
        turn: tokio::sync::OwnedSemaphorePermit,
        hardware_max: usize,
        software_budget: usize,
    ) -> Option<FragmentAdmission> {
        self.admissions
            .try_admit_bundle(
                hardware_max,
                software_budget,
                &TranscodeResourceEstimate {
                    hardware_slot: false,
                    cpu_threads: 1,
                    decoder_threads: None,
                },
                Priority::Companion,
            )
            .map(|permit| {
                FragmentAdmission::admitted(
                    restart_admission,
                    permit,
                    turn,
                    1,
                    // Yields to a start that lacks capacity, not to playback.
                    /* playback_qualification */
                    true,
                    // A qualification a viewer waits for goes first.
                    /* maintenance */
                    true,
                    /* coexist */ false,
                )
            })
    }

    /// Whether the pictures of an opened video have to leave, or stay away.
    /// Nobody waits for them, so one refused stream is enough, also a stream
    /// that asked once and did not queue.
    pub(crate) fn wanted_scrub_previews_must_wait(&self) -> bool {
        self.admissions.background_paused()
            || self.admissions.live_capacity_is_waiting()
            || self
                .admissions
                .refused_beside_companion_within(Duration::from_secs(10))
            || *self.playback_qualification_waiters.borrow() > 0
            // Captions a viewer waits for need the lane and two threads.
            || *self.progressive_speech_waiters.borrow() > 0
            || *self.pictures_asked_aside.borrow() > 0
            || self
                .offline_waiting
                .load(std::sync::atomic::Ordering::Acquire)
    }

    /// The title scanner has one software decoder thread and never uses a GPU.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) async fn admit_dv_title(
        &self,
        playback_requested: bool,
    ) -> Option<FragmentAdmission> {
        if !playback_requested {
            return self.admit_source_work(1).await;
        }
        #[cfg(target_os = "linux")]
        {
            self.admit_playback_dv_title().await
        }
        #[cfg(not(target_os = "linux"))]
        {
            None
        }
    }

    #[cfg(target_os = "linux")]
    async fn admit_playback_dv_title(&self) -> Option<FragmentAdmission> {
        // Qualification prepares a successor for somebody already playing.
        // Publish distinct pressure while waiting for the heavy lane so local
        // maintenance can yield without creating a foreground encoder waiter.
        if self.admissions.live_is_waiting()
            || self
                .offline_waiting
                .load(std::sync::atomic::Ordering::Acquire)
        {
            return None;
        }
        self.playback_qualification_waiters.send_modify(|n| *n += 1);
        let waiting = HeavyTurnWait(&self.playback_qualification_waiters);
        let heavy = tokio::time::timeout(
            crate::admission::QUEUE_WAIT,
            Arc::clone(&self.background_heavy).acquire_owned(),
        )
        .await
        .ok()?
        .ok()?;
        drop(waiting);
        let _aside = self.pictures_aside().await;
        if self.admissions.live_is_waiting()
            || self
                .offline_waiting
                .load(std::sync::atomic::Ordering::Acquire)
        {
            return None;
        }
        let restart_admission = self.serving_authority.try_restart_admission().await?;
        let budget = self.software_budget().await;
        if self.admissions.software_in_use().checked_add(1)? > budget {
            return None;
        }
        self.admissions
            .try_admit_bundle(
                self.max_hw_sessions().await,
                budget,
                &TranscodeResourceEstimate {
                    hardware_slot: false,
                    cpu_threads: 1,
                    decoder_threads: None,
                },
                Priority::Companion,
            )
            .map(|permit| {
                FragmentAdmission::admitted(
                    restart_admission,
                    permit,
                    heavy,
                    1,
                    /* playback_qualification */ true,
                    /* maintenance */ false,
                    /* coexist */ false,
                )
            })
    }

    /// An F+ curve fit decodes and composes both layers of a whole title on
    /// the CPU with an explicit thread count, and reserves exactly what it
    /// measured (`threads`), on the one heavy lane. As background work it
    /// starts only while no live session holds a permit and no viewer waits,
    /// and it yields as soon as a start registers, an offline download waits
    /// (decision F) or exact playback qualification needs the lane. That is
    /// deliberate: a fit runs for minutes, no viewer waits for its result, and
    /// it resumes at its last whole scene, so it never takes CPU from a
    /// playing session. Companion admission would, and is for work a current
    /// viewer is waiting on. `coexist` lets it run beside other background
    /// permits.
    #[cfg_attr(not(target_os = "linux"), allow(dead_code))]
    pub(crate) async fn admit_dv_refit(&self, threads: usize) -> Option<FragmentAdmission> {
        let restart_admission = self.serving_authority.try_restart_admission().await?;
        if *self.playback_qualification_waiters.borrow() > 0
            || self.admissions.live_is_waiting()
            || self
                .offline_waiting
                .load(std::sync::atomic::Ordering::Acquire)
        {
            return None;
        }
        let heavy = Arc::clone(&self.background_heavy)
            .try_acquire_owned()
            .ok()?;
        let _aside = self.pictures_aside().await;
        self.admissions
            .try_admit_bundle(
                self.max_hw_sessions().await,
                self.software_budget().await,
                &TranscodeResourceEstimate {
                    hardware_slot: false,
                    cpu_threads: threads,
                    decoder_threads: None,
                },
                Priority::Background,
            )
            .map(|permit| {
                FragmentAdmission::admitted(
                    restart_admission,
                    permit,
                    heavy,
                    threads,
                    /* playback_qualification */ false,
                    /* maintenance */ true,
                    /* coexist */ true,
                )
            })
    }

    /// A queued maintenance turn on the heavy lane. It waits in the lane's
    /// FIFO queue behind the holder (a Dolby Vision title scan) and any
    /// earlier waiter, and is still refused when foreground work holds the
    /// pool once its turn comes. Workers that only try-acquire never get
    /// ahead of a waiter. The shared-start qualifier takes one per title
    /// (`http::shared_start_qualifier`), so a qualification run
    /// yields to playback instead of competing with it. Dropping the future
    /// leaves the queue.
    pub async fn admit_fragment_queued(&self) -> Option<FragmentAdmission> {
        let heavy = self.queued_maintenance_turn().await?;
        self.admit_source_work_with_heavy(self.software_budget().await.max(1), heavy)
            .await
    }

    /// A copy preparation's turn on the heavy lane. A playback asked for the
    /// output, so it waits in the lane's FIFO behind the running job. A single
    /// try loses the lane to every maintenance job that starts first, for as
    /// long as any is queued. It never asks the running job to yield: a manual
    /// scan and playback qualification still go first, and foreground work
    /// found at the turn refuses it.
    pub(crate) async fn admit_copy_preparation(&self, threads: usize) -> Option<FragmentAdmission> {
        let heavy = self.output_preparation_turn().await?;
        let threads = threads.min(self.software_budget().await).max(1);
        self.admit_source_work_with_heavy(threads, heavy).await
    }

    /// The turn both output preparations wait for. Like soundtrack preparation
    /// it leaves the lane to a text translation a viewer is watching: later
    /// slices only try the lane, and a preparation can hold it for hours.
    async fn output_preparation_turn(&self) -> Option<tokio::sync::OwnedSemaphorePermit> {
        if self.viewer_text_recent() {
            return None;
        }
        let heavy = self.queued_maintenance_turn().await?;
        (!self.viewer_text_recent()).then_some(heavy)
    }

    async fn admit_source_work(&self, threads: usize) -> Option<FragmentAdmission> {
        if !self.pretranscode_worker_idle() {
            return None;
        }
        let heavy = Arc::clone(&self.background_heavy)
            .try_acquire_owned()
            .ok()?;
        self.admit_source_work_with_heavy(threads, heavy).await
    }

    async fn admit_source_work_with_heavy(
        &self,
        threads: usize,
        heavy: tokio::sync::OwnedSemaphorePermit,
    ) -> Option<FragmentAdmission> {
        // All direct, title and FIFO source paths converge here before native
        // work; a heavy permit alone cannot cross the restart barrier.
        let restart_admission = self.serving_authority.try_restart_admission().await?;
        // No reason to stop pictures for a job that something else keeps out.
        if self.admissions.in_use_beside_companions() != (0, 0) {
            return None;
        }
        let _aside = self.pictures_aside().await;
        if !self.pretranscode_worker_idle() {
            return None;
        }
        let hardware_max = self.max_hw_sessions().await;
        let software_budget = self.software_budget().await;
        if !self.pretranscode_worker_idle() {
            return None;
        }
        self.admissions
            .try_admit_bundle(
                hardware_max,
                software_budget,
                &TranscodeResourceEstimate {
                    hardware_slot: false,
                    cpu_threads: threads,
                    decoder_threads: None,
                },
                Priority::Background,
            )
            .map(|mut permit| {
                permit.hold_background_exclusively();
                FragmentAdmission::admitted(
                    restart_admission,
                    permit,
                    heavy,
                    threads,
                    /* playback_qualification */ false,
                    /* maintenance */ true,
                    /* coexist */ false,
                )
            })
    }

    /// Park `admission` for a viewer: its owner's children are verified
    /// stopped, so give its CPU permit back (see [`FragmentAdmission::park`]).
    /// False when it cannot be parked.
    pub(crate) fn park_fragment(&self, admission: &FragmentAdmission) -> bool {
        admission.park()
    }

    /// Reacquire a parked admission's CPU bundle under the same idle-node rule
    /// that admitted it. Its heavy lane was never released, so no other
    /// background job can have taken the capacity first. True when it holds
    /// the bundle again.
    pub(crate) async fn try_unpark_fragment(&self, admission: &FragmentAdmission) -> bool {
        if !admission.is_parked() {
            return true;
        }
        if !self.pretranscode_worker_idle() {
            return false;
        }
        let hardware_max = self.max_hw_sessions().await;
        let software_budget = self.software_budget().await;
        let Some(mut permit) = self.admissions.try_admit_bundle(
            hardware_max,
            software_budget,
            &TranscodeResourceEstimate {
                hardware_slot: false,
                cpu_threads: admission.cpu_threads(),
                decoder_threads: None,
            },
            Priority::Background,
        ) else {
            return false;
        };
        if admission.is_maintenance() && !admission.coexists() {
            permit.hold_background_exclusively();
        }
        admission.unpark(permit);
        true
    }

    /// Foreground demand a parked job must not wait out: an upgrade's
    /// background pause, or a viewer's qualification or caption speech
    /// waiting for the heavy lane the parked job holds. Any of them cancels
    /// instead of parking. A waiting interactive library job does not: its
    /// admission needs an idle node, so it cannot run beside the viewer
    /// either way, and once the viewer leaves the scan finishes first, as it
    /// would have without the park.
    pub(crate) fn background_park_refused(&self) -> bool {
        self.admissions.background_paused()
            || *self.playback_qualification_waiters.borrow() > 0
            || *self.progressive_speech_waiters.borrow() > 0
    }

    /// Admit a heavier bundle for a step of the background job that holds
    /// `admission` (the FEL qualification's GPU graph inside a title scan),
    /// as a claim on that admission: [`Self::fragment_worker_idle`] counts it
    /// as the job's own capacity, so the job does not read its own step as
    /// foreground pressure. Released by [`FragmentAdmission::release_extension`]
    /// or with the admission.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) async fn extend_fragment_admission(
        &self,
        admission: &FragmentAdmission,
        resources: &TranscodeResourceEstimate,
        software_threads: Option<u32>,
    ) -> Result<crate::vodencode::EncodePermit, String> {
        if !self.fragment_worker_idle(admission) {
            return Err("foreground work is waiting for this node's capacity".into());
        }
        let hardware_max = self.max_hw_sessions().await;
        let software_budget = self.software_budget().await;
        let admit = || {
            crate::vodencode::try_admit_frozen_bundle(
                &self.admissions,
                hardware_max,
                software_budget,
                resources,
                software_threads,
                if admission.playback_qualification() {
                    Priority::Companion
                } else {
                    Priority::Background
                },
                None,
            )
        };
        // A maintenance job's own step is not refused by its own exclusive
        // hold on background work.
        let permit = if admission.holds_background_exclusively() {
            crate::admission::admit_as_exclusive_holder(admit)
        } else {
            admit()
        }
        .map_err(|_| "the GPU slot or CPU this step needs is in use".to_owned())?;
        let retained = permit.retained_resources();
        let hardware = usize::from(retained.hardware.is_some());
        let threads = retained
            .software
            .map_or(0, crate::admission::SwPermit::threads);
        let permit_handle = crate::vodencode::EncodePermit::from(permit);
        if admission.set_extension(hardware, threads, Box::new(permit_handle.clone())) {
            Ok(permit_handle)
        } else {
            Err("this job already holds an extended admission".into())
        }
    }

    /// Own the existing heavy-worker lane, not an encoder estimate invented
    /// before exact resolution. The rendition driver admits the real bundle.
    /// Queues for the lane as [`Self::admit_copy_preparation`] does.
    pub(crate) async fn admit_encoded_preparation(&self) -> Option<EncodedPreparationAdmission> {
        let heavy = self.output_preparation_turn().await?;
        let restart_admission = self.serving_authority.try_restart_admission().await?;
        // As in `admit_source_work_with_heavy`: pictures beside the lane leave
        // for the job that got it, rather than cost it the turn it waited for.
        if self.admissions.in_use_beside_companions() != (0, 0) {
            return None;
        }
        let _aside = self.pictures_aside().await;
        if !self.pretranscode_worker_idle() {
            return None;
        }
        Some(EncodedPreparationAdmission::new(heavy, restart_admission))
    }

    pub async fn initialize_ordinary_finalizer(
        &self,
        deadline: std::time::Instant,
    ) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        {
            self.vod.initialize_ordinary_finalizer(deadline).await
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = deadline;
            Ok(())
        }
    }

    pub async fn shutdown_ordinary_finalizer(
        &self,
        deadline: std::time::Instant,
    ) -> Result<(), String> {
        #[cfg(target_os = "linux")]
        {
            self.vod.shutdown_ordinary_finalizer(deadline).await
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = deadline;
            Ok(())
        }
    }

    /// Read the actual legacy permit books and heavy lane, not sampled load.
    pub fn original_legacy_drain_counts(&self) -> (crate::admission::PoolSnapshot, bool) {
        (
            self.admissions.snapshot(),
            self.background_heavy.available_permits() == 0,
        )
    }

    pub fn encoded_preparation_still_idle(&self, observation: u64) -> bool {
        observation != u64::MAX
            && self.copy_preparation_attachment_observation() == observation
            && self.pretranscode_publication_yield_reason().is_none()
    }

    #[cfg(any(
        target_os = "linux",
        target_os = "macos",
        test,
        feature = "test-support"
    ))]
    pub fn pause_background_for_upgrade(&self) -> crate::admission::BackgroundPause {
        self.admissions.pause_background_for_upgrade()
    }

    pub fn fragment_worker_idle(&self, admission: &FragmentAdmission) -> bool {
        if self.admissions.background_paused() || admission.speech_gpu_standing() == Some(false) {
            return false;
        }
        if admission.is_probe_only() {
            // A probe admission holds no heavy-lane permit and no CPU or GPU
            // reservation, so there is nothing for foreground demand to
            // reclaim by stopping it: a targeted scan's `stat` + `ffprobe`
            // keeps going while a viewer plays (contract v2 §5.1).
            return true;
        }
        if admission.is_maintenance() && *self.playback_qualification_waiters.borrow() > 0 {
            return false;
        }
        if admission.playback_qualification() {
            // Every live start registers as waiting before its first attempt.
            // The qualification is companion work, which a live start that
            // fits runs beside (`Priority::Companion`), so it yields only to
            // a start that actually failed to get capacity: otherwise any
            // viewer starting anything cancels the qualification a viewer
            // awaits.
            return !self.admissions.live_capacity_is_waiting()
                && !self
                    .offline_waiting
                    .load(std::sync::atomic::Ordering::Acquire);
        }
        if admission.coexists() {
            // Other coexisting work holds background permits, which hold off
            // every live start, so it yields as soon as one registers.
            return !self.admissions.live_is_waiting()
                && !self
                    .offline_waiting
                    .load(std::sync::atomic::Ordering::Acquire);
        }
        let (hardware, threads) = admission.claimed();
        let (hardware_used, software_used) = self.admissions.in_use_beside_companions();
        !self.admissions.live_is_waiting()
            && hardware_used <= hardware
            && software_used <= threads
            && !self
                .offline_waiting
                .load(std::sync::atomic::Ordering::Acquire)
    }

    /// Whether background work holding `admission` must yield now: a viewer
    /// waits or holds capacity beyond the admission's own claim. The job's
    /// own reservation is not competing work.
    pub(crate) fn fragment_must_yield(&self, admission: &FragmentAdmission) -> bool {
        !self.fragment_worker_idle(admission)
            || (!admission.playback_qualification() && self.admissions.background_must_yield())
    }

    /// Why background work that holds no admission should not start now:
    /// foreground demand or an offline download, but not another
    /// background job, which it queues behind instead.
    pub fn background_yield_reason(&self) -> Option<&'static str> {
        self.pretranscode_publication_yield_reason()
    }

    /// Rolling artifacts this node holds or is collecting, for Activity.
    pub fn retained_output_snapshot(&self) -> Vec<crate::vodserve::retained::RetainedOutputRow> {
        self.vod.retained_snapshot()
    }

    /// Activity's Stop for one retained output on this node.
    pub fn release_retained_output(
        &self,
        nonce: uuid::Uuid,
    ) -> crate::vodserve::retained::RetainedRelease {
        self.vod.release_retained_output(nonce)
    }

    /// What `budget` still admits for complete output in the retained
    /// registry: the capacity an output-preparation claim is checked against.
    pub fn retained_output_remaining(&self, budget: u64) -> u64 {
        self.vod.retained_remaining(budget)
    }

    /// The room an output preparation has on this node, from the inputs its
    /// claim loop uses, for Activity. Never waits: the shared cache answers
    /// from its last inventory. `None` when the loop would not reach a claim
    /// (no cache, no budget, no fresh scratch sample), an inventory is not
    /// settled, or a preparation is being built (the others wait their turn),
    /// so an unknown is never reported as a lack of room.
    pub fn observed_output_room(&self, budget: Option<u64>) -> Option<i64> {
        let (root, _) = self.cache_location()?;
        let scratch = self.pretranscode_capabilities().scratch_bytes;
        if scratch <= 0 {
            return None;
        }
        let shared = match crate::playback_cache::lookup(root) {
            Some(cache) => cache.last_known_available(root)?,
            None => u64::MAX,
        };
        let capacity = self.vod.settled_retained_remaining(budget?)?.min(shared);
        Some(crate::background_jobs::output_preparation_room(
            scratch,
            i64::try_from(capacity).unwrap_or(i64::MAX),
        ))
    }

    /// Give this node a fresh scratch sample and finished inventories.
    #[cfg(any(test, feature = "test-support"))]
    pub fn test_settle_output_room(&self, scratch_bytes: i64) {
        self.scratch_bytes_free.store(scratch_bytes, Relaxed);
        self.scratch_sampled_at_unix_ms.store(unix_ms(), Relaxed);
        self.vod.test_finish_retained_startup();
    }

    pub fn copy_preparation_attachment_observation(&self) -> u64 {
        self.vod.preparation_attachment_observation()
    }

    pub fn copy_preparation_still_idle(
        &self,
        admission: &FragmentAdmission,
        observation: u64,
    ) -> bool {
        observation != u64::MAX
            && self.copy_preparation_attachment_observation() == observation
            && self.fragment_worker_idle(admission)
    }

    /// Whether [`Self::admit_fragment`] would answer right now, evaluated
    /// without taking anything: the pool idle and the shared heavy-worker
    /// gate free. For a worker that has to claim durable work before it can
    /// hold the pool, so it does not claim (and then yield) a job on every
    /// tick while another heavy worker or a viewer has the box.
    pub fn fragment_worker_may_start(&self) -> bool {
        self.pretranscode_worker_idle() && self.background_heavy.available_permits() > 0
    }

    /// The node's one heavy-background gate, for background work outside the
    /// manager that must not run beside a pretranscode, a fragment index or
    /// the transcoder benchmark (the operator-run tone-map census).
    pub fn background_heavy_gate(&self) -> Arc<tokio::sync::Semaphore> {
        Arc::clone(&self.background_heavy)
    }

    pub fn background_worker_in_use(&self) -> bool {
        self.background_heavy.available_permits() == 0
    }

    /// Continuation check after admission: keep yielding to viewers and downloads,
    /// but do not mistake the reservation held by this job for another worker.
    pub(super) fn pretranscode_publication_yield_reason(&self) -> Option<&'static str> {
        if self.admissions.background_paused() {
            Some("upgrade_preparing")
        } else if self.admissions.background_must_yield() {
            Some("foreground_demand")
        } else if self
            .offline_waiting
            .load(std::sync::atomic::Ordering::Acquire)
        {
            Some("offline_waiting")
        } else if *self.playback_qualification_waiters.borrow() > 0 {
            Some("playback_qualification_waiting")
        } else {
            None
        }
    }

    pub fn pretranscode_worker_idle(&self) -> bool {
        !self.admissions.background_paused()
            && !self.admissions.live_is_waiting()
            && self.admissions.in_use() == 0
            && self.admissions.software_in_use() == 0
            && *self.playback_qualification_waiters.borrow() == 0
            && !self
                .offline_waiting
                .load(std::sync::atomic::Ordering::Acquire)
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn subscribe_playback_qualification_waiters(
        &self,
    ) -> tokio::sync::watch::Receiver<usize> {
        self.playback_qualification_waiters.subscribe()
    }

    pub fn subtitle_cache_dir(&self) -> &std::path::Path {
        &self.subtitle_cache
    }
}
