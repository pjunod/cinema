//! Private Source decision ingress. Reads do not allocate a media session.
use super::{error::ApiError, hls::SourcePlaybackTarget, shared_library, stream};
pub(crate) use crate::sharing::decision_wire::{SourceDecisionReply, SourceDecisionRequest};
use crate::state::AppState;
use axum::{
    body::{to_bytes, Body},
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::post,
    Router,
};
use plurx_core::{
    sharing::SourceId, sharing_catalogue_details::CatalogueRevisionKey,
    store::sharing_catalogue_details::SourceDetailsRead,
};
use serde_json::json;
use std::{
    sync::{Arc, LazyLock},
    time::Duration,
};
static DECISIONS: LazyLock<Arc<tokio::sync::Semaphore>> =
    LazyLock::new(|| Arc::new(tokio::sync::Semaphore::new(16)));

fn refused() -> ApiError {
    let code = "sharing_decision_unavailable";
    ApiError::typed(
        StatusCode::SERVICE_UNAVAILABLE,
        code,
        super::shared_receiver_ingress::viewer_sentence(code),
    )
}
/// A wait that outlived the decision's budget is still a wait, but no client
/// retries a decision on its own: every one retries only its create. So it is
/// answered with its own code, `sharing_decision_busy` and the Source's
/// `Retry-After`, which no client reads as a "still starting" preparing
/// surface: each stops and offers Try again, as it did before, now saying the
/// host is busy rather than that it could not determine how to play.
fn decision_upstream_failure(error: crate::sharing_client::PeerError) -> ApiError {
    match error {
        crate::sharing_client::PeerError::Busy { retry_after_secs } => ApiError::TypedRetry {
            status: StatusCode::SERVICE_UNAVAILABLE,
            code: "sharing_decision_busy",
            message: super::shared_receiver_ingress::viewer_sentence("sharing_decision_busy")
                .into(),
            retry_after_seconds: retry_after_secs,
        },
        // A Source's own server, read by this one: the same code, with its
        // neutral reason and sentence.
        crate::sharing_client::PeerError::DirectSourceFailed { reason, credential } => {
            shared_library::source_failed(
                StatusCode::SERVICE_UNAVAILABLE,
                "sharing_decision_unavailable",
                reason,
                credential,
            )
        }
        _ => refused(),
    }
}
pub(super) fn invalid() -> ApiError {
    let code = "sharing_invalid_request";
    ApiError::typed(
        StatusCode::BAD_REQUEST,
        code,
        super::shared_receiver_ingress::viewer_sentence(code),
    )
}
pub(crate) fn peer_router(state: AppState) -> Router<AppState> {
    Router::new()
        .route(
            "/sharing/v1/items/{item}/files/{file}/decision",
            post(decision),
        )
        .route_layer(axum::middleware::from_fn_with_state(
            state,
            shared_library::source_content_guard,
        ))
}
async fn decision(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path((item, file)): Path<(String, String)>,
    body: Body,
) -> Result<Response, ApiError> {
    // Load, not an outage: the receiver waits this out (honour_peer_wait).
    let _permit = DECISIONS
        .clone()
        .try_acquire_owned()
        .map_err(|_| ApiError::TypedRetry {
            status: StatusCode::TOO_MANY_REQUESTS,
            code: "sharing_decision_capacity",
            message: "Shared decision capacity is busy".into(),
            retry_after_seconds: 1,
        })?;
    tokio::time::timeout(Duration::from_secs(10), async {
        let bytes = to_bytes(body, 128 * 1024).await.map_err(|_| invalid())?;
        let input: SourceDecisionRequest = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if SourceId::parse(&item).map_err(|_| invalid())? != input.reference.item_id
            || SourceId::parse(&file).map_err(|_| invalid())? != input.reference.file_id
        {
            return Err(invalid());
        }
        source_decision(&state, &headers, input).await
    })
    .await
    .map_err(|_| refused())?
}

/// Current Source authority over one complete shared file reference: an active
/// grant, the grant-visible item/file witness and the exact signed revision.
/// Decision and pre-session asset reads share it; neither fabricates a session.
pub(super) struct SourceFileAuthority {
    hash: String,
    pub(super) grant: uuid::Uuid,
    key: CatalogueRevisionKey,
}

