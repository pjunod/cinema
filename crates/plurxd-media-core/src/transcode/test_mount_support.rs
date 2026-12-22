use super::*;

#[cfg(feature = "test-support")]
impl StartInfo {
    /// Presentation evidence for Source VOD response tests without an admitted worker.
    pub fn source_vod_response_for_test(
        session_id: &str,
        duration_ms: i64,
        target_height: i64,
        kind: SessionKind,
        audio_delivery: Option<plurx_core::playback::audio::AudioDelivery>,
    ) -> Self {
        Self {
            encoded_output: None,
            hdr10plus_carried: false,
            hdr10plus_generated: false,
            vod_copy_layout: None,
            rolling_hls_layout: None,
            processed_dv_profile: None,
            processed_fel: None,
            degraded_processing: None,
            audio_delivery,
            retained_output: None,
            session_id: session_id.to_owned(),
            playlist_url: format!("/api/v1/hls/{session_id}/index.m3u8"),
            duration_ms: Some(duration_ms),
            start_seconds: 0.0,
            media_origin_seconds: 0.0,
            target_height,
            kind,
            encoder: "vod",
            grade: OutputGrade::Sdr,
            vod: true,
            control_lease_timeout_ms: crate::playback_control::VOD_LEASE_TIMEOUT_MS,
        }
    }
}

#[cfg(feature = "test-support")]
pub fn transcoded_hls_codecs_for_plan_for_test(plan: &ResolvedTranscode) -> String {
    transcoded_hls_codecs_for_plan(plan)
}

/// Install the durable route a control exchange is verified against.
///
/// Reachable from the HLS boundary tests as well: the seek-coalescing
/// acceptance drives real control exchanges through the manager, and a
/// second copy of this setup would be a second thing to keep true.
pub async fn activate_control_route(
    store: &dyn Store,
    session_id: &str,
    generation: &str,
    owner_node_id: &str,
) {
    let now_ms = crate::media_sessions::unix_ms();
    let fingerprint = "a".repeat(64);
    store
        .claim_media_session_request(
            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
            generation,
            &fingerprint,
            "player-control",
            generation,
            now_ms,
            now_ms + 60_000,
        )
        .await
        .expect("claim route");
    assert!(store
        .assign_media_session_request_owner(
            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
            generation,
            generation,
            owner_node_id,
            now_ms,
        )
        .await
        .expect("assign route owner"));
    let activation = plurx_core::domain::MediaSessionActivation {
        recovery_epoch: String::new(),
        expected_desired_revision: None,
        incarnation_id: generation.to_owned(),
        session_id: session_id.to_owned(),
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
        playback_id: "player-control".to_owned(),
        expected_predecessor_incarnation_id: None,
        fence_predecessor: false,
        request_id: Some(generation.to_owned()),
        request_fingerprint: fingerprint,
        owner_node_id: owner_node_id.to_owned(),
        recipe_json: "{}".to_owned(),
        response_json: "{}".to_owned(),
        publication_ready_at_ms: plurx_core::domain::MEDIA_SESSION_PUBLICATION_BLOCKED,
        media_origin_ms: 0,
        now_ms,
        lease_expires_at_ms: now_ms + 60_000,
    };
    store
        .activate_media_session(&activation)
        .await
        .expect("activate route")
        .expect("route accepted");
    store
        .settle_media_session_activation(
            &activation,
            plurx_core::domain::MediaSessionActivationSettlement::Confirm {
                publication_ready_at_ms: 0,
            },
            now_ms,
        )
        .await
        .expect("confirm route")
        .expect("route confirmed");
}

