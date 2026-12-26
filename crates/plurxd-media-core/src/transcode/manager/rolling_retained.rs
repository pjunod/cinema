//! Local attachment of independently qualified process-private rolling output.
use super::*;

pub(super) struct AttachedRollingSession<'a> {
    pub(super) backing: RollingBacking,
    pub(super) frozen: FrozenHlsPresentation,
    /// How long after the media's start its first picture is shown.
    pub(super) picture_lead_ms: i64,
    pub(super) artifact: Option<Arc<crate::vodserve::retained::RollingArtifact>>,
    pub(super) recovery: Option<&'a SessionRecoveryIdentity>,
    pub(super) kind: SessionKind,
    pub(super) audio: Option<plurx_core::playback::audio::AudioDelivery>,
    pub(super) grade: OutputGrade,
    pub(super) tone_mapped: bool,
    pub(super) height: i64,
    pub(super) user_name: &'a str,
    pub(super) supersession_user: &'a str,
    pub(super) playback_id: &'a str,
    pub(super) item_title: &'a str,
    pub(super) automatic: bool,
    pub(super) encoder: &'static str,
    pub(super) control_kind: &'static str,
    pub(super) already_published: bool,
}

impl TranscodeManager {
    #[allow(clippy::too_many_arguments)] // one session's complete retention admission
    pub(super) async fn begin_rolling_retention(
        &self,
        production: Option<&Arc<crate::rolling_provenance::RollingProduction>>,
        duration_ms: Option<i64>,
        source_bytes: i64,
        budget: Option<u64>,
        session_dir: &std::path::Path,
        file_id: i64,
        item_title: &str,
    ) -> Option<Arc<crate::vodserve::retained::RollingCollection>> {
        let duration_ms = u64::try_from(duration_ms?).ok()?;
        if duration_ms == 0 {
            return None;
        }
        // No new timer. Each actual publication and completion checks this
        // finite deadline; the ordinary session/collector owns cleanup.
        let lifetime_ms = duration_ms.checked_mul(4)?.checked_add(300_000)?;
        if lifetime_ms > 24 * 60 * 60 * 1000 {
            return None;
        }
        let budget = budget?;
        // Reserve the same bounded allocation the complete-output VOD path
        // queues with (twice the source plus 64 MiB generation headroom), not
        // the whole remaining budget: a collection lives as long as its
        // session, and an unbounded hold starves preparations and any second
        // collection. A capture that outgrows it refuses retention.
        let estimate = u64::try_from(source_bytes)
            .ok()?
            .checked_mul(2)?
            .checked_add(64 * 1024 * 1024)?
            .min(budget);
        let production = production?;
        self.vod
            .begin_rolling_collection(
                Arc::clone(production),
                budget,
                estimate,
                Instant::now().checked_add(Duration::from_millis(lifetime_ms))?,
                Arc::clone(self.scratch_ledger.headroom()),
                session_dir,
                file_id,
                item_title,
            )
            .await
    }