pub(super) async fn source_file_authority(
    state: &AppState,
    headers: &HeaderMap,
    target: &SourcePlaybackTarget,
) -> Result<SourceFileAuthority, ApiError> {
    if target.server_id.is_nil()
        || target.catalogue_epoch.is_nil()
        || !crate::sharing::enabled(state.store.as_ref()).await?
    {
        return Err(refused());
    }
    let (hash, grant) = shared_library::authority(state, headers).await?;
    let SourceDetailsRead::Authorized(witness) = state
        .store
        .source_item_file_witness(&hash, grant, target.item_id.clone(), target.file_id.clone())
        .await?
    else {
        return Err(refused());
    };
    if !witness.matches_source_file(
        target.server_id,
        target.catalogue_epoch,
        &target.library_id,
        &target.item_id,
        &target.file_id,
    ) {
        return Err(refused());
    }
    let envelope = state
        .store
        .source_catalogue_revision_key(target.server_id, target.catalogue_epoch)
        .await?
        .ok_or_else(refused)?;
    let key = CatalogueRevisionKey::open(
        &state.sharing.key,
        plurx_core::sharing::SharingIdentity {
            server_id: target.server_id,
            catalogue_epoch: target.catalogue_epoch,
            created_at_ms: 0,
        },
        &envelope,
    )?;
    if key.file_revision(&witness)? != target.revision {
        return Err(refused());
    }
    Ok(SourceFileAuthority { hash, grant, key })
}

impl SourceFileAuthority {
    /// Every check repeated after Source IO: the grant, item/file membership,
    /// revision and switch may all have changed while the work ran.
    pub(super) async fn still_current(
        &self,
        state: &AppState,
        headers: &HeaderMap,
        target: &SourcePlaybackTarget,
    ) -> Result<(), ApiError> {
        let SourceDetailsRead::Authorized(current) = state
            .store
            .source_item_file_witness(
                &self.hash,
                self.grant,
                target.item_id.clone(),
                target.file_id.clone(),
            )
            .await?
        else {
            return Err(refused());
        };
        if !current.matches_source_file(
            target.server_id,
            target.catalogue_epoch,
            &target.library_id,
            &target.item_id,
            &target.file_id,
        ) || self.key.file_revision(&current)? != target.revision
            || !crate::sharing::enabled(state.store.as_ref()).await?
            || shared_library::authority(state, headers).await? != (self.hash.clone(), self.grant)
        {
            return Err(refused());
        }
        Ok(())
    }
}

/// The caps a shared decision is planned with. The decision a receiver shows
/// must be the Start it will get: for a receiver that did not affirm Dolby
/// Vision relay, plan without Dolby Vision, as the Start ingress does.
pub(super) fn receiver_decision_caps(
    headers: &HeaderMap,
    mut caps: plurx_core::playback::DeviceCaps,
) -> plurx_core::playback::DeviceCaps {
    if !super::shared_source_playback::receiver_presentation::authenticated_receiver_dolby_vision(
        headers,
    ) {
        super::shared_source_playback::receiver_presentation::withhold_dolby_vision(&mut caps);
    }
    caps
}

pub(super) async fn source_decision(
    state: &AppState,
    headers: &HeaderMap,
    mut input: SourceDecisionRequest,
) -> Result<Response, ApiError> {
    input.caps = receiver_decision_caps(headers, input.caps);
    let target = input.reference;
    if input.caps.v != plurx_core::playback::DeviceCaps::VERSION || input.caps.is_empty() {
        return Err(refused());
    }
    stream::validate_device_caps(&input.caps)?;
    let authority = source_file_authority(state, headers, &target).await?;
    // Only a current grant-authorized complete witness admits the ordinary
    // planning store; no B file identifier is ever treated as a Local ID.
    let snapshot = state
        .store
        .playback_planning_snapshot(
            target
                .file_id
                .as_str()
                .parse::<i64>()
                .map_err(|_| invalid())?,
            &crate::transcode::QUALITY_PLANNING_KEYS,
        )
        .await?
        .ok_or_else(refused)?;
    let q = stream::Caps {
        caps_v2: Some(input.caps),
        audio: input.audio,
        subtitle: input.subtitle,
        audio_offset_ms: input.audio_offset_ms,
        force: input.force,
        ..Default::default()
    };
    let decision = stream::decision_for_source_file(state, snapshot.file, q)
        .await
        .inspect_err(|error| {
            tracing::warn!(
                phase = "source_plan",
                file_id = target.file_id.as_str(),
                code = error.code().unwrap_or("sharing_source_plan_failed"),
                "shared playback decision failed"
            );
        })?;
    authority.still_current(state, headers, &target).await?;
    shared_library::source_file_json(
        authority.grant,
        &target,
        json!({"protocol":1,"reference":target,"decision":source_decision_payload(decision)}),
    )
}