#[cfg(feature = "test-support")]
pub async fn with_full_scratch_budget_for_test(work: PathBuf, check_http: impl FnOnce(String)) {
    use plurx_core::store::SqliteStore;
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let mgr = TranscodeManager::new(
        Arc::clone(&store),
        work,
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    let per_session = 100_i64;
    let reservation = per_session + ROLLING_SCRATCH_IN_FLIGHT_BYTES;
    store
        .put_setting(keys::HLS_AHEAD_MAX_BYTES, &per_session.to_string())
        .await
        .expect("per-session ceiling");
    store
        .put_setting(keys::HLS_SCRATCH_MAX_BYTES, &reservation.to_string())
        .await
        .expect("global ceiling");

    let _admitted = mgr
        .reserve_rolling_scratch(RollingScratchSizing::SessionCeiling)
        .await
        .expect("the budget admits exactly one");
    let refusal = mgr
        .reserve_rolling_scratch(RollingScratchSizing::SessionCeiling)
        .await
        .expect_err("a full budget refuses the next start");

    assert!(
        is_retryable_capacity_error(&refusal),
        "a full scratch budget is temporary contention, not a server fault: {refusal}"
    );
    assert!(
        matches!(
            capacity_refusal(&refusal),
            Some((CapacityRefusal::Waitable { .. }, _))
        ),
        "a full budget frees when a session ends, so it is a wait: {refusal}"
    );
    assert!(
        refusal.contains(&reservation.to_string()),
        "the operator needs the figures to tell a full budget from a stuck cleanup: {refusal}"
    );
    check_http(refusal);
}

pub(super) fn snapshot_probe_request() -> SessionRequest {
    SessionRequest {
        split_audio: false,
        vod_copy_layout: None,
        rolling_hls_layout: None,
        source_telemetry: None,
        speaker_atmos_source: None,
        dv_processing_destination: None,
        retain_output: None,
        dv_refit_digest: None,
        continuous_media: None,
        quality_catalog: None,
        candidate_context: None,
        accepted_processed_ask: None,
        hdr10plus_known_peak: false,
        vod_only: false,
        passive_vod: false,
        finite_bitrate_limit_bps: None,
        control_sequence: None,
        file_id: 1,
        playback_id: "snapshot-probe".to_owned(),
        request_id: None,
        automatic: false,
        previous_session_id: None,
        reopen_reason: None,
        kind: SessionKind::Copy {
            aac: false,
            preserve_dolby_vision: false,
            convert_dolby_vision: false,
            dual_layer_as_copied: false,
        },
        start_seconds: 0.0,
        audio_index: None,
        audio_claim: None,
        audio_delivery: None,
        subtitle_burn: None,
        audio_offset_ms: 0,
        hdr10: false,
        presentation: Default::default(),
        block_budget_secs: None,
        transport: None,
    }
}

/// D3b, contract §4.4: once a create holds its plan, a planning setting
/// saved before its worker runs reaches no planned helper. Every one answers
/// the plan's revision; only an unplanned call (`None`, every non-create
/// caller) reads the new value. The session is built from one revision.
#[cfg(feature = "test-support")]
pub async fn assert_planned_chain_at_ingress_for_test(
    work: PathBuf,
    ingress_plan: impl std::ops::AsyncFnOnce(
        &plurx_core::store::AppliedView,
        i64,
    ) -> Result<
        Option<super::start_plan::StartPlan>,
        plurx_core::error::StoreError,
    >,
) {
    use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary, ProbeResult};
    use plurx_core::store::SqliteStore;
    let store: Arc<dyn Store> = Arc::new(SqliteStore::open_in_memory().expect("store"));
    let library = store
        .create_library(&NewLibrary {
            name: "plan".into(),
            kind: LibraryKind::Movies,
            paths: vec!["/plan".into()],
            anime: false,
        })
        .await
        .expect("library");
    let item = store
        .insert_item(&NewItem {
            library_id: library.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "planned".into(),
            year: None,
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("item");
    let file = store
        .upsert_file(
            item,
            "/plan/movie.mkv",
            100,
            42,
            &ProbeResult {
                video_codec: Some("h264".into()),
                raw_json: Some(r#"{"streams":[]}"#.into()),
                ..Default::default()
            },
        )
        .await
        .expect("file");
    for (key, value) in [
        (keys::VOD_PRESENTATION, "1"),
        (keys::VOD_BLOCK_BUDGET_SECS, "8"),
        (keys::SW_POOL_THREADS, "3"),
        (keys::HLS_TYPELESS_SLIDING, "0"),
        (keys::VOD_LIVE_RECOVERY, "1"),
    ] {
        store.put_setting(key, value).await.expect("seed");
    }
    let applied = plurx_core::store::AppliedView::authority(Arc::clone(&store));
    let plan = ingress_plan(&applied, file)
        .await
        .expect("plan")
        .expect("source");
    // Saved after the plan, before the worker runs.
    for (key, value) in [
        (keys::VOD_BLOCK_BUDGET_SECS, "20"),
        (keys::SW_POOL_THREADS, "5"),
        (keys::HLS_TYPELESS_SLIDING, "1"),
        (keys::VOD_LIVE_RECOVERY, "0"),
    ] {
        store.put_setting(key, value).await.expect("save");
    }
    let manager = TranscodeManager::new(
        Arc::clone(&store),
        work,
        EncoderCaps::default(),
        Pipeline::Cpu,
    );
    let mut req = snapshot_probe_request();
    req.file_id = file;
    let planned = manager
        .vod_settings_planned(&req, Some(&plan))
        .await
        .expect("planned settings")
        .expect("VOD on");
    let unplanned = manager
        .vod_settings_planned(&req, None)
        .await
        .expect("read settings")
        .expect("VOD on");
    assert_eq!(planned.block_budget, Duration::from_secs(8));
    assert!(planned.live_recovery);
    assert_eq!(unplanned.block_budget, Duration::from_secs(20));
    assert!(!unplanned.live_recovery);
    assert_eq!(manager.software_budget_planned(Some(&plan)).await, 3);
    assert_eq!(manager.software_budget_planned(None).await, 5);
    assert!(!manager.cluster_playlist_is_typeless(Some(&plan)).await);
    assert!(manager.cluster_playlist_is_typeless(None).await);
    let rolling = manager
        .rolling_start_inputs(file, None, Some(&plan))
        .await
        .expect("rolling inputs");
    assert_eq!(
        rolling
            .settings
            .get(keys::VOD_BLOCK_BUDGET_SECS)
            .map(String::as_str),
        Some("8")
    );
    assert_eq!(rolling.item_title.as_deref(), Some("planned"));
    let rolling = manager
        .rolling_start_inputs(file, None, None)
        .await
        .expect("rolling inputs");
    assert_eq!(
        rolling
            .settings
            .get(keys::VOD_BLOCK_BUDGET_SECS)
            .map(String::as_str),
        Some("20")
    );
}

pub async fn seed_file_with_probe_at(
    store: &Arc<dyn Store>,
    path: &str,
    probe: plurx_core::domain::ProbeResult,
) -> i64 {
    use plurx_core::domain::{ItemKind, LibraryKind, NewItem, NewLibrary};
    let lib = store
        .create_library(&NewLibrary {
            name: "L".into(),
            kind: LibraryKind::Movies,
            paths: vec![],
            anime: false,
        })
        .await
        .expect("lib");
    let movie = store
        .insert_item(&NewItem {
            library_id: lib.id,
            kind: ItemKind::Movie,
            parent_id: None,
            title: "Heat".into(),
            year: Some(1995),
            season_number: None,
            episode_number: None,
        })
        .await
        .expect("movie");
    store
        .upsert_file(movie, path, 1, 1, &probe)
        .await
        .expect("file")
}

#[cfg(feature = "test-support")]
pub fn media_offer_manager_for_test(store: Arc<dyn Store>, work: PathBuf) -> Arc<TranscodeManager> {
    let manager = TranscodeManager::new(store, work, EncoderCaps::default(), Pipeline::Cpu)
        .with_decoders(vec!["h264".into()]);
    manager.scratch_bytes_free.store(1_000_000_000, Relaxed);
    manager.scratch_sampled_at_unix_ms.store(unix_ms(), Relaxed);
    Arc::new(manager)
}

#[cfg(feature = "test-support")]
impl TranscodeManager {
    pub fn set_active_session_count_for_test(&self, count: usize) {
        self.active_session_count.store(count, Relaxed);
    }
}

#[cfg(all(target_os = "linux", feature = "test-support"))]
impl TranscodeManager {
    pub async fn acquire_reconstruction_slot_for_test(
        &self,
        destination: plurx_core::transcode::dv_processing::DvDestination,
    ) -> Result<Option<tokio::sync::OwnedSemaphorePermit>, String> {
        self.acquire_reconstruction_slot(destination).await
    }

    pub fn reconstruction_slot_busy_for_test() -> String {
        Self::reconstruction_slot_busy()
    }
}
