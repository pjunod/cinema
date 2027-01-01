//! The daemon relay tests supply the worker response and HTTP admission.
use super::*;

pub fn remote_start_refusal(body: &[u8]) -> RemoteStartFailure {
    super::remote_start_refusal(body)
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn relay_response_with_limits_observed(
    response: reqwest::Response,
    max_lifetime: Duration,
    no_progress_timeout: Duration,
    completion: tokio::sync::oneshot::Sender<crate::media_io::RelayIngressObservation>,
) -> Result<Response<Body>, PeerTransportError> {
    super::relay_response_with_limits_observed(
        response,
        max_lifetime,
        no_progress_timeout,
        Some(completion),
        None,
        None,
        None,
        #[cfg(target_os = "linux")]
        None,
    )
}

#[cfg(target_os = "linux")]
pub fn adaptive_prepare_fixture(worker_node_id: String) -> AdaptiveAttemptPrepareV1 {
    adaptive_prepare_for(valid_start_request(), worker_node_id)
}

/// The same request for an actual user under a fresh route, so that a test can
/// commit its Claim beside others.
#[cfg(target_os = "linux")]
pub fn adaptive_prepare_fixture_for_user(
    worker_node_id: String,
    user_id: i64,
) -> AdaptiveAttemptPrepareV1 {
    let mut recipe = valid_start_request();
    recipe.principal = plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id };
    recipe.incarnation_id = uuid::Uuid::new_v4().to_string();
    recipe.request.request_id = Some(recipe.incarnation_id.clone());
    adaptive_prepare_for(recipe, worker_node_id)
}

#[cfg(target_os = "linux")]
fn adaptive_prepare_for(
    mut recipe: RemoteStartRequest,
    worker_node_id: String,
) -> AdaptiveAttemptPrepareV1 {
    use plurx_core::store::adaptive_resource_attempts::{
        AttemptClaim, AttemptKey, MutationContext, RequestBinding, RequestKey,
    };
    let request_key = RequestKey {
        request_id: uuid::Uuid::new_v4().to_string(),
        request_incarnation_id: uuid::Uuid::new_v4(),
    };
    let intent_digest = recipe
        .adaptive_root_intent_digest(request_key.request_incarnation_id)
        .expect("legacy root intent");
    let claim = AttemptClaim {
        context: MutationContext {
            operation_id: uuid::Uuid::new_v4(),
            expected_request_sequence: 0,
            expected_attempt_sequence: 0,
            now_ms: unix_ms(),
        },
        binding: RequestBinding {
            version: 1,
            key: request_key.clone(),
            principal: recipe.principal.clone(),
            request_fingerprint: "a".repeat(64),
            playback_id: recipe.request.playback_id.clone(),
            recovery_epoch: uuid::Uuid::new_v4(),
            planning_generation: 1,
            planning_source_digest: "b".repeat(64),
            source_scope: None,
            settings_digest: "c".repeat(64),
            intent_digest,
            original_deadline_ms: unix_ms().saturating_add(60_000),
            expected_predecessor_incarnation_id: None,
            expected_predecessor_owner_epoch: None,
            expected_desired_revision: None,
        },
        key: AttemptKey {
            request: request_key,
            attempt_id: uuid::Uuid::new_v4(),
            route_incarnation_id: uuid::Uuid::parse_str(&recipe.incarnation_id).expect("route"),
            session_id: uuid::Uuid::new_v4(),
            worker_node_id,
            owner_epoch: 1,
            ordinal: 1,
        },
        worker_instance_id: uuid::Uuid::new_v4(),
        serving_generation: 0,
        domains: vec!["processing:test-node".into()],
    };
    claim
        .validate()
        .expect("well-formed control claim; not a native permit");
    AdaptiveAttemptPrepareV1 {
        purpose: AdaptivePreparePurpose::Create,
        version: ADAPTIVE_ATTEMPT_VERSION,
        claim,
        recipe,
    }
}

pub(super) fn valid_start_request() -> RemoteStartRequest {
    let incarnation_id = "00000000-0000-4000-8000-0000000000a1".to_owned();
    RemoteStartRequest {
        retained_output: None,
        retained_output_receiver: None,
        candidate_catalog: None,
        candidate_id: None,
        presentation_target: None,
        decoder_caps: None,
        protocol_version: crate::media_pool::PROTOCOL_VERSION,
        incarnation_id: incarnation_id.clone(),
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
        source_size: 123_456,
        source_mtime: 1_700_000_000,
        typeless_playlist: true,
        library_channel: None,
        request: SessionRequest {
            subtitle_burn_pq: false,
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
            file_id: 11,
            playback_id: "player-a".to_owned(),
            request_id: Some(incarnation_id),
            automatic: true,
            previous_session_id: None,
            reopen_reason: None,
            kind: SessionKind::Transcode { height: 720 },
            start_seconds: 12.5,
            audio_index: Some(1),
            audio_delivery: None,
            audio_claim: None,
            subtitle_burn: None,
            audio_offset_ms: 0,
            hdr10: false,
            presentation: crate::transcode::Presentation::Vod,
            block_budget_secs: None,
            transport: None,
        },
    }
}

pub(super) fn media_route(session_id: &str) -> MediaSessionRoute {
    MediaSessionRoute {
        recovery_epoch: String::new(),
        incarnation_id: format!("incarnation-{session_id}"),
        session_id: session_id.to_owned(),
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
        playback_id: "player-c".to_owned(),
        request_fingerprint: "c".repeat(64),
        owner_node_id: "node-c".to_owned(),
        owner_epoch: 1,
        lease_expires_at_ms: unix_ms().saturating_add(10_000),
        state: "active".to_owned(),
        terminal_reason: None,
        publication_ready_at_ms: 0,
        recipe_json: "{}".to_owned(),
        response_json: "{}".to_owned(),
        produced_playable_through_ms: 0,
        fetched_through_ms: 0,
        media_origin_ms: 0,
        media_sequence: 0,
        discontinuity_sequence: 0,
        updated_at_ms: unix_ms(),
        drain_deadline_ms: None,
    }
}