pub(super) fn source_decision_payload(mut decision: stream::DecisionResponse) -> serde_json::Value {
    // Complete-output measurements are public HTTP advisories backed by this
    // process's retained artifacts. They are not part of the private peer wire.
    decision.measured_candidate_outputs = None;
    // The sent-stream description is keyed to the receiver's file identity,
    // which the receiver writes itself (`project_decoded_decision`). Keeping
    // it off this closed wire also keeps older receivers decoding.
    decision.sent_stream = None;
    // `delivered_hdr10plus` is a label attribute the receiver's closed
    // decoder (`EngineDecision`) does not know: on this wire it would refuse
    // every HDR10+ copy. The receiver keeps today's coarse `hdr10` answer.
    // The source's authored-HDR10+ fact is closed out the same way.
    decision.decision.delivered_hdr10plus = None;
    decision.source.hdr10plus_authored = None;
    // Older receivers refuse a track with a field they do not know.
    for track in &mut decision.audio {
        track.object_audio = None;
    }
    json!(decision)
}

pub(crate) fn viewer_router(state: AppState) -> Router<AppState> {
    Router::new()
        .route(
            "/shared/imports/{import}/files/{locator}/decision",
            post(viewer_decision),
        )
        .route_layer(axum::middleware::from_fn_with_state(
            state,
            shared_library::receiver_content_guard,
        ))
}
#[allow(clippy::too_many_arguments)]
async fn viewer_decision(
    State(state): State<AppState>,
    super::extract::AuthUser(user): super::extract::AuthUser,
    super::extract::RawToken(token): super::extract::RawToken,
    Path((import, locator)): Path<(String, String)>,
    axum::extract::Query(q): axum::extract::Query<stream::Caps>,
    super::auth::ClientPeer(peer): super::auth::ClientPeer,
    headers: axum::http::HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    let import_id = uuid::Uuid::parse_str(&import).map_err(|_| invalid())?;
    if import_id.is_nil() || import_id.to_string() != import {
        return Err(invalid());
    }
    // Header/cookie account authentication is mandatory for pre-session
    // decisions. A locator and a session query confer no such authority.
    let import = state
        .store
        .sharing_import(import_id)
        .await?
        .ok_or_else(refused)?;
    if import.summary.state != "active"
        || !crate::sharing::kind_enabled(state.store.as_ref(), import.summary.kind).await?
    {
        return Err(refused());
    }
    let key = super::shared_artwork::receiver_key(&state)
        .await?
        .ok_or_else(refused)?;
    let reference = key
        .verify(&locator, import_id, import.summary.lifecycle_generation)
        .map_err(|_| invalid())?;
    let bytes = to_bytes(body, 128 * 1024).await.map_err(|_| invalid())?;
    let body: stream::DecisionBody = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    let input = SourceDecisionRequest {
        reference: SourcePlaybackTarget {
            server_id: reference.item.server_id,
            catalogue_epoch: reference.item.catalogue_epoch,
            library_id: reference.item.library_id.clone(),
            item_id: reference.item.item_id.clone(),
            file_id: reference.file_id.clone(),
            revision: reference.revision.clone(),
        },
        caps: body.caps,
        audio: q.audio,
        subtitle: q.subtitle,
        audio_offset_ms: q.audio_offset_ms,
        force: q.force,
    };
    stream::validate_device_caps(&input.caps)?;
    if input.caps.v != plurx_core::playback::DeviceCaps::VERSION || input.caps.is_empty() {
        return Err(invalid());
    }
    // A Plex file is decided here from catalogue facts (playback §4
    // "Decision"); it goes through the same closed decision and projection
    // as a Source's.
    if import.summary.kind == plurx_core::sharing::ImportKind::Plex {
        use crate::plex_source::decision::{DecisionInput, Refusal};
        let (summary, facts) = state
            .sharing
            .read_plex_decision(
                &state,
                user.id,
                &reference,
                &DecisionInput {
                    request: &input,
                    headers: &headers,
                    peer,
                    viewer_admin: user.is_admin,
                },
            )
            .await
            .map_err(|refusal| match refusal {
                Refusal::Typed(error) => error,
                Refusal::Peer(error) => {
                    tracing::warn!(phase = "plex", %import_id, file_id = reference.file_id.as_str(), code = super::sharing::peer_error_code(&error), ?error, "shared playback decision failed");
                    decision_upstream_failure(error)
                }
            })
            .inspect_err(crate::plex_source::metrics::refused)?;
        let decoded = super::sharing_decision_decode::DecodedDecision::plex_transcode(&facts)
            .map_err(|_| {
                tracing::warn!(phase = "decode", %import_id, file_id = reference.file_id.as_str(), code = "sharing_decision_shape_mismatch", "shared playback decision failed");
                refused()
            })?;
        return project_and_answer(&state, &token, user.id, &summary, &reference, &key, decoded)
            .await;
    }
    let (summary, reply) = state
        .sharing
        .read_file_decision(&state, user.id, &reference, &input)
        .await
        .map_err(|error| {
            tracing::warn!(phase = "upstream", %import_id, file_id = reference.file_id.as_str(), code = super::sharing::peer_error_code(&error), ?error, "shared playback decision failed");
            decision_upstream_failure(error)
        })?;
    let file = reference
        .file_id
        .as_str()
        .parse::<i64>()
        .map_err(|_| invalid())?;
    let decoded = super::sharing_decision_decode::DecodedDecision::parse(reply.decision, file)
        .map_err(|_| {
            tracing::warn!(phase = "decode", %import_id, file_id = reference.file_id.as_str(), code = "sharing_decision_shape_mismatch", "shared playback decision failed");
            refused()
        })?;
    project_and_answer(&state, &token, user.id, &summary, &reference, &key, decoded).await
}