    #[allow(clippy::too_many_arguments)] // exact current owner and resolved presentation
    pub(super) async fn attach_rolling_retained(
        &self,
        production: &Arc<crate::rolling_provenance::RollingProduction>,
        frozen: FrozenHlsPresentation,
        kind: SessionKind,
        contract: Option<&plurx_core::transcode::PresentationContract>,
        audio: Option<plurx_core::playback::audio::AudioDelivery>,
        grade: OutputGrade,
        height: i64,
        user_name: &str,
        supersession_user: &str,
        playback_id: &str,
        item_title: &str,
        automatic: bool,
    ) -> Option<StartInfo> {
        let mut context = frozen.context;
        // Retention qualifies output from the beginning. A fresh resume keeps
        // its requested cursor, with media time still anchored at zero.
        let start_seconds = context.start_seconds;
        let artifact = self.vod.acquire_rolling_output(production)?;
        // The producer completion check allows some catalog duration drift.
        // A resume must still lie inside the complete media we actually serve.
        if start_seconds > 0.0 && !artifact.covers_resume(start_seconds) {
            return None;
        }
        let manifest = artifact.manifest()?;
        context.media_origin_seconds = 0.0;
        context.bandwidth = Some(artifact.bandwidth()?);
        let frozen = FrozenHlsPresentation::from_rolling_artifact(
            frozen.file,
            context,
            &kind,
            contract,
            &artifact,
        );
        let file = frozen.file.clone();
        let session_id = uuid::Uuid::new_v4().to_string();
        let session = self
            .build_attached_rolling_session(AttachedRollingSession {
                backing: RollingBacking::Cached {
                    directory: artifact.directory.clone(),
                    manifest: Some(manifest),
                    location: None,
                    _reader: None,
                },
                frozen,
                picture_lead_ms: 0,
                artifact: Some(Arc::clone(&artifact)),
                recovery: None,
                kind,
                audio: audio.clone(),
                grade,
                tone_mapped: plurx_core::transcode::routing_hdr(&file).is_some()
                    && grade == OutputGrade::Sdr,
                height,
                user_name,
                supersession_user,
                playback_id,
                item_title,
                automatic,
                encoder: "retained",
                control_kind: "retained-rolling-attach",
                already_published: true,
            })
            .await
            .ok()?;
        // Source/engine equality is checked after actor await and immediately
        // before the real attachment. Received rates/locator never enter here.
        if !artifact.current_for_attachment(production).await {
            return None;
        }
        self.register_session(&session_id, session, 0).await.ok()?;
        if !artifact.current_for_attachment(production).await {
            self.stop_session(&session_id, "source_changed").await;
            return None;
        }
        Some(StartInfo {
            hdr10plus_carried: false,
            hdr10plus_generated: false,
            vod_copy_layout: None,
            rolling_hls_layout: None,
            processed_dv_profile: None,
            processed_fel: None,
            degraded_processing: None,
            retained_output: None,
            audio_delivery: audio,
            playlist_url: format!("/api/v1/hls/{session_id}/index.m3u8"),
            session_id,
            duration_ms: file.duration_ms,
            start_seconds,
            media_origin_seconds: 0.0,
            target_height: height,
            kind,
            encoder: "retained",
            grade,
            vod: true,
            control_lease_timeout_ms: crate::playback_control::ROLLING_LEASE_TIMEOUT_MS,
        })
    }

    pub(super) async fn build_attached_rolling_session(
        &self,
        start: AttachedRollingSession<'_>,
    ) -> Result<Arc<Session>, String> {
        let AttachedRollingSession {
            backing,
            frozen,
            picture_lead_ms,
            artifact,
            recovery,
            kind,
            audio,
            grade,
            tone_mapped,
            height,
            user_name,
            supersession_user,
            playback_id,
            item_title,
            automatic,
            encoder,
            control_kind,
            already_published,
        } = start;
        let start_seconds = frozen.context.start_seconds;
        let media_origin_seconds =
            frozen.context.media_origin_seconds + picture_lead_ms as f64 / 1_000.0;
        let file_id = frozen.file.id;
        let item_id = frozen.file.item_id;
        let control = crate::playback_control::RollingControlHandle::spawn(control_kind);
        let failed = Arc::new(AtomicBool::new(false));
        control
            .bind_response_publication_contract(
                frozen.contract_fingerprint.clone(),
                Arc::clone(&failed),
            )
            .await
            .map_err(|reason| {
                format!("rolling backing publication contract refused: {reason:?}")
            })?;
        let method = if matches!(kind, SessionKind::Copy { .. }) {
            crate::delivery::Method::HlsCopy
        } else {
            crate::delivery::Method::Transcode
        };
        Ok(Arc::new(Session {
            #[cfg(target_os = "linux")]
            playback_lane: std::sync::Mutex::new(None),
            backing,
            response_incarnation: uuid::Uuid::new_v4(),
            frozen_presentation: Some(frozen),
            hdr10plus_outcome: std::sync::Mutex::new(None),
            fallback_analysis_interest: std::sync::Mutex::new(None),
            source_request: None,
            rolling_provenance: None,
            rolling_collection: None,
            rolling_artifact: artifact,
            copy_output_measurement: std::sync::Mutex::new(None),
            copy_reader_task: Mutex::new(CopyReaderTask::default()),
            #[cfg(target_os = "linux")]
            core_copy: Mutex::new(None),
            #[cfg(target_os = "linux")]
            core_copy_close: Mutex::new(None),
            #[cfg(target_os = "linux")]
            core_copy_quota: std::sync::Mutex::new(None),
            #[cfg(target_os = "linux")]
            core_copy_refresh_gate: Mutex::new(()),
            selected_core_copy: false,
            actor_managed_response_publication: true,
            actor_managed_prepublication_process: false,
            actor_prepublication_producer: Arc::new(AtomicBool::new(false)),
            response_publication_transition: Mutex::new(()),
            first_media_handoff_applied: AtomicBool::new(false),
            first_media_handoff_notify: tokio::sync::Notify::new(),
            prepublication_cleanup_active: AtomicBool::new(false),
            retirement_cleanup_started: AtomicBool::new(false),
            retirement_cleanup_finished: AtomicBool::new(false),
            retirement_settlement: std::sync::Mutex::new(None),
            scratch_cleanup_started: AtomicBool::new(false),
            retirement_context: Some(self.rolling_retirement_context()),
            cache_integrity_cleanup_started: AtomicBool::new(false),
            child: Mutex::new(None),
            child_transition: Mutex::new(()),
            replacing_child: AtomicBool::new(false),
            terminal_response_pending: Arc::new(AtomicBool::new(false)),
            terminal_control: std::sync::Mutex::new(None),
            hooks: crate::seam_hooks::HookSlot::new(&NoopSessionHooks),
            subtitle_handle: None,
            #[cfg(windows)]
            source_handle: None,
            #[cfg(windows)]
            output_handle: None,
            control,
            publication: Mutex::new(RollingPublicationClock::default()),
            native_split: None,
            publication_worker_started: AtomicBool::new(false),
            flow_worker_started: AtomicBool::new(false),
            client: std::sync::OnceLock::new(),
            file_id,
            item_id,
            item_title: item_title.to_owned(),
            user_name: user_name.to_owned(),
            supersession_user: supersession_user.to_owned(),
            playback_id: playback_id.to_owned(),
            recovery: recovery.cloned(),
            automatic,
            kind,
            audio_delivery: audio.clone(),
            source_audio_index: None,
            speaker_atmos_source: std::sync::OnceLock::new(),
            media_origin_exact: true,
            picture_lead_ms,
            muxer_picture_lead_ms: std::sync::OnceLock::new(),
            method,
            start_seconds,
            media_origin_seconds,
            grade,
            target_height: height,
            tone_map_peak_nits: None,
            tone_map_peak_source: None,
            tone_mapped,
            encoder_label: Mutex::new(encoder),
            started_unix: unix_ms() / 1000,
            failed,
            failure: std::sync::Mutex::new(None),
            playlist_published: AtomicBool::new(already_published),
            high_segment: Arc::new(AtomicI64::new(-1)),
            compatibility_attempt: Arc::new(std::sync::Mutex::new(0)),
            fetched_end_ms: Arc::new(AtomicI64::new(0)),
            segments: Mutex::new(SegmentIndex::default()),
            ahead_bytes: AtomicI64::new(0),
            live_bytes: Arc::new(AtomicI64::new(0)),
            scratch: None,
            retired_release: Arc::new(RetiredRelease::new()),
            scratch_envelope: 0,
            upload: None,
            retention_garbage_bytes: Arc::new(AtomicI64::new(0)),
            retention_cleanup_queue: Arc::new(std::sync::Mutex::new(Vec::new())),
            retention_cleanup_active: Arc::new(AtomicBool::new(false)),
            progress: Arc::new(Progress::new()),
            class: std::sync::Mutex::new(String::new()),
            hw_slot: std::sync::Mutex::new(None),
            sw_permit: std::sync::Mutex::new(None),
            sw_delta_permit: std::sync::Mutex::new(None),
            delivery: Meter::for_method(method.metric_label()),
            http_waits: HttpWaitLedger::default(),
            readrate: 0.0,
            suspended: AtomicBool::new(false),
            suspended_at: Mutex::new(None),
            suspend_count: AtomicU64::new(0),
            placed_by: std::sync::OnceLock::new(),
            takeover: None,
            first_slide_logged: AtomicBool::new(false),
        }))
    }
}