/// Project a closed decision onto the viewer's locator namespace and answer
/// it under the viewer's fresh file authority.
async fn project_and_answer(
    state: &AppState,
    token: &str,
    user: i64,
    summary: &plurx_core::sharing::ImportSummary,
    reference: &plurx_core::sharing_file_locators::FileLocatorReference,
    key: &plurx_core::sharing_file_locators::FileLocatorKey,
    decoded: super::sharing_decision_decode::DecodedDecision,
) -> Result<Response, ApiError> {
    let projected = super::sharing_playback_wire::project_decoded_decision(decoded, reference, key)
        .map_err(|_| {
            tracing::warn!(phase = "project", import_id = %reference.item.import_id, file_id = reference.file_id.as_str(), code = "sharing_decision_projection_failed", "shared playback decision failed");
            refused()
        })?;
    shared_library::receiver_file_json(
        state,
        token,
        user,
        summary,
        reference,
        serde_json::to_value(projected).map_err(|_| refused())?,
    )
    .await
}

#[cfg(test)]
mod decision_upstream_tests {
    use super::*;
    use axum::response::IntoResponse;

    /// Regression (M4 Air, 2026-11-23 16:06:36Z, 'Avatar'): a busy upstream
    /// decision reached the viewer as `sharing_decision_unavailable`, "could
    /// not determine how to play this file". A wait that outlived the read is
    /// `sharing_decision_busy` with the Source's wait: not the verdict, and not
    /// `media_session_overloaded`, which every client shows as "still
    /// starting" with nothing retrying the decision. A real refusal is still
    /// the verdict.
    #[tokio::test]
    async fn a_busy_decision_upstream_is_a_typed_wait_not_a_verdict() {
        use crate::sharing_client::PeerError;
        let code = |response: axum::response::Response| async move {
            let bytes = axum::body::to_bytes(response.into_body(), 4096)
                .await
                .expect("typed body");
            serde_json::from_slice::<serde_json::Value>(&bytes).expect("typed json")["code"]
                .as_str()
                .map(str::to_owned)
        };
        let busy = decision_upstream_failure(PeerError::Busy {
            retry_after_secs: 2,
        })
        .into_response();
        assert_eq!(busy.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            busy.headers()
                .get(axum::http::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok()),
            Some("2")
        );
        assert_eq!(code(busy).await.as_deref(), Some("sharing_decision_busy"));
        for refusal in [
            PeerError::Rejected(StatusCode::NOT_FOUND),
            PeerError::Unavailable,
            PeerError::InvalidResponse,
        ] {
            let response = decision_upstream_failure(refusal).into_response();
            assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert!(
                response
                    .headers()
                    .get(axum::http::header::RETRY_AFTER)
                    .is_none(),
                "{refusal:?}"
            );
        }
    }
}
