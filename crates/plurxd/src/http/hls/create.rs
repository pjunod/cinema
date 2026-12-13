use super::*;

/// Consuming response custody; no Clone, Deref, or raw funded DTO accessor.
/// Ordinary starts retain the existing Json response representation.
pub struct FundedStartReply {
    response: StartResponse,
    #[cfg(target_os = "linux")]
    funding: Option<plurx_core::adaptive_resources::runtime::attempt_root::ReplyPermit>,
}
impl FundedStartReply {
    pub(crate) fn response(&self) -> &StartResponse {
        &self.response
    }
    fn ordinary(response: StartResponse) -> Self {
        Self {
            response,
            #[cfg(target_os = "linux")]
            funding: None,
        }
    }
    fn into_ordinary(self) -> Result<StartResponse, ApiError> {
        #[cfg(target_os = "linux")]
        if self.funding.is_some() {
            return Err(ApiError::Internal(
                "funded adaptive response requires its consuming response adapter".into(),
            ));
        }
        Ok(self.response)
    }
    pub(crate) fn session_id(&self) -> &str {
        &self.response.session_id
    }
}
impl axum::response::IntoResponse for FundedStartReply {
    fn into_response(self) -> axum::response::Response {
        let Self {
            response,
            #[cfg(target_os = "linux")]
            funding,
        } = self;
        #[cfg(target_os = "linux")]
        if let Some(funding) = funding {
            let bytes = serde_json::to_vec(&response);
            drop(response); // Actual DTO storage precedes its token alias.
            let Ok(bytes) = bytes else {
                return StatusCode::INTERNAL_SERVER_ERROR.into_response();
            };
            return match funding.publish_serialized(bytes) {
                Ok(bytes) => (
                    StatusCode::OK,
                    [(axum::http::header::CONTENT_TYPE, "application/json")],
                    axum::body::Body::from(bytes),
                )
                    .into_response(),
                Err(_) => StatusCode::SERVICE_UNAVAILABLE.into_response(),
            };
        }
        Json(response).into_response()
    }
}

#[cfg(target_os = "linux")]
struct FundedActivation<F> {
    // The actual future and its Box header die before the last token field.
    future: Option<std::pin::Pin<Box<F>>>,
    _funding: Option<plurx_core::adaptive_resources::runtime::attempt_root::ReplyPermit>,
}
#[cfg(target_os = "linux")]
impl<F: std::future::Future<Output = Result<(), ApiError>>> std::future::Future
    for FundedActivation<F>
{
    type Output = Result<(), ApiError>;
    fn poll(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Self::Output> {
        let this = self.get_mut();
        match this
            .future
            .as_mut()
            .expect("original activation future")
            .as_mut()
            .poll(cx)
        {
            std::task::Poll::Ready(result) => {
                // A completed JoinHandle may remain unobserved or be abandoned.
                // Normalize rich errors while the actual F and token are alive;
                // only scalar metadata + core-held original Bytes can escape.
                drop(this.future.take()); // Actual F + original Box header first.
                let result = match (result, this._funding.take()) {
                    (Err(error), Some(funding)) => Err(error.fund_origin(funding)),
                    (result, funding) => {
                        drop(funding);
                        result
                    }
                };
                std::task::Poll::Ready(result)
            }
            std::task::Poll::Pending => std::task::Poll::Pending,
        }
    }
}

fn clone_origin_activation(
    activation: &MediaSessionActivation,
    funded: bool,
) -> Result<MediaSessionActivation, ApiError> {
    #[cfg(target_os = "linux")]
    if funded
        && crate::transcode::adaptive_attempts::origin_activation_requested_bytes(activation)
            .is_none_or(|n| {
                n > plurx_core::adaptive_resources::runtime::attempt_root::CONTROL_BYTES
            })
    {
        return Err(ApiError::ServiceUnavailable(
            "adaptive origin activation actual copy capacities exceed the paid partition".into(),
        ));
    }
    #[cfg(not(target_os = "linux"))]
    let _ = funded;
    Ok(activation.clone())
}

#[cfg(target_os = "linux")]
async fn run_funded_origin_activation(
    state: AppState,
    selected: AdaptiveOriginPrepared,
    activation: MediaSessionActivation,
    deadline: tokio::time::Instant,
    counts: plurx_core::store::HttpStoreOperationCounts,
) -> Result<(), ApiError> {
    plurx_core::store::scope_http_store_operations(
        counts,
        adopt_adaptive_origin(state, selected, activation, deadline),
    )
    .await
}

#[cfg(target_os = "linux")]
fn origin_activation_frame_bytes() -> Option<usize> {
    fn inner<F>(
        _: fn(AppState, AdaptiveOriginPrepared, MediaSessionActivation, tokio::time::Instant) -> F,
    ) -> usize {
        std::mem::size_of::<F>()
    }
    fn outer<F>(
        _: fn(
            AppState,
            AdaptiveOriginPrepared,
            MediaSessionActivation,
            tokio::time::Instant,
            plurx_core::store::HttpStoreOperationCounts,
        ) -> F,
    ) -> usize {
        std::mem::size_of::<F>()
    }
    // scope_http_store_operations boxes the INNER future. Count it as well as
    // the exact OUTER future before either capture or Box construction.
    inner(adopt_adaptive_origin)
        .checked_add(outer(run_funded_origin_activation))?
        .checked_add(std::mem::size_of::<
            FundedActivation<std::future::Ready<Result<(), ApiError>>>,
        >())
}

#[cfg(target_os = "linux")]
#[path = "create/adaptive_retry.rs"]
pub(super) mod adaptive_retry;
#[cfg(target_os = "linux")]
use adaptive_retry::{AdaptiveOriginContext, AdaptiveOriginFailure, AdaptivePrepareFailure};

#[cfg(target_os = "linux")]
pub(super) struct AdaptiveOriginPrepared {
    pub(super) prepared_window_ms: Option<(i64, i64)>,
    pub(super) claim: plurx_core::store::adaptive_resource_attempts::AttemptClaim,
    pub(super) worker: plurx_core::store::adaptive_resource_attempts::WorkerBinding,
    pub(super) selected_recipe_json: String,
    pub(super) preview_json: String,
    pub(super) preview: RemoteStartResponse,
    // The admitted singleton trial has no unclosed sibling. Adopt can use
    // that exact Winner receipt and compare both sequences in the Store.
    winner_sequences: Option<(i64, i64)>,
    // Last: local response fields transfer to charged control DTOs or die first.
    _reply_permit: Option<plurx_core::adaptive_resources::runtime::attempt_root::ReplyPermit>,
}

#[cfg(target_os = "linux")]
fn original_adopt_unproven(message: impl Into<String>) -> ApiError {
    ApiError::typed(
        StatusCode::SERVICE_UNAVAILABLE,
        "adaptive_adopt_unproven",
        message,
    )
}

#[cfg(target_os = "linux")]
fn original_remote_adopt_attached(
    answer: Result<
        (crate::http::peer_transport::PeerResponse, bool),
        crate::http::peer_transport::PeerTransportError,
    >,
    replay: bool,
    session_id: &str,
    duration_ms: Option<i64>,
) -> Result<bool, ApiError> {
    use crate::http::peer_transport::PeerTransportError;

    match answer {
        Ok((answer, true))
            if answer.status == StatusCode::SERVICE_UNAVAILABLE
                && answer.body == crate::serving_fence::SERVING_FENCED_JSON.as_bytes() =>
        {
            Err(create_owner_transition(
                "the original adaptive worker lost serving authority during Adopt",
            ))
        }
        Ok((answer, _)) if answer.status == StatusCode::OK => {
            #[derive(serde::Deserialize)]
            struct Receipt {
                version: u64,
                session_id: String,
                duration_ms: Option<i64>,
            }
            let receipt = serde_json::from_slice::<Receipt>(&answer.body).map_err(|_| {
                original_adopt_unproven("adaptive peer Adopt returned an invalid receipt")
            })?;
            if receipt.version != u64::from(crate::media_sessions::ADAPTIVE_ATTEMPT_VERSION)
                || receipt.session_id != session_id
                || receipt.duration_ms != duration_ms
            {
                return Err(original_adopt_unproven(
                    "adaptive peer Adopt returned a different session or duration",
                ));
            }
            Ok(true)
        }
        Ok((answer, _)) if answer.status == StatusCode::ACCEPTED => Ok(false),
        Ok((answer, _)) if replay && answer.status == StatusCode::CONFLICT => {
            // Keep polling the occupied control slot for the same attempt.
            Ok(false)
        }
        Err(PeerTransportError::TimedOut | PeerTransportError::Unreachable) => Ok(false),
        // The worker answers a busy reservation, a failed Adopt and a dropped
        // receiver with the same unsigned 503, so on a replay it proves
        // nothing: keep reading durable status until the original deadline,
        // as the reconcile loop's status poll does.
        Ok((answer, false)) if replay && answer.status.is_server_error() => Ok(false),
        Err(
            PeerTransportError::LocalUnavailable | PeerTransportError::UnauthenticatedStatus(_),
        ) if replay => Ok(false),
        _ => Err(original_adopt_unproven(
            "the original adaptive worker did not confirm Adopt",
        )),
    }
}

#[cfg(all(test, target_os = "linux"))]
#[test]
fn original_adopt_only_retries_an_authenticated_authority_loss() {
    use crate::http::peer_transport::{PeerResponse, PeerTransportError};
    use crate::serving_fence::SERVING_FENCED_JSON;

    let response = |status, body: &str, verified| {
        Ok((
            PeerResponse {
                dv_processing_header: None,
                hdr10plus_header: None,
                processing_skip_header: None,
                enhancement_status_header: None,
                status,
                body: body.as_bytes().to_vec(),
                clock_timing: None,
            },
            verified,
        ))
    };
    let attached = |answer, replay| {
        original_remote_adopt_attached(answer, replay, "original", Some(1200))
            .map_err(coded_create_unavailable)
    };
    for replay in [false, true] {
        let error = attached(
            response(StatusCode::SERVICE_UNAVAILABLE, SERVING_FENCED_JSON, true),
            replay,
        )
        .expect_err("verified authority loss must return the client retry");
        assert_eq!(error.code(), Some("media_owner_transition"));
        let wire = error.into_response();
        assert_eq!(wire.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(wire.headers()[axum::http::header::RETRY_AFTER], "1");
        for answer in [
            response(StatusCode::SERVICE_UNAVAILABLE, "", true),
            response(StatusCode::FORBIDDEN, SERVING_FENCED_JSON, true),
            Err(PeerTransportError::InvalidResponse),
        ] {
            let error = attached(answer, replay).expect_err("unproven Adopt must remain held");
            assert_eq!(error.code(), Some("adaptive_adopt_unproven"));
            let wire = error.into_response();
            assert_eq!(wire.status(), StatusCode::SERVICE_UNAVAILABLE);
            assert!(!wire.headers().contains_key(axum::http::header::RETRY_AFTER));
        }
        for answer in [
            response(StatusCode::ACCEPTED, "", false),
            Err(PeerTransportError::TimedOut),
            Err(PeerTransportError::Unreachable),
        ] {
            assert!(!attached(answer, replay).expect("original Adopt still pending"));
        }
    }
    // An unsigned refusal on the first Adopt is unproven; on a replay it is
    // indistinguishable from a busy worker, so the durable poll continues.
    for answer in [
        response(StatusCode::SERVICE_UNAVAILABLE, SERVING_FENCED_JSON, false),
        Err(PeerTransportError::UnauthenticatedStatus(503)),
        Err(PeerTransportError::LocalUnavailable),
    ] {
        let error = attached(answer, false).expect_err("first unsigned Adopt is unproven");
        assert_eq!(error.code(), Some("adaptive_adopt_unproven"));
    }
    for answer in [
        response(StatusCode::SERVICE_UNAVAILABLE, SERVING_FENCED_JSON, false),
        response(StatusCode::SERVICE_UNAVAILABLE, "", false),
        Err(PeerTransportError::UnauthenticatedStatus(503)),
        Err(PeerTransportError::LocalUnavailable),
    ] {
        assert!(!attached(answer, true).expect("a replay keeps polling durable status"));
    }
    assert!(!attached(response(StatusCode::CONFLICT, "", false), true)
        .expect("a replay conflict keeps polling"));
    assert!(attached(response(StatusCode::CONFLICT, "", false), false).is_err());

    let good = format!(
        r#"{{"version":{},"session_id":"original","duration_ms":1200}}"#,
        crate::media_sessions::ADAPTIVE_ATTEMPT_VERSION,
    );
    assert!(attached(response(StatusCode::OK, &good, false), false)
        .expect("a verified receipt attaches"));
    // A validated late success must end the original mutation loop.
    assert!(attached(response(StatusCode::OK, &good, false), true)
        .expect("a verified late receipt attaches"));
    for invalid in [
        "{}".to_owned(),
        good.replace("original", "another"),
        good.replace("1200", "1201"),
    ] {
        let error = attached(response(StatusCode::OK, &invalid, false), true)
            .expect_err("a replay must prove the original receipt");
        assert_eq!(error.code(), Some("adaptive_adopt_unproven"));
        assert!(!error
            .into_response()
            .headers()
            .contains_key(axum::http::header::RETRY_AFTER));
    }
}

/// Store Winner only selects the dormant original worker. The exact Adopt
/// mutation commits the route and starts that worker; the legacy activation
/// path would mint a second owner and must never run for this selection.
#[cfg(target_os = "linux")]
async fn adopt_adaptive_origin(
    state: AppState,
    selected: AdaptiveOriginPrepared,
    activation: MediaSessionActivation,
    deadline: tokio::time::Instant,
) -> Result<(), ApiError> {
    use plurx_core::store::adaptive_resource_attempts::{
        AdaptiveAdoption, AttemptPhase, MutationContext,
    };
    let (request_sequence, attempt_sequence) = match selected.winner_sequences {
        Some(sequences) => sequences,
        None => {
            let status = state
                .store
                .adaptive_request_status(
                    &selected.claim.binding.key,
                    &selected.claim.binding.principal,
                )
                .await
                .map_err(|error| {
                    original_adopt_unproven(format!("reading adaptive Winner: {error}"))
                })?
                .ok_or_else(|| original_adopt_unproven("adaptive Winner disappeared"))?;
            let attempt = status
                .attempts
                .iter()
                .find(|row| row.key == selected.claim.key)
                .ok_or_else(|| original_adopt_unproven("adaptive Winner attempt disappeared"))?;
            if status.binding != selected.claim.binding
                || status.winner_attempt_id != Some(selected.claim.key.attempt_id)
                || attempt.phase != AttemptPhase::Winner
                || attempt.worker.as_ref() != Some(&selected.worker)
            {
                return Err(original_adopt_unproven(
                    "adaptive Winner changed before Adopt",
                ));
            }
            (status.sequence, attempt.sequence)
        }
    };
    let adoption = AdaptiveAdoption {
        context: MutationContext {
            operation_id: uuid::Uuid::new_v4(),
            expected_request_sequence: request_sequence,
            expected_attempt_sequence: attempt_sequence,
            now_ms: activation.now_ms,
        },
        binding: selected.claim.binding.clone(),
        key: selected.claim.key.clone(),
        worker: selected.worker.clone(),
        activation: clone_origin_activation(&activation, true)?,
    };
    let worker_deadline = selected
        .claim
        .binding
        .original_deadline_ms
        .saturating_sub(unix_ms());
    let worker_deadline = u64::try_from(worker_deadline)
        .ok()
        .filter(|remaining| *remaining > 0)
        .map(|remaining| tokio::time::Instant::now() + Duration::from_millis(remaining))
        .ok_or_else(|| original_adopt_unproven("adaptive Adopt original deadline expired"))?;
    let deadline = deadline.min(worker_deadline);
    let first_reply_deadline = deadline.min(tokio::time::Instant::now() + Duration::from_secs(5));
    let mut attached = false;
    let mut remote_adopt = None;
    if selected.claim.key.worker_node_id == state.node_id {
        let receiver = state
            .transcode
            .begin_adaptive_adopt(
                adoption,
                selected.preview_json,
                state.cluster.authority(),
                deadline.into_std(),
            )
            .map_err(original_adopt_unproven)?;
        match tokio::time::timeout_at(first_reply_deadline, receiver).await {
            Ok(Ok(Ok(start)))
                if start.session_id.to_string() == activation.session_id
                    && Some(start.duration_ms) == selected.preview.duration_ms =>
            {
                attached = true
            }
            Ok(Ok(Ok(_))) => {
                return Err(original_adopt_unproven(
                    "adaptive worker attached a different session",
                ))
            }
            Ok(Ok(Err(error))) if error.adopt_authority_lost() => {
                return Err(create_owner_transition(
                    "the original adaptive worker lost serving authority during Adopt",
                ));
            }
            Ok(Ok(Err(error))) => return Err(original_adopt_unproven(error.into_string())),
            Ok(Err(_)) | Err(_) => {} // The registered original task may still complete.
        }
    } else {
        let request = crate::media_sessions::AdaptiveAttemptAdoptV1 {
            version: crate::media_sessions::ADAPTIVE_ATTEMPT_VERSION,
            adoption,
            preview_json: selected.preview_json,
        };
        let answer = state
            .media_sessions
            .adaptive_original_adopt_peer_request(
                &selected.claim.key.worker_node_id,
                &request,
                first_reply_deadline,
            )
            .await;
        attached = original_remote_adopt_attached(
            answer,
            false,
            &activation.session_id,
            selected.preview.duration_ms,
        )?;
        if !attached {
            remote_adopt = Some(request);
        }
    }
    // A timed-out HTTP waiter never cancels the registered worker task. Read
    // its original status and the same durable Winner/Adopt row until the
    // original deadline, without minting a second mutation or native owner.
    while !attached && tokio::time::Instant::now() < deadline {
        let status = state
            .store
            .adaptive_request_status(
                &selected.claim.binding.key,
                &selected.claim.binding.principal,
            )
            .await
            .map_err(|error| {
                original_adopt_unproven(format!("reconciling original adaptive Adopt: {error}"))
            })?
            .ok_or_else(|| original_adopt_unproven("adaptive Adopt request disappeared"))?;
        let original = status
            .attempts
            .iter()
            .find(|row| row.key == selected.claim.key);
        if status.binding != selected.claim.binding
            || status.winner_attempt_id != Some(selected.claim.key.attempt_id)
            || original.is_none_or(|row| row.worker.as_ref() != Some(&selected.worker))
        {
            return Err(original_adopt_unproven(
                "adaptive original Adopt lost its binding",
            ));
        }
        let local = if selected.claim.key.worker_node_id == state.node_id {
            state
                .transcode
                .adaptive_attempt_local_status(selected.claim.key.attempt_id)
                .await
                == "adopted"
        } else {
            let request = crate::media_sessions::AdaptiveAttemptStatusV1 {
                version: crate::media_sessions::ADAPTIVE_ATTEMPT_VERSION,
                binding: selected.claim.binding.clone(),
                key: selected.claim.key.clone(),
            };
            match state
                .media_sessions
                .adaptive_attempt_peer_request(
                    &selected.claim.key.worker_node_id,
                    crate::media_sessions::ADAPTIVE_ATTEMPT_STATUS_PATH,
                    &request,
                    deadline,
                )
                .await
            {
                Ok(reply) if reply.status == reqwest::StatusCode::OK => {
                    let reply: serde_json::Value =
                        serde_json::from_slice(&reply.body).map_err(|_| {
                            original_adopt_unproven(
                                "adaptive peer returned an invalid original Adopt status",
                            )
                        })?;
                    reply.get("version").and_then(serde_json::Value::as_u64)
                        == Some(u64::from(crate::media_sessions::ADAPTIVE_ATTEMPT_VERSION))
                        && reply.get("local").and_then(serde_json::Value::as_str) == Some("adopted")
                        && reply
                            .get("request")
                            .cloned()
                            .and_then(|row| {
                                serde_json::from_value::<
                                    plurx_core::store::adaptive_resource_attempts::RequestStatus,
                                >(row)
                                .ok()
                            })
                            .is_some_and(|row| row == status)
                }
                Ok(reply) if reply.status.is_client_error() => {
                    return Err(original_adopt_unproven(
                        "adaptive peer refused original Adopt status",
                    ));
                }
                Ok(_)
                | Err(
                    crate::http::peer_transport::PeerTransportError::TimedOut
                    | crate::http::peer_transport::PeerTransportError::Unreachable,
                ) => false,
                Err(_) => {
                    return Err(original_adopt_unproven(
                        "adaptive original Adopt status could not be verified",
                    ));
                }
            }
        };
        if local
            && status.disposition
                == plurx_core::store::adaptive_resource_attempts::RequestDisposition::Adopted
        {
            attached = true;
            break;
        }
        if let Some(original) = remote_adopt.as_ref() {
            // Re-send the SAME immutable Adopt operation after an unknown
            // transport outcome. Worker and Store replay its UUID and bytes;
            // this never creates a replacement attempt or new native owner.
            let next = deadline.min(tokio::time::Instant::now() + Duration::from_secs(2));
            let reply = state
                .media_sessions
                .adaptive_original_adopt_peer_request(
                    &selected.claim.key.worker_node_id,
                    original,
                    next,
                )
                .await;
            attached = original_remote_adopt_attached(
                reply,
                true,
                &activation.session_id,
                selected.preview.duration_ms,
            )?;
            if attached {
                break;
            }
        }
        tokio::time::sleep_until(
            (tokio::time::Instant::now() + Duration::from_millis(200)).min(deadline),
        )
        .await;
    }
    if !attached {
        return Err(original_adopt_unproven(
            "adaptive original Adopt remains durably owned and unpublished",
        ));
    }
    // An ownership proof before the route is served: an authority read,
    // counted as a verdict.
    let route = crate::media_sessions::read_media_session_route(
        &*state.store,
        crate::media_sessions::RouteReadSite::Verdict,
        &activation.session_id,
    )
    .await
    .map_err(|error| original_adopt_unproven(format!("reading adaptive adopted route: {error}")))?
    .ok_or_else(|| original_adopt_unproven("adaptive adopted route is absent"))?;
    // The original worker publishes its own Adopt after attaching, before
    // it reports `adopted`; the route carries the attempt's ordinal epoch.
    if !route_matches_adoption(&route, &activation, &selected.claim.key)
        || route.publication_ready_at_ms != 0
    {
        return Err(original_adopt_unproven(
            "adaptive adopted route differs from original activation",
        ));
    }
    state.media_sessions.cache_route(route).await;
    Ok(())
}

#[cfg(target_os = "linux")]
fn adaptive_digest<T: serde::Serialize>(value: &T) -> Result<String, ApiError> {
    crate::media_sessions::bounded_adaptive_digest(value).map_err(ApiError::ServiceUnavailable)
}

#[cfg(target_os = "linux")]
struct FundedOriginRecipe {
    // Actual cloned storage dies before its original funding alias, including
    // cancellation while Claim/Register/Prepare is awaiting an answer.
    recipe: RemoteStartRequest,
    funding: plurx_core::adaptive_resources::runtime::attempt_root::ReplyPermit,
}

#[cfg(target_os = "linux")]
fn clone_adaptive_origin_recipe(
    recipe: &RemoteStartRequest,
    reserve: impl FnOnce() -> Result<
        plurx_core::adaptive_resources::runtime::attempt_root::ReplyPermit,
        String,
    >,
) -> Result<FundedOriginRecipe, ApiError> {
    // Wire length does not bound a decoded value's retained capacities. Check
    // the actual original before ANY derivative clone, then acquire custody.
    if recipe
        .requested_heap_bytes()
        .and_then(|n| n.checked_add(std::mem::size_of::<RemoteStartRequest>()))
        .is_none_or(|n| n > plurx_core::adaptive_resources::runtime::attempt_root::ENVELOPE_BYTES)
    {
        return Err(ApiError::ServiceUnavailable(
            "adaptive origin recipe actual capacities exceed its paid partition".into(),
        ));
    }
    let funding = reserve().map_err(ApiError::ServiceUnavailable)?;
    Ok(FundedOriginRecipe {
        recipe: recipe.clone(),
        funding,
    })
}

/// Every candidate shares one immutable request binding and original deadline.
/// Retry requires a fresh durable predecessor fence; physical closure remains
/// exclusively with the original worker's native/application owners.
#[cfg(target_os = "linux")]
#[allow(clippy::too_many_arguments)]
pub(super) async fn prepare_adaptive_origin(
    state: &AppState,
    context: &mut Option<AdaptiveOriginContext>,
    owner_node_id: &str,
    quote: crate::media_pool::AdaptiveWorkerQuote,
    source: &MediaFile,
    snapshot: &plurx_core::store::PlaybackPlanningSnapshot,
    recipe: &RemoteStartRequest,
    request_claim_id: &str,
    root_incarnation_id: &str,
    request_fingerprint: &str,
    recovery_epoch: &str,
    predecessor: Option<&MediaSessionRoute>,
    expected_predecessor_incarnation_id: Option<&str>,
    desired_revision: Option<i64>,
    original_claim_deadline_ms: i64,
    deadline: tokio::time::Instant,
    purpose: crate::media_sessions::AdaptivePreparePurpose,
) -> Result<AdaptiveOriginPrepared, AdaptiveOriginFailure> {
    use plurx_core::store::adaptive_resource_attempts::{
        AttemptClaim, AttemptKey, MutationContext, RequestBinding, RequestKey,
    };
    if !quote.valid() || tokio::time::Instant::now() >= deadline {
        return Err(ApiError::ServiceUnavailable(
            "adaptive worker quote or deadline expired".into(),
        )
        .into());
    }
    let mut funded =
        clone_adaptive_origin_recipe(recipe, || state.transcode.reserve_adaptive_origin_reply())?;
    let root_id = uuid::Uuid::parse_str(root_incarnation_id)
        .map_err(|_| ApiError::ServiceUnavailable("adaptive root incarnation is invalid".into()))?;
    let recovery_id = uuid::Uuid::parse_str(recovery_epoch)
        .map_err(|_| ApiError::ServiceUnavailable("adaptive recovery epoch is invalid".into()))?;
    // Immutable request intent precedes per-attempt route/request identity.
    let intent_digest = funded
        .recipe
        .adaptive_intent_digest()
        .and_then(|digest| purpose.bind_intent(digest))
        .map_err(ApiError::ServiceUnavailable)?;
    let route_id = uuid::Uuid::new_v4();
    let session_id = uuid::Uuid::new_v4();
    funded.recipe.incarnation_id = route_id.to_string();
    funded.recipe.request.request_id = Some(funded.recipe.incarnation_id.clone());
    if !funded.recipe.is_valid()
        || !purpose.accepts_recipe(&funded.recipe)
        || funded.recipe.source_size != source.size
        || funded.recipe.source_mtime != source.mtime
    {
        return Err(ApiError::ServiceUnavailable(
            "adaptive source intent changed before Claim".into(),
        )
        .into());
    }
    let key = RequestKey {
        request_id: request_claim_id.to_owned(),
        request_incarnation_id: root_id,
    };
    let supports_source_scope = state
        .media_pool
        .adaptive_source_scope_supported(&state.node_id, owner_node_id, &quote)
        .await;
    if !supports_source_scope
        && context
            .as_ref()
            .is_some_and(|context| context.binding.source_scope.is_some())
    {
        return Err(AdaptiveOriginFailure::NextWorker(
            ApiError::ServiceUnavailable(
                "adaptive worker cannot accept the original source scope".into(),
            ),
        ));
    }
    if context.is_none() {
        let source_scope = if supports_source_scope
            && purpose.is_create()
            && funded.recipe.finite_service_request(snapshot).is_some()
        {
            Some(
                tokio::time::timeout_at(
                    deadline,
                    state.store.adaptive_source_scope(
                        source.id,
                        source.size,
                        source.mtime,
                        snapshot.generation,
                    ),
                )
                .await
                .map_err(|_| ApiError::ServiceUnavailable("adaptive source scope deadline".into()))?
                .map_err(|error| {
                    ApiError::ServiceUnavailable(format!("reading adaptive source scope: {error}"))
                })?
                .ok_or_else(|| {
                    ApiError::ServiceUnavailable("adaptive source scope is unavailable".into())
                })?,
            )
        } else {
            None
        };
        let binding = RequestBinding {
            version: 1,
            key: key.clone(),
            principal: funded.recipe.principal.clone(),
            request_fingerprint: request_fingerprint.to_owned(),
            playback_id: funded.recipe.request.playback_id.clone(),
            recovery_epoch: recovery_id,
            planning_generation: snapshot.generation,
            planning_source_digest: adaptive_digest(&(source.id, source.size, source.mtime))?,
            source_scope,
            settings_digest: adaptive_digest(&snapshot.settings)?,
            intent_digest: intent_digest.clone(),
            original_deadline_ms: original_claim_deadline_ms,
            expected_predecessor_incarnation_id: expected_predecessor_incarnation_id
                .map(uuid::Uuid::parse_str)
                .transpose()
                .map_err(|_| {
                    ApiError::ServiceUnavailable("adaptive predecessor identity is invalid".into())
                })?,
            expected_predecessor_owner_epoch: expected_predecessor_incarnation_id
                .and_then(|expected| predecessor.filter(|route| route.incarnation_id == expected))
                .map(|route| route.owner_epoch),
            expected_desired_revision: desired_revision,
        };
        *context = Some(AdaptiveOriginContext::new(binding));
    }
    let context = context.as_mut().expect("original adaptive context");
    if context.binding.intent_digest != intent_digest {
        return Err(ApiError::ServiceUnavailable(
            "adaptive request intent changed between candidates".into(),
        )
        .into());
    }
    let key = AttemptKey {
        request: key,
        attempt_id: uuid::Uuid::new_v4(),
        route_incarnation_id: route_id,
        session_id,
        worker_node_id: owner_node_id.to_owned(),
        owner_epoch: 1,
        ordinal: 1,
    };
    let claim = AttemptClaim {
        context: MutationContext {
            operation_id: uuid::Uuid::new_v4(),
            expected_request_sequence: 0,
            expected_attempt_sequence: 0,
            now_ms: unix_ms(),
        },
        binding: context.binding.clone(),
        key,
        worker_instance_id: quote.owner_id,
        serving_generation: quote.serving_generation,
        domains: context.binding.source_scope.as_ref().map_or_else(
            || vec![owner_node_id.to_owned()],
            |source| source.attempt_domains(owner_node_id),
        ),
    };
    let claim = adaptive_retry::claim_original(state, context, claim, deadline).await?;
    let (result, outcome_recorded) =
        adaptive_retry::tracking_remote_outcome(tokio::time::timeout_at(
            deadline,
            prepare_claimed_adaptive_origin(
                state,
                claim.clone(),
                funded,
                quote.serving_generation,
                deadline,
                purpose,
            ),
        ))
        .await;
    let remote_owner = owner_node_id != state.node_id;
    match result {
        Ok(Ok(prepared)) => {
            // A create counts its placement where it selects the worker; a
            // deferred FEL upgrade selects it here.
            if remote_owner && purpose == crate::media_sessions::AdaptivePreparePurpose::DeferredFel
            {
                crate::media_pool::record_remote_placement(
                    crate::media_pool::RemotePlacementOutcome::Placed,
                    owner_node_id,
                    "",
                );
            }
            Ok(prepared)
        }
        failed => {
            let (error, may_retry) = match failed {
                Ok(Err(AdaptivePrepareFailure::Retry(error))) => (error, true),
                Ok(Err(AdaptivePrepareFailure::Hold(error))) => (error, false),
                Err(_) => (
                    ApiError::ServiceUnavailable(
                        "adaptive Prepare exceeded its original deadline".into(),
                    ),
                    false,
                ),
                Ok(Ok(_)) => unreachable!("success handled above"),
            };
            // Every remote failure counts once: the worker's typed refusals
            // were classified where they arrived; anything else (an
            // unreachable worker, an invalid answer, the deadline) is here.
            if remote_owner && !outcome_recorded {
                adaptive_retry::record_worker_failure(
                    owner_node_id,
                    match error.code() {
                        Some(code) => code,
                        None => "Prepare did not complete on the worker",
                    },
                );
            }
            // No legacy fallback or new Claim until the SAME original row is
            // known fenced. Winner/unknown/deadline holds are returned intact.
            let cleanup_deadline = if owner_node_id == state.node_id {
                state
                    .transcode
                    .adaptive_local_trial_cleanup_cutoff(claim.key.attempt_id)
                    .map_or(deadline, |cutoff| deadline.min(cutoff.into()))
            } else {
                deadline
            };
            adaptive_retry::fence_original(state, context, &claim, cleanup_deadline).await?;
            // A typed growth refusal is not a cleanup receipt. Its fixed P/M
            // may still be retained even though no new R was admitted.
            let processed_capacity =
                error.code() == Some(crate::media_sessions::ADAPTIVE_PROCESSED_CAPACITY_REFUSED);
            if purpose == crate::media_sessions::AdaptivePreparePurpose::DeferredFel {
                return Err(adaptive_retry::deferred_fel_retry_after_fence(
                    state,
                    &claim,
                    cleanup_deadline,
                    may_retry,
                    error,
                )
                .await);
            }
            let may_retry = may_retry
                && (!recipe.request.is_exact_adaptive_fel() || processed_capacity)
                && (!(claim.binding.source_scope.is_some()
                    || processed_capacity
                    || error.code() == Some(crate::media_sessions::ADAPTIVE_TRIAL_REFUSED))
                    || adaptive_retry::policy_refusal_retry_ready(state, &claim, cleanup_deadline)
                        .await);
            Err(if may_retry {
                AdaptiveOriginFailure::NextWorker(error)
            } else {
                AdaptiveOriginFailure::Hold(error)
            })
        }
    }
}

#[cfg(target_os = "linux")]
async fn prepare_claimed_adaptive_origin(
    state: &AppState,
    claim: plurx_core::store::adaptive_resource_attempts::AttemptClaim,
    funded: FundedOriginRecipe,
    serving_generation: u64,
    deadline: tokio::time::Instant,
    purpose: crate::media_sessions::AdaptivePreparePurpose,
) -> Result<AdaptiveOriginPrepared, AdaptivePrepareFailure> {
    use plurx_core::store::adaptive_resource_attempts::{
        AttemptMutation, AttemptPhase, MutationContext, WinnerSelection,
    };
    let owner_node_id = claim.key.worker_node_id.clone();
    let prepare = crate::media_sessions::AdaptiveAttemptPrepareV1 {
        version: crate::media_sessions::ADAPTIVE_ATTEMPT_VERSION,
        claim: claim.clone(),
        purpose,
        recipe: funded.recipe,
    };
    let mut prepared = None;
    let mut local_prepared_sequences = None;
    // Frozen only after the authenticated original registration receipt. A
    // retry reuses this exact grant; it never computes a later now+allowance.
    let mut remote_grant = None;
    for _ in 0..2 {
        if tokio::time::Instant::now() >= deadline {
            break;
        }
        if owner_node_id == state.node_id {
            let admission = state.cluster.try_restart_admission().await.ok_or_else(|| {
                ApiError::ServiceUnavailable("adaptive local worker is draining".into())
            })?;
            match state
                .transcode
                .begin_adaptive_prepare(
                    state.clone(),
                    prepare.clone(),
                    deadline.into_std(),
                    admission,
                )
                .await
                .map_err(adaptive_retry::local_prepare_refusal)?
            {
                crate::transcode::adaptive_attempts::AdaptivePrepareStart::Prepared(reply) => {
                    let (reply, permit, sequences) = reply.into_origin_parts();
                    // The origin already paid before its first recipe clone.
                    // Transfer this actual reply under that existing custody.
                    drop(permit);
                    prepared = Some(reply);
                    local_prepared_sequences = sequences;
                    break;
                }
                crate::transcode::adaptive_attempts::AdaptivePrepareStart::Started(receiver) => {
                    match tokio::time::timeout_at(deadline, receiver).await {
                        Ok(Ok(Ok(reply))) => {
                            let (reply, permit, sequences) = reply.into_origin_parts();
                            // The origin already paid before its first recipe clone.
                            // Transfer this actual reply under that existing custody.
                            drop(permit);
                            prepared = Some(reply);
                            local_prepared_sequences = sequences;
                            break;
                        }
                        // The original owner keeps the attempt; the reason it
                        // gave is the only record of why this node's own
                        // preparation did not finish.
                        Ok(Ok(Err(error))) => {
                            if error.trial_refusal.is_some() || error.processed_refusal.is_some() {
                                return Err(adaptive_retry::local_prepare_refusal(error));
                            }
                            if prepare.recipe.request.is_exact_adaptive_fel() {
                                return Err(AdaptivePrepareFailure::Hold(
                                    ApiError::ServiceUnavailable(
                                        "the local worker could not verify the exact FEL recipe"
                                            .into(),
                                    ),
                                ));
                            }
                            tracing::warn!(
                                target: "plurxd::http::hls",
                                attempt = %claim.key.attempt_id,
                                ordinal = claim.key.ordinal,
                                %error,
                                "adaptive local Prepare failed"
                            );
                        }
                        Ok(Err(_)) | Err(_) => {}
                    }
                }
                crate::transcode::adaptive_attempts::AdaptivePrepareStart::Pending => {}
            }
        } else {
            if remote_grant.is_none() {
                let register = crate::media_sessions::AdaptiveAttemptPrepareControlV2::Register {
                    version: crate::media_sessions::ADAPTIVE_CAUSAL_PREPARE_VERSION,
                    prepare: prepare.clone(),
                };
                let Ok(receipt) = state
                    .media_sessions
                    .adaptive_attempt_peer_request(
                        &owner_node_id,
                        crate::media_sessions::ADAPTIVE_ATTEMPT_PREPARE_PATH,
                        &register,
                        deadline,
                    )
                    .await
                else {
                    continue;
                };
                if receipt.status == reqwest::StatusCode::ACCEPTED {
                    continue;
                }
                if receipt.status != reqwest::StatusCode::OK {
                    return Err(adaptive_retry::register_http_refusal(
                        &owner_node_id,
                        receipt.status,
                        &receipt.body,
                    ));
                }
                let receipt: crate::media_sessions::AdaptiveAttemptRegisteredV2 =
                    serde_json::from_slice(&receipt.body).map_err(|_| {
                        adaptive_retry::record_worker_failure(
                            &owner_node_id,
                            "worker's registration receipt is invalid",
                        );
                        AdaptivePrepareFailure::Hold(ApiError::ServiceUnavailable(
                            "adaptive original registration receipt is invalid".into(),
                        ))
                    })?;
                if receipt.version != crate::media_sessions::ADAPTIVE_CAUSAL_PREPARE_VERSION
                    || receipt.nonce.is_nil()
                    || receipt.attempt_id != claim.key.attempt_id
                    || receipt.worker_instance_id != claim.worker_instance_id
                    || receipt.serving_generation != claim.serving_generation
                {
                    adaptive_retry::record_worker_failure(
                        &owner_node_id,
                        "worker's registration differs from the original attempt",
                    );
                    return Err(AdaptivePrepareFailure::Hold(ApiError::ServiceUnavailable(
                        "adaptive registration differs from the original worker".into(),
                    )));
                }
                // O2 follows the actual ACK. W0 preceded that ACK, so fixing
                // W0+floor(B_prepare-O2) can only shorten the original window.
                // Strict original continuous health/epoch remains mandatory.
                let allowance_ms =
                    crate::media_pool::create_remote_grant(deadline).map_err(|refusal| {
                        adaptive_retry::original_grant_refusal(&owner_node_id, refusal)
                    })?;
                remote_grant = Some(
                    crate::media_sessions::AdaptiveAttemptPrepareControlV2::Grant {
                        version: crate::media_sessions::ADAPTIVE_CAUSAL_PREPARE_VERSION,
                        claim: claim.clone(),
                        nonce: receipt.nonce,
                        allowance_ms,
                    },
                );
            }
            let original_grant = remote_grant.as_ref().ok_or_else(|| {
                AdaptivePrepareFailure::Hold(ApiError::ServiceUnavailable(
                    "original remote grant is absent".into(),
                ))
            })?;
            let answer = state
                .media_sessions
                .adaptive_attempt_peer_request(
                    &owner_node_id,
                    crate::media_sessions::ADAPTIVE_ATTEMPT_PREPARE_PATH,
                    original_grant,
                    deadline,
                )
                .await;
            let Ok(answer) = answer else {
                continue;
            };
            if answer.status == reqwest::StatusCode::OK {
                prepared = serde_json::from_slice(&answer.body).ok();
                if prepared.is_some() {
                    break;
                }
            } else if answer.status != reqwest::StatusCode::ACCEPTED {
                return Err(adaptive_retry::grant_http_refusal(
                    &owner_node_id,
                    answer.status,
                    &answer.body,
                ));
            }
        }
        let current = state
            .store
            .adaptive_request_status(&claim.binding.key, &claim.binding.principal)
            .await
            .map_err(|error| session_store_error("reading adaptive Prepare", error))?;
        if current
            .as_ref()
            .is_none_or(|row| row.binding != claim.binding)
        {
            return Err(ApiError::ServiceUnavailable(
                "adaptive Prepare lost its original Store row".into(),
            )
            .into());
        }
    }
    let prepared = prepared.ok_or_else(|| {
        ApiError::ServiceUnavailable("adaptive Prepare remains owned by its original worker".into())
    })?;
    if prepared.version != crate::media_sessions::ADAPTIVE_ATTEMPT_VERSION
        || prepared
            .worker
            .validate(&claim.binding, &claim.key)
            .is_err()
        || prepared.preview_json.len() > crate::media_sessions::ADAPTIVE_PREVIEW_BYTES
        || plurx_core::store::adaptive_resource_attempts::selected_recipe_digest(
            &prepared.selected_recipe_json,
        )
        .ok()
        .as_deref()
            != Some(prepared.worker.selected_recipe_digest.as_str())
    {
        return Err(AdaptivePrepareFailure::Hold(ApiError::ServiceUnavailable(
            "adaptive Prepared binding is invalid".into(),
        )));
    }
    crate::transcode::adaptive_attempts::preflight_origin_reply(&claim, &prepared)
        .map_err(ApiError::ServiceUnavailable)?;
    let mut preview: RemoteStartResponse =
        serde_json::from_str(&prepared.preview_json).map_err(ApiError::from)?;
    let deferred = purpose == crate::media_sessions::AdaptivePreparePurpose::DeferredFel;
    if prepared.processed_fel != (deferred || prepare.recipe.request.is_exact_adaptive_fel())
        || prepared.prepared_window_ms.is_some() != deferred
        || (prepared.processed_fel && preview.grade != plurx_core::transcode::OutputGrade::Hdr10)
    {
        return Err(AdaptivePrepareFailure::Hold(ApiError::ServiceUnavailable(
            "adaptive worker returned a different processing contract".into(),
        )));
    }
    if prepared.processed_fel {
        let mut selected: RemoteStartRequest =
            serde_json::from_str(&prepared.selected_recipe_json).map_err(ApiError::from)?;
        let requested = prepare
            .recipe
            .candidate_catalog
            .as_ref()
            .ok_or_else(|| ApiError::Conflict("missing original FEL output contract".into()))?;
        let equivalent = selected.is_valid()
            && (selected.request.is_exact_adaptive_fel()
                || (deferred && selected.request.is_adaptive_fel()))
            && prepare
                .recipe
                .request
                .audio_delivery
                .as_ref()
                .is_none_or(|expected| {
                    preview
                        .audio_delivery
                        .as_ref()
                        .is_some_and(|actual| expected.byte_identity() == actual.byte_identity())
                })
            && selected.candidate_catalog.as_ref().is_some_and(|actual| {
                if deferred {
                    crate::media_sessions::deferred_fel_output_matches(
                        &prepare.recipe.request,
                        &requested.candidate,
                        &actual.candidate,
                    )
                } else {
                    crate::media_sessions::same_fel_output_contract(
                        &requested.candidate,
                        &actual.candidate,
                    )
                }
            });
        if !equivalent {
            return Err(AdaptivePrepareFailure::Hold(ApiError::Conflict(
                "the worker changed the requested FEL output contract".into(),
            )));
        }
        selected.candidate_id = prepare.recipe.candidate_id;
        selected
            .candidate_catalog
            .as_mut()
            .expect("checked processed candidate")
            .candidate = requested.candidate.clone();
        if selected
            .adaptive_root_intent_digest(claim.binding.key.request_incarnation_id)
            .and_then(|digest| purpose.bind_intent(digest))
            .ok()
            .as_deref()
            != Some(claim.binding.intent_digest.as_str())
        {
            return Err(AdaptivePrepareFailure::Hold(ApiError::Conflict(
                "the worker changed the original FEL source, settings or client intent".into(),
            )));
        }
        preview.processed_dv_profile = Some(8);
        preview.processed_fel = Some(true);
    }
    if preview
        .adaptive_preview_requested_heap_bytes()
        .and_then(|n| n.checked_add(std::mem::size_of::<RemoteStartResponse>()))
        .is_none_or(|n| n > crate::media_sessions::ADAPTIVE_PREVIEW_BYTES)
        || !preview.is_valid()
        || preview.session_id != claim.key.session_id.to_string()
        || preview.activation_generation != Some(serving_generation)
    {
        return Err(AdaptivePrepareFailure::Hold(ApiError::ServiceUnavailable(
            "adaptive preview differs from the original attempt".into(),
        )));
    }
    let (request_sequence, attempt_sequence) = match local_prepared_sequences {
        Some(sequences) => sequences,
        None => {
            let status = state
                .store
                .adaptive_request_status(&claim.binding.key, &claim.binding.principal)
                .await
                .map_err(|error| session_store_error("reading adaptive Prepared", error))?
                .ok_or_else(|| {
                    ApiError::ServiceUnavailable("adaptive Prepared row disappeared".into())
                })?;
            let attempt = status
                .attempts
                .iter()
                .find(|row| row.key == claim.key)
                .ok_or_else(|| {
                    ApiError::ServiceUnavailable("adaptive original attempt disappeared".into())
                })?;
            if status.binding != claim.binding
                || attempt.phase != AttemptPhase::Prepared
                || attempt.worker.as_ref() != Some(&prepared.worker)
            {
                return Err(
                    ApiError::ServiceUnavailable("adaptive Prepared row changed".into()).into(),
                );
            }
            (status.sequence, attempt.sequence)
        }
    };
    let winner_sequences = if deferred {
        None
    } else {
        let selection = WinnerSelection {
            context: MutationContext {
                operation_id: uuid::Uuid::new_v4(),
                expected_request_sequence: request_sequence,
                expected_attempt_sequence: attempt_sequence,
                now_ms: unix_ms(),
            },
            binding: claim.binding.clone(),
            key: claim.key.clone(),
            worker: prepared.worker.clone(),
        };
        let selection_started = std::time::Instant::now();
        match state
            .store
            .select_adaptive_winner(&selection)
            .await
            .map_err(|error| session_store_error("selecting adaptive worker", error))?
        {
            AttemptMutation::Applied(known) | AttemptMutation::Replay(known)
                if known.binding == claim.binding
                    && known.winner_attempt_id == Some(claim.key.attempt_id) =>
            {
                tracing::debug!(
                    target: "plurxd::http::hls",
                    attempt_id = %claim.key.attempt_id,
                    elapsed_ms = selection_started.elapsed().as_millis(),
                    "selected the original adaptive Winner"
                );
                if local_prepared_sequences.is_some()
                    && known
                        .attempts
                        .iter()
                        .all(|row| row.key == claim.key || row.phase == AttemptPhase::Closed)
                {
                    known.attempts.iter().find_map(|row| {
                        (row.key == claim.key
                            && row.phase == AttemptPhase::Winner
                            && row.worker.as_ref() == Some(&prepared.worker))
                        .then_some((known.sequence, row.sequence))
                    })
                } else {
                    None
                }
            }
            _ => {
                return Err(ApiError::ServiceUnavailable(
                    "adaptive Winner selection is uncertain".into(),
                )
                .into())
            }
        }
    };
    Ok(AdaptiveOriginPrepared {
        prepared_window_ms: prepared.prepared_window_ms,
        claim,
        worker: prepared.worker,
        selected_recipe_json: prepared.selected_recipe_json,
        preview_json: prepared.preview_json,
        preview,
        winner_sequences,
        _reply_permit: Some(funded.funding),
    })
}

/// Select and attach only the original prepared peer to the incumbent stage.
#[cfg(target_os = "linux")]
pub(super) async fn adopt_deferred_fel_origin(
    state: &AppState,
    prepared: &AdaptiveOriginPrepared,
    preparation: &plurx_core::domain::MediaSessionPreparation,
    deadline: tokio::time::Instant,
) -> Result<(), ApiError> {
    use plurx_core::store::adaptive_resource_attempts::{
        AdaptiveStagedAdoption, AttemptMutation, AttemptPhase, MutationContext, WinnerSelection,
    };
    if prepared.prepared_window_ms.is_none() || tokio::time::Instant::now() >= deadline {
        return Err(ApiError::ServiceUnavailable(
            "the original staged FEL allowance has expired".into(),
        ));
    }
    let status = state
        .store
        .adaptive_request_status(
            &prepared.claim.binding.key,
            &prepared.claim.binding.principal,
        )
        .await
        .map_err(|error| session_store_error("reading staged FEL Prepared", error))?
        .ok_or_else(|| ApiError::Conflict("the staged FEL request disappeared".into()))?;
    let attempt = status
        .attempts
        .iter()
        .find(|row| row.key == prepared.claim.key)
        .filter(|row| {
            row.phase == AttemptPhase::Prepared && row.worker.as_ref() == Some(&prepared.worker)
        })
        .ok_or_else(|| {
            ApiError::Conflict("the original staged worker is no longer Prepared".into())
        })?;
    if status.binding != prepared.claim.binding || status.winner_attempt_id.is_some() {
        return Err(ApiError::Conflict(
            "the original staged request changed".into(),
        ));
    }
    let selection = WinnerSelection {
        context: MutationContext {
            operation_id: uuid::Uuid::new_v4(),
            expected_request_sequence: status.sequence,
            expected_attempt_sequence: attempt.sequence,
            now_ms: unix_ms(),
        },
        binding: prepared.claim.binding.clone(),
        key: prepared.claim.key.clone(),
        worker: prepared.worker.clone(),
    };
    let status = match state
        .store
        .select_adaptive_winner(&selection)
        .await
        .map_err(|error| session_store_error("selecting staged FEL worker", error))?
    {
        AttemptMutation::Applied(status) | AttemptMutation::Replay(status)
            if status.binding == selection.binding
                && status.winner_attempt_id == Some(selection.key.attempt_id) =>
        {
            status
        }
        _ => return Err(ApiError::Conflict("the staged FEL winner changed".into())),
    };
    let winner = status
        .attempts
        .iter()
        .find(|row| row.key == selection.key)
        .ok_or_else(|| ApiError::Conflict("the staged FEL winner disappeared".into()))?;
    let wire = crate::media_sessions::AdaptiveAttemptStagedAdoptV1 {
        version: crate::media_sessions::ADAPTIVE_ATTEMPT_VERSION,
        adoption: AdaptiveStagedAdoption {
            context: MutationContext {
                operation_id: uuid::Uuid::new_v4(),
                expected_request_sequence: status.sequence,
                expected_attempt_sequence: winner.sequence,
                now_ms: preparation.now_ms,
            },
            binding: selection.binding,
            key: selection.key,
            worker: selection.worker,
            preparation: preparation.clone(),
        },
        preview_json: prepared.preview_json.clone(),
    };
    let answer = state
        .media_sessions
        .adaptive_attempt_peer_request(
            &preparation.owner_node_id,
            crate::media_sessions::ADAPTIVE_ATTEMPT_ADOPT_PATH,
            &wire,
            deadline,
        )
        .await
        .map_err(|_| {
            ApiError::ServiceUnavailable("the staged FEL worker's attachment is unknown".into())
        })?;
    let known = answer.status == reqwest::StatusCode::OK
        && serde_json::from_slice::<serde_json::Value>(&answer.body).is_ok_and(|value| {
            value["session_id"].as_str() == Some(preparation.session_id.as_str())
                && value["duration_ms"].as_i64() == prepared.preview.duration_ms
        });
    if !known {
        return Err(ApiError::ServiceUnavailable(
            "the staged FEL worker did not confirm attachment".into(),
        ));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(super) async fn cancel_deferred_fel_origin(
    state: &AppState,
    prepared: &AdaptiveOriginPrepared,
) {
    use plurx_core::store::adaptive_resource_attempts::{
        AttemptFence, AttemptPhase, MutationContext, RequestDisposition,
    };
    let Ok(Some(status)) = state
        .store
        .adaptive_request_status(
            &prepared.claim.binding.key,
            &prepared.claim.binding.principal,
        )
        .await
    else {
        return;
    };
    let Some(row) = status
        .attempts
        .iter()
        .find(|row| row.key == prepared.claim.key)
    else {
        return;
    };
    if status.binding != prepared.claim.binding
        || status.disposition != RequestDisposition::Open
        || matches!(
            row.phase,
            AttemptPhase::Losing | AttemptPhase::Cleanup | AttemptPhase::Closed
        )
    {
        // Adopted custody belongs to the existing staged successor guard.
        return;
    }
    let fence = AttemptFence {
        context: MutationContext {
            operation_id: uuid::Uuid::new_v4(),
            expected_request_sequence: status.sequence,
            expected_attempt_sequence: row.sequence,
            now_ms: unix_ms(),
        },
        binding: prepared.claim.binding.clone(),
        key: prepared.claim.key.clone(),
        cancel_request: true,
    };
    let control = crate::media_sessions::AdaptiveAttemptCancelV1 {
        version: crate::media_sessions::ADAPTIVE_ATTEMPT_VERSION,
        fence,
    };
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
    let _ = state
        .media_sessions
        .adaptive_attempt_peer_request(
            &prepared.worker.node_id,
            crate::media_sessions::ADAPTIVE_ATTEMPT_CANCEL_PATH,
            &control,
            deadline,
        )
        .await;
}

/// Classify a refused catalog without changing candidate selection.
fn candidate_refusal_reason(
    catalog: &[plurx_core::playback::candidate::QualityCandidate],
    requested: Option<plurx_core::playback::candidate::CandidateId>,
    height: Option<i64>,
    authority_refused: bool,
) -> &'static str {
    if catalog.is_empty() && authority_refused {
        return "catalogue_authority_unavailable";
    }
    if let Some(id) = requested {
        return match catalog.iter().find(|row| row.id == id) {
            None if authority_refused => "catalogue_authority_unavailable",
            None => "identity_absent",
            Some(row) if !row.decoder_compatible => "decoder_incompatible",
            Some(_) => "recipe_unavailable",
        };
    }
    if catalog.iter().any(|row| {
        height.is_none_or(|height| i64::from(row.target_height) == height)
            && !row.decoder_compatible
    }) {
        return "decoder_incompatible";
    }
    "encode_route_unavailable"
}

pub(crate) fn exact_manual_encode_candidate(
    catalog: &[plurx_core::playback::candidate::QualityCandidate],
    height: i64,
    hdr10_requested: bool,
) -> Option<&plurx_core::playback::candidate::QualityCandidate> {
    use plurx_core::playback::candidate::CandidateRoute;
    catalog.iter().find(|candidate| {
        candidate.route == CandidateRoute::Encode
            && candidate.decoder_compatible
            && i64::from(candidate.target_height) == height
            && (candidate.grade == plurx_core::transcode::OutputGrade::Hdr10) == hdr10_requested
    })
}

/// Auto's choice when `select_quality_candidate` gives none: the displayed
/// aspect is unknown, or no row is playable yet (the compatible rungs are
/// neither cached nor proven sustainable). It is the highest decoder-compatible
/// Encode candidate at or below the resolved `height`.
///
/// `height` is the automatic height: the source height clamped to the encode
/// ceiling, never to the device's decoder. An exact row at `height` the device
/// cannot decode (a 2160 rung on a 1080 decoder) therefore yields to the
/// highest compatible rung below it rather than refusing with
/// `candidate_decoder_incompatible`; no compatible rung at any height still
/// refuses.
///
/// `unnarrowed` is the catalog before the measured-Link verdict removed its
/// starved rungs, and is `Some` only when the verdict removed something.
/// `height` is resolved without that verdict, so it can name a rung the
/// narrowed `catalog` no longer holds; only when the narrowed catalog holds no
/// candidate at or below `height` does `unnarrowed` answer. The verdict
/// narrows Auto; it never turns into a `candidate_encode_route_unavailable`
/// refusal. Among candidates of one height the catalog's own order decides,
/// as before. `/decision` applies the same rule through this function, without
/// the create's Link-verdict and cold-bootstrap inputs.
pub(crate) fn auto_encode_fallback<'a>(
    catalog: &'a [plurx_core::playback::candidate::QualityCandidate],
    unnarrowed: Option<&'a [plurx_core::playback::candidate::QualityCandidate]>,
    height: i64,
) -> Option<&'a plurx_core::playback::candidate::QualityCandidate> {
    fn encode(candidate: &plurx_core::playback::candidate::QualityCandidate) -> bool {
        candidate.decoder_compatible
            && candidate.route == plurx_core::playback::candidate::CandidateRoute::Encode
            && (!candidate.processed_dv || candidate.playable())
    }
    fn at_height(
        list: &[plurx_core::playback::candidate::QualityCandidate],
        height: i64,
    ) -> Option<&plurx_core::playback::candidate::QualityCandidate> {
        list.iter()
            .find(|candidate| encode(candidate) && i64::from(candidate.target_height) == height)
    }
    let at_or_below = |list: &'a [plurx_core::playback::candidate::QualityCandidate]| {
        list.iter()
            .filter(|candidate| encode(candidate) && i64::from(candidate.target_height) <= height)
            .map(|candidate| i64::from(candidate.target_height))
            .max()
            .and_then(|best| at_height(list, best))
    };
    at_or_below(catalog).or_else(|| unnarrowed.and_then(at_or_below))
}

/// Cold ordinary output may acquire its first bounded window. Processed output
/// still needs the complete executable processed recipe and production proof.
pub(super) fn auto_bootstrap_encode_fallback(
    catalog: &[plurx_core::playback::candidate::QualityCandidate],
    height: i64,
) -> Option<&plurx_core::playback::candidate::QualityCandidate> {
    catalog
        .iter()
        .filter(|candidate| {
            candidate.decoder_compatible
                && candidate.route == plurx_core::playback::candidate::CandidateRoute::Encode
                && (!candidate.processed_dv || candidate.playable())
                && i64::from(candidate.target_height) <= height
        })
        .max_by_key(|candidate| candidate.target_height)
}

/// The exact recipe's row among the rows the link filters kept, whatever its
/// production proof: the same short id never stands for another recipe.
pub(crate) fn processed_candidate_kept<'a>(
    admitted: &'a [plurx_core::playback::candidate::QualityCandidate],
    candidate: &plurx_core::playback::candidate::QualityCandidate,
) -> Option<&'a plurx_core::playback::candidate::QualityCandidate> {
    admitted.iter().find(|admitted| {
        admitted.id == candidate.id && admitted.recipe_digest == candidate.recipe_digest
    })
}

/// The start response's candidate list: every worker's dispatchable row
/// (a partial row only from this node), one per candidate ID. Two workers
/// offering the same recipe share its ID; `unique_public_candidates` keeps
/// the worker row with the best evidence, the local one when evidence ties.
pub(super) fn public_quality_candidates(
    catalog: Option<&crate::media_pool::QualityCatalogResult>,
    local_node: &str,
) -> Vec<plurx_core::playback::candidate::QualityCandidate> {
    plurx_core::playback::candidate::unique_public_candidates(
        catalog
            .into_iter()
            .flat_map(|result| result.candidates.iter())
            .filter(|entry| {
                entry.dispatch_supported && (!entry.partial || entry.node_id == local_node)
            })
            .map(|entry| entry.candidate.clone()),
    )
}

/// Replace one local descriptive row with its admitted executable facts.
/// A shortened-ID collision is never an implicit recipe substitution.
pub(super) fn upsert_processed_worker_candidate(
    catalog: &mut crate::media_pool::QualityCatalogResult,
    qualified: crate::media_pool::WorkerQualityCandidate,
) -> Result<(), &'static str> {
    if catalog.candidates.iter().any(|entry| {
        entry.candidate.id == qualified.candidate.id
            && entry.candidate.recipe_digest != qualified.candidate.recipe_digest
    }) {
        return Err("processed candidate ID collides with another full recipe");
    }
    catalog.candidates.retain(|entry| {
        !(entry.node_id == qualified.node_id
            && entry.candidate.recipe_digest == qualified.candidate.recipe_digest)
    });
    catalog.candidates.push(qualified);
    Ok(())
}

pub(super) fn eligible_quality_workers(
    workers: &[crate::media_pool::WorkerQualityCandidate],
    initial_auto: bool,
    local_node: &str,
) -> Vec<crate::media_pool::WorkerQualityCandidate> {
    let has_complete_rows = workers.iter().any(|entry| {
        entry.dispatch_supported
            && !entry.partial
            && entry.candidate.decoder_compatible
            && (!entry.candidate.processed_dv || entry.candidate.playable())
    });
    workers
        .iter()
        .filter(|entry| {
            entry.dispatch_supported
                && (!entry.partial
                    || (!has_complete_rows && initial_auto && entry.node_id == local_node))
        })
        .cloned()
        .collect()
}

/// Codec preference only breaks a tie after the existing finite selection
/// policy chose its route, grade, canvas and evidence. Explicit identities and
/// AVC continuous families never reach this preference.
pub(super) fn prefer_equivalent_hevc<'a>(
    picked: Option<&'a plurx_core::playback::candidate::QualityCandidate>,
    catalog: &'a [plurx_core::playback::candidate::QualityCandidate],
    enabled: bool,
) -> Option<&'a plurx_core::playback::candidate::QualityCandidate> {
    use plurx_core::playback::candidate::CandidateRoute;
    picked.map(|chosen| {
        if !enabled || chosen.route != CandidateRoute::Encode {
            return chosen;
        }
        catalog
            .iter()
            .find(|other| {
                other.identity_matches()
                    && other.decoder_compatible
                    && other.planned_codec.as_deref() == Some("hevc")
                    && other.processed_dv == chosen.processed_dv
                    && other.route == chosen.route
                    && other.grade == chosen.grade
                    && other.normalized_geometry == chosen.normalized_geometry
                    && (other.width, other.height, other.target_height)
                        == (chosen.width, chosen.height, chosen.target_height)
                    && other.peak_bps == chosen.peak_bps
                    && (!chosen.complete_cache || other.complete_cache)
                    && (!chosen.sustainable || other.sustainable)
            })
            .unwrap_or(chosen)
    })
}

/// The saved HEVC preference can enter the existing finite candidate owner
/// without a second Developer switch. Source/graph admission still belongs to
/// the immutable resolver; a generic HEVC or progressive claim grants nothing.
pub(super) fn explicit_hls_hevc_claim(caps: &plurx_core::playback::DeviceCaps) -> bool {
    caps.validate_hls_hevc_sample_entries().is_ok()
        && caps
            .hls_hevc_sample_entries
            .as_ref()
            .is_some_and(|entries| entries.iter().any(|entry| entry == "hvc1"))
        && caps.transports.iter().any(|transport| transport == "hls")
        && caps.containers.iter().any(|container| container == "mp4")
        && caps.video.iter().any(|entry| {
            entry.codec == "hevc" && !entry.profiles.is_empty() && !entry.present.is_empty()
        })
}

/// Everything a client must say to open a stream.
///
/// A body rather than a query string, and a POST rather than a GET, because
/// this call spawns a process and kills its predecessor. A GET that does that
/// is a trap: GET is idempotent by definition, so anything entitled to replay
/// one — a retry, a prefetch, an intermediary — could spawn a second encoder
/// and orphan the first.
#[derive(Clone, Default, Deserialize, Serialize)]
pub struct CreateSession {
    /// Receiver-affirmed shared upgrade: false is ordinary support, true requests the prepared successor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub processed_upgrade: Option<bool>,
    /// Stable for one player instance. Supersession is keyed by it, so two
    /// devices on one account no longer kill each other's streams.
    pub playback_id: String,
    /// Optional idempotency key for this one attempt.
    pub request_id: Option<String>,
    /// The control exchange this restart was decided from, when the client has
    /// one. A seek storm asks for a session per destination; the sequence is
    /// what orders those asks against the destination the client has since
    /// settled on, so a restart the viewer has already scrolled past can be
    /// skipped rather than produced and thrown away.
    ///
    /// Absent means "do the work", which is what every client did before this
    /// field existed and what a first play still means -- there is no earlier
    /// exchange to be stale against.
    pub control_sequence: Option<u64>,
    /// Exact predecessor for a typed recovery. Both fields are required for a
    /// stall reopen, which also requires `request_id`; ordinary seeks and
    /// track changes omit them.
    pub previous_session_id: Option<String>,
    pub reopen_reason: Option<crate::transcode::ReopenReason>,
    /// Target height for a transcode. Ignored when `copy` is set. Omitted
    /// means Auto, and Auto is the SERVER's decision: the rung depends on
    /// which encoder wins, and the player only learns that from the response
    /// to this request (see `TranscodeManager::auto_height`).
    pub height: Option<i64>,
    /// Whether the VIEWER chose Auto quality. This is what decides stall
    /// stickiness, and it is not the same question as "did this body carry a
    /// `height`".
    ///
    /// A client sends a height for reasons unrelated to the quality menu: a
    /// subtitle burn and Quality = Original both send the source's own height
    /// as a promise about the output. Android's `sessionHeight` answers the
    /// burn case *before* it consults quality, so an Auto viewer watching with
    /// a burned subtitle posts a height and would otherwise be permanently
    /// ineligible for the stall step-down — while the same viewer on Apple,
    /// which never names a height, would be eligible. Same intent, opposite
    /// recovery, decided by a field neither of them meant as a quality answer.
    ///
    /// Omitted keeps the old inference (`height` absent means Auto), so every
    /// shipped client behaves exactly as before. A client that can state the
    /// viewer's choice should send it, and then it is authoritative.
    pub quality_auto: Option<bool>,
    /// Subtitle stream to burn into the picture. Only for the ones a client
    /// cannot render itself — a bitmap track (PGS/VobSub) has no text to send,
    /// so the only way to show it is to draw it into the frames.
    pub subtitle_burn: Option<i64>,
    /// Explicit acknowledgement that the already-selected playback plan
    /// delivers SDR. This distinguishes a forced bitmap subtitle added to an
    /// existing HDR-to-SDR transcode from a subtitle that would silently
    /// downgrade an otherwise-HDR delivery. Absent stays fail-closed for old
    /// clients.
    pub subtitle_burn_sdr: Option<bool>,
    /// Advertise the source's lossless WebVTT-convertible tracks in an HLS
    /// master playlist. Native Apple clients opt in; older HLS consumers keep
    /// receiving the media playlist shape they already understand.
    pub native_subtitles: Option<bool>,
    /// Initially selected native rendition. This changes only HLS metadata,
    /// never the video recipe or the encoder choice.
    pub subtitle: Option<i64>,
    pub start: Option<f64>,
    pub audio: Option<i64>,
    /// Copy the source video into HLS rather than re-encoding it.
    pub copy: Option<bool>,
    /// With `copy`: re-encode the audio the client can't take.
    pub aac: Option<bool>,
    /// With `copy`: this client selects soundtracks itself (hls.js alternate
    /// audio). The server may answer with one shared video-only rendition and
    /// every soundtrack as an alternate audio rendition; the session response
    /// says which presentation it chose.
    ///
    /// The legacy spelling of the caps token `hls-split-av-v1`. Absent defers
    /// to the token; `false` is the explicit muxed request (a client retrying
    /// without alternates), and it wins over the token.
    pub split_audio: Option<bool>,
    /// With `copy`: retain Dolby Vision signaling and dynamic metadata because
    /// the decision established that this client supports the source profile.
    pub preserve_dolby_vision: Option<bool>,
    /// For a transcode: this client decodes and presents HEVC Main10 PQ, so a
    /// Dolby Vision source it cannot decode may be re-encoded to HDR10 rather
    /// than tone-mapped to SDR. The create-body counterpart of `/decision`'s
    /// `hdr10t=1`, exactly as `preserve_dolby_vision` is the counterpart of
    /// `dv`.
    ///
    /// A request, never a verdict. The server refuses it for any source that
    /// does not prove a Dolby Vision RPU through the production renderer, for
    /// any rung other than the measured 1080p software/QSV or 2160p QSV
    /// points, and for any build whose boot probe did not clear the exact
    /// graph — every refusal lands on today's SDR ladder. Absent means no,
    /// which is what every client that predates it sends.
    pub hdr10: Option<bool>,
    /// Manual A/V correction for this playback attempt only. Positive delays
    /// audio. It is carried into every seek/reopen by the client and is never
    /// written back to the media file.
    pub audio_offset_ms: Option<i64>,
    /// The same capabilities document the client posted to `/decision`
    /// (PLAYBACK-CAPS-V2-PLAN §4.5).
    ///
    /// When present, create re-derives the plan from it and the two fields
    /// above become *assertions* rather than instructions — a disagreement is
    /// logged and counted, and the server's plan is used. When absent, the
    /// echo is trusted exactly as it always was, so every shipped build keeps
    /// working unchanged; that path is counted too, so the fleet can be
    /// watched for stragglers.
    pub caps: Option<plurx_core::playback::DeviceCaps>,
    /// The named reasons this body may legitimately differ from the plan the
    /// server derives from `caps`.
    pub overrides: Option<CreateOverrides>,
    /// The only accepted value is `"vod"`. Omitted also means VOD so clients
    /// predating this field cannot accidentally enter the removed growing
    /// live-HLS path. An explicit legacy value receives a typed refusal.
    pub presentation: Option<String>,
    /// With `presentation:"vod"`: the client's ceiling for one blocking
    /// segment fetch, in seconds. Clamped server-side.
    pub block_budget_secs: Option<f64>,
    /// What the viewer is asking for, as an orderable ask rather than as the
    /// flat scalars above.
    ///
    /// The scalars stay, and they still drive the pipeline — this does not
    /// replace them and a client that sends neither behaves exactly as before.
    /// What it adds is the one thing they cannot express: a complete normalized
    /// selection that keeps Auto, Original and Manual apart, carrying a
    /// revision that says which of two asks is later.
    ///
    /// It is on *create* and not only on control because the control protocol
    /// can be switched off, and a session created that way has no control
    /// channel at all. In that configuration the create body is the only thing
    /// the server ever learns about what the viewer wants, so an ask that
    /// arrives only through control is, there, an ask that never arrives.
    pub intent: Option<plurx_core::playback::MediaIntentEnvelope>,
    /// How this client will play and tear down the stream.
    ///
    /// `"hlsjs"` names the one audited teardown contract: the web player
    /// destroys its hls.js instance before it sends the release, so its
    /// retired objects can be dropped a segment after the DELETE instead of
    /// a whole advertised playlist later. `"native"`, an unrecognized value
    /// and an absent field all keep the original promise.
    ///
    /// `"mpv"` selects a bounded producer/reload startup window while retaining
    /// conservative retirement. Native/Safari keeps its fixed-target startup
    /// window; an unknown or omitted transport remains conservative.
    ///
    /// The client must send what it actually selected, not a guess from the
    /// user agent, and must choose the conservative class whenever its
    /// transport could still fall back within the session.
    pub transport: Option<String>,
    /// Explicit film-demand reporting; omission retains the legacy transfer
    /// service class until actual accepted telemetry establishes film control.
    pub source_telemetry: Option<crate::transcode::SourceTelemetry>,
}

/// A separate route prevents older parsers from silently accepting the
/// nested ordinary start while discarding its required family semantics.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateContinuousFamily {
    pub version: u8,
    #[serde(default)]
    pub controlled: bool,
    pub family_generation: String,
    pub primary_candidate_id: plurx_core::playback::candidate::CandidateId,
    pub companion_candidate_id: plurx_core::playback::candidate::CandidateId,
    pub start: CreateSession,
}

impl CreateContinuousFamily {
    pub(super) fn valid(&self) -> bool {
        (self.version == 1 || self.version == 2 && self.controlled)
            && uuid::Uuid::parse_str(&self.family_generation).is_ok()
            && self.primary_candidate_id != self.companion_candidate_id
            && self.start.caps.is_some()
            && self.start.copy != Some(true)
            && self.start.hdr10 != Some(true)
            && self.start.subtitle_burn.is_none()
    }
}

/// Read-only negotiation for clients whose ordinary Auto catalog is absent.
/// It reuses worker recipes and does not enable or choose an Auto policy.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContinuousCandidatesRequest {
    pub version: u8,
    pub start: CreateSession,
}

#[derive(Serialize)]
pub struct ContinuousCandidatesResponse {
    pub version: u8,
    pub candidates: Vec<plurx_core::playback::candidate::QualityCandidate>,
    pub pairs: Vec<ContinuousCandidatePair>,
}
#[derive(Serialize)]
pub struct ContinuousCandidatePair {
    pub primary_candidate_id: plurx_core::playback::candidate::CandidateId,
    pub companion_candidate_id: plurx_core::playback::candidate::CandidateId,
}

pub async fn continuous_candidates(
    AuthUser(_user): AuthUser,
    State(state): State<AppState>,
    AxPath(id): AxPath<i64>,
    Json(body): Json<ContinuousCandidatesRequest>,
) -> Result<Json<ContinuousCandidatesResponse>, ApiError> {
    if body.version != 1
        || body.start.copy == Some(true)
        || body.start.hdr10 == Some(true)
        || body.start.subtitle_burn.is_some()
        || body
            .start
            .presentation
            .as_deref()
            .is_some_and(|value| value != "vod")
    {
        return Err(ApiError::BadRequest(
            "continuous_catalog_incompatible".into(),
        ));
    }
    let caps = body
        .start
        .caps
        .as_ref()
        .filter(|caps| caps.v == plurx_core::playback::DeviceCaps::VERSION && !caps.is_empty())
        .ok_or_else(|| ApiError::BadRequest("continuous_catalog_requires_caps".into()))?;
    static SLOTS: std::sync::OnceLock<tokio::sync::Semaphore> = std::sync::OnceLock::new();
    let _permit = SLOTS
        .get_or_init(|| tokio::sync::Semaphore::new(32))
        .try_acquire()
        .map_err(|_| ApiError::ServiceUnavailable("continuous_catalog_busy".into()))?;
    let source = state
        .store
        .get_file(id)
        .await?
        .ok_or(ApiError::NotFound("file"))?;
    let audio_index = state
        .transcode
        .candidate_audio_index(&source, body.start.audio)
        .await;
    let mut workers = state
        .media_pool
        .quality_candidates(
            &state,
            crate::media_pool::QualityCatalogRequest {
                // The same claim the continuous create's selection catalog
                // derives from these caps, so the advertised rows match it.
                audio_claim: plurx_core::playback::audio::AudioClaim::from_caps(caps)
                    .ok()
                    .flatten(),
                audio_delivery: None,
                copy_contract: None,
                file_id: source.id,
                source_size: source.size,
                source_mtime: source.mtime,
                caps: caps.clone(),
                audio_index,
                audio_offset_ms: body.start.audio_offset_ms.unwrap_or(0),
                subtitle_burn: None,
                presentation: crate::transcode::Presentation::Vod,
            },
        )
        .await;
    // The same facts the plan checks: a nominal-only rate is not measured.
    let rate = state
        .transcode
        .quality_source_facts(&source)
        .await
        .and_then(|facts| {
            (facts.frame_rate().provenance() != plurx_core::transcode::FrameRateProvenance::Nominal)
                .then(|| facts.frame_rate().value())
                .flatten()
        });
    if caps.reports_constrained_avc() {
        workers.retain(|entry| {
            let row = &entry.candidate;
            caps.admits_h264_sdr_output(
                "high",
                (row.width, row.height),
                rate.map(|value| (value.numerator(), value.denominator())),
                row.peak_bps,
            )
        });
    }
    Ok(Json(continuous_candidates_from_workers(&workers, rate)))
}

/// `rate` is the source's measured cadence, the one the continuous AVC plan
/// encodes at. A family member must fit H.264 High@5.0 at that cadence
/// (`continuous_avc_envelope_accepts`), or its plan is refused at session
/// creation. A 2160p row is never in the envelope, and an unmeasured rate
/// offers no family at all.
pub(super) fn continuous_candidates_from_workers(
    workers: &[crate::media_pool::WorkerQualityCandidate],
    rate: Option<plurx_core::transcode::Rational>,
) -> ContinuousCandidatesResponse {
    let compatible: Vec<_> = workers
        .iter()
        .filter(|entry| {
            use plurx_core::playback::candidate::CandidateRoute;
            rate.is_some_and(|rate| {
                plurx_core::transcode::continuous_avc_envelope_accepts(
                    entry.candidate.width,
                    entry.candidate.height,
                    rate.numerator(),
                    rate.denominator(),
                    entry.candidate.average_bps.map_or(1, |bps| {
                        u32::try_from(bps.div_ceil(1000)).unwrap_or(u32::MAX)
                    }),
                )
            }) && entry.dispatch_supported
                && !entry.partial
                && entry.candidate.route == CandidateRoute::Encode
                && entry.candidate.decoder_compatible
                && entry.candidate.normalized_geometry
                && entry.candidate.grade == plurx_core::transcode::OutputGrade::Sdr
                && entry
                    .candidate
                    .planned_codec
                    .as_deref()
                    .is_none_or(|codec| codec == "h264")
        })
        .collect();
    let mut candidates = Vec::new();
    let mut pairs = Vec::new();
    for primary in &compatible {
        if candidates.iter().any(
            |candidate: &plurx_core::playback::candidate::QualityCandidate| {
                candidate.id == primary.candidate.id
            },
        ) {
            continue;
        }
        let companion = compatible
            .iter()
            .filter(|other| {
                other.node_id == primary.node_id
                    && other.candidate.id != primary.candidate.id
                    && other.candidate.target_height != primary.candidate.target_height
                    && (other.candidate.width, other.candidate.height)
                        != (primary.candidate.width, primary.candidate.height)
            })
            .min_by_key(|other| {
                other
                    .candidate
                    .target_height
                    .abs_diff(primary.candidate.target_height)
            });
        let Some(companion) = companion else {
            continue;
        };
        candidates.push(primary.candidate.clone());
        pairs.push(ContinuousCandidatePair {
            primary_candidate_id: primary.candidate.id,
            companion_candidate_id: companion.candidate.id,
        });
        if candidates.len() == 32 {
            break;
        }
    }
    pairs.retain(|pair| {
        candidates
            .iter()
            .any(|candidate| candidate.id == pair.companion_candidate_id)
    });
    ContinuousCandidatesResponse {
        version: 1,
        candidates,
        pairs,
    }
}

/// Bootstrap for the independently negotiated family protocol. Its durable
/// parent identity never depends on whether legacy M1 control is enabled.
#[derive(Serialize)]
pub struct CreateContinuousResponse {
    pub version: u8,
    pub playback: StartResponse,
    pub quality: ContinuousQualityBootstrap,
}

#[derive(Serialize)]
pub struct ContinuousQualityBootstrap {
    pub generation: String,
    pub control_epoch: u64,
    pub schedule_url: String,
    pub family_url: String,
}

impl ContinuousQualityBootstrap {
    pub(super) fn from_route(route: &MediaSessionRoute) -> Result<Self, ApiError> {
        let epoch = u64::try_from(route.owner_epoch)
            .ok()
            .filter(|epoch| (1..=9_007_199_254_740_991).contains(epoch));
        if route.state != "active"
            || route.lease_expires_at_ms <= unix_ms()
            || uuid::Uuid::parse_str(&route.incarnation_id).is_err()
            || uuid::Uuid::parse_str(&route.session_id).is_err()
            || epoch.is_none()
        {
            return Err(ApiError::Conflict("continuous_family_owner_changed".into()));
        }
        Ok(Self {
            generation: route.incarnation_id.clone(),
            control_epoch: epoch.expect("validated epoch"),
            schedule_url: format!("/api/v1/hls/{}/quality-schedule", route.session_id),
            family_url: format!("/api/v1/hls/{}/quality-family", route.session_id),
        })
    }
}

#[derive(Clone)]
pub(super) struct ContinuousFamilyStart {
    version: u8,
    controlled: bool,
    family_generation: String,
    primary_candidate_id: plurx_core::playback::candidate::CandidateId,
    companion_candidate_id: plurx_core::playback::candidate::CandidateId,
}

impl CreateSession {
    /// Freeze only original service-reviewed video provenance. Audio depends on
    /// the canonical selected track and is resolved when the query is built.
    pub(crate) fn reviewed_copy_scope(&self, review: Option<&PlanReview>) -> Option<(bool, bool)> {
        (self.copy == Some(true)).then(|| {
            (
                review.map_or(self.preserve_dolby_vision == Some(true), |r| {
                    r.preserve_dolby_vision
                }),
                review.is_some_and(|r| r.convert_dolby_vision),
            )
        })
    }

    /// Capture the service-reviewed original route, not a selected candidate's
    /// later physical carrier. This describes discovery without normalizing
    /// the client's request before its intent fingerprint is taken.
    pub(crate) fn selection_catalog_request(
        &self,
        source: &MediaFile,
        caps: &plurx_core::playback::DeviceCaps,
        copy_scope: Option<(bool, bool)>,
    ) -> crate::media_pool::QualityCatalogRequest {
        let audio_claim = self
            .copy_audio_claim(source, caps, copy_scope)
            .ok()
            .flatten();
        let copy_audio = audio_claim.as_ref().map(|claim| {
            selected_audio_delivery(
                source,
                claim,
                self.audio,
                self.audio_offset_ms.unwrap_or(0),
                claim.muxed_copy_route(),
            )
        });
        crate::media_pool::QualityCatalogRequest {
            audio_claim,
            audio_delivery: None,
            copy_contract: copy_scope.map(|(preserve, convert)| {
                (
                    copy_audio.map_or_else(
                        || {
                            claimless_copy_converts_audio(
                                source,
                                &plurx_core::playback::DeviceProfile::from_caps_v2(caps),
                                self.audio,
                                self.aac == Some(true),
                            )
                        },
                        |delivery| delivery.transcodes(),
                    ),
                    preserve,
                    convert,
                )
            }),
            file_id: source.id,
            source_size: source.size,
            source_mtime: source.mtime,
            caps: caps.clone(),
            audio_index: self.audio,
            audio_offset_ms: self.audio_offset_ms.unwrap_or(0),
            subtitle_burn: self.subtitle_burn,
            presentation: crate::transcode::Presentation::Vod,
        }
    }

    fn copy_audio_claim(
        &self,
        source: &MediaFile,
        caps: &plurx_core::playback::DeviceCaps,
        copy_scope: Option<(bool, bool)>,
    ) -> Result<Option<plurx_core::playback::audio::AudioClaim>, &'static str> {
        let split_requested = self.split_audio.unwrap_or_else(|| caps.plays_split_av());
        muxed_catalog_audio_claim(
            source,
            caps,
            self.audio,
            self.audio_offset_ms.unwrap_or(0),
            split_requested,
            copy_scope,
            self.native_fel_eligible(caps),
        )
    }

    /// Viewer intent when the client states it; otherwise the old
    /// wire-presence inference, which is right for every client that has no
    /// separate quality answer to give.
    fn automatic(&self) -> bool {
        self.quality_auto.unwrap_or(self.height.is_none())
    }

    /// The worker's native FEL admission, asked with this body's normalized
    /// transport, quality mode and split choice.
    fn native_fel_eligible(&self, caps: &plurx_core::playback::DeviceCaps) -> bool {
        crate::transcode::native_fel_eligible(
            caps,
            self.transport.as_deref(),
            self.automatic(),
            self.split_audio.unwrap_or_else(|| caps.plays_split_av()),
        )
    }

    /// Client evidence for idempotency, before a scan chooses the source track.
    pub(super) fn muxed_audio_intent(&self) -> Option<serde_json::Value> {
        let caps = self.caps.as_ref().filter(|caps| {
            self.copy == Some(true)
                && caps.v == plurx_core::playback::DeviceCaps::VERSION
                && !caps.hls_audio_sample_entries.is_empty()
        })?;
        let mut entries = caps.hls_audio_sample_entries.clone();
        entries.sort_unstable();
        let mut decoders: Vec<_> = caps
            .audio
            .iter()
            .map(|codec| codec.trim().to_ascii_lowercase())
            .filter(|codec| matches!(codec.as_str(), "truehd" | "dts"))
            .collect();
        decoders.sort_unstable();
        decoders.dedup();
        let mut sinks = caps.hls_audio_sinks.clone();
        sinks.sort_unstable_by(|a, b| a.codec.cmp(&b.codec));
        for sink in &mut sinks {
            sink.sample_rates_hz.sort_unstable();
        }
        let mut intent = vec![
            serde_json::json!(entries),
            serde_json::json!(decoders),
            serde_json::json!(sinks),
            serde_json::json!(self.split_audio.unwrap_or_else(|| caps.plays_split_av())),
            serde_json::json!(self.transport),
        ];
        // The in-band video entry can change the audio carrier for a Dolby
        // Vision copy. Keep the prior fingerprint where that claim is absent.
        if self.preserve_dolby_vision == Some(true) && self.native_fel_eligible(caps) {
            intent.push(serde_json::json!("hev1"));
        }
        Some(serde_json::Value::Array(intent))
    }

    pub(super) fn candidate_auto_policy(&self) -> bool {
        use plurx_core::playback::DesiredQuality;
        if self.height == Some(1440) {
            return false;
        }
        match self.intent.as_ref().map(|intent| intent.selection.quality) {
            Some(DesiredQuality::Auto { .. }) => true,
            Some(_) => false,
            None => self.quality_auto == Some(true) && self.copy != Some(true),
        }
    }

    /// `height` is initially resolved by the caller — Auto answered, explicit
    /// rungs snapped, the source-height promise honored. A bound stall reopen
    /// is the one later normalization: `claim_request` replaces this value
    /// from the predecessor's resolved rung and persists it before supersede.
    pub(super) fn into_request(
        self,
        file_id: i64,
        height: i64,
    ) -> crate::transcode::SessionRequest {
        use crate::transcode::SessionKind;
        let automatic = self.automatic();
        let kind = if self.copy == Some(true) {
            SessionKind::Copy {
                aac: self.aac == Some(true),
                preserve_dolby_vision: self.preserve_dolby_vision == Some(true),
                // Never taken from the body. A client cannot ask to be handed
                // a conversion — whether one happens is decided from its caps
                // and the node's, and create overwrites this from the plan it
                // re-derives (`review_client_plan`). A wire field here would
                // be a claim the client has no way to be right about.
                convert_dolby_vision: false,
                dual_layer_as_copied: false,
            }
        } else {
            SessionKind::Transcode { height }
        };
        // Refuse a malformed value rather than storing it; an unrecognized
        // but well-formed one is kept and simply reads as conservative.
        let transport = self
            .transport
            .filter(|transport| crate::transcode::session_transport_is_valid(transport));
        let split_requested = self.split_audio.unwrap_or_else(|| {
            self.caps
                .as_ref()
                .is_some_and(plurx_core::playback::DeviceCaps::plays_split_av)
        });
        crate::transcode::SessionRequest {
            split_audio: split_requested,
            vod_copy_layout: None,
            rolling_hls_layout: None,
            dv_processing_destination: None,
            // The player's per-playback choice; `SessionRequest` never
            // serializes it.
            retain_output: self.overrides.as_ref().and_then(|o| o.retain_output),
            dv_refit_digest: None,
            continuous_media: None,
            quality_catalog: None,
            candidate_context: None,
            accepted_processed_ask: None,
            hdr10plus_known_peak: false,
            vod_only: false,
            passive_vod: false,
            finite_bitrate_limit_bps: None,
            file_id,
            playback_id: self.playback_id,
            request_id: self.request_id,
            control_sequence: self.control_sequence,
            automatic,
            previous_session_id: self.previous_session_id,
            reopen_reason: self.reopen_reason,
            kind,
            start_seconds: self.start.unwrap_or(0.0).max(0.0),
            audio_index: self.audio.filter(|a| *a >= 0),
            audio_delivery: None,
            audio_claim: None,
            subtitle_burn: self.subtitle_burn.filter(|s| *s >= 0),
            audio_offset_ms: self.audio_offset_ms.unwrap_or(0).clamp(-15_000, 15_000),
            hdr10: self.hdr10 == Some(true),
            presentation: crate::transcode::Presentation::Vod,
            block_budget_secs: self.block_budget_secs.filter(|s| s.is_finite() && *s > 0.0),
            transport,
            source_telemetry: self
                .source_telemetry
                .filter(|value| *value == crate::transcode::SourceTelemetry::FilmV1),
            // Pinned by create from its own source fence, never the body.
            speaker_atmos_source: None,
        }
    }
}

/// Process-lifetime counters for what create did with the plan it was handed.
///
/// The seam this closes (PLAYBACK-CAPS-V2-PLAN E4) was never a live bug — all
/// three shipped clients propagate `/decision`'s answer faithfully. It was a
/// *trust* relationship with no way to tell whether it still held. These four
/// numbers are that way: `legacy_trusted` falling to zero is how the fleet
/// proves every build has moved to caps v2, and `mismatched` rising is how a
/// client that started lying about itself gets noticed before a viewer files
/// a bug about a black screen.
pub mod plan_derivation {
    use std::sync::atomic::{AtomicU64, Ordering};

    static LEGACY_TRUSTED: AtomicU64 = AtomicU64::new(0);
    static UNUSABLE_CAPS: AtomicU64 = AtomicU64::new(0);
    static REDERIVED: AtomicU64 = AtomicU64::new(0);
    static MISMATCHED: AtomicU64 = AtomicU64::new(0);
    static OVERRIDDEN: AtomicU64 = AtomicU64::new(0);

    pub(in crate::http::hls) fn count_legacy_trusted() {
        LEGACY_TRUSTED.fetch_add(1, Ordering::Relaxed);
    }

    pub(in crate::http::hls) fn count_unusable_caps() {
        UNUSABLE_CAPS.fetch_add(1, Ordering::Relaxed);
    }

    pub(in crate::http::hls) fn count_rederived() {
        REDERIVED.fetch_add(1, Ordering::Relaxed);
    }

    pub(in crate::http::hls) fn count_mismatched() {
        MISMATCHED.fetch_add(1, Ordering::Relaxed);
    }

    pub(in crate::http::hls) fn count_overridden() {
        OVERRIDDEN.fetch_add(1, Ordering::Relaxed);
    }

    /// `(legacy_trusted, unusable_caps, rederived, mismatched, overridden)`,
    /// this process.
    ///
    /// `rederived` is loaded FIRST and incremented BEFORE its own outcome
    /// counters, so a concurrent create can only ever make the total look
    /// larger than its parts — never `mismatched > rederived`, which reads as
    /// a bug in the server rather than in a client.
    pub fn snapshot() -> (u64, u64, u64, u64, u64) {
        let rederived = REDERIVED.load(Ordering::Relaxed);
        (
            LEGACY_TRUSTED.load(Ordering::Relaxed),
            UNUSABLE_CAPS.load(Ordering::Relaxed),
            rederived,
            MISMATCHED.load(Ordering::Relaxed),
            OVERRIDDEN.load(Ordering::Relaxed),
        )
    }
}

/// The named reasons a create body is *allowed* to disagree with the plan the
/// server derives from the same capabilities.
///
/// Named, because the alternative is a client that can silently opt out of
/// the server's verdict by echoing whatever it likes — which is the seam this
/// milestone exists to close. Each override that fires appends its own reason
/// to the session's notes, so the badge shows why the delivery is not the one
/// the caps alone would have produced.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct CreateOverrides {
    /// Apple's `forceCompatibleHDRBase` retry (`PlayerController.swift:2373`):
    /// the client decoded the Dolby Vision stream, failed, and is asking for
    /// the HDR10-compatible base instead. A legitimate decline of a plan the
    /// server derived correctly from capabilities that were themselves
    /// correct — the device really does claim the profile, and really did
    /// fail on this title.
    #[serde(default)]
    pub compatible_hdr_base: Option<bool>,
    /// The quality menu: `"auto" | "original" | "transcode"`. It is fed into
    /// the re-derivation itself rather than compared against it, so a forced
    /// rung produces the server's plan *for that force* — but it still leaves
    /// a note, because a viewer who forced a transcode and then reads an SDR
    /// badge deserves to see the two facts next to each other.
    #[serde(default)]
    pub force: Option<String>,
    /// The player's per-playback output-retention choice. `Some(false)`
    /// turns it off for this playback only: no complete-output preparation
    /// is queued and the rolling producer retains nothing. `None` or
    /// `Some(true)` follows the server's settings. Read from the create body
    /// only: never serialized into the durable planning overrides, so a
    /// takeover or resurrected session falls back to the server setting.
    #[serde(default, skip_serializing)]
    pub retain_output: Option<bool>,
}

/// What create decided about the plan the client echoed, and what to say
/// about it.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct PlanReview {
    /// The value create must use, whatever the body asked for.
    pub preserve_dolby_vision: bool,
    /// Whether the copy converts Profile 7 to 8.1 on the way through.
    ///
    /// Not clamped against anything the client asked for, because there is
    /// nothing to clamp: the conversion is not a wire field and a client has
    /// no way to be right or wrong about it. It follows
    /// `preserve_dolby_vision` instead — a client that declines Dolby Vision
    /// declines the converted kind too, and there is no such thing as
    /// converting RPUs a stripping filter has already removed.
    pub convert_dolby_vision: bool,
    /// The copy hands a dual-layer source over as copied, because the
    /// client's own capabilities enumerate its profile. Derived after every
    /// clamp, so it is only ever true beside `preserve_dolby_vision` without
    /// `convert_dolby_vision`; the trust path never sets it.
    pub dual_layer_as_copied: bool,
    /// Likewise for the HDR10 re-encode request. Still only a *request*:
    /// `TranscodeManager::hdr10_grade_for` refuses it for any source, rung, or
    /// build that did not prove the chain, and that refusal is unchanged.
    pub hdr10: bool,
    /// Reasons, in the order they were established. Empty means the client's
    /// echo and the server's derivation agreed and no override fired — the
    /// case that should be every case.
    pub notes: Vec<String>,
    /// A disagreement no override explained. Counted and logged; never a
    /// refusal (Paul, 2026-08-29: "I don't see a reason for it to prevent
    /// functionality").
    pub mismatched: bool,
}

/// The plan note a declined or degraded processed HDR candidate leaves on the
/// start it fell back to: the decision is reported where the other Dolby
/// Vision decisions of a create are, next to `delivered_dynamic_range`.
pub(super) fn processing_declined_note(reason: &str) -> String {
    format!("Dolby Vision processing declined: {reason}")
}

/// Finish response notes from the request that dispatch actually served.
/// Qualification may be declined at admission or degraded by the worker, so
/// its display explanation must not escape before those choices are final.
pub(super) fn delivered_plan_notes(
    mut notes: Vec<String>,
    request: &crate::transcode::SessionRequest,
) -> Vec<String> {
    if let Some(note) = request
        .candidate_context
        .as_ref()
        .and_then(|context| context.display_target_note.as_ref())
    {
        notes.push(note.clone());
    }
    notes
}

/// Put the reconciled plan onto the request that will actually be built, and
/// hand back the notes that explain it.
///
/// Separate from `create` because this is the only place the server's own
/// derivation reaches the session, and every field it copies has a different
/// way of going wrong if it does not:
///
/// - `preserve_dolby_vision` reverts to the client's echo, which is the
///   pre-caps-v2 bug this milestone exists to close;
/// - `convert_dolby_vision` is never set at all — `into_request` leaves it
///   false, because a client has no way to ask for a conversion — so the whole
///   feature silently does nothing on every session;
/// - `hdr10` reverts to a claim the caps did not support.
pub(super) fn apply_plan_review(
    request: &mut crate::transcode::SessionRequest,
    review: PlanReview,
) -> Vec<String> {
    if let crate::transcode::SessionKind::Copy {
        preserve_dolby_vision,
        convert_dolby_vision,
        dual_layer_as_copied,
        ..
    } = &mut request.kind
    {
        *preserve_dolby_vision = review.preserve_dolby_vision;
        // The only place these two are ever set. Derived, never echoed.
        *convert_dolby_vision = review.convert_dolby_vision;
        *dual_layer_as_copied = review.dual_layer_as_copied;
    }
    request.hdr10 = review.hdr10;
    review.notes
}

/// Run only after the original intent fingerprint and service plan review.
/// Keep the original catalog query even when Encode replaces the Copy carrier.
pub(crate) fn normalize_catalog_selection(
    request: &mut crate::transcode::SessionRequest,
    height: i64,
    candidate_copy: bool,
) -> Result<(), ApiError> {
    if let Some(context) = request.candidate_context.as_ref() {
        if !candidate_copy {
            request.hdr10 = context.grade == plurx_core::transcode::OutputGrade::Hdr10;
        }
        request.kind = if candidate_copy {
            match request.kind {
                crate::transcode::SessionKind::Copy { .. } => request.kind,
                _ => {
                    return Err(ApiError::Conflict(
                        "candidate_copy_no_longer_compatible".to_owned(),
                    ))
                }
            }
        } else {
            crate::transcode::SessionKind::Transcode { height }
        };
    }
    Ok(())
}

pub(crate) fn muxed_catalog_audio_claim(
    file: &MediaFile,
    caps: &plurx_core::playback::DeviceCaps,
    audio_index: Option<i64>,
    offset_ms: i64,
    split_requested: bool,
    copy_scope: Option<(bool, bool)>,
    native_fel: bool,
) -> Result<Option<plurx_core::playback::audio::AudioClaim>, &'static str> {
    use plurx_core::playback::audio::AudioClaim;

    caps.validate_hls_audio()?;
    // Ordinary split copy never carries Dolby Vision conversion. The only
    // split option for conversion is native FEL; `native_fel` is the shared
    // admission (`crate::transcode::native_fel_eligible`) the worker applies.
    let muxed = match copy_scope {
        Some((_, true)) => !native_fel,
        // Ordinary split VOD is AVC-only. Preserving Dolby Vision already
        // requires a muxed copy, including on multi-soundtrack titles.
        Some((preserve, false)) => preserve || !split_requested,
        None => false,
    };
    if muxed {
        AudioClaim::for_muxed_copy(caps, selected_copy_audio(file, audio_index), offset_ms)
    } else {
        AudioClaim::from_caps(caps)
    }
}

fn selected_copy_audio(
    file: &MediaFile,
    audio_index: Option<i64>,
) -> Option<&plurx_core::domain::AudioStream> {
    audio_index.map_or_else(
        || file.audio_streams.first(),
        |index| {
            file.audio_streams
                .iter()
                .find(|stream| stream.index == index)
        },
    )
}

/// One selected-track/offset resolver for catalog Copy identity and execution.
fn selected_audio_delivery(
    file: &MediaFile,
    claim: &plurx_core::playback::audio::AudioClaim,
    audio_index: Option<i64>,
    audio_offset_ms: i64,
    route: plurx_core::playback::audio::AudioRoute,
) -> plurx_core::playback::audio::AudioDelivery {
    let selected = selected_copy_audio(file, audio_index);
    plurx_core::playback::audio::resolve_program_audio(
        &file.audio_streams,
        selected,
        &claim.profile(),
        route,
        audio_offset_ms,
    )
}

/// Run after intent fingerprinting and candidate normalization. Copy has its
/// final route; transcode audio remains provisional until the producer answers.
pub(crate) fn reconcile_request_audio(
    source: Option<&MediaFile>,
    request: &mut crate::transcode::SessionRequest,
) {
    use crate::transcode::SessionKind;
    use plurx_core::playback::audio::AudioClaim;

    // Preserved Dolby Vision is muxed. Conversion has already ruled out native FEL.
    // Retire the generic split preference before resolving the actual recipe.
    if matches!(
        request.kind,
        SessionKind::Copy {
            preserve_dolby_vision: true,
            ..
        }
    ) && request
        .audio_claim
        .as_ref()
        .is_some_and(|claim| claim.muxed_copy.is_some())
    {
        request.split_audio = false;
    }
    let copy = matches!(request.kind, SessionKind::Copy { .. });
    if request.split_audio || !copy {
        request.audio_claim = request
            .audio_claim
            .take()
            .and_then(AudioClaim::without_muxed_copy);
    }
    if let (Some(file), Some(claim), crate::transcode::SessionKind::Copy { aac, .. }) =
        (source, request.audio_claim.as_ref(), &mut request.kind)
    {
        let delivery = selected_audio_delivery(
            file,
            claim,
            request.audio_index,
            request.audio_offset_ms,
            claim.muxed_copy_route(),
        );
        *aac = delivery.transcodes();
        request.audio_delivery = Some(delivery);
    }
}

/// Whether a copy for caps that name no audio sinks converts its audio. With
/// no claim for [`reconcile_request_audio`] to resolve, the client's `aac` ask
/// stood alone; the caps' decoder list still bounds what the copy may pass
/// through, as the plan derived from the same caps says, and the copy's MP4
/// output must be able to carry the track at all. Either refusal converts.
/// This only raises the conversion; a client may always ask for it. The
/// quality catalog's copy contract and the built request both answer here, so
/// the candidate a selection names is the recipe the copy runs.
pub(crate) fn claimless_copy_converts_audio(
    source: &MediaFile,
    caps: &plurx_core::playback::DeviceProfile,
    audio_index: Option<i64>,
    asked: bool,
) -> bool {
    // The track the copy's `-map 0:a:N?` takes: the selected one, else the first.
    let selected = selected_copy_audio(source, audio_index);
    asked
        || selected.is_some_and(|stream| {
            !caps.allows_audio_stream(stream)
                || !plurx_core::transcode::copy_mp4_carries_audio_codec(&stream.codec)
        })
}

/// [`claimless_copy_converts_audio`] applied to a built Copy request that has
/// no audio claim.
pub(crate) fn reconcile_claimless_copy_audio(
    source: Option<&MediaFile>,
    caps: Option<&plurx_core::playback::DeviceProfile>,
    request: &mut crate::transcode::SessionRequest,
) {
    if request.audio_claim.is_some() {
        return;
    }
    let Some(file) = source else {
        return;
    };
    let crate::transcode::SessionKind::Copy { aac, .. } = &mut request.kind else {
        return;
    };
    *aac = caps.map_or_else(
        || {
            *aac || selected_copy_audio(file, request.audio_index).is_some_and(|stream| {
                !plurx_core::transcode::copy_mp4_carries_audio_codec(&stream.codec)
            })
        },
        |caps| claimless_copy_converts_audio(file, caps, request.audio_index, *aac),
    );
}

/// The plan for a build that sends no caps document: its echo, plus the one
/// field its echo cannot carry.
///
/// Everything a client can state, it states, and this trusts it — that is what
/// the legacy path *is*, and there is no capability document here to re-derive
/// from. The conversion is the exception, because no client has ever been able
/// to ask for one: `CreateSession` has no such field, so the echo is silent
/// and [`crate::transcode::SessionKind::Copy`] keeps the `false` it was built
/// with. Silence then reads as "no", which quietly overrides the *server's*
/// own answer — `/decision` says "Profile 7 converted to Profile 8.1 for this
/// device" and the session a second later preserves raw Profile 7.
///
/// That is the one delivery nothing plays: a dual-layer stream no consumer
/// decoder outside Blu-ray hardware takes. Observed in production as Safari
/// answering `stream_rejected ... browser refused the remux stream`, followed
/// by a fallback that tonemapped the title to SDR.
///
/// Only the file half of [`plurx_core::playback::dolby_vision_converts_to_p81`]
/// is asked here. Its client half ("takes 8 but not 7") exists to keep an
/// enhancement layer for a client that *enumerated* Profile 7, and it only
/// ever narrows who converts — a build sending no caps document enumerated
/// nothing, so there is no such claim to honor. Handing it the layer is not
/// the more conservative answer; it is the unplayable one.
///
/// The conversion still follows the preservation, for the same reason
/// [`review_client_plan`] ends by clamping it: a client that declined Dolby
/// Vision must not be handed a converted stream by a flag nobody looked at.
///
/// **And the preservation is not trusted all the way either.** Everything
/// above is about the conversion, which the echo cannot carry. This is about
/// the one thing the echo *does* carry that must still not be taken at face
/// value.
///
/// `preserve_dolby_vision: true` means "send me the Dolby Vision", and for
/// every single-layer profile that is a claim the client is entitled to make.
/// For a dual-layer source it is not a claim the client ever made: it echoed
/// a `true` the *server* produced, and the server produced it expecting to
/// convert. When the conversion then does not happen — an operator turned it
/// off, or the row is label-only and
/// [`plurx_core::playback::file_can_convert_to_p81`] refuses it for want of
/// the columns to build a record from — trusting the echo delivers raw
/// dual-layer to a build that enumerated nothing.
///
/// So the echo is clamped by the same rule
/// `DeviceProfile::decodes_dolby_vision_as_copied` applies to a document that
/// *did* enumerate: dual-layer needs either a conversion or an enumeration,
/// and a build sending no readable capabilities has neither.
///
/// Not counted as a `plan_mismatch`. That counter measures a client claiming
/// more than its own document supports, and there is no document here to
/// exceed; the note carries the explanation instead.
pub(super) fn legacy_trusted_review(
    file: &MediaFile,
    node: &plurx_core::playback::RenderCaps,
    asked_preserve_dolby_vision: bool,
    asked_hdr10: bool,
) -> PlanReview {
    let convert_dolby_vision = asked_preserve_dolby_vision
        && node.dolby_vision_convert
        && plurx_core::playback::file_can_convert_to_p81(file);
    let dual_layer_stays_dual_layer =
        !convert_dolby_vision && plurx_core::playback::dolby_vision_is_dual_layer(file);
    let preserve_dolby_vision = asked_preserve_dolby_vision && !dual_layer_stays_dual_layer;
    let mut notes = Vec::new();
    if asked_preserve_dolby_vision && !preserve_dolby_vision {
        // Says what was *decided*, not what will be delivered. Whether the
        // base layer survives as HDR10, as HLG, or not at all is
        // `dv_handling`'s answer a layer down, and a note that guessed it
        // would be wrong for a Profile 7 over an SDR base.
        notes.push(
            "Dolby Vision declined: this build sent no capability document, and its \
             dual-layer stream is not one this copy can convert or any client that did \
             not name the profile can decode"
                .to_owned(),
        );
    }
    PlanReview {
        preserve_dolby_vision,
        convert_dolby_vision,
        // A build that sent no capability document named no profile.
        dual_layer_as_copied: false,
        hdr10: asked_hdr10,
        notes,
        mismatched: false,
    }
}

/// Re-derive the plan from the capabilities the client sent, and reconcile it
/// with what the client asked for.
///
/// **The server's plan is a ceiling, not a floor.** A client may always ask
/// for *less* than the derivation allows — that is a client declining
/// something it is entitled to decline, and the reason it must stay allowed
/// is Apple's `forceCompatibleHDRBase` retry (`PlayerController.swift:2373`):
/// the device really does take Profile 8, so the derivation really does say
/// "preserve", and forcing that answer back onto a retry hands the client the
/// exact stream it just failed on, forever. What the client may *not* do is
/// claim more than its own document supports — and that direction is the
/// whole of E4, because it is the one that ends in a black screen.
///
/// So a downward echo is honoured silently (a named override still says why,
/// when there is one), and an upward echo is clamped, logged, counted and
/// reported. No shipped build is affected either way: a client that sends no
/// `caps` never reaches this function.
///
/// The two fields are different *kinds* of claim and are reconciled
/// differently:
///
/// - `preserve_dolby_vision` is a **per-title** verdict. The derivation
///   answers it directly.
/// - `hdr10` is a **per-title request** for the HDR10 re-encode rung, and the
///   caps document only says whether the client could present one at all. So
///   the document is a *permission*, not an answer: the request stands when
///   the document backs it, and is refused when it does not. Deriving it from
///   the document alone would set `hdr10: true` on every create from a
///   PQ-capable client, including every SDR title — which would both change
///   the ladder ceiling (`capability_height_ceiling_for_request`) for requests
///   that never asked, and pin the §4.5 mismatch counter permanently off zero,
///   making it useless for the one thing it exists to detect.
pub(crate) fn review_client_plan(
    caps: &plurx_core::playback::DeviceCaps,
    overrides: Option<&CreateOverrides>,
    file: &MediaFile,
    node: &plurx_core::playback::RenderCaps,
    asked_preserve_dolby_vision: bool,
    asked_hdr10: bool,
    now_ms: i64,
) -> PlanReview {
    review_client_plan_inner(
        caps,
        overrides,
        file,
        node,
        asked_preserve_dolby_vision,
        asked_hdr10,
        now_ms,
        true,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn review_client_plan_inner(
    caps: &plurx_core::playback::DeviceCaps,
    overrides: Option<&CreateOverrides>,
    file: &MediaFile,
    node: &plurx_core::playback::RenderCaps,
    asked_preserve_dolby_vision: bool,
    asked_hdr10: bool,
    now_ms: i64,
    count_create_metrics: bool,
) -> PlanReview {
    use plurx_core::playback::{decide_forced, DeviceProfile, Force};

    if count_create_metrics {
        plan_derivation::count_rederived();
    }
    let mut profile = DeviceProfile::from_caps_v2(caps);
    // The same clock the decision was taken under. Without this a create
    // would apply a learned limit that `/decision` had already let expire,
    // and the two halves of one playback would disagree about the plan for
    // the reason the re-derivation exists to eliminate.
    profile.retain_applicable_learned_limits(now_ms);
    let named_force = overrides.and_then(|o| o.force.as_deref());
    let force = named_force.map(Force::parse).unwrap_or(Force::Auto);
    let derived = decide_forced(file, &profile, force, node);
    let mut review = PlanReview {
        preserve_dolby_vision: derived.preserve_dolby_vision,
        convert_dolby_vision: derived.convert_dolby_vision,
        dual_layer_as_copied: false,
        hdr10: asked_hdr10 && profile.supports_hdr10_transcode,
        notes: Vec::new(),
        mismatched: false,
    };
    let mut overridden = false;

    if matches!(force, Force::Original | Force::Transcode) {
        review
            .notes
            .push(format!("override force={}", named_force.unwrap_or("auto")));
        overridden = true;
    }

    // The compatible-base retry only ever *lowers* the plan, and only for
    // Dolby Vision. It cannot be used to claim a profile the caps deny.
    let compatible_hdr_base = overrides
        .and_then(|o| o.compatible_hdr_base)
        .unwrap_or(false);
    if compatible_hdr_base {
        overridden = true;
        if review.preserve_dolby_vision {
            review.preserve_dolby_vision = false;
            review.notes.push(
                "override compatible_hdr_base: Dolby Vision declined by the client".to_owned(),
            );
        } else {
            // Harmless, and worth saying: a client retrying a title the server
            // was never going to send as Dolby Vision is a client chasing the
            // wrong failure.
            review.notes.push(
                "override compatible_hdr_base had nothing to decline: the plan was not \
                 Dolby Vision"
                    .to_owned(),
            );
        }
    }
    if overridden && count_create_metrics {
        plan_derivation::count_overridden();
    }

    // Clamp, then report. Only the upward direction is a mismatch: `asked`
    // above `derived` is a claim the client's own document does not support.
    for (field, asked, derived) in [
        (
            "preserve_dolby_vision",
            asked_preserve_dolby_vision,
            &mut review.preserve_dolby_vision,
        ),
        ("hdr10", asked_hdr10, &mut review.hdr10),
    ] {
        if asked && !*derived {
            review.mismatched = true;
            review.notes.push(format!(
                "plan_mismatch: client asked {field}=true, server derived false"
            ));
        } else if !asked && *derived {
            // The client declined something it could have had. Its answer
            // stands; a named override, if one fired, has already said why.
            *derived = false;
        }
    }
    // Whatever the clamps and the overrides settled, the conversion follows
    // the preservation. A `compatible_hdr_base` retry that declined Dolby
    // Vision, or a client that never asked for it, must not be handed a
    // converted stream by a flag nobody looked at.
    review.convert_dolby_vision &= review.preserve_dolby_vision;
    // A dual-layer source preserved without a conversion is a plan the
    // derivation only makes for a client that enumerated the profile; say so
    // explicitly, so the copy downstream can tell it from a stale echo.
    review.dual_layer_as_copied = review.preserve_dolby_vision
        && !review.convert_dolby_vision
        && plurx_core::playback::dolby_vision_is_dual_layer(file)
        && profile.decodes_dolby_vision_as_copied(file);
    if review.mismatched && count_create_metrics {
        plan_derivation::count_mismatched();
    }
    review
}

/// Who the create was, for the three log lines the arms below emit.
///
/// A struct rather than three parameters because none of them changes what is
/// derived — they only say whose create it was — and a signature that mixes
/// the two invites a future reader to derive something from `user_id`.
pub(crate) struct ReviewContext<'a> {
    pub file_id: i64,
    pub user_id: i64,
    pub client_build: &'a str,
}

/// Which derivation a create with a source row gets, and the counter that
/// says so.
///
/// This is a function rather than a `match` inside `create` because the arm
/// *is* the behaviour. `legacy_trusted_review` has been correct since #842 and
/// is well covered; what shipped broken before #842, and what a future edit
/// can silently restore, is the arm returning `None` for a build that sends no
/// caps document — after which `apply_plan_review` never runs and
/// `SessionKind::Copy` keeps the `convert_dolby_vision: false` it was built
/// with, which is a raw Profile 7 stream no consumer decoder takes. A test
/// that hands `resolve_plan` a review it built itself cannot see that; a test
/// on this function can, and does
/// (`a_create_that_sends_no_caps_document_still_gets_a_review`).
///
/// `create` keeps the fourth case — no source row — because it is the one that
/// must not ask the node what it can render on the way to a 404.
///
/// The node's render caps are therefore resolved once, by the caller, for
/// every create that has a file. That is one extra cheap read on the
/// unusable-caps path, which is a straggler population on its way to zero, and
/// it buys a derivation that takes no `AppState`.
#[allow(clippy::too_many_arguments)] // one create's worth of inputs
pub(super) fn plan_review_for(
    caps: Option<&plurx_core::playback::DeviceCaps>,
    overrides: Option<&CreateOverrides>,
    file: &MediaFile,
    node: &plurx_core::playback::RenderCaps,
    asked_preserve_dolby_vision: bool,
    asked_hdr10: bool,
    now_ms: i64,
    log: &ReviewContext<'_>,
) -> Option<PlanReview> {
    match caps {
        Some(caps) if caps.v == plurx_core::playback::DeviceCaps::VERSION && !caps.is_empty() => {
            let review = review_client_plan(
                caps,
                overrides,
                file,
                node,
                asked_preserve_dolby_vision,
                asked_hdr10,
                now_ms,
            );
            if review.mismatched {
                tracing::warn!(
                    target: "plurxd::http::hls",
                    file_id = log.file_id,
                    user_id = log.user_id,
                    client_build = %log.client_build,
                    asked_preserve_dolby_vision,
                    derived_preserve_dolby_vision = review.preserve_dolby_vision,
                    asked_hdr10,
                    derived_hdr10 = review.hdr10,
                    "plan_mismatch: the create body claims more than its own caps support; \
                     proceeding with the server's plan"
                );
            }
            Some(review)
        }
        // A document this server cannot read is worth exactly as much as no
        // document: its fields may not mean what v2's mean. It falls back to
        // the trust path rather than being refused, because a create is not
        // the place to fail a client over metadata — but it is counted
        // separately, because it is not the same population as a build that
        // predates caps v2 and it must not pollute the number that says the
        // migration is finished.
        //
        // "The trust path" is `legacy_trusted_review`, not the absence of a
        // review — and getting that wrong left this arm as the only create
        // path that could still build the delivery this milestone exists to
        // stop. `None` skips `apply_plan_review` entirely: the session keeps
        // the `convert_dolby_vision: false` `into_request` built it with *and*
        // the client's echoed `preserve_dolby_vision`, unclamped. For a
        // dual-layer source that is raw Profile 7 on the wire, reachable from
        // any client that posts a document this build cannot read beside
        // `preserve_dolby_vision: true` — a v1 body, an empty one, or every
        // client in the fleet at once on the day `DeviceCaps::VERSION` moves
        // to 3.
        //
        // The earlier reasoning for `None` was that an unreadable document
        // "may well have enumerated Profile 7", so deriving a conversion for
        // it overrides an answer its own document might have given. That reads
        // the risk backwards. A document that cannot be parsed enumerated
        // nothing *this server can act on*, which is the same position a build
        // sending no document at all is in; and the two outcomes are not
        // symmetric. Guessing "convert" costs a client that really did declare
        // 7 its enhancement layer, and it still plays. Guessing "preserve"
        // hands dual-layer to everyone else, and that does not.
        Some(caps) => {
            plan_derivation::count_unusable_caps();
            tracing::warn!(
                target: "plurxd::http::hls",
                file_id = log.file_id,
                client_build = %log.client_build,
                caps_version = caps.v,
                caps_empty = caps.is_empty(),
                "create could not read the caps document; trusting the client's echo"
            );
            Some(legacy_trusted_review(
                file,
                node,
                asked_preserve_dolby_vision,
                asked_hdr10,
            ))
        }
        None => {
            plan_derivation::count_legacy_trusted();
            tracing::warn!(
                target: "plurxd::http::hls",
                file_id = log.file_id,
                client_build = %log.client_build,
                "create trusted the client's plan echo: this build sends no caps document"
            );
            // Trusting the echo is right for everything the client can
            // actually state. It is wrong for the conversion, which no client
            // has ever been able to ask for: `CreateSession` carries no such
            // field, so the echo says nothing and `SessionKind::Copy` keeps
            // the `false` it was built with. That silently downgrades a
            // *server* decision — `/decision` answers "Profile 7 converted to
            // Profile 8.1 for this device" and the session one second later
            // preserves raw Profile 7, which is the one delivery no consumer
            // decoder outside Blu-ray hardware takes. Observed in production:
            // Safari answered `stream_rejected ... browser refused the remux
            // stream`, and the fallback tonemapped the title to SDR.
            //
            // So this arm derives the one field the echo cannot carry, and
            // nothing else.
            Some(legacy_trusted_review(
                file,
                node,
                asked_preserve_dolby_vision,
                asked_hdr10,
            ))
        }
    }
}

/// How to name the build in a create log line.
///
/// The v2 document names itself (`client.kind`/`client.build`), which is the
/// whole point of it carrying a `client` block at all. A body without one
/// leaves the User-Agent, truncated: these lines are for counting builds, not
/// for fingerprinting devices, and an unbounded header does not belong in a
/// log a support request gets pasted into.
pub(super) fn client_build_label(
    caps: Option<&plurx_core::playback::DeviceCaps>,
    headers: &HeaderMap,
) -> String {
    if let Some(client) = caps.and_then(|caps| caps.client.as_ref()) {
        let named = match (bound(&client.kind), bound(&client.build)) {
            (None, None) => None,
            (None, Some(build)) => Some(build),
            (Some(kind), None) => Some(kind),
            (Some(kind), Some(build)) => Some(format!("{kind}/{build}")),
        };
        if let Some(named) = named {
            return named;
        }
    }
    headers
        .get(header::USER_AGENT)
        .and_then(|value| value.to_str().ok())
        .and_then(bound)
        .unwrap_or_else(|| "unknown".to_owned())
}

/// A log-safe rendering of one caller-supplied identity string.
///
/// Control characters go first, then the length. The order matters: a body
/// field is as attacker-controlled as a header, and a newline inside it is
/// how one log line becomes two forged ones. `None` for anything that had no
/// printable content to begin with, so the caller can fall through to its
/// next source rather than logging an empty name.
fn bound(value: &str) -> Option<String> {
    let cleaned: String = value.chars().filter(|c| !c.is_control()).take(48).collect();
    let cleaned = cleaned.trim();
    (!cleaned.is_empty()).then(|| cleaned.to_owned())
}

pub(super) const HDR_SUBTITLE_BURN_REFUSAL: &str =
    "That subtitle requires an SDR burn-in. HDR playback was kept unchanged.";

/// Would building this session with its requested burn cost the viewer the
/// dynamic range they would otherwise be getting?
///
/// This asks [`plurx_core::playback::burn_would_discard_hdr`] — the one guard
/// — about the grade this exact request resolves to **with no burn**, which
/// is the only grade the question has an honest answer against.
///
/// It replaces a predicate that keyed on the *source* `hdr` column and
/// demanded a `subtitle_burn_sdr` acknowledgement from the client. That
/// failed closed on sessions which were already being tone-mapped: a display
/// sending `hdr=0` gets an SDR transcode, drawing a forced PGS track into it
/// takes nothing away, and the server refused it anyway because the *file*
/// was HDR. The web client never sent the acknowledgement at all and Apple
/// computed it from the wrong range, so in practice the only way past the
/// guard was to not be an HDR title.
///
/// The grade comes from [`crate::transcode::TranscodeManager::grade_preview`]
/// rather than `Decision::transcode_grade`: that field ignores encoder proof
/// and can say HDR10 where `start` will deliver SDR, which would judge the
/// request by a different function than the one that delivers it.
pub(super) async fn burn_would_discard_this_session_hdr(
    state: &AppState,
    source: Option<&MediaFile>,
    request: &crate::transcode::SessionRequest,
    hdr10_requested: bool,
    height: i64,
) -> bool {
    let Some(file) = source else {
        // No source row: this request is on its way to a 404, and there is
        // nothing honest to say about a file we cannot see.
        return false;
    };
    let Some(index) = request.subtitle_burn.filter(|index| *index >= 0) else {
        return false;
    };
    let base_grade = state
        .transcode
        .grade_preview(file, hdr10_requested, height, None)
        .await;
    let (method, preserve, _) = session_delivery_shape(&request.kind);
    let base_range =
        plurx_core::playback::delivered_dynamic_range(file, method, preserve, base_grade);
    if !plurx_core::playback::burn_would_discard_hdr(base_range, true) {
        return false;
    }
    // Asked only on the way to a refusal: a track the store holds as a real
    // track with no cues has nothing to burn, so the session keeps its range
    // and starts without an overlay. The lookup order is the store's own —
    // the switch, the MPEG-TS rule, the manifest on the cache disk, and only
    // then the source's `fstat`.
    !crate::subtitle_source::stored_as_empty(
        &state.subtitle_source_access(),
        file,
        index,
        crate::subtitle_source::Live::Path(&file.path),
    )
    .await
}

/// The grade an ordinary start delivers, by the same rule its Start reports
/// as `delivered_dynamic_range`: HDR10 only when that is what it sends.
pub(super) fn ordinary_delivered_grade(
    source: Option<&MediaFile>,
    request: &crate::transcode::SessionRequest,
) -> plurx_core::transcode::OutputGrade {
    use plurx_core::transcode::OutputGrade;
    let requested = if request.hdr10 {
        OutputGrade::Hdr10
    } else {
        OutputGrade::Sdr
    };
    if session_delivered_dynamic_range(source, &request.kind, requested) == Some("hdr10") {
        OutputGrade::Hdr10
    } else {
        OutputGrade::Sdr
    }
}

/// The height of the rendition an ordinary start runs. A copy runs the
/// source raster, whatever fallback rung planning resolved for it; a
/// transcode runs its rung.
pub(super) fn ordinary_rendition_height(
    source: Option<&MediaFile>,
    request: &crate::transcode::SessionRequest,
) -> Option<u32> {
    let height = match request.kind {
        crate::transcode::SessionKind::Copy { .. } => source?.height?,
        crate::transcode::SessionKind::Transcode { height } => height,
    };
    u32::try_from(height).ok().filter(|height| *height > 0)
}

/// The dynamic range this session puts on the wire, read off the session it
/// actually built rather than the decision that suggested it — a burn or a
/// forced rung produces a transcode `/decision` never promised, and the
/// badge has to follow the session (MEDIA-BADGES-PLAN §3.2).
///
/// `None` only when the source row could not be loaded; there is nothing
/// honest to say about a file we cannot see.
pub(super) fn session_delivered_dynamic_range(
    source: Option<&MediaFile>,
    kind: &crate::transcode::SessionKind,
    grade: plurx_core::transcode::OutputGrade,
) -> Option<&'static str> {
    let file = source?;
    let (method, preserve, _) = session_delivery_shape(kind);
    Some(plurx_core::playback::delivered_dynamic_range(
        file, method, preserve, grade,
    ))
}

/// The Dolby Vision profile this session's bytes carry, read off the session
/// it actually built — same rule, same reason, as the range beside it.
pub(super) fn session_delivered_dolby_vision_profile(
    source: Option<&MediaFile>,
    kind: &crate::transcode::SessionKind,
) -> Option<u8> {
    let file = source?;
    let (method, preserve, convert) = session_delivery_shape(kind);
    plurx_core::playback::delivered_dolby_vision_profile(file, method, preserve, convert)
}

/// The prepared processing result may author P81 while still physically
/// re-encoding a PQ base. Only the owner-projected marker overrides the ordinary
/// route; requests, source tags and saved processing preferences do not.
pub(super) fn session_delivered_processing_shape(
    source: Option<&MediaFile>,
    kind: &crate::transcode::SessionKind,
    grade: plurx_core::transcode::OutputGrade,
    processed_dv_profile: Option<u8>,
) -> (Option<&'static str>, Option<u8>) {
    // The completed processing plan, not source tags or a request flag,
    // authors the reconstructed Profile 8.1 output.
    if processed_dv_profile == Some(8) && grade == plurx_core::transcode::OutputGrade::Hdr10 {
        return (Some("dolby_vision"), Some(8));
    }
    (
        session_delivered_dynamic_range(source, kind, grade),
        session_delivered_dolby_vision_profile(source, kind),
    )
}

/// Read the enhancement sidecar only for the exact authenticated staged
/// response. Ordinary StartResponse replay deliberately discards it.
pub(crate) fn deferred_fel_stage_enhancement(
    response_json: &str,
) -> Option<plurx_core::playback::enhancement::PlaybackEnhancement> {
    #[derive(Deserialize)]
    struct Enhancement {
        deferred_fel_stage: bool,
        enhancement: plurx_core::playback::enhancement::PlaybackEnhancement,
    }
    serde_json::from_str::<Enhancement>(response_json)
        .ok()
        .filter(|response| response.deferred_fel_stage)
        .map(|response| response.enhancement)
}

/// The FEL / RPU / DYN indicator for what this session actually delivers.
///
/// The route comes from the selected processing plan (`processed_fel`), not
/// from whether a window report has arrived yet: a late report must not leave
/// an HDR10-E play described as the plain base. The FEL/RPU badges of a
/// processed HDR10 delivery still wait for a current report on the client
/// (`requires_effective_processing`).
#[expect(
    clippy::too_many_arguments,
    reason = "each is an independent fact of the session being described"
)]
#[cfg(test)]
pub(crate) fn session_enhancement(
    source: Option<&MediaFile>,
    kind: &crate::transcode::SessionKind,
    grade: plurx_core::transcode::OutputGrade,
    processed_dv_profile: Option<u8>,
    processed_fel: Option<bool>,
    effective: Option<&plurx_core::transcode::dv_processing::DvEffectiveProcessingReport>,
    snapshot: Option<&plurx_core::store::PlaybackPlanningSnapshot>,
    decline: Option<&str>,
) -> Option<plurx_core::playback::enhancement::PlaybackEnhancement> {
    session_enhancement_with_title(
        source,
        kind,
        grade,
        processed_dv_profile,
        processed_fel,
        effective,
        snapshot,
        decline,
        None,
    )
}

/// The title scans' recorded facts — display-metadata levels for the
/// Playback info `Dolby Vision metadata` row, and whether the enhancement
/// layer is full or minimal. A read of the stored probe document; `None` for
/// a non-DV source.
pub(crate) async fn session_title_scan(
    state: &AppState,
    source: Option<&MediaFile>,
) -> Option<plurx_core::playback::enhancement::TitleScanFacts> {
    session_title_scan_in(state.store.as_ref(), source).await
}

/// [`session_title_scan`] for an owner that holds the Store but not the
/// application state, such as the adaptive staged Adopt that re-derives the
/// staged response's indicator.
pub(crate) async fn session_title_scan_in(
    store: &dyn plurx_core::store::Store,
    source: Option<&MediaFile>,
) -> Option<plurx_core::playback::enhancement::TitleScanFacts> {
    let file = source.filter(|file| file.dolby_vision.profile.is_some())?;
    let probe = store.get_file_probe_json(file.id).await.ok().flatten();
    Some(plurx_core::playback::enhancement::TitleScanFacts::from_probe(probe.as_deref()))
}

/// The Playback info `HDR10+ metadata` row for a session, from the facts the
/// session itself holds: what kind of delivery it is, its grade, and whether
/// its encoding carries the metadata (`None` when this node cannot know).
/// `display` is the client's
/// `display.hdr10plus` capability.
pub(crate) fn session_hdr10plus_rows(
    source: Option<&MediaFile>,
    kind: &crate::transcode::SessionKind,
    grade: plurx_core::transcode::OutputGrade,
    carried: Option<bool>,
    generated: Option<bool>,
    display: Option<bool>,
) -> Option<plurx_core::playback::hdr10plus_rows::Hdr10PlusRows> {
    use plurx_core::playback::hdr10plus_rows::{hdr10plus_rows, Hdr10PlusDelivery};
    use plurx_core::transcode::OutputGrade;
    let file = source?;
    let delivery = match kind {
        crate::transcode::SessionKind::Copy { .. } if generated == Some(true) => {
            Hdr10PlusDelivery::CopiedGenerated
        }
        crate::transcode::SessionKind::Copy { .. } => Hdr10PlusDelivery::Copied,
        crate::transcode::SessionKind::Transcode { .. } => match grade {
            OutputGrade::Sdr => Hdr10PlusDelivery::ToneMappedSdr,
            // A remote owner's answer does not say; no row is better than a
            // guessed one.
            _ => match (carried?, generated.unwrap_or(false)) {
                (true, true) => Hdr10PlusDelivery::ReEncodedGenerated,
                (true, false) => Hdr10PlusDelivery::ReEncodedCarried,
                (false, _) => Hdr10PlusDelivery::ReEncodedNotCarried,
            },
        },
    };
    hdr10plus_rows(
        file.hdr_format.as_deref() == Some("HDR10+"),
        delivery,
        display,
    )
}

#[expect(
    clippy::too_many_arguments,
    reason = "each is an independent fact of the session being described"
)]
pub(crate) fn session_enhancement_with_title(
    source: Option<&MediaFile>,
    kind: &crate::transcode::SessionKind,
    grade: plurx_core::transcode::OutputGrade,
    processed_dv_profile: Option<u8>,
    processed_fel: Option<bool>,
    effective: Option<&plurx_core::transcode::dv_processing::DvEffectiveProcessingReport>,
    snapshot: Option<&plurx_core::store::PlaybackPlanningSnapshot>,
    decline: Option<&str>,
    title: Option<&plurx_core::playback::enhancement::TitleScanFacts>,
) -> Option<plurx_core::playback::enhancement::PlaybackEnhancement> {
    use plurx_core::playback::enhancement::{EnhancementFacts, EnhancementRoute};
    let file = source?;
    let profile = file
        .dolby_vision
        .profile
        .and_then(|profile| u8::try_from(profile).ok());
    let (delivered, _) =
        session_delivered_processing_shape(source, kind, grade, processed_dv_profile);
    let (_, preserve, convert) = session_delivery_shape(kind);
    let route = if processed_dv_profile == Some(8) {
        // FEL is claimed only from processing truth: the current served-window
        // receipt when one is published, else the selected plan (which admits
        // a reconstructed 8.1 only for a composed FEL picture). Never from the
        // source's tags.
        EnhancementRoute::ReconstructedProfile81 {
            fel_contributed: effective
                .filter(|report| report.profile81_reconstructed())
                .map(|report| report.fel_contributed())
                .or(processed_fel)
                .unwrap_or(false),
        }
    } else {
        match delivered {
            Some("dolby_vision") if convert => EnhancementRoute::ConvertedProfile81,
            Some("dolby_vision") if preserve || !convert => EnhancementRoute::NativeDolbyVision,
            Some("hdr10") => match (effective, processed_fel) {
                (Some(report), _) => EnhancementRoute::ProcessedHdr10 {
                    fel_contributed: report.fel_contributed(),
                    display_target: report.display_target_nits(),
                    creative_trims: report.creative_trims(),
                },
                (None, Some(fel)) => EnhancementRoute::ProcessedHdr10 {
                    fel_contributed: fel,
                    display_target: None,
                    creative_trims: plurx_core::playback::enhancement::CreativeTrims::None,
                },
                (None, None) => EnhancementRoute::Hdr10Base,
            },
            Some("sdr") => match effective.filter(|report| report.sdr_processed()) {
                Some(report) => EnhancementRoute::ProcessedSdr {
                    fel_contributed: report.fel_contributed(),
                    display_target: report.display_target_nits(),
                    creative_trims: report.creative_trims(),
                },
                None => EnhancementRoute::ToneMappedSdr,
            },
            _ => EnhancementRoute::Other,
        }
    };
    let setting = |key: &str| {
        snapshot.map(|snapshot| {
            plurx_core::store::stored_switch(snapshot.settings.get(key).map(String::as_str), false)
        })
    };
    plurx_core::playback::enhancement::playback_enhancement(&EnhancementFacts {
        source_profile: profile,
        source_el_present: file.dolby_vision.el_present,
        el_kind: title.and_then(|title| title.el_kind),
        route,
        hdr_processing_enabled: setting(plurx_core::store::keys::DV_HDR_PROCESSING),
        fel_reencode_enabled: setting(plurx_core::store::keys::DV_FEL_REENCODE),
        decline_reason: decline,
        levels: title.and_then(|title| title.levels.as_ref()),
    })
}

/// What a session kind means to the two badge helpers.
///
/// One reading for both, so the range and the profile can never disagree
/// about the same delivery — a session badged `dolby_vision` with no profile,
/// or a profile on a stream whose range says HDR10, is a worse answer than
/// either field alone.
pub(super) fn session_delivery_shape(
    kind: &crate::transcode::SessionKind,
) -> (PlaybackMethod, bool, bool) {
    use crate::transcode::SessionKind;
    match kind {
        SessionKind::Copy {
            preserve_dolby_vision,
            convert_dolby_vision,
            ..
        } => (
            PlaybackMethod::Remux,
            *preserve_dolby_vision,
            *convert_dolby_vision,
        ),
        SessionKind::Transcode { .. } => (PlaybackMethod::Transcode, false, false),
    }
}

/// POST /api/v1/files/:id/hls/sessions — create a stream, or recover the one
/// an identical request already created.
/// Whether a restart has been superseded by the destination the client has
/// since settled on.
///
/// One expression rather than a predicate spread through the handler, because
/// the handler is not reachable from a test: it needs a store, a transcode
/// manager and an authenticated user. Everything that decides the outcome
/// lives here, so a test on this function pins the decision rather than
/// leaving the call site free to compute the anchor differently.
///
/// `false` for every absence. No `control_sequence` means a client that does
/// not send one, which is every client before the field existed and every
/// first play since — absent means *do the work*. No settled target means no
/// session, a retired actor, or a client that has not exchanged yet, and in
/// all three there is nothing to order against.
pub(super) fn restart_is_superseded(
    settled: Option<crate::playback_control::SettledTarget>,
    control_sequence: Option<u64>,
    start_seconds: f64,
) -> bool {
    let (Some(settled), Some(control_sequence)) = (settled, control_sequence) else {
        return false;
    };
    // A non-finite start is not a destination. Treating it as the head is the
    // conservative reading: it can only make this look *less* superseded, so a
    // malformed body cannot cancel a session the viewer still wants. The float
    // cast saturates rather than wrapping, so an absurd start clamps instead of
    // becoming a small anchor that would compare equal to a real one.
    let requested_anchor_ms = if start_seconds.is_finite() {
        (start_seconds.max(0.0) * 1_000.0) as i64
    } else {
        0
    };
    settled.supersedes(control_sequence, requested_anchor_ms)
}

/// What an admitted restart carries into its activation.
#[derive(Debug)]
pub(super) struct RestartAdmission {
    pub(super) expected_predecessor_incarnation_id: Option<String>,
    pub(super) fence_predecessor: bool,
}

/// Refuse a restart whose destination the viewer has already left, and say how
/// the activation that follows an admitted one is fenced.
///
/// Both halves live here because both are part of one claim M7's acceptance
/// makes: a storm starts work only for the settled target, and each successor
/// that does start takes the playback pointer from the exact predecessor it
/// replaces. `create` needs a store, a transcode manager and an authenticated
/// user, so neither half is reachable from a test through the handler — and a
/// predicate returning `bool` would let the acceptance assert about the
/// decision without ever seeing the refusal a client receives or the fence its
/// successor carries. This returns both.
pub(super) fn admit_restart(
    settled: Option<crate::playback_control::SettledTarget>,
    control_sequence: Option<u64>,
    start_seconds: f64,
    predecessor_incarnation_id: Option<&str>,
) -> Result<RestartAdmission, ApiError> {
    if restart_is_superseded(settled, control_sequence, start_seconds) {
        return Err(ApiError::typed(
            StatusCode::CONFLICT,
            "playback_target_superseded",
            "a later seek replaced this destination, so no session was started for it",
        ));
    }
    Ok(RestartAdmission {
        expected_predecessor_incarnation_id: predecessor_incarnation_id.map(str::to_owned),
        // Every activation is a predecessor CAS, an ordinary start included:
        // `Some` requires the playback pointer to name that exact incarnation
        // and `None` requires it to be absent, so a storm's losing restart can
        // never take the pointer from the successor that already has it.
        fence_predecessor: true,
    })
}

/// The height a request resolves to, which is not always the one asked for.
///
/// Three arms and three different promises, which is why this is one function
/// rather than three lines at a call site. Splitting it is how one of them
/// gets lost:
///
/// * **Auto is never snapped.** The server's own choice already lands where it
///   means to, and snapping would re-decide policy — a 900p source
///   deliberately transcodes at 900, with no scaler in the chain at all. This
///   is also the only arm that reads the network prior or the HDR10 ask.
/// * **The source's own height is a promise**, not a request: it is the
///   Original/forced-burn path the player reads as `sessionHeight`, and it is
///   never snapped and never downgraded.
/// * **An explicit rung from a menu snaps onto the ladder**, so a stray number
///   lands where the encoder has rungs — while an above-ladder height passes
///   through as what it is.
///
/// The clamp bounds the result and nothing else. It never binds downward,
/// because the snap has already put a below-ladder ask on the lowest rung; it
/// is the only thing bounding an above-ladder one.
///
/// Shared by `resolve_plan` and by M6's candidate, because it is the one part
/// of resolving a recipe that needs the store, the ladder ceiling and the
/// network prior — see
/// [M6-CALLER-HANDOFF.md](../../../../docs/playback-control/M6-CALLER-HANDOFF.md) §3.3 on why
/// the rest of `resolve_plan` is not what a candidate wants.
///
/// `hwaccel` is the [`plurx_core::store::keys::HWACCEL`] preference when the
/// caller already holds it — a create's own planning snapshot, read in the
/// same task with nothing in between — and `None` to read it here.
pub(crate) async fn resolve_height(
    state: &AppState,
    source: Option<&MediaFile>,
    network_prior: Option<&plurx_core::domain::NetworkPrior>,
    hdr10_requested: bool,
    asked: Option<i64>,
    hwaccel: Option<&str>,
) -> i64 {
    let source_height = source.and_then(|f| f.height);
    match asked {
        None => match hwaccel {
            Some(prefer) => {
                state
                    .transcode
                    .auto_height_for_preference(source, network_prior, hdr10_requested, prefer)
                    .await
            }
            None => {
                state
                    .transcode
                    .auto_height_for_request(source, network_prior, hdr10_requested)
                    .await
            }
        },
        Some(h) if Some(h) == source_height => h,
        Some(h) => crate::transcode::snap_height(h),
    }
    .clamp(crate::transcode::MIN_HEIGHT, crate::transcode::MAX_HEIGHT)
}

/// One resolved plan: the recipe a create body would produce right now.
///
/// M6's preparation decision has to ask *"if this client's selection were
/// honoured, what would we deliver?"* without creating anything, and that is
/// the same question `create` answers on its way to admission. Answered once,
/// here, rather than twice in two places that agree today —
/// [M6-CALLER-HANDOFF.md](../../../../docs/playback-control/M6-CALLER-HANDOFF.md) §3.2. **Do
/// not grow a second resolver.** The drift would be invisible, because both
/// sides would look correct in isolation.
pub(crate) struct ResolvedPlan {
    pub(crate) selected_candidate: Option<plurx_core::playback::candidate::QualityCandidate>,
    /// Canonical request-local evidence. Never reconstruct it from control caps.
    pub quality_catalog: Option<crate::media_pool::QualityCatalogResult>,
    pub request: crate::transcode::SessionRequest,
    /// Actual Auto policy after geometry/copy normalization, not wire intent.
    pub candidate_auto_policy: bool,
    pub candidate_route: Option<plurx_core::playback::candidate::CandidateRoute>,
    pub candidate_cost_proof: Option<crate::vodserve::retained::MeasuredCandidateCostProof>,
    /// The height this plan resolved to, which is not always the one asked
    /// for.
    pub height: i64,
    /// The client's intent **as sent**, fingerprinted before the plan review
    /// is applied.
    ///
    /// Taken inside this function rather than by the caller, because the order
    /// is the contract: a transport retry that lands on a node running a
    /// different binary — or after a rescan changed the file's HDR facts —
    /// must fingerprint identically and get its own session back rather than a
    /// 409. A caller taking it afterwards would take a different fingerprint
    /// and have no way to notice.
    pub intent_fingerprint: String,
    pub plan_notes: Vec<String>,
    /// The client asked for a native text track rather than a burn, and which
    /// one. Resolved here because it is validated here — an index that names
    /// no track, or one that needs burning in, is refused before a recipe
    /// exists.
    pub native_subtitles: bool,
    pub native_subtitle: Option<i64>,
}

pub(crate) struct PlanInputs<'a> {
    pub snapshot: Option<&'a plurx_core::store::PlaybackPlanningSnapshot>,
    pub state: &'a AppState,
    pub user_id: i64,
    pub file_id: i64,
    pub source: Option<&'a MediaFile>,
    pub network_prior: Option<&'a plurx_core::domain::NetworkPrior>,
    pub network_identity: Option<&'a crate::telemetry::NetworkIdentity>,
    pub incumbent_receipt: Option<&'a str>,
}

/// Resolve a create body into the recipe it would produce.
///
/// `review` is a parameter rather than derived here, on purpose: deriving it
/// counts `plan_derivation` metrics, and those measure *what create did with
/// the plan it was handed*. A second caller counting them would stop the
/// number that says the caps-v2 migration is finished from meaning that.
///
/// Everything derivable *from* the review is derived here rather than passed
/// alongside it. `hdr10_requested` was a parameter for one revision, and that
/// was the drift seam this whole extraction exists to close: a second caller
/// passing the body's own `hdr10` where the review had said `false` would
/// resolve an Auto height against a ceiling `create` would never have used,
/// and nothing — not the type system, not a test — would notice.
///
/// This deliberately does **not** answer the delivered dynamic range. That
/// grade comes from the pipeline the session gets at start, so a recipe that
/// will never be built has none — which is why M6 reads the grade axis off the
/// request instead, as `GradeIntent`. See §3.2.1 of the caller handoff for the
/// claim that was withdrawn here.
#[cfg(test)]
pub(crate) async fn resolve_plan(
    inputs: PlanInputs<'_>,
    review: Option<PlanReview>,
    body: CreateSession,
) -> Result<ResolvedPlan, ApiError> {
    resolve_plan_with_scope(
        inputs,
        review,
        body,
        PlanScope {
            exact_fel_create: cfg!(target_os = "linux"),
            ..PlanScope::default()
        },
    )
    .await
}

/// Preserve ordinary initial Auto's local incomplete-sweep fallback. A bounded
/// bootstrap only narrows eligible outputs; it never authorizes a foreign or
/// explicitly named partial route.
pub(super) fn preparation_catalog_workers(
    workers: &[crate::media_pool::WorkerQualityCandidate],
    local_node: &str,
    initial_auto: bool,
    bootstrap_ceiling: Option<i64>,
) -> Vec<crate::media_pool::WorkerQualityCandidate> {
    let fits = |entry: &&crate::media_pool::WorkerQualityCandidate| {
        bootstrap_ceiling.is_none_or(|ceiling| {
            entry.candidate.identity_matches()
                && entry.candidate.decoder_compatible
                && entry.candidate.width > 0
                && entry.candidate.height > 0
                && i64::from(entry.candidate.height) <= ceiling
                && i64::from(entry.candidate.target_height) <= ceiling
        })
    };
    let fitting_workers = workers.iter().filter(fits).cloned().collect::<Vec<_>>();
    eligible_quality_workers(&fitting_workers, initial_auto, local_node)
}

#[derive(Default)]
pub(super) struct PlanScope<'a> {
    continuous: Option<&'a ContinuousFamilyStart>,
    auto_bootstrap_ceiling: Option<i64>,
    /// Whether a processed Dolby Vision candidate may be selected. Only a
    /// prepared successor of a processed predecessor may: its root is the
    /// predecessor's own. A create resolves the ordinary plan and leaves
    /// processing to the upgrade after its first frame (plan ruling 3).
    processed_selectable: bool,
    exact_fel_create: bool,
    /// The source position the service resolved for this create, applied
    /// after the intent fingerprint is taken. A Library channel recomputes
    /// where its programme is now on every post; folding that into the
    /// fingerprint would make a retry of the same `request_id` a different
    /// intent seconds later, and the retry would be refused instead of
    /// joining the start already under way.
    authoritative_start_seconds: Option<f64>,
    // The passive compatibility facade offers its own fixed media contract
    // and applies the client's finite bitrate ceiling to that native recipe.
    passive_compatibility: bool,
    stored_catalogue_only: bool,
}

/// Internal preparation policy, never a create-body override. Ordinary creates
/// retain their own selection and named-route admission rules.
///
/// `processed_predecessor` says whether the session being replaced is itself
/// processed. Only then can a processed candidate be primed: its successor
/// reuses that predecessor's verified root. For an ordinary predecessor no
/// processed graph exists to prime from (the upgrade's own trial is the only
/// thing that makes one), so a viewer who picks the processed rung there gets
/// the ordinary rung it enhances, exactly as a create does, and the upgrade
/// follows that successor's first presented frame. Selecting it anyway would
/// stage a successor whose prime must fail, and spend the viewer's one reopen
/// on it (review 3 S2).
pub(super) async fn resolve_plan_for_preparation(
    inputs: PlanInputs<'_>,
    review: Option<PlanReview>,
    body: CreateSession,
    auto_bootstrap_ceiling: Option<i64>,
    processed_predecessor: bool,
) -> Result<ResolvedPlan, ApiError> {
    resolve_plan_with_scope(
        inputs,
        review,
        body,
        PlanScope {
            continuous: None,
            auto_bootstrap_ceiling,
            processed_selectable: processed_predecessor,
            ..PlanScope::default()
        },
    )
    .await
}

pub(super) async fn resolve_plan_with_scope(
    inputs: PlanInputs<'_>,
    review: Option<PlanReview>,
    body: CreateSession,
    scope: PlanScope<'_>,
) -> Result<ResolvedPlan, ApiError> {
    let PlanInputs {
        snapshot,
        state,
        user_id,
        file_id,
        source,
        network_prior,
        network_identity,
        incumbent_receipt,
    } = inputs;
    resolve_plan_for_principal_with_local_evidence(
        FilePlanInputs {
            snapshot,
            state,
            file_id,
            source,
            network_prior,
        },
        &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id },
        review,
        body,
        scope,
        network_identity,
        incumbent_receipt,
    )
    .await
}

/// File planning has no implicit local-user identity. The normalized intent
/// fingerprint belongs to the actual principal that will own the session.
pub(crate) struct FilePlanInputs<'a> {
    pub snapshot: Option<&'a plurx_core::store::PlaybackPlanningSnapshot>,
    pub state: &'a AppState,
    pub file_id: i64,
    pub source: Option<&'a MediaFile>,
    pub network_prior: Option<&'a plurx_core::domain::NetworkPrior>,
}

pub(crate) async fn resolve_plan_for_principal(
    inputs: FilePlanInputs<'_>,
    principal: &plurx_core::playback_principal::PlaybackPrincipal,
    review: Option<PlanReview>,
    body: CreateSession,
) -> Result<ResolvedPlan, ApiError> {
    resolve_plan_for_principal_with_local_evidence(
        inputs,
        principal,
        review,
        body,
        PlanScope::default(),
        None,
        None,
    )
    .await
}

async fn resolve_plan_for_principal_with_local_evidence(
    inputs: FilePlanInputs<'_>,
    principal: &plurx_core::playback_principal::PlaybackPrincipal,
    review: Option<PlanReview>,
    mut body: CreateSession,
    scope: PlanScope<'_>,
    network_identity: Option<&crate::telemetry::NetworkIdentity>,
    incumbent_receipt: Option<&str>,
) -> Result<ResolvedPlan, ApiError> {
    let requested_audio = body.audio;
    let muxed_audio_intent = body.muxed_audio_intent();
    let PlanScope {
        continuous,
        auto_bootstrap_ceiling,
        processed_selectable,
        exact_fel_create,
        authoritative_start_seconds,
        passive_compatibility,
        stored_catalogue_only,
    } = scope;
    // A detail preview owns no incumbent. In particular, a replayed link
    // receipt must not take this stored-only plan into measured qualification.
    let incumbent_receipt = incumbent_receipt.filter(|_| !stored_catalogue_only);
    if auto_bootstrap_ceiling.is_some_and(|ceiling| ceiling <= 0)
        || (auto_bootstrap_ceiling.is_some()
            && (body.quality_auto != Some(true)
                || body.height.is_some()
                || body.intent.is_some()
                || continuous.is_some()))
    {
        return Err(ApiError::BadRequest("invalid Auto bootstrap policy".into()));
    }
    if !principal.valid_admission_shape()
        || matches!(
            principal,
            plurx_core::playback_principal::PlaybackPrincipal::Sharing { .. }
        ) && (inputs.network_prior.is_some()
            || network_identity.is_some()
            || incumbent_receipt.is_some()
            || continuous.is_some())
    {
        return Err(ApiError::BadRequest("invalid planning principal".into()));
    }
    let FilePlanInputs {
        snapshot,
        state,
        file_id,
        source,
        network_prior,
    } = inputs;
    let hdr10_requested = review
        .as_ref()
        .map(|review| review.hdr10)
        .unwrap_or(body.hdr10 == Some(true));
    let hwaccel = snapshot.map(crate::transcode::planning_hwaccel_preference);
    let mut height = resolve_height(
        state,
        source,
        network_prior,
        hdr10_requested,
        body.height,
        hwaccel,
    )
    .await;
    let mut selected_exact_fel = false;
    let mut candidate_context = None;
    let mut continuous_media = None;
    let mut candidate_route = None;
    let mut selected_candidate = None;
    let mut retained_catalog = None;
    let mut candidate_copy = false;
    // Freeze provenance before even the geometry fallback can change body.copy.
    let original_copy_scope = body.reviewed_copy_scope(review.as_ref());
    if body.copy == Some(true) {
        if let (Some(source), Some(caps)) = (
            source,
            body.caps.as_ref().filter(|caps| {
                caps.video
                    .iter()
                    .any(|entry| entry.max_width.is_some() || entry.max_frame_rate.is_some())
            }),
        ) {
            let facts = if let Some(snapshot) = snapshot {
                crate::transcode::TranscodeManager::quality_facts_from_snapshot(snapshot)
            } else {
                state.transcode.quality_source_facts(source).await
            };
            if let Some(facts) = facts {
                if let (Some(width), Some(height)) = (facts.width(), facts.height()) {
                    let rate = facts
                        .frame_rate()
                        .value()
                        .map(|rate| (rate.numerator(), rate.denominator()));
                    let fits = caps
                        .video
                        .iter()
                        .filter(|entry| source.video_codec.as_deref() == Some(entry.codec.as_str()))
                        .any(|entry| {
                            caps.video_geometry_admission(entry, width, height, rate) != Some(false)
                                && (entry.max_frame_rate.is_none() || rate.is_some())
                        });
                    if !fits {
                        if body.quality_auto == Some(true) {
                            body.copy = Some(false);
                        } else {
                            return Err(ApiError::Conflict(
                                "original_decoder_geometry_or_cadence_unavailable".to_owned(),
                            ));
                        }
                    }
                }
            }
        }
    }

    if let (Some(source), Some(caps)) = (source, body.caps.as_ref()) {
        let prefer_hevc = continuous.is_none()
            && state.transcode.macos_hevc_output_enabled()
            && explicit_hls_hevc_claim(caps);
        let intent_candidate =
            body.intent
                .as_ref()
                .and_then(|intent| match intent.selection.quality {
                    plurx_core::playback::DesiredQuality::Auto { candidate_id, .. } => candidate_id,
                    _ => None,
                });
        if continuous.is_some_and(|family| {
            intent_candidate.is_some_and(|id| id != family.primary_candidate_id)
        }) {
            return Err(ApiError::Conflict(
                "continuous_primary_differs_from_viewer_intent".into(),
            ));
        }
        let requested = continuous
            .map(|family| family.primary_candidate_id)
            .or(intent_candidate);
        let constrained_manual_height = body.height.filter(|_| {
            continuous.is_none()
                && body.copy != Some(true)
                && body.quality_auto != Some(true)
                && caps.reports_constrained_avc()
        });
        if !passive_compatibility
            && (auto_bootstrap_ceiling.is_some()
                || requested.is_some()
                || constrained_manual_height.is_some()
                || body.height == Some(1440)
                || (body.quality_auto == Some(true) && body.copy != Some(true)))
        {
            if requested.is_none() && body.candidate_auto_policy() {
                // The fallback belongs to the actual negotiated catalog, not
                // to legacy starvation heights or an unattributed rate EWMA.
                height = resolve_height(
                    state,
                    Some(source),
                    super::super::stream::prior_for_candidate_policy(network_prior, true),
                    hdr10_requested,
                    body.height,
                    hwaccel,
                )
                .await;
            }
            body.audio = if let Some(snapshot) = snapshot {
                crate::transcode::TranscodeManager::candidate_audio_from_snapshot(
                    snapshot, body.audio,
                )
            } else {
                state
                    .transcode
                    .candidate_audio_index(source, body.audio)
                    .await
            };
            let catalog_request = body.selection_catalog_request(source, caps, original_copy_scope);
            let catalogue_result = if stored_catalogue_only {
                state
                    .media_pool
                    .stored_quality_catalog(state, &catalog_request)
                    .await
            } else {
                state
                    .media_pool
                    .quality_catalog(state, catalog_request.clone())
                    .await
            };
            tracing::info!(target: "plurxd::http::hls", file_id, purpose = "selection", complete = catalogue_result.complete,
                causes = ?catalogue_result.causes, "create catalog accounting");
            if let Some(crate::media_pool::CatalogCause::RequestInvalid(error)) =
                catalogue_result.causes.first()
            {
                return Err(ApiError::typed_detail(
                    StatusCode::BAD_REQUEST,
                    "invalid_capabilities",
                    "quality catalog request is invalid",
                    serde_json::json!({"clause": error.clause, "observed": error.observed, "limit": error.limit}),
                ));
            }
            // A peer's quorum read refuted the plan this node's view answered
            // (`StaleSource`): the local catalog, built from that same plan, is
            // complete and would still pick a candidate, so the refutation
            // itself ends the attempt, before any pick. `replan_once_after_stale`
            // then closes the view and plans once from Authority (D3b review B1,
            // D3 review B1). A plan read from Authority is not ended here.
            if crate::media_pool::create_plan_refuted() {
                return Err(ApiError::typed_detail(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "quality_catalog_unavailable",
                    "quality discovery is incomplete; retry with the existing startup owner",
                    serde_json::json!({"complete": false, "causes": catalogue_result.causes}),
                ));
            }
            let authority_refused = catalogue_result.authority_refused;
            // Only an exact FEL create can cold-prepare a processed graph.
            // Other requests retain their deferred upgrade or predecessor root.
            #[cfg(target_os = "linux")]
            let exact_fel = exact_fel_create
                && state.resource_runtime.is_some()
                && authoritative_start_seconds.or(body.start).unwrap_or(0.0) == 0.0
                && snapshot.is_some_and(|snapshot| {
                    crate::transcode::TranscodeManager::processed_catalog_destination(
                        snapshot,
                        &catalog_request,
                    ) == Some(plurx_core::transcode::dv_processing::DvDestination::Profile81)
                })
                && requested.is_some_and(|id| {
                    catalogue_result.candidates.iter().any(|entry| {
                        entry.candidate.id == id
                            && entry.candidate.identity_matches()
                            && entry.candidate.processed_dv
                            && entry.candidate.decoder_compatible
                            && !entry.partial
                            && entry.binding.is_some()
                    })
                });
            #[cfg(not(target_os = "linux"))]
            let exact_fel = exact_fel_create;
            let filtered;
            let worker_catalog = if exact_fel {
                filtered = catalogue_result
                    .candidates
                    .iter()
                    .filter(|entry| Some(entry.candidate.id) == requested && !entry.partial)
                    .cloned()
                    .map(|mut entry| {
                        // This exact request uses the prepared-capability path.
                        // The original reusable row and its evidence are unchanged.
                        entry.dispatch_supported = true;
                        entry
                    })
                    .collect::<Vec<_>>();
                &filtered
            } else if processed_selectable {
                &catalogue_result.candidates
            } else {
                filtered = catalogue_result
                    .candidates
                    .iter()
                    .filter(|entry| !entry.candidate.processed_dv)
                    .cloned()
                    .collect::<Vec<_>>();
                &filtered
            };
            let requested = match requested {
                Some(id) if !processed_selectable && !exact_fel => catalogue_result
                    .candidates
                    .iter()
                    .find(|entry| entry.candidate.id == id && entry.candidate.processed_dv)
                    .map_or(Some(id), |processed| {
                        worker_catalog
                            .iter()
                            .find(|entry| {
                                entry.candidate.route == processed.candidate.route
                                    && entry.candidate.target_height
                                        == processed.candidate.target_height
                                    && entry.candidate.decoder_compatible
                            })
                            .map(|ordinary| ordinary.candidate.id)
                    }),
                requested => requested,
            };
            let initial_auto =
                requested.is_none() && body.quality_auto == Some(true) && body.height != Some(1440);
            let eligible_workers = preparation_catalog_workers(
                worker_catalog,
                &state.node_id,
                initial_auto,
                auto_bootstrap_ceiling,
            );
            let mut catalog: Vec<_> = eligible_workers
                .iter()
                .map(|entry| entry.candidate.clone())
                .collect();
            // Unpinned selection must choose a route this request can execute.
            // Copy may become Encode, but a Transcode carrier cannot acquire
            // Copy flags by selecting a Remux row. Explicit identities retain
            // their existing compatibility refusal below.
            if requested.is_none() && body.copy != Some(true) {
                catalog.retain(|candidate| {
                    candidate.route == plurx_core::playback::candidate::CandidateRoute::Encode
                });
            }
            if body.candidate_auto_policy() {
                catalog = super::candidate_recovery::auto_catalog(
                    state,
                    network_identity,
                    source,
                    &body.playback_id,
                    catalog,
                    link_receipts::advisory_deadline(),
                )
                .await;
            }
            // The catalog before the measured-Link verdict narrowed it, kept
            // only when it did: the unknown-aspect fallback below needs it.
            let mut before_link_verdict = None;
            if requested.is_none() && body.candidate_auto_policy() {
                // This create's one advisory deadline (minted on its first
                // advisory read), shared by every link-evidence read of it.
                let advisory = link_receipts::advisory_deadline();
                catalog = link_receipts::filter_catalog(
                    state,
                    network_identity,
                    source,
                    catalog,
                    advisory,
                )
                .await;
                if incumbent_receipt.is_none() {
                    // Cold start: a network whose prior holds a measured
                    // Link starvation at rung H starts below H. No prior
                    // (priors off, IPv6, cold) leaves the catalog as is.
                    let offered = catalog.len();
                    let unnarrowed = catalog.clone();
                    catalog = link_receipts::link_starved_catalog(
                        network_prior,
                        catalog,
                        crate::media_sessions::unix_ms(),
                    );
                    if catalog.len() != offered {
                        before_link_verdict = Some(unnarrowed);
                    }
                }
                if incumbent_receipt.is_some() && body.height != Some(1440) {
                    let measured = link_receipts::catalog_measured_outputs(
                        &state.node_id,
                        &catalogue_result,
                        &eligible_workers,
                        advisory,
                    );
                    if let Some(outputs) = measured.as_deref() {
                        state.transcode.note_catalog_measurements_used(outputs);
                    }
                    catalog = link_receipts::positive_catalog(
                        state,
                        network_identity,
                        source,
                        incumbent_receipt,
                        Some(&body.playback_id),
                        catalog,
                        measured.as_deref(),
                        advisory,
                    )
                    .await;
                }
            }
            if let Some(ceiling) = auto_bootstrap_ceiling {
                tracing::debug!(target: "plurxd::http::hls", context = "auto_prepare", phase = "catalog",
                    catalog_count = worker_catalog.len(), safe_count = catalog.len(),
                    partial_count = worker_catalog.iter().filter(|entry| entry.partial).count(),
                    local_count = worker_catalog.iter().filter(|entry| entry.node_id == state.node_id).count(),
                    playable_count = worker_catalog.iter().filter(|entry| entry.candidate.playable()).count(),
                    proposed_height = height.min(ceiling),
                    "Auto bootstrap eligible catalog");
            }
            let picked = if let Some(manual_height) =
                constrained_manual_height.filter(|_| requested.is_none())
            {
                exact_manual_encode_candidate(&catalog, manual_height, hdr10_requested)
            } else if requested.is_none() && body.height != Some(1440) {
                (if let Some(snapshot) = snapshot {
                    crate::transcode::TranscodeManager::quality_facts_from_snapshot(snapshot)
                        .filter(|facts| facts.normalization_transform_known())
                        .and_then(|facts| facts.displayed_aspect())
                } else {
                    state.transcode.quality_display_aspect(source).await
                })
                .and_then(|aspect| {
                    plurx_core::playback::candidate::select_quality_candidate(
                        &catalog,
                        aspect,
                        caps.display
                            .as_ref()
                            .and_then(|display| display.presentation_target),
                        None,
                    )
                })
                .or_else(|| {
                    if let Some(ceiling) = auto_bootstrap_ceiling {
                        // Cold first attachment has no production measurement.
                        // Ordinary Auto can stage an encoded route; actual
                        // admission still belongs to the preparation lifecycle.
                        auto_bootstrap_encode_fallback(&catalog, height.min(ceiling))
                    } else {
                        auto_encode_fallback(&catalog, before_link_verdict.as_deref(), height)
                    }
                })
            } else {
                catalog.iter().find(|candidate| {
                    requested.map_or(candidate.target_height == 1440, |id| candidate.id == id)
                        && candidate.decoder_compatible
                })
            };
            let picked =
                prefer_equivalent_hevc(picked, &catalog, prefer_hevc && requested.is_none());
            let candidate = picked.ok_or_else(|| {
                if !catalogue_result.complete
                    || catalogue_result
                        .causes
                        .contains(&crate::media_pool::CatalogCause::PeerProtocol)
                {
                    return ApiError::typed_detail(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "quality_catalog_unavailable",
                        "quality discovery is incomplete; retry with the existing startup owner",
                        serde_json::json!({"complete": false, "causes": catalogue_result.causes}),
                    );
                }
                let reason =
                    candidate_refusal_reason(&catalog, requested, body.height, authority_refused);
                tracing::warn!(
                    target: "plurxd::http::hls",
                    reason,
                    requested_route = if body.copy == Some(true) {
                        "copy"
                    } else {
                        "encode_or_auto"
                    },
                    requested_height = body.height.unwrap_or(0).clamp(0, 2160),
                    explicit_identity = requested.is_some(),
                    candidate_count = catalog.len().min(256),
                    "quality candidate refused at session creation"
                );
                if reason == "catalogue_authority_unavailable" {
                    ApiError::ServiceUnavailable(
                        "quality_candidate_authority_unavailable".to_owned(),
                    )
                } else {
                    ApiError::Conflict(format!("candidate_{reason}"))
                }
            })?;
            candidate_route = Some(candidate.route);
            selected_candidate = Some(candidate.clone());
            selected_exact_fel = exact_fel && candidate.processed_dv;
            candidate_copy =
                candidate.route != plurx_core::playback::candidate::CandidateRoute::Encode;
            height = i64::from(candidate.target_height);
            let mut context = crate::transcode::TranscodeManager::candidate_context(candidate);
            context.catalog_query = Some(catalog_request.clone());
            context.owner_node_id = eligible_workers
                .iter()
                .find(|entry| entry.candidate.id == candidate.id)
                .filter(|entry| entry.dispatch_supported)
                .map(|entry| entry.node_id.clone());
            if let Some(family) = continuous {
                use plurx_core::playback::candidate::CandidateRoute;
                let primary_owner = context
                    .owner_node_id
                    .as_deref()
                    .ok_or_else(|| ApiError::Conflict("continuous_primary_owner_unknown".into()))?;
                let companion = worker_catalog
                    .iter()
                    .find(|entry| {
                        entry.node_id == primary_owner
                            && entry.candidate.id == family.companion_candidate_id
                            && entry.candidate.route == CandidateRoute::Encode
                            && entry.candidate.decoder_compatible
                            && entry.candidate.normalized_geometry
                            && entry.candidate.grade == plurx_core::transcode::OutputGrade::Sdr
                            && entry.candidate.target_height != candidate.target_height
                    })
                    .ok_or_else(|| {
                        ApiError::Conflict(
                            "continuous_companion_recipe_changed_or_decoder_unavailable".into(),
                        )
                    })?;
                if candidate.route != CandidateRoute::Encode
                    || !candidate.normalized_geometry
                    || candidate.grade != plurx_core::transcode::OutputGrade::Sdr
                    || body
                        .intent
                        .as_ref()
                        .is_some_and(|intent| match intent.selection.quality {
                            plurx_core::playback::DesiredQuality::Original => true,
                            plurx_core::playback::DesiredQuality::Manual { height } => {
                                height != i64::from(candidate.target_height)
                            }
                            _ => false,
                        })
                {
                    return Err(ApiError::Conflict(
                        "continuous_primary_recipe_incompatible".into(),
                    ));
                }
                let mut companion_context =
                    crate::transcode::TranscodeManager::candidate_context(&companion.candidate);
                companion_context.owner_node_id = Some(companion.node_id.clone());
                companion_context.bind_canonical_caps(caps.clone());
                companion_context.planning_binding = companion.binding.clone();
                continuous_media = Some(Box::new(crate::transcode::ContinuousMediaRequest {
                    version: u32::from(family.version),
                    controlled: family.controlled,
                    family_generation: family.family_generation.clone(),
                    role: crate::transcode::ContinuousMediaRole::Video,
                    autonomous_companion: Some(family.companion_candidate_id),
                    companion_catalog: Some(Box::new(companion.candidate.clone())),
                    family_descriptor: None,
                    companion_context: Some(Box::new(
                        crate::transcode::ContinuousCompanionContext {
                            height: i64::from(companion.candidate.target_height),
                            candidate: companion_context,
                        },
                    )),
                }));
            }
            context.bind_canonical_caps(caps.clone());
            context.planning_binding = worker_catalog
                .iter()
                .find(|entry| {
                    entry.candidate.id == candidate.id
                        && context.owner_node_id.as_deref() == Some(entry.node_id.as_str())
                })
                .and_then(|entry| entry.binding.clone());
            context.planning_snapshot = snapshot
                .filter(|snapshot| {
                    context.planning_binding.as_ref()
                        == Some(&crate::media_pool::PlanningBinding::from_snapshot(snapshot))
                })
                .map(|snapshot| Arc::new(snapshot.clone()));
            candidate_context = Some(Box::new(context));
            retained_catalog = Some(catalogue_result);
        }
    } else if body.intent.as_ref().is_some_and(|intent| {
        matches!(
            intent.selection.quality,
            plurx_core::playback::DesiredQuality::Auto {
                candidate_id: Some(_),
                ..
            }
        )
    }) {
        return Err(ApiError::BadRequest(
            "candidate_requires_current_capabilities".to_owned(),
        ));
    }
    let native_subtitles = body.native_subtitles == Some(true);
    let native_subtitle = body.subtitle.filter(|s| *s >= 0);
    if native_subtitles {
        if let Some(index) = native_subtitle {
            let track = source
                .and_then(|f| f.subtitle_streams.get(index as usize))
                .ok_or_else(|| ApiError::BadRequest("unknown native subtitle track".into()))?;
            if !is_native_text_subtitle(&track.codec) {
                return Err(ApiError::BadRequest(
                    "the selected subtitle requires burn-in".into(),
                ));
            }
        }
    }
    let audio_claim = body
        .caps
        .as_ref()
        .map(|caps| match source {
            Some(source) => body.copy_audio_claim(source, caps, original_copy_scope),
            None => plurx_core::playback::audio::AudioClaim::from_caps(caps),
        })
        .transpose()
        .map_err(|error| ApiError::BadRequest(error.to_owned()))?
        .flatten();
    let caps_profile = body
        .caps
        .as_ref()
        .map(plurx_core::playback::DeviceProfile::from_caps_v2);
    let candidate_auto_policy = !passive_compatibility && body.candidate_auto_policy();
    // A start without an Auto candidate (Original, or a manual rung) still
    // reaches the post-first-frame processed upgrade. Its ask is what it was
    // accepted with: these capabilities and the catalog query a candidate
    // would have carried, frozen before the body is consumed.
    let accepted_processed = if candidate_context.is_none() {
        source.zip(body.caps.as_ref()).map(|(file, caps)| {
            (
                caps.clone(),
                body.selection_catalog_request(file, caps, original_copy_scope),
            )
        })
    } else {
        None
    };
    let reported_known_peak = crate::hdr10plus_copy_serving::display_peak_known(body.caps.as_ref());
    let mut request = body.into_request(file_id, height);
    request.audio_claim = audio_claim
        .clone()
        .and_then(plurx_core::playback::audio::AudioClaim::without_muxed_copy);
    request.candidate_context = candidate_context;
    request.continuous_media = continuous_media;
    if continuous.is_some() && request.continuous_media.is_none() {
        return Err(ApiError::BadRequest(
            "continuous_requires_current_source_and_capabilities".into(),
        ));
    }
    request.quality_catalog = retained_catalog
        .as_ref()
        .map(|catalog| Arc::new(catalog.clone()));
    if request
        .request_id
        .as_ref()
        .is_some_and(|value| value.is_empty() || value.len() > 128)
    {
        return Err(ApiError::BadRequest(
            "request_id must contain 1 to 128 characters".to_owned(),
        ));
    }
    let request_valid = match principal {
        plurx_core::playback_principal::PlaybackPrincipal::Sharing { .. } => {
            crate::media_sessions::source_session_request_is_valid(&request, principal)
        }
        plurx_core::playback_principal::PlaybackPrincipal::LocalUser { .. } => {
            worker_session_request_is_valid(&request)
        }
    };
    if !request_valid {
        return Err(ApiError::BadRequest(
            "media session request exceeds the supported cluster contract".to_owned(),
        ));
    }
    // The fingerprint is the client's intent as sent, which is what makes a
    // retry of the same body recover the same session no matter which binary
    // answers it. Only after it is taken does the server's reconciliation
    // apply to the request that will actually be built.
    // The public claim follows the reported peak, independent of rescans and
    // the worker recipe's eventual grade. A changed peak needs a fresh ID.
    request.hdr10plus_known_peak = reported_known_peak;
    let fingerprint = match muxed_audio_intent.as_ref() {
        Some(authority) => request.durable_intent_fingerprint_with_muxed_audio(
            principal,
            requested_audio,
            authority,
        ),
        None => request.durable_intent_fingerprint(principal),
    };
    if let Some(start_seconds) = authoritative_start_seconds {
        request.start_seconds = start_seconds.max(0.0);
    }
    request.audio_claim = audio_claim;
    let mut plan_notes = match review {
        Some(review) => apply_plan_review(&mut request, review),
        None => Vec::new(),
    };
    normalize_catalog_selection(&mut request, height, candidate_copy)?;
    reconcile_request_audio(source, &mut request);
    reconcile_claimless_copy_audio(source, caps_profile.as_ref(), &mut request);
    if selected_exact_fel {
        request.dv_processing_destination =
            Some(plurx_core::transcode::dv_processing::DvDestination::Profile81);
        request.hdr10 = true;
    }
    request.hdr10plus_known_peak = reported_known_peak
        && source.is_some_and(crate::hdr10plus_copy_serving::eligible)
        && request
            .candidate_context
            .as_ref()
            .and_then(|context| context.canonical_caps.as_ref())
            .is_none()
        && match request.kind {
            crate::transcode::SessionKind::Copy { .. } => {
                crate::hdr10plus_copy_serving::wants_generated_for(&request.kind, None)
            }
            crate::transcode::SessionKind::Transcode { .. } => {
                request.hdr10 && request.dv_processing_destination.is_none()
            }
        };
    // Described after plan review, so the grade and route are the ones this
    // start will actually run.
    if accepted_processed.is_some()
        && request.reopen_reason == Some(crate::transcode::ReopenReason::Stall)
        && request.automatic
    {
        // The manager steps this recovery down a rung after create
        // (`normalize_claimed_request`), so no ask frozen here can describe
        // the rendition it will run; an upgrade from it would restore the
        // rung that stalled. Its processing waits for the next start.
        plan_notes.push(processing_declined_note(
            "a stall recovery may step this start down a rung; its processed upgrade waits for the next start",
        ));
    } else if let Some((caps, query)) = accepted_processed {
        request.accepted_processed_ask =
            ordinary_rendition_height(source, &request).map(|target_height| {
                Box::new(crate::transcode::ProcessedUpgradeAsk::accepted(
                    caps,
                    target_height,
                    ordinary_delivered_grade(source, &request),
                    matches!(request.kind, crate::transcode::SessionKind::Copy { .. }),
                    query,
                ))
            });
    }
    if let Some(file) = source {
        let platform = match request.previous_session_id.as_deref() {
            Some(previous) => state.transcode.refit_platform_for_session(previous).await,
            None => None,
        };
        crate::dv_refit_serving::pin_for_session(
            state.store.as_ref(),
            file,
            &mut request,
            platform,
        )
        .await
        .map_err(ApiError::Internal)?;
    }
    if !passive_compatibility
        && matches!(
            principal,
            plurx_core::playback_principal::PlaybackPrincipal::LocalUser { .. }
        )
    {
        request.prepare_vod_copy_layout();
    }
    // Observational retained-output override follows the original intent hash
    // and full route/audio reconciliation. Advisory JSON cannot construct it.
    let candidate_cost_proof = if candidate_auto_policy && incumbent_receipt.is_some() {
        if let (Some(candidate), Some(network), Some(source), Some(context)) = (
            selected_candidate.as_ref(),
            network_identity,
            source,
            request.candidate_context.as_ref(),
        ) {
            // The cost read and the live link proof are advisory: they share
            // this create's one advisory deadline, and a miss leaves the
            // choice unproven.
            let advisory = link_receipts::advisory_deadline();
            let cost = tokio::time::timeout_at(
                advisory,
                state
                    .transcode
                    .measured_candidate_cost(candidate, &request, None),
            )
            .await
            .ok()
            .flatten();
            if let Some(cost) = cost {
                let link = state
                    .link_receipts
                    .current_positive_until(
                        state,
                        network,
                        source,
                        incumbent_receipt,
                        Some(&request.playback_id),
                        context.owner_node_id.as_deref(),
                        advisory,
                    )
                    .await;
                if link
                    .as_ref()
                    .and_then(link_receipts::LiveLinkProof::transfer)
                    .and_then(|transfer| transfer.usable_bps())
                    .is_some_and(|bps| u128::from(bps) * 10 >= u128::from(cost.rfc_peak_bps()) * 18)
                {
                    request
                        .candidate_context
                        .as_mut()
                        .expect("selected context")
                        .retained_output = Some(cost.artifact_facts());
                    Some(cost)
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        }
    } else {
        None
    };
    Ok(ResolvedPlan {
        selected_candidate,
        quality_catalog: retained_catalog,
        request,
        candidate_auto_policy,
        candidate_route,
        candidate_cost_proof,
        height,
        intent_fingerprint: fingerprint,
        plan_notes,
        native_subtitles,
        native_subtitle,
    })
}

/// A copy-video request is already choosing HLS, but an explicit progressive
/// sample-entry constraint still has to prove that HLS was claimed. Do this
/// before durable request admission so an incompatible plan cannot allocate a
/// session and only then discover that the client has no safe transport.
pub(super) async fn validate_hevc_copy_transport(
    state: &AppState,
    source: &MediaFile,
    caps: &plurx_core::playback::DeviceCaps,
    request: &crate::transcode::SessionRequest,
    plan: Option<&super::start_plan::StartPlan>,
) -> Result<(), ApiError> {
    if !matches!(request.kind, crate::transcode::SessionKind::Copy { .. })
        || caps.progressive_hevc_sample_entries.is_none()
    {
        return Ok(());
    }
    // The create's plan read this revision's probe with the file (D3b).
    let probe_json = match plan.and_then(|plan| plan.probe_for(source)) {
        Some(probe) => {
            crate::hevc_census::probe_json_for_copy_from(
                state.store.as_ref(),
                source,
                probe.map(str::to_owned),
            )
            .await?
        }
        None => crate::hevc_census::probe_json_for_copy(state.store.as_ref(), source).await?,
    };
    validate_hevc_copy_transport_from_probe(source, caps, request, probe_json.as_deref())
}

fn validate_hevc_copy_transport_from_probe(
    source: &MediaFile,
    caps: &plurx_core::playback::DeviceCaps,
    request: &crate::transcode::SessionRequest,
    probe_json: Option<&str>,
) -> Result<(), ApiError> {
    let crate::transcode::SessionKind::Copy {
        preserve_dolby_vision,
        ..
    } = request.kind
    else {
        return Ok(());
    };
    if caps.progressive_hevc_sample_entries.is_none() {
        return Ok(());
    }
    let promotes = plurx_core::transcode::hevc_parameter_set_promotion_required(source, probe_json);
    let Some(actual) =
        super::super::stream::progressive_hevc_output_tag(source, preserve_dolby_vision, promotes)
    else {
        return Ok(());
    };
    if !caps.transports.iter().any(|transport| transport == "hls") {
        return Err(ApiError::typed(
            StatusCode::CONFLICT,
            "unsupported_hevc_delivery",
            format!("HEVC copy-HLS output uses {actual}, but HLS was not claimed by this client"),
        ));
    }
    super::super::stream::hevc_copy_requires_hls(source, caps, preserve_dolby_vision, promotes)?;
    Ok(())
}

pub async fn create(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    AxPath(id): AxPath<i64>,
    headers: HeaderMap,
    super::super::network::RemoteAddress(remote): super::super::network::RemoteAddress,
    Json(req): Json<CreateSession>,
) -> Result<FundedStartReply, ApiError> {
    let user_id = user.id;
    let transcode = Arc::clone(&state.transcode);
    let created = create_native(user, state, id, headers, remote, req).await?;
    if created.response().vod {
        transcode.remember_resume_candidate(user_id, id, &created.response().session_id);
    }
    Ok(created)
}

pub(in crate::http) async fn create_native(
    user: plurx_core::domain::User,
    state: AppState,
    id: i64,
    headers: HeaderMap,
    remote: Option<std::net::SocketAddr>,
    req: CreateSession,
) -> Result<FundedStartReply, ApiError> {
    let (user_id, start_attempts) = (user.id, Arc::clone(&state.start_attempts));
    let created = create_with_purpose(
        user,
        state,
        id,
        headers,
        remote,
        req,
        ServiceCreatePurpose::Native,
    )
    .await;
    // A start request the server refused (C-08 M5 row 4). The method is not
    // known until the create has decided it, so a refusal with no attempt in
    // flight is `unknown`. A "not yet" code keeps the attempt open for the
    // client's retry of this same create to join.
    if let Err(error) = &created {
        start_attempts.refused(user_id, id, None, error.code(), std::time::Instant::now());
    }
    created
}

/// A refused continuous start still owns an unpublished family. Give its
/// authenticated caller the exact release capability so abandoning the bounded
/// retry sequence can retire that family without touching the predecessor.
fn continuous_handoff_pending(session_id: &str) -> ApiError {
    ApiError::typed_detail(
        StatusCode::SERVICE_UNAVAILABLE,
        "media_session_handoff_pending",
        "the predecessor handoff remains durably owned; retry this request",
        serde_json::json!({"pending_session_id": session_id}),
    )
}

pub async fn create_continuous(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    AxPath(id): AxPath<i64>,
    headers: HeaderMap,
    super::super::network::RemoteAddress(remote): super::super::network::RemoteAddress,
    Json(body): Json<CreateContinuousFamily>,
) -> Result<Json<CreateContinuousResponse>, ApiError> {
    if !body.valid() {
        return Err(ApiError::BadRequest(
            "continuous_family_start_incompatible".into(),
        ));
    }
    let purpose = ContinuousFamilyStart {
        version: body.version,
        controlled: body.controlled,
        family_generation: body.family_generation,
        primary_candidate_id: body.primary_candidate_id,
        companion_candidate_id: body.companion_candidate_id,
    };
    let (user_id, start_attempts) = (user.id, Arc::clone(&state.start_attempts));
    let created = create_with_purpose(
        user,
        state.clone(),
        id,
        headers,
        remote,
        body.start,
        ServiceCreatePurpose::Continuous(purpose),
    )
    .await;
    if let Err(error) = &created {
        start_attempts.refused(user_id, id, None, error.code(), Instant::now());
    }
    let playback = created?.into_ordinary()?;
    let route = tokio::time::timeout(
        ACTIVATION_STORE_DEADLINE,
        state.media_sessions.control_route(&playback.session_id),
    )
    .await
    .map_err(|_| ApiError::ServiceUnavailable("continuous_family_owner_timeout".into()))?
    .map_err(|error| ApiError::ServiceUnavailable(format!("reading family owner: {error}")))?
    .ok_or_else(|| ApiError::Conflict("continuous_family_owner_missing".into()))?;
    let quality = ContinuousQualityBootstrap::from_route(&route)?;
    Ok(Json(CreateContinuousResponse {
        version: 1,
        playback,
        quality,
    }))
}

/// The finite-session application service used by Library channels after it
/// has authoritatively resolved an occurrence. The purpose is not a public
/// field on ordinary VOD creation: old servers must reject the dedicated
/// route instead of silently turning a channel tune into history-writing VOD.
pub(crate) async fn create_for_library_channel(
    user: plurx_core::domain::User,
    state: AppState,
    file_id: i64,
    headers: HeaderMap,
    remote: Option<std::net::SocketAddr>,
    req: CreateSession,
    channel: LibraryChannelCreate,
) -> Result<StartResponse, ApiError> {
    let LibraryChannelCreate {
        purpose,
        start_seconds,
    } = channel;
    create_with_purpose(
        user,
        state,
        file_id,
        headers,
        remote,
        req,
        ServiceCreatePurpose::LibraryChannel {
            purpose,
            start_seconds,
        },
    )
    .await
    .and_then(FundedStartReply::into_ordinary)
}

/// What a Library channel resolved for one tune, handed to the create service
/// beside the client's body: the occurrence identity the claim covers, and
/// the server-chosen source position, which it does not.
pub(crate) struct LibraryChannelCreate {
    pub(crate) purpose: crate::http::library_channels::LibraryChannelPlaybackPurpose,
    pub(crate) start_seconds: f64,
}

// The service caller chooses policy; the public create body cannot request it.
#[derive(Clone)]
pub(super) enum ServiceCreatePurpose {
    Native,
    /// `start_seconds` is the occurrence's source position the channel
    /// resolved for this post. It is not part of the client's intent: the
    /// claim fingerprints the body as sent plus the occurrence identity.
    LibraryChannel {
        purpose: crate::http::library_channels::LibraryChannelPlaybackPurpose,
        start_seconds: f64,
    },
    /// The dedicated continuous-family route; its family semantics reach the
    /// plan through `continuous_media`, which the intent fingerprint covers.
    Continuous(ContinuousFamilyStart),
    PassiveCompatibility {
        bitrate_limit_bps: Option<u32>,
        expected_fingerprint: String,
    },
}
impl ServiceCreatePurpose {
    /// The plan scope an ordinary create resolves under for this purpose.
    pub(super) fn plan_scope(&self) -> PlanScope<'_> {
        let continuous = match self {
            Self::Continuous(family) => Some(family),
            _ => None,
        };
        let passive_compatibility = matches!(self, Self::PassiveCompatibility { .. });
        PlanScope {
            continuous,
            exact_fel_create: cfg!(target_os = "linux")
                && continuous.is_none()
                && !passive_compatibility,
            authoritative_start_seconds: match self {
                Self::LibraryChannel { start_seconds, .. } => Some(*start_seconds),
                _ => None,
            },
            passive_compatibility,
            ..PlanScope::default()
        }
    }

    pub(super) fn bind_policy(
        &self,
        request: &mut crate::transcode::SessionRequest,
        fingerprint: String,
    ) -> Result<String, ApiError> {
        match self {
            Self::Native | Self::Continuous(_) => Ok(fingerprint),
            Self::LibraryChannel { purpose, .. } => {
                Ok(purpose.bind_session_fingerprint(&fingerprint))
            }
            Self::PassiveCompatibility {
                bitrate_limit_bps,
                expected_fingerprint,
            } => {
                let fingerprint =
                    bind_compatibility_vod_policy(request, fingerprint, *bitrate_limit_bps)?;
                if &fingerprint != expected_fingerprint {
                    return Err(ApiError::Conflict(
                        "native request changed; renegotiate".into(),
                    ));
                }
                Ok(fingerprint)
            }
        }
    }
}
/// Shared by prerequisite resolution and activation; only the service can set
/// finite-output policy, and its limits participate in the durable claim.
pub(crate) fn bind_compatibility_vod_policy(
    request: &mut crate::transcode::SessionRequest,
    fingerprint: String,
    bitrate_limit_bps: Option<u32>,
) -> Result<String, ApiError> {
    if request
        .request_id
        .as_deref()
        .is_none_or(|id| id.trim().is_empty())
        || bitrate_limit_bps.is_some_and(|limit| !(64_000..=1_000_000_000).contains(&limit))
    {
        return Err(ApiError::BadRequest(
            "invalid compatibility activation policy".into(),
        ));
    }
    request.presentation = crate::transcode::Presentation::Vod;
    request.vod_only = true;
    request.passive_vod = true;
    request.finite_bitrate_limit_bps = bitrate_limit_bps;
    let fingerprint = match bitrate_limit_bps {
        Some(limit) => format!("{fingerprint}:finite-bitrate-v1:{limit}"),
        None => fingerprint,
    };
    Ok(plurx_core::auth::hash_token(&format!(
        "plurx/jellyfin/vod-only/passive/v1:{fingerprint}"
    )))
}
/// Warm the ordinary native recipe without creating or admitting a viewer session.
pub async fn prepare_startup(
    AuthUser(user): AuthUser,
    State(state): State<AppState>,
    AxPath(file_id): AxPath<i64>,
    headers: HeaderMap,
    super::super::network::RemoteAddress(remote): super::super::network::RemoteAddress,
    Json(body): Json<CreateSession>,
) -> Result<StatusCode, ApiError> {
    let Some(caps) = body.caps.as_ref() else {
        return Err(ApiError::BadRequest(
            "startup preparation requires capabilities".into(),
        ));
    };
    super::super::stream::validate_device_caps(caps)?;
    let caps = caps.clone();
    if !valid_playback_id(&body.playback_id)
        || body.previous_session_id.is_some()
        || body.reopen_reason.is_some()
        || body.control_sequence.is_some()
        || body
            .presentation
            .as_deref()
            .is_some_and(|value| value != "vod")
    {
        return Err(ApiError::BadRequest(
            "startup preparation requires a fresh VOD request".into(),
        ));
    }
    if let Some(intent) = body.intent.as_ref() {
        intent
            .validate()
            .map_err(|error| ApiError::BadRequest(format!("intent: {error}")))?;
    }
    let position_ms = body.start.unwrap_or_default() * 1_000.0;
    if !position_ms.is_finite() || position_ms < 0.0 || position_ms >= i64::MAX as f64 {
        return Err(ApiError::BadRequest("invalid startup position".into()));
    }
    let position_ms = position_ms.round() as i64;
    let Some(slot) = state
        .subtitle_models
        .translation
        .try_borrow_read_preparation_slot()
    else {
        return Ok(StatusCode::ACCEPTED);
    };
    tokio::spawn(async move {
        let budget = crate::media_pool::CreateStartupBudget::new(2_000);
        let plan = budget.scope(async {
            let authority = state.cluster.authority();
            let serving_generation = authority.admit()?;
            let start_plan = super::start_plan::ingress_plan(&state.applied, file_id)
                .await
                .ok()??;
            let _captured_plan = crate::media_pool::capture_create_plan(&start_plan);
            let snapshot = &start_plan.snapshot;
            let file = &snapshot.file;
            let client_build = client_build_label(body.caps.as_ref(), &headers);
            let review =
                native_create_review(&state, &body, file, Some(snapshot), user.id, &client_build)
                    .await;
            let identity = native_create_network_identity(&user, &headers, remote);
            let network_prior =
                super::super::network::stored_prior(state.store.as_ref(), identity.as_ref())
                    .await
                    .ok()?;
            let resolved = resolve_plan_with_scope(
                PlanInputs {
                    snapshot: Some(snapshot),
                    state: &state,
                    user_id: user.id,
                    file_id,
                    source: Some(file),
                    network_prior: network_prior.as_ref(),
                    network_identity: identity.as_ref(),
                    incumbent_receipt: link_receipts::requested_receipt(&headers),
                },
                review,
                body,
                PlanScope {
                    stored_catalogue_only: true,
                    ..PlanScope::default()
                },
            )
            .await
            .ok()?;
            validate_hevc_copy_transport_from_probe(
                file,
                &caps,
                &resolved.request,
                snapshot.probe_json.as_deref(),
            )
            .ok()?;
            authority
                .is_current(serving_generation)
                .then(|| (resolved.request, file.clone()))
        });
        let Some((request, file)) = (tokio::select! {
            _ = state.shutdown.cancelled() => None,
            result = tokio::time::timeout(std::time::Duration::from_secs(2), plan) => result.ok().flatten(),
        }) else {
            return;
        };
        state
            .transcode
            .prepare_selected_copy(
                &request,
                file,
                user.id,
                position_ms,
                state.shutdown.clone(),
                slot,
            )
            .await;
    });
    Ok(StatusCode::ACCEPTED)
}

async fn native_create_review(
    state: &AppState,
    body: &CreateSession,
    file: &MediaFile,
    snapshot: Option<&plurx_core::store::PlaybackPlanningSnapshot>,
    user_id: i64,
    client_build: &str,
) -> Option<PlanReview> {
    let render_caps = match snapshot {
        Some(snapshot) => super::super::stream::render_caps_from_snapshot(state, snapshot),
        None => super::super::stream::render_caps(state).await,
    };
    plan_review_for(
        body.caps.as_ref(),
        body.overrides.as_ref(),
        file,
        &render_caps,
        body.preserve_dolby_vision == Some(true),
        body.hdr10 == Some(true),
        unix_ms(),
        &ReviewContext {
            file_id: file.id,
            user_id,
            client_build,
        },
    )
}

fn native_create_network_identity(
    user: &plurx_core::domain::User,
    headers: &HeaderMap,
    remote: Option<std::net::SocketAddr>,
) -> Option<crate::telemetry::NetworkIdentity> {
    let mut identity = super::super::network::identity(headers, remote)?;
    identity.user_id = Some(user.id);
    identity.credential_generation = Some(plurx_core::domain::CredentialGeneration::derive(
        user.id,
        user.created_at,
        &user.password_hash,
    ));
    Some(identity)
}

pub(crate) async fn preview_for_compatibility(
    state: &AppState,
    user_id: i64,
    snapshot: &plurx_core::store::PlaybackPlanningSnapshot,
    body: CreateSession,
    bitrate_limit_bps: Option<u32>,
) -> Result<
    (
        ResolvedPlan,
        Option<std::sync::Arc<crate::vodencode::Encoding>>,
    ),
    ApiError,
> {
    let file = &snapshot.file;
    let caps = body.caps.as_ref().ok_or(ApiError::BadRequest(
        "compatibility capabilities missing".into(),
    ))?;
    super::super::stream::validate_device_caps(caps)?;
    let caps = caps.clone();
    let review = review_client_plan(
        &caps,
        None,
        file,
        &super::super::stream::render_caps_from_snapshot(state, snapshot),
        false,
        false,
        unix_ms(),
    );
    let mut resolved = resolve_plan_with_scope(
        PlanInputs {
            network_identity: None,
            incumbent_receipt: None,
            snapshot: Some(snapshot),
            state,
            user_id,
            file_id: file.id,
            source: Some(file),
            network_prior: None,
        },
        Some(review),
        body,
        PlanScope {
            passive_compatibility: true,
            ..PlanScope::default()
        },
    )
    .await?;
    validate_hevc_copy_transport(state, file, &caps, &resolved.request, None).await?;
    if burn_would_discard_this_session_hdr(
        state,
        Some(file),
        &resolved.request,
        false,
        resolved.height,
    )
    .await
    {
        return Err(ApiError::Unprocessable(
            serde_json::json!({"code":"hdr_subtitle_burn_refused","error":HDR_SUBTITLE_BURN_REFUSAL}),
        ));
    }
    resolved.intent_fingerprint = bind_compatibility_vod_policy(
        &mut resolved.request,
        resolved.intent_fingerprint,
        bitrate_limit_bps,
    )?;
    let encoding = state
        .transcode
        .preview_compatibility_vod(&resolved.request, file)
        .await
        .map_err(|_| ApiError::BadRequest("native VOD prerequisites unavailable".into()))?;
    Ok((resolved, encoding))
}
pub(crate) struct CompatibilityVodPolicy {
    pub bitrate_limit_bps: Option<u32>,
    pub expected_fingerprint: String,
}
pub(crate) async fn create_for_compatibility(
    user: plurx_core::domain::User,
    state: AppState,
    file_id: i64,
    headers: HeaderMap,
    remote: Option<std::net::SocketAddr>,
    req: CreateSession,
    policy: CompatibilityVodPolicy,
) -> Result<FundedStartReply, ApiError> {
    Box::pin(create_with_purpose(
        user,
        state,
        file_id,
        headers,
        remote,
        req,
        ServiceCreatePurpose::PassiveCompatibility {
            bitrate_limit_bps: policy.bitrate_limit_bps,
            expected_fingerprint: policy.expected_fingerprint,
        },
    ))
    .await
}

async fn create_with_purpose(
    user: plurx_core::domain::User,
    state: AppState,
    id: i64,
    headers: HeaderMap,
    remote: Option<std::net::SocketAddr>,
    req: CreateSession,
    purpose: ServiceCreatePurpose,
) -> Result<FundedStartReply, ApiError> {
    let remaining = startup_allowance_ms(&headers);
    if remaining == 0 {
        crate::telemetry::record_create_seconds(Some("startup_timeout"), std::time::Duration::ZERO);
        return Err(ApiError::typed(
            StatusCode::SERVICE_UNAVAILABLE,
            "startup_timeout",
            "no startup allowance remains",
        ));
    }
    let budget =
        crate::media_pool::CreateStartupBudget::new_with_clock(remaining, &state.cluster.clock());
    let counts = plurx_core::store::current_http_store_operations().unwrap_or_default();
    let before = counts.snapshot();
    let methods_before = counts.method_snapshot();
    let store_before = counts.store_time();
    let started = tokio::time::Instant::now();
    budget.begin_phases(before);
    // The create runs as its own task. Until it holds its durable request
    // claim it is this request and is cancelled with it; from the claim on it
    // is the claim's one owner and runs on to activation, bounded by the
    // claim's window, whether or not anyone is still waiting for the answer.
    // A viewer whose allowance ends first is told `startup_timeout`, and its
    // retry with the same `request_id` joins this owner through the claim
    // row instead of starting a second producer.
    //
    // What the start record (G1, below) says about the caller is taken before
    // the create consumes it; what the create says about itself comes back
    // through the note, which the task fills and this boundary reads whether
    // or not the viewer is still waiting.
    let (user_id, store) = (user.id, Arc::clone(&state.store));
    let client_build = client_build_label(req.caps.as_ref(), &headers);
    let requested_id = req.request_id.clone();
    let note = crate::playstart::CreateNote::shared();
    // Admission waits under this create serve its playback.
    let demand_owner = crate::admission::DemandOwner::playback(&req.playback_id);
    // The device names the row on the Activity page, as direct play's does.
    // Labelled inside the owned task, so a create that outlives the viewer's
    // allowance is still named when it lands.
    let client = crate::delivery::client_label(&headers);
    let transcode = Arc::clone(&state.transcode);
    let labelled = async move {
        let result =
            create_with_purpose_inner(user, state, id, headers, remote, req, purpose).await;
        if let (Ok(reply), Some(client)) = (&result, client) {
            transcode
                .note_session_client(&reply.response.session_id, client)
                .await;
        }
        result
    };
    let mut create = crate::media_pool::OwnedCreate::spawn(
        &budget,
        crate::playstart::scope_create_note(
            Arc::clone(&note),
            budget.scope(plurx_core::store::scope_http_store_operations(
                counts.clone(),
                crate::admission::scope_demand_owner(demand_owner, labelled),
            )),
        ),
    );
    let result = tokio::time::timeout_at(budget.deadline, create.join()).await;
    let after = counts.snapshot();
    // Whatever ran after the last mark: an early return, or the answer.
    budget.mark_phase("tail", after);
    // `snapshot` is indexed by `StoreOperationClass::index`: 0 local, 1
    // authority, 2 write.
    tracing::info!(target: "plurxd::http::hls",
        file_id = id,
        catalog_calls = budget.calls(),
        local_catalog_resolver_calls = budget.local_resolver_calls(),
        authority_reads = after[1].saturating_sub(before[1]),
        local_reads = after[0].saturating_sub(before[0]),
        mutations = after[2].saturating_sub(before[2]),
        store_ms = counts.store_time().saturating_sub(store_before).as_millis(),
        elapsed_ms = started.elapsed().as_millis(),
        phases = %budget.phases(),
        // The same operations by the Store method that issued them, as
        // `method=authority/local/write`: what D3 reads to say which method
        // makes each count (PLAYBACK-START-D3-BUILD.md section 7.1).
        methods = %plurx_core::store::format_method_counts(
            &counts.method_snapshot_since(&methods_before),
        ),
        "create startup read budget finished"
    );
    let result = match result {
        Ok(Ok(answer)) => answer,
        Ok(Err(error)) => Err(ApiError::Internal(format!(
            "the session create task failed: {error}"
        ))),
        Err(_) => Err(create_still_starting(
            "session creation exceeded its remaining startup allowance",
        )),
    }
    .map_err(coded_create_unavailable);
    crate::telemetry::record_create_seconds(
        result.as_ref().err().map_or(Some("ok"), ApiError::code),
        started.elapsed(),
    );
    emit_start_attempt(
        store,
        StartAttemptContext {
            user_id,
            file_id: id,
            requested_id,
            client_build,
            note: crate::playstart::CreateNote::take(&note),
            phases: budget.phases(),
            authority_reads: after[1].saturating_sub(before[1]),
            local_reads: after[0].saturating_sub(before[0]),
            mutations: after[2].saturating_sub(before[2]),
            store_ms: counts
                .store_time()
                .saturating_sub(store_before)
                .as_millis()
                .try_into()
                .unwrap_or(u64::MAX),
            elapsed_ms: started.elapsed().as_millis().try_into().unwrap_or(u64::MAX),
        },
        &result,
    );
    result
}

struct StartAttemptContext {
    user_id: i64,
    file_id: i64,
    requested_id: Option<String>,
    client_build: String,
    note: crate::playstart::CreateNote,
    phases: String,
    authority_reads: u64,
    local_reads: u64,
    mutations: u64,
    store_ms: u64,
    elapsed_ms: u64,
}

/// One durable row per create, in this node's telemetry sidecar: the attempt
/// (the create's claim id), what it cost, and why it was refused.
fn emit_start_attempt(
    store: Arc<dyn plurx_core::store::Store>,
    context: StartAttemptContext,
    outcome: &Result<FundedStartReply, ApiError>,
) {
    let (route, session_id, refusal, refusal_message) = match outcome {
        Ok(reply) => (
            Some(if reply.response.vod { "vod" } else { "rolling" }),
            Some(reply.response.session_id.clone()),
            None,
            None,
        ),
        Err(error) => (
            None,
            None,
            Some(error.code().map_or_else(
                || format!("http_{}", error.http_status().as_u16()),
                str::to_owned,
            )),
            Some(error.refusal_text()),
        ),
    };
    crate::telemetry::emit(
        store,
        crate::playstart::StartAttemptRecord {
            at_unix_ms: unix_ms(),
            user_id: context.user_id,
            file_id: context.file_id,
            attempt: context
                .note
                .attempt()
                .map(str::to_owned)
                .or(context.requested_id)
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            session_id,
            route,
            refusal,
            refusal_message,
            client_build: context.client_build,
            owner_node: context.note.owner_node().map(str::to_owned),
            phases: context.phases,
            authority_reads: context.authority_reads,
            local_reads: context.local_reads,
            mutations: context.mutations,
            store_ms: context.store_ms,
            elapsed_ms: context.elapsed_ms,
        }
        .into_event(),
    );
}

/// What the viewer has left of its own start, from the client's
/// `x-plurx-startup-remaining-ms`. The server waits at most 10 s for any one
/// create answer whatever the client sends (`CreateStartupBudget::new`
/// clamps); a client with more time left re-posts on `startup_timeout` and
/// joins the same owner. Only a create with no header gets the 10 s default.
pub(super) fn startup_allowance_ms(headers: &HeaderMap) -> u64 {
    startup_allowance(headers).unwrap_or(10_000)
}

/// The viewer's remaining start as it sent it, or `None` when it sent no
/// `x-plurx-startup-remaining-ms`. A shared create reads it through this so
/// the receiver and the Source keep the local create's one clock, and a
/// caller that sent none (an older client or peer) keeps its fixed bounds.
pub(crate) fn startup_allowance(headers: &HeaderMap) -> Option<u64> {
    headers
        .get(STARTUP_REMAINING_HEADER)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.trim().parse::<u64>().ok())
}

/// The header that carries a viewer's remaining start, from the client to its
/// create and, on a shared create, from the receiver on to the Source.
pub(crate) const STARTUP_REMAINING_HEADER: &str = "x-plurx-startup-remaining-ms";

/// The answer for a create whose owner is still working: `startup_timeout`,
/// which every client's create ladder re-posts with the same `request_id`,
/// and that re-post joins the owner through the durable claim.
pub(crate) fn create_still_starting(message: &'static str) -> ApiError {
    ApiError::TypedRetry {
        status: StatusCode::SERVICE_UNAVAILABLE,
        code: "startup_timeout",
        message: message.to_owned(),
        retry_after_seconds: CREATE_STILL_STARTING_RETRY_AFTER_SECS,
    }
}

/// The answer for a create the cluster could not commit right now: this
/// node's serving authority, the chosen worker or the session's durable owner
/// is changing. `media_owner_transition` is on every client's create-retry
/// ladder, and the re-post with the same `request_id` meets whichever owner
/// holds the claim by then.
fn create_owner_transition(message: impl Into<String>) -> ApiError {
    ApiError::TypedRetry {
        status: StatusCode::SERVICE_UNAVAILABLE,
        code: "media_owner_transition",
        message: message.into(),
        retry_after_seconds: CREATE_STILL_STARTING_RETRY_AFTER_SECS,
    }
}

const HARDWARE_INGRESS_LOST: &str = "the ingress lost serving authority before hardware failover";
const HARDWARE_CUTOFF_EXPIRED: &str = "hardware failover exceeded the original start deadline";

async fn initial_hardware_peer_after_busy(
    busy: bool,
    is_current: impl Fn() -> bool,
    find_peer: impl std::future::Future<Output = Option<String>>,
) -> Result<Option<String>, ApiError> {
    if !busy {
        return Ok(None);
    }
    if !is_current() {
        return Err(create_owner_transition(HARDWARE_INGRESS_LOST));
    }
    let peer = find_peer.await;
    if !is_current() {
        return Err(create_owner_transition(HARDWARE_INGRESS_LOST));
    }
    Ok(peer)
}

#[cfg(test)]
#[tokio::test]
async fn initial_hardware_peer_discovery_waits_for_busy_and_current_ingress() {
    let current = std::cell::Cell::new(true);
    let calls = std::cell::Cell::new(0);
    let find_peer = || async {
        calls.set(calls.get() + 1);
        Some("eligible-peer".to_owned())
    };
    let transition = |error| {
        matches!(
            error,
            ApiError::TypedRetry {
                code: "media_owner_transition",
                ..
            }
        )
    };
    assert_eq!(
        initial_hardware_peer_after_busy(false, || current.get(), find_peer())
            .await
            .expect("healthy local launch"),
        None
    );
    assert_eq!(calls.get(), 0);
    assert_eq!(
        initial_hardware_peer_after_busy(true, || current.get(), find_peer())
            .await
            .expect("typed pre-effect Busy"),
        Some("eligible-peer".to_owned())
    );
    assert_eq!(calls.get(), 1);
    let deferred = initial_hardware_peer_after_busy(true, || current.get(), async {
        current.set(false);
        find_peer().await
    })
    .await;
    assert!(deferred.is_err_and(transition));
    assert_eq!(calls.get(), 2);
    let fenced = initial_hardware_peer_after_busy(true, || current.get(), find_peer()).await;
    assert!(fenced.is_err_and(transition));
    assert_eq!(calls.get(), 2);
}

/// Which of a Library-channel start's two recipe bindings is being written,
/// so a refusal says which one: the purpose before placement, or the recipe
/// the worker sealed, before activation.
#[derive(Clone, Copy)]
enum RecipeStage {
    Purpose,
    Sealed,
}

/// Bind a Library-channel start's recipe to the claim it holds. `false`
/// means the claim no longer names this attempt (it expired, or a newer
/// attempt reacquired it), which is the cluster moving under this start.
async fn record_channel_session_recipe(
    state: &AppState,
    user_id: i64,
    request_claim_id: &str,
    incarnation_id: &str,
    recipe_json: &str,
    stage: RecipeStage,
) -> Result<(), ApiError> {
    let recorded = state
        .store
        .record_library_channel_session_recipe(
            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id },
            request_claim_id,
            incarnation_id,
            recipe_json,
            unix_ms(),
        )
        .await
        .map_err(|error| match stage {
            RecipeStage::Purpose => {
                session_store_error("recording the channel session purpose", error)
            }
            RecipeStage::Sealed => {
                session_store_error("binding the sealed channel session recipe", error)
            }
        })?;
    if recorded {
        return Ok(());
    }
    Err(ApiError::ServiceUnavailable(
        match stage {
            RecipeStage::Purpose => {
                "the channel session purpose could not be recorded; retry shortly"
            }
            RecipeStage::Sealed => {
                "the sealed channel session recipe could not be bound; retry shortly"
            }
        }
        .to_owned(),
    ))
}

/// A create's 503 always names its code: a bare one is a refusal no client
/// retries, which for a start the next attempt would get is the one answer
/// that cannot be right. The sites that know their cause say it; a refusal
/// still bare here came from a step that could not settle a serving
/// authority, a Store write, a shared-cache pin or a worker's activation in
/// time, all of which are the cluster changing under this start.
fn coded_create_unavailable(error: ApiError) -> ApiError {
    match error {
        ApiError::ServiceUnavailable(message) => {
            tracing::debug!(target: "plurxd::http::hls", %message,
                "create refusal carried no code; answering media_owner_transition");
            create_owner_transition(message)
        }
        error => error,
    }
}

/// How long a viewer told `startup_timeout` waits before re-posting: about
/// one placement step of the owner it is about to join.
pub(crate) const CREATE_STILL_STARTING_RETRY_AFTER_SECS: u64 = 1;
/// How long a create's durable request claim lasts once acquired.
const MEDIA_SESSION_REQUEST_CLAIM_MS: i64 = 60_000;
/// The owner stops this long before its claim expires, so its last durable
/// write (publication or settlement) lands while the claim is still its own
/// and no second claimant can re-acquire the same request underneath it.
const OWNED_CREATE_CLAIM_MARGIN: std::time::Duration = std::time::Duration::from_secs(5);
/// How long past its viewer's remaining start an owner keeps working: one
/// re-post's `Retry-After` and its round trip, which is how the viewer's last
/// retry reaches the owner and takes the answer.
pub(crate) const OWNED_CREATE_REPOST_GRACE: std::time::Duration =
    std::time::Duration::from_secs(CREATE_STILL_STARTING_RETRY_AFTER_SECS + 1);
/// How long a viewer told `media_session_overloaded` waits before re-posting:
/// the per-user start caps free as this user's other starts activate or end.
pub(crate) const MEDIA_SESSION_OVERLOADED_RETRY_AFTER_SECS: u64 = 2;

/// One create, re-planned at most once (D3b, review B1): when the catalog's
/// quorum read refutes a plan this node's view answered, before the claim,
/// the view closes and the create runs again from an Authority plan
/// (`start_plan::replan_once_after_stale`). Nothing durable exists yet but
/// the recorded ask, whose repeat is idempotent.
async fn create_with_purpose_inner(
    user: plurx_core::domain::User,
    state: AppState,
    id: i64,
    headers: HeaderMap,
    remote: Option<std::net::SocketAddr>,
    req: CreateSession,
    purpose: ServiceCreatePurpose,
) -> Result<FundedStartReply, ApiError> {
    let applied = state.applied.clone();
    // The ask's arrival order, taken once here: a re-planned attempt is the
    // same request and keeps its place (D3 review S2).
    let arrived_at_ms = unix_ms();
    let authority = state.cluster.authority();
    // A serving outage that the running sessions sit out inside the grace
    // must not reach the one viewer whose create it interrupted
    // (`readmit_create_once_after_outage`).
    super::fence::readmit_create_once_after_outage(&authority, &state.transcode, || {
        super::start_plan::replan_once_after_stale(&applied, || {
            Box::pin(create_with_purpose_attempt(
                user.clone(),
                state.clone(),
                id,
                headers.clone(),
                remote,
                req.clone(),
                arrived_at_ms,
                purpose.clone(),
            ))
        })
    })
    .await
}

/// Pin the create's single source fence for speaker-sidecar eligibility
/// (`SessionRequest::speaker_atmos_source`). Only a source with an object
/// soundtrack can have a speaker render, so no other create pays for the
/// fence. A missing identity, a fence miss or a deadline leaves the request
/// unpinned: the session then has no speaker sidecar, and playback is
/// otherwise unchanged. The processed candidate's ordinary request carries the
/// same pin, so a degraded dispatch keeps it.
pub(super) async fn pin_speaker_atmos_source(
    request: &mut crate::transcode::SessionRequest,
    identity: Option<&crate::telemetry::NetworkIdentity>,
    source: Option<&MediaFile>,
) {
    let (Some(identity), Some(source)) = (identity, source) else {
        return;
    };
    if !source
        .audio_streams
        .iter()
        .any(|audio| matches!(audio.codec.as_str(), "eac3" | "truehd"))
    {
        return;
    }
    let deadline = link_receipts::advisory_deadline();
    let Ok(Some(fence)) = tokio::time::timeout_at(
        deadline,
        link_receipts::SourceLinkIdentity::for_request(identity, source),
    )
    .await
    else {
        return;
    };
    let version = fence.source_object_version().to_owned();
    if let Some(ordinary) = request
        .candidate_context
        .as_mut()
        .and_then(|context| context.ordinary_request.as_mut())
    {
        ordinary.speaker_atmos_source = Some(version.clone());
    }
    request.speaker_atmos_source = Some(version);
}

#[allow(clippy::too_many_arguments)]
async fn create_with_purpose_attempt(
    user: plurx_core::domain::User,
    state: AppState,
    id: i64,
    headers: HeaderMap,
    remote: Option<std::net::SocketAddr>,
    req: CreateSession,
    arrived_at_ms: i64,
    purpose: ServiceCreatePurpose,
) -> Result<FundedStartReply, ApiError> {
    #[cfg(target_os = "linux")]
    let mut adaptive_origin_funding: Option<
        plurx_core::adaptive_resources::runtime::attempt_root::ReplyPermit,
    > = None;

    let library_channel = match &purpose {
        ServiceCreatePurpose::LibraryChannel { purpose, .. } => Some(purpose),
        _ => None,
    };
    let continuous = match &purpose {
        ServiceCreatePurpose::Continuous(family) => Some(family),
        _ => None,
    };
    let passive_compatibility =
        matches!(purpose, ServiceCreatePurpose::PassiveCompatibility { .. });
    if let Some(caps) = req.caps.as_ref() {
        super::super::stream::validate_device_caps(caps)?;
    }
    let planning_caps = req
        .caps
        .as_ref()
        .filter(|caps| caps.v == plurx_core::playback::DeviceCaps::VERSION && !caps.is_empty())
        .cloned();
    let planning_overrides = planning_caps.as_ref().and(req.overrides.as_ref()).cloned();
    if !valid_playback_id(&req.playback_id) {
        return Err(ApiError::BadRequest(
            "playback_id must contain 1 to 128 safe characters".into(),
        ));
    }
    if req
        .presentation
        .as_deref()
        .is_some_and(|presentation| presentation != "vod")
    {
        return Err(ApiError::typed(
            StatusCode::GONE,
            "live_presentation_removed",
            "the growing live HLS presentation has been removed; request VOD",
        ));
    }
    // The ask is made durable by the claim, not before it (D3c).
    //
    // The order that matters is still the one §1 names: canonical desired
    // ownership is persisted *before* an intent-changing request is reported
    // accepted. The claim is the first write this create makes, so it carries
    // the ask in its own transaction, under a predicate that matches only this
    // attempt's claim row (`claim_media_session_request_recording`). The ask
    // lands exactly when the create becomes its request's owner, which is
    // what "a viewer who asked" has always meant for a create that goes on:
    // a create refused before the claim (invalid intent or capabilities, the
    // HDR burn guard, the HEVC copy-transport refusal, `quality_catalog_unavailable`,
    // an overloaded or joined claim) records no ask, where it used to record
    // one on the way to its refusal. None of those answers was ever reported
    // accepted, and each is retryable (D3 contract §12-6).
    //
    // A failed claim refuses the create for the same reason the control
    // exchange refuses: a retry costs one request, and a phantom acceptance
    // costs a viewer their selection with nothing to point at.
    // `None` for a body that carried no ask: a playback with nothing recorded
    // must still activate, or the first play of every title would be refused.
    // A parser-floor create must not reinterpret a future route as ordinary
    // Auto or persist acceptance of a candidate it cannot dispatch.
    let mut recorded_ask_revision: Option<i64> = None;
    let mut ask_superseded = false;
    let desired_ask: Option<(String, String)> = match req.intent.as_ref() {
        Some(intent) => {
            intent
                .validate()
                .map_err(|error| ApiError::BadRequest(format!("intent: {error}")))?;
            Some((intent.digest(), intent.selection.canonical_form()))
        }
        None => None,
    };
    let ingress_serving_authority = state.cluster.authority();
    let ingress_serving_generation = ingress_serving_authority
        .admit()
        .ok_or_else(|| create_owner_transition("the ingress node has no serving authority"))?;
    // The source height answers three things now: Auto, the ladder in the
    // response, and the snap's source-height escape. The create's one plan
    // (D3b): the file row, its probe and every planning setting in one
    // statement, from this node's applied view behind its floors, else from
    // Authority. Every chain below takes it instead of reading again.
    #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
    let bounded_ingress = state.resource_runtime.is_some()
        && library_channel.is_none()
        && continuous.is_none()
        && req.start.unwrap_or(0.0) <= 0.0
        && req.subtitle_burn.is_none()
        && !req.native_subtitles.unwrap_or(false)
        && !(req.copy == Some(true) && planning_caps.is_none() && req.intent.is_none());
    #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
    let start_plan = if bounded_ingress {
        match state.transcode.reserve_adaptive_origin_plan() {
            Ok(funding) => {
                super::start_plan::bounded_ingress_plan(&state.applied, id, Some(Arc::new(funding)))
                    .await
            }
            Err(reason) => {
                tracing::debug!(target: "plurxd::http::hls", file_id = id, %reason,
                    "using ordinary playback planning because adaptive origin funding is unavailable");
                super::start_plan::ordinary_after_bounded_refusal(&state.applied, id).await
            }
        }
    } else {
        super::start_plan::ingress_plan(&state.applied, id).await
    }
    .map_err(|error| session_store_error("reading playback planning inputs", error))?
    .map(Arc::new);
    #[cfg(not(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu")))]
    let start_plan = super::start_plan::ingress_plan(&state.applied, id)
        .await
        .map_err(|error| session_store_error("reading playback planning inputs", error))?
        .map(Arc::new);
    let planning_snapshot = start_plan.as_deref().map(|plan| &*plan.snapshot);
    // Held for this attempt only: dropping it clears the budget's copy of the
    // plan (D3 review N1).
    let _captured_plan = start_plan
        .as_deref()
        .map(crate::media_pool::capture_create_plan);
    crate::media_pool::mark_create_phase("lookup");
    let source = planning_snapshot.map(|snapshot| snapshot.file.clone());
    // The HDR subtitle-burn guard used to stand here, keyed on the source's
    // own `hdr` column. It now runs after `resolve_plan`, against the grade
    // this request actually resolves to — see
    // `burn_would_discard_this_session_hdr`. Nothing between here and there
    // opens an encoder or takes a durable admission row: the ladder ceiling,
    // the network prior, `resolve_plan` and `validate_hevc_copy_transport`
    // are reads, and `claim_media_session_request` is the first write, after
    // it. `plan_review_for` is the one exception and it is not a write
    // either — it bumps the process-lifetime caps-migration counters, so a
    // create that this guard now refuses is counted as a straggler where
    // before it was refused first. That is a metric inflating slightly, not
    // state being left behind.
    //
    // `subtitle_burn_sdr` stays on the wire for clients that still send it,
    // and is no longer load-bearing. It was an acknowledgement the web client
    // never sent and Apple computed from the wrong range, so consulting it
    // decided nothing except which clients could burn at all.
    if req.subtitle_burn_sdr.is_some() {
        tracing::debug!(
            target: "plurxd::http::hls",
            file_id = id,
            subtitle_burn = req.subtitle_burn,
            subtitle_burn_sdr = req.subtitle_burn_sdr,
            "client sent the legacy SDR burn acknowledgement; the session's own grade decides"
        );
    }
    // Whose build this is, for every line below. The v2 document names
    // itself; a client that sends none leaves only its User-Agent, which is
    // exactly the population these lines exist to count down to zero.
    let candidate_decoder_caps = req
        .caps
        .as_ref()
        .filter(|_| !passive_compatibility)
        .and_then(|caps| {
            crate::playback_control::DecoderCapsSnapshot::from_device_caps(
                caps,
                caps.display
                    .as_ref()
                    .and_then(|display| display.presentation_target)
                    .map_or(1, |target| target.revision),
            )
            .map_err(|cause| {
                tracing::warn!(target: "plurxd::http::hls",
                    file_id = id,
                    video_entries = caps.video.len(),
                    cause,
                    "optional decoder snapshot unavailable; legacy playback admission preserved"
                );
            })
            .ok()
        });
    // The client's own word on whether its display applies HDR10+, for the
    // Playback info row only.
    let hdr10plus_display = req
        .caps
        .as_ref()
        .and_then(|caps| caps.display.as_ref())
        .and_then(|display| display.hdr10plus);
    let candidate_target = req.caps.as_ref().and_then(|caps| {
        caps.display
            .as_ref()
            .and_then(|display| display.presentation_target)
    });
    let client_build = client_build_label(req.caps.as_ref(), &headers);
    // E4: the client's echo stops being an instruction the moment it sends
    // the capabilities the plan was derived from. Everything below reads the
    // reconciled values, so there is exactly one decider again.
    // The reconciled plan, and the notes that explain it. `req` is left
    // untouched on purpose: the durable intent fingerprint below has to be a
    // pure function of the body as the client sent it, or a transport retry
    // that lands on a node running a different binary (or after a rescan
    // changed the file's HDR facts) fingerprints differently and gets a 409
    // where it should have got its own session back. The reconciled values
    // are applied to the built request afterwards.
    let review = match source.as_ref() {
        // No source row yet. This request is on its way to a 404; re-deriving
        // a plan for a file that is not there would say nothing, and counting
        // it would let any client hold the straggler metric off zero forever.
        // This is the one arm that stays here, because it is the only one that
        // must not ask the node what it can render.
        None => None,
        Some(file) => {
            native_create_review(
                &state,
                &req,
                file,
                planning_snapshot,
                user.id,
                &client_build,
            )
            .await
        }
    };
    let hdr10_requested = review
        .as_ref()
        .map(|review| review.hdr10)
        .unwrap_or(req.hdr10 == Some(true));
    let source_height = source.as_ref().and_then(|f| f.height);
    // The HWACCEL preference is in the snapshot read above, in this task,
    // with nothing in between: decide from it rather than reading it again.
    let ladder_ceiling = match planning_snapshot {
        Some(snapshot) => {
            state
                .transcode
                .capability_height_ceiling_for_preference(
                    source.as_ref(),
                    hdr10_requested,
                    crate::transcode::planning_hwaccel_preference(snapshot),
                )
                .await
        }
        None => {
            state
                .transcode
                .capability_height_ceiling_for_request(source.as_ref(), hdr10_requested)
                .await
        }
    };
    let identity = native_create_network_identity(&user, &headers, remote);
    let network_prior =
        super::super::network::stored_prior(state.store.as_ref(), identity.as_ref())
            .await
            .map_err(|error| {
                ApiError::ServiceUnavailable(format!("reading the network prior: {error:?}"))
            })?;
    crate::media_pool::mark_create_phase("settings");
    let exact_fel_create =
        cfg!(target_os = "linux") && continuous.is_none() && !passive_compatibility;
    #[cfg(all(target_os = "linux", target_arch = "x86_64", target_env = "gnu"))]
    let exact_fel_create = exact_fel_create
        && start_plan
            .as_deref()
            .is_none_or(super::start_plan::StartPlan::allows_exact_fel);
    let resolved = resolve_plan_with_scope(
        PlanInputs {
            snapshot: planning_snapshot,
            state: &state,
            user_id: user.id,
            file_id: id,
            source: source.as_ref(),
            network_prior: network_prior.as_ref(),
            network_identity: identity.as_ref(),
            incumbent_receipt: link_receipts::requested_receipt(&headers),
        },
        review,
        req,
        // The purpose's scope, with exact FEL narrowed by this create's plan.
        PlanScope {
            exact_fel_create,
            ..purpose.plan_scope()
        },
    )
    .await?;
    let candidate_auto_policy = resolved.candidate_auto_policy;
    let mut candidate_route = resolved.candidate_route;
    // Retain the actual immutable artifact through the eventual dispatch, not
    // just its public rates or digest. Dispatch revalidates the exact facts.
    let _candidate_cost_proof = resolved.candidate_cost_proof;
    let mut quality_catalog = resolved.quality_catalog;
    let mut request = resolved.request;
    pin_speaker_atmos_source(&mut request, identity.as_ref(), source.as_ref()).await;
    // Capture before start and compare again after acceptance. A replacement
    // source must not turn an older completed output into a new-source proof.
    // The pre-start half reuses the source fence this create's advisory reads
    // already took (one fence per request); the post-acceptance half below
    // fences the source again, because its whole point is to see a change.
    // The ordinary candidate's link binding, kept while a processed candidate
    // replaces it, so a dispatch that degrades back restores the right one.
    let mut ordinary_link_source_binding = None;
    let mut link_source_binding = if candidate_auto_policy {
        if let (Some(identity), Some(source), Some(context), Some(route)) = (
            identity.as_ref(),
            source.as_ref(),
            request.candidate_context.as_ref(),
            candidate_route,
        ) {
            link_receipts::request_binding_until(
                identity,
                source,
                context.recipe_digest,
                route,
                link_receipts::advisory_deadline(),
            )
            .await
        } else {
            None
        }
    } else {
        None
    };
    if let (Some(source), Some(caps)) = (source.as_ref(), planning_caps.as_ref()) {
        validate_hevc_copy_transport(&state, source, caps, &request, start_plan.as_deref()).await?;
    }
    let height = resolved.height;
    if burn_would_discard_this_session_hdr(
        &state,
        source.as_ref(),
        &request,
        hdr10_requested,
        height,
    )
    .await
    {
        return Err(ApiError::Unprocessable(serde_json::json!({
            "code": "hdr_subtitle_burn_refused",
            "error": HDR_SUBTITLE_BURN_REFUSAL,
        })));
    }
    let fingerprint = purpose.bind_policy(&mut request, resolved.intent_fingerprint)?;
    let mut plan_notes = resolved.plan_notes;
    // The first reason Dolby Vision processing was declined for this play,
    // for the enhancement details the player shows.
    let mut processing_decline: Option<String> = None;
    let native_subtitles = resolved.native_subtitles;
    let native_subtitle = resolved.native_subtitle;
    let mut incarnation_id = uuid::Uuid::new_v4().to_string();
    // Every create occupies a durable admission row. A caller-supplied key
    // keeps public idempotency; an ordinary create uses its unguessable
    // incarnation internally so omitting request_id cannot bypass the
    // in-flight cap or allocate encoders before admission.
    let request_claim_id = request
        .request_id
        .clone()
        .unwrap_or_else(|| incarnation_id.clone());
    crate::playstart::note_create_attempt(&request_claim_id);
    crate::media_pool::mark_create_phase("plan");
    // A retry of a request whose owner is still starting joins it through the
    // replicated claim row, on any ingress, for as long as this viewer's
    // allowance lasts: it answers with the owner's activation once that is
    // published, or becomes the owner itself if the first one let go.
    let join_deadline = crate::media_pool::create_stage_deadline(START_DEADLINE);
    let mut join_backoff = std::time::Duration::from_millis(50);
    let claim_principal =
        plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: user.id };
    // The in-flight owner this retry has joined. While it is set the retry
    // waits on reads of the claim row and claims again only once the row says
    // that owner let go, resolved, or ran out its claim.
    let mut joined: Option<String> = None;
    // From the claim on every early return must settle the exact durable
    // claim; the guard is armed before the claim's await, because a create
    // cancelled there may already hold it. Once worker placement returns, its
    // StartedSessionGuard takes over the same responsibility together with
    // exact worker ownership.
    let (mut request_guard, original_claim_deadline_ms) = loop {
        let claim = if let Some(owner_incarnation) = joined.as_deref() {
            match state
                .store
                .media_session_request_progress(&claim_principal, &request_claim_id)
                .await
            {
                Ok(Some(progress))
                    if progress.state == "starting"
                        && progress.incarnation_id == owner_incarnation
                        && progress.claim_expires_at_ms > unix_ms() =>
                {
                    MediaSessionRequestClaim::InFlight {
                        incarnation_id: progress.incarnation_id,
                        owner_node_id: None,
                        claim_expires_at_ms: progress.claim_expires_at_ms,
                    }
                }
                // Resolved, let go, expired, re-owned or unreadable: the claim
                // itself decides what this retry is now.
                _ => {
                    joined = None;
                    continue;
                }
            }
        } else {
            let claim_now_ms = unix_ms();
            let original_claim_deadline_ms =
                claim_now_ms.saturating_add(MEDIA_SESSION_REQUEST_CLAIM_MS);
            let claim_window_ends = tokio::time::Instant::now()
                + std::time::Duration::from_millis(MEDIA_SESSION_REQUEST_CLAIM_MS as u64);
            match MediaSessionRequestGuard::claim(
                state.clone(),
                claim_principal.clone(),
                request_claim_id.clone(),
                incarnation_id.clone(),
                async {
                    let desired_write = desired_ask.as_ref().map(|(digest, canonical_form)| {
                        plurx_core::domain::DesiredSelectionWrite {
                            digest,
                            canonical_form,
                            arrived_at_ms,
                        }
                    });
                    let (claim, recorded) = state
                        .store
                        .claim_media_session_request_recording(
                            &claim_principal,
                            &request_claim_id,
                            &fingerprint,
                            &request.playback_id,
                            &incarnation_id,
                            claim_now_ms,
                            original_claim_deadline_ms,
                            desired_write.as_ref(),
                        )
                        .await?;
                    if let Some(recorded) = recorded {
                        // A newer arrival's ask stands: the upsert did not
                        // replace it, so this create's ask is not the one
                        // recorded (D3 review S2).
                        ask_superseded = desired_ask
                            .as_ref()
                            .is_some_and(|(digest, _)| *digest != recorded.digest);
                        recorded_ask_revision = Some(recorded.revision);
                    }
                    Ok(claim)
                },
            )
            .await
            .map_err(|error| session_store_error("claiming the media-session request", error))?
            {
                Ok((guard, acquired)) => {
                    incarnation_id = acquired;
                    if ask_superseded {
                        // Dropping the armed guard settles this claim as failed.
                        return Err(ApiError::typed(
                            StatusCode::CONFLICT,
                            "selection_superseded",
                            "a newer selection for this playback arrived first",
                        ));
                    }
                    // From here this create is the claim's owner, not the
                    // viewer's request: it runs to activation for as long as
                    // its viewer can still take the answer, inside the
                    // claim's window.
                    crate::media_pool::own_create_for_viewer(
                        claim_window_ends
                            .checked_sub(OWNED_CREATE_CLAIM_MARGIN)
                            .unwrap_or(claim_window_ends),
                        OWNED_CREATE_REPOST_GRACE,
                    );
                    if desired_ask.is_some() {
                        state
                            .hls_route_hooks
                            .get()
                            .after_create_ask_recorded()
                            .await;
                    }
                    break (guard, original_claim_deadline_ms);
                }
                Err(claim) => claim,
            }
        };
        match claim {
            MediaSessionRequestClaim::Acquired { .. } => {
                unreachable!("an acquired claim comes back with its armed guard")
            }
            MediaSessionRequestClaim::Resolved(route)
                if resolved_replay_is_live(&route, unix_ms()) =>
            {
                let replay_deadline = tokio::time::Instant::now() + ACTIVATION_STORE_DEADLINE;
                let _response_publication = ingress_serving_authority
                    .commit_guard_before(ingress_serving_generation, replay_deadline.into_std())
                    .await
                    .ok_or_else(|| {
                        ApiError::ServiceUnavailable(
                            "the ingress lost serving authority before resolved replay".to_owned(),
                        )
                    })?;
                let route = tokio::time::timeout_at(
                    replay_deadline,
                    state
                        .store
                        .media_session_route_by_incarnation(&route.incarnation_id),
                )
                .await
                .map_err(|_| {
                    ApiError::ServiceUnavailable(
                        "resolved media-session replay freshness check timed out".to_owned(),
                    )
                })?
                .map_err(|error| session_store_error("rechecking the resolved replay", error))?
                .filter(|current| {
                    replay_route_identity_matches(current, &route)
                        && resolved_replay_is_live(current, unix_ms())
                })
                .ok_or_else(|| {
                    ApiError::ServiceUnavailable(
                        "the resolved media-session replay is no longer current".to_owned(),
                    )
                })?;
                let mut response = serde_json::from_str::<StartResponse>(&route.response_json)?;
                response.effective_processing = state
                    .transcode
                    .dv_effective_report(&route.session_id, &route.incarnation_id)
                    .await;
                // Same-session owner takeover advances only the control epoch.
                // Replaying the persisted create must not hand a restarted client
                // the stale epoch embedded when owner 1 first activated.
                if let Some(control) = response.control.as_ref() {
                    response.control = control.refreshed(
                        &route.session_id,
                        &route.incarnation_id,
                        route.owner_epoch,
                    );
                }
                crate::playstart::note_create_owner(&route.owner_node_id);
                crate::playstart::note_replayed_create(
                    &state,
                    &user,
                    id,
                    &request_claim_id,
                    (&response.session_id, response.encoder == "copy"),
                    library_channel.is_some(),
                );
                return Ok(FundedStartReply::ordinary(response));
            }
            MediaSessionRequestClaim::Resolved(route)
                if route.state == "active" && route.publication_ready_at_ms != 0 =>
            {
                if continuous.is_some() {
                    return Err(continuous_handoff_pending(&route.session_id));
                }
                // The original request owns a durable session whose
                // publication is pending. Replay the same Create to join it.
                return Err(create_still_starting(
                    "this session is still being published",
                ));
            }
            MediaSessionRequestClaim::Resolved(_) => {
                return Err(ApiError::typed(
                    StatusCode::GONE,
                    "media_session_ended",
                    "this idempotent session was already released",
                ));
            }
            MediaSessionRequestClaim::InFlight {
                incarnation_id: in_flight_incarnation,
                ..
            } => {
                let observed_at_ms = unix_ms();
                let route = tokio::time::timeout(
                    ACTIVATION_STORE_DEADLINE,
                    state
                        .store
                        .media_session_route_by_incarnation(&in_flight_incarnation),
                )
                .await
                .ok()
                .and_then(Result::ok)
                .flatten()
                .filter(|route| {
                    route.principal.local_user_id() == Some(user.id)
                        && route.playback_id == request.playback_id
                        && route.request_fingerprint == fingerprint
                        && route.state == "active"
                        && route.publication_ready_at_ms == 0
                        && route.lease_expires_at_ms > observed_at_ms
                });
                if let Some(route) = route {
                    let publication_deadline =
                        tokio::time::Instant::now() + ACTIVATION_STORE_DEADLINE;
                    let _response_publication = ingress_serving_authority
                        .commit_guard_before(
                            ingress_serving_generation,
                            publication_deadline.into_std(),
                        )
                        .await
                        .ok_or_else(|| {
                            ApiError::ServiceUnavailable(
                                "the ingress lost serving authority before replay publication"
                                    .to_owned(),
                            )
                        })?;
                    let route = tokio::time::timeout_at(
                        publication_deadline,
                        state.store.publish_media_session_activation(
                            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                                user_id: user.id,
                            },
                            &request_claim_id,
                            &in_flight_incarnation,
                            unix_ms(),
                        ),
                    )
                    .await
                    .map_err(|_| {
                        ApiError::ServiceUnavailable(
                            "media-session replay publication exceeded its fixed deadline"
                                .to_owned(),
                        )
                    })?
                    .map_err(|error| session_store_error("publishing the session replay", error))?
                    .filter(|published| replay_publication_matches(published, &route))
                    .ok_or_else(|| {
                        ApiError::ServiceUnavailable(
                            "the media-session replay lost its exact activation".to_owned(),
                        )
                    })?;
                    state.media_sessions.cache_route(route.clone()).await;
                    if route.owner_node_id == state.node_id {
                        state.media_sessions.seed_owned_lease(&route).await;
                    }
                    let mut response = serde_json::from_str::<StartResponse>(&route.response_json)?;
                    response.effective_processing = state
                        .transcode
                        .dv_effective_report(&route.session_id, &route.incarnation_id)
                        .await;
                    if let Some(control) = response.control.as_ref() {
                        response.control = control.refreshed(
                            &route.session_id,
                            &route.incarnation_id,
                            route.owner_epoch,
                        );
                    }
                    crate::playstart::note_create_owner(&route.owner_node_id);
                    crate::playstart::note_replayed_create(
                        &state,
                        &user,
                        id,
                        &request_claim_id,
                        (&response.session_id, response.encoder == "copy"),
                        library_channel.is_some(),
                    );
                    return Ok(FundedStartReply::ordinary(response));
                }
                // The owner has not activated yet. Wait on the durable row rather
                // than answer a code no client retries; past this viewer's
                // allowance the claim stays and the next re-post joins again.
                // The last look lands on the deadline itself, so a joiner
                // spends its whole allowance on the owner before answering.
                let now = tokio::time::Instant::now();
                if now >= join_deadline {
                    return Err(create_still_starting(
                        "an identical session request is still starting; retry shortly",
                    ));
                }
                joined = Some(in_flight_incarnation);
                tokio::time::sleep_until((now + join_backoff).min(join_deadline)).await;
                join_backoff = (join_backoff * 2).min(std::time::Duration::from_millis(500));
            }
            MediaSessionRequestClaim::Conflict => {
                return Err(ApiError::Conflict(
                    "request_id was already used for a different session intent".to_owned(),
                ));
            }
            MediaSessionRequestClaim::Overloaded => {
                return Err(ApiError::TypedRetry {
                    status: StatusCode::SERVICE_UNAVAILABLE,
                    code: "media_session_overloaded",
                    message: "too many session starts are already active for this user".to_owned(),
                    retry_after_seconds: MEDIA_SESSION_OVERLOADED_RETRY_AFTER_SECS,
                });
            }
        }
    };
    #[cfg(not(target_os = "linux"))]
    let _ = original_claim_deadline_ms;
    crate::media_pool::mark_create_phase("admission");
    // A typed cause is advisory evidence. Unknown, remote, expired or
    // replayed evidence leaves it unrecorded and the reopen proceeds as an
    // ordinary reopen; it is never a reason to refuse a stalled viewer.
    match super::candidate_recovery::observe(
        &state,
        identity.as_ref(),
        source.as_ref(),
        &request,
        link_receipts::requested_receipt(&headers),
        &request_claim_id,
    )
    .await
    {
        super::candidate_recovery::CauseRecord::Untyped => {}
        super::candidate_recovery::CauseRecord::Recorded(cause) => {
            tracing::debug!(target: "plurxd::http::hls",
                file_id = id,
                cause = ?cause,
                "typed recovery cause recorded");
        }
        super::candidate_recovery::CauseRecord::Unrecorded(reason) => {
            tracing::info!(target: "plurxd::http::hls",
                file_id = id,
                reopen_reason = request.reopen_reason.map(crate::transcode::ReopenReason::as_str),
                reason,
                "typed recovery cause not recorded; continuing as an ordinary reopen");
        }
    }

    // Every activation is a predecessor CAS, including an ordinary start.
    // Capturing the exact route before worker placement gives a
    // commit-unknown reconciler the identity it must terminalize; allowing an
    // unfenced last-writer-wins activation loses that identity after the
    // pointer moves to the successor.
    let activation_predecessor = state
        .store
        .media_session_route_for_playback(
            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: user.id },
            &request.playback_id,
        )
        .await
        .map_err(|error| session_store_error("reading the predecessor route", error))?;
    // One mint for this start, bound here rather than called twice.
    //
    // `recovery_epoch_for` is not a pure function: with no predecessor it
    // draws a fresh UUID, which is the whole point of it — a deliberate new
    // play is a new budget, and `recovery_epoch_for`'s own test asserts that
    // two calls with `None` differ. So calling it once for the session and
    // again for the activation would give a new play two epochs: the live
    // session would believe in one that exists in no durable row, and the
    // next continuation would inherit the other and find it unspent. That is
    // one automatic recovery per attempt against a file that cannot be
    // decoded, which is the loop the budget exists to close.
    //
    // Bound above placement because the session that carries it is built by
    // the task the placement loop spawns, 268 lines before the activation
    // literal is reached. The only input is the predecessor route, already
    // read above, so this costs one binding and no store read.
    let recovery_epoch = recovery_epoch_for(activation_predecessor.as_ref());
    if activation_predecessor
        .as_ref()
        .is_some_and(|route| route.state == "active" && route.publication_ready_at_ms != 0)
    {
        return Err(ApiError::typed(
            StatusCode::SERVICE_UNAVAILABLE,
            "media_session_handoff_pending",
            "the current session is still completing its predecessor handoff; retry shortly",
        ));
    }
    // A seek storm asks for one session per destination. The control actor
    // already knows which destination the client settled on, and the sequence
    // on this request says where in that ordering this ask belongs -- so a
    // restart for a target the viewer has since scrolled past can be refused
    // before it spawns a producer.
    //
    // Refused, not deferred: waiting to see whether a newer exchange arrives
    // would add latency to every honest seek, and the ordering is already
    // decided. Only a strictly later exchange naming a different destination
    // supersedes, so the honest seek arriving next is never the one skipped.
    let settled_target = match activation_predecessor.as_ref() {
        // No predecessor is a first play: there is no ordering for it to be
        // stale against, and no session to ask.
        Some(predecessor) => {
            state
                .transcode
                .settled_target_for_session(&predecessor.session_id)
                .await
        }
        None => None,
    };
    let admission = admit_restart(
        settled_target,
        request.control_sequence,
        request.start_seconds,
        activation_predecessor
            .as_ref()
            .map(|route| route.incarnation_id.as_str()),
    )?;
    let RestartAdmission {
        expected_predecessor_incarnation_id,
        fence_predecessor,
    } = admission;
    crate::media_pool::mark_create_phase("predecessor");
    let pinned_owner = if let Some(previous_session_id) = request
        .previous_session_id
        .as_deref()
        .filter(|value| uuid::Uuid::parse_str(value).is_ok())
    {
        if let Some(route) = activation_predecessor.as_ref() {
            if route.session_id != previous_session_id
                || route.principal.local_user_id() != Some(user.id)
                || route.state != "active"
                || route.lease_expires_at_ms <= unix_ms()
            {
                return Err(ApiError::typed(
                    StatusCode::CONFLICT,
                    "media_session_superseded",
                    "the session being reopened is no longer current",
                ));
            }
            Some(route.owner_node_id.clone())
        } else if state
            .transcode
            .active_session_ids()
            .await
            .iter()
            .any(|session_id| session_id == previous_session_id)
        {
            // A session created by the pre-P5 binary has no durable route.
            // Its reopen state is nevertheless process-local, so pin that
            // rolling-upgrade legacy predecessor to this node rather than
            // ranking a peer that cannot possess it.
            Some(state.node_id.clone())
        } else {
            None
        }
    } else {
        None
    };
    // Processed Dolby Vision / HDR10-E is an upgrade after the first frame,
    // never work before it (plan ruling 3). The create resolves the ordinary
    // plan only. It runs the upgrade's request-only gates against the planning
    // snapshot it already holds, so a declined upgrade is reported on this
    // start's enhancement details; an applicable one is left waiting for the
    // first frame on the node that owns the session (registered after
    // activation, below). Only a reopen pinned to another node's session is
    // left to that node.
    let processed_upgrade_applies = if request.dv_processing_destination.is_none()
        && pinned_owner
            .as_ref()
            .is_none_or(|owner| owner == &state.node_id)
    {
        match planning_snapshot.map(|snapshot| {
            crate::transcode::TranscodeManager::processed_upgrade_gates(
                &request,
                snapshot,
                hdr10_requested,
            )
        }) {
            Some(Ok(Some(_))) => true,
            Some(Ok(None)) | None => false,
            Some(Err(reason)) => {
                tracing::info!(target: "plurxd::http::hls", %reason,
                    "processed upgrade declined; the ordinary start is unchanged");
                processing_decline.get_or_insert_with(|| reason.to_string());
                plan_notes.push(processing_declined_note(&reason));
                false
            }
        }
    } else {
        false
    };

    let advertise_control = plurx_core::store::stored_switch(
        planning_snapshot
            .and_then(|snapshot| {
                snapshot
                    .settings
                    .get(plurx_core::store::keys::PLAYBACK_CONTROL_PROTOCOL_V1)
            })
            .map(String::as_str),
        true,
    );

    // A capability announcement cannot promise a channel the server disabled.
    // Quality reports do not currently populate the replay-fenced, fresh
    // film demand consumed by source sharing. Until that actual observation
    // path is wired, control-off families use finite transfer service too.
    if !advertise_control {
        request.source_telemetry = None;
    }

    if candidate_decoder_caps.is_some() && quality_catalog.is_none() {
        if let (Some(source), Some(caps)) = (source.as_ref(), planning_caps.as_ref()) {
            quality_catalog = Some(
                state
                    .media_pool
                    .quality_catalog(
                        &state,
                        crate::media_pool::QualityCatalogRequest {
                            audio_claim: request.audio_claim.clone(),
                            audio_delivery: request.audio_delivery.clone(),
                            copy_contract: request.kind.copy_contract(),
                            file_id: source.id,
                            source_size: source.size,
                            source_mtime: source.mtime,
                            caps: caps.clone(),
                            audio_index: request.audio_index,
                            audio_offset_ms: request.audio_offset_ms,
                            subtitle_burn: request.subtitle_burn,
                            presentation: request.presentation,
                        },
                    )
                    .await,
            );
            tracing::info!(target: "plurxd::http::hls",
                file_id = id,
                purpose = "optional_metadata",
                "create catalog accounting"
            );
        }
    }
    request.quality_catalog = quality_catalog
        .as_ref()
        .map(|catalog| Arc::new(catalog.clone()));
    let quality_owners: std::collections::HashSet<_> = if candidate_decoder_caps.is_some() {
        quality_catalog
            .as_ref()
            .into_iter()
            .flat_map(|result| result.candidates.iter())
            .filter(|entry| {
                entry.dispatch_supported && (!entry.partial || entry.node_id == state.node_id)
            })
            .map(|entry| entry.node_id.clone())
            .collect()
    } else {
        std::collections::HashSet::new()
    };
    let predecessor_owner = if let Some(previous) = request.previous_session_id.as_deref() {
        crate::media_sessions::read_media_session_route(
            &*state.store,
            crate::media_sessions::RouteReadSite::Verdict,
            previous,
        )
        .await?
        .map(|route| route.owner_node_id)
    } else {
        None
    };
    // The mandatory receive-only decoder snapshot proves the actual worker
    // supports the new owner semantics; parser-only workers refuse dispatch.
    // A retained legacy predecessor may stay on its old owner without claiming
    // the new protocol or requiring fields that owner cannot execute.
    let quality_negotiated = !quality_owners.is_empty()
        && (request.candidate_context.is_some()
            || predecessor_owner
                .as_ref()
                .is_none_or(|owner| quality_owners.contains(owner)));
    #[cfg(target_os = "linux")]
    let exact_fel = request.is_exact_adaptive_fel();
    #[cfg(not(target_os = "linux"))]
    let exact_fel = false;
    let mut worker_request = request.clone();
    worker_request.request_id = Some(incarnation_id.clone());
    if exact_fel {
        worker_request.candidate_context = None;
        worker_request.quality_catalog = None;
    }
    let mut remote_request = RemoteStartRequest {
        retained_output: None,
        retained_output_receiver: Some(1),
        candidate_catalog: request.candidate_context.as_ref().and_then(|context| {
            Some(crate::media_sessions::CandidateCatalogContext {
                catalog_query: context.catalog_query.clone().map(|mut query| {
                    if exact_fel {
                        query.audio_index = request.audio_index;
                        query.audio_offset_ms = request.audio_offset_ms;
                        query.audio_claim = request.audio_claim.clone();
                        query.audio_delivery = request.audio_delivery.clone();
                    }
                    query
                }),
                caps: context.canonical_caps.clone()?,
                candidate: context.selected_candidate.clone(),
                binding: context.planning_binding.clone()?,
            })
        }),
        candidate_id: request
            .candidate_context
            .as_ref()
            .map(|context| context.candidate_id),
        presentation_target: quality_negotiated.then_some(candidate_target).flatten(),
        decoder_caps: (quality_negotiated || exact_fel)
            .then_some(candidate_decoder_caps.clone())
            .flatten(),
        protocol_version: crate::media_pool::PROTOCOL_VERSION,
        incarnation_id: incarnation_id.clone(),
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
            user_id: user.id,
        },
        // The source snapshot a later takeover must match exactly (§7.3). A
        // row we could not read records an impossible snapshot rather than a
        // plausible one, so takeover refuses instead of reproducing a session
        // against a file it never verified.
        source_size: source.as_ref().map_or(0, |f| f.size),
        source_mtime: source.as_ref().map_or(0, |f| f.mtime),
        // Recorded from the same decision the worker will make, so a later
        // takeover can tell whether this URL was ever serving a shape a
        // successor is allowed to continue.
        typeless_playlist: state
            .transcode
            .cluster_playlist_is_typeless(start_plan.as_deref())
            .await,
        library_channel: library_channel.as_ref().map(|purpose| {
            serde_json::to_value(purpose).expect("bounded Library-channel purpose serializes")
        }),
        request: worker_request,
    };
    let mut recipe_json = serde_json::to_string(&remote_request)?;
    if library_channel.is_some() {
        record_channel_session_recipe(
            &state,
            user.id,
            &request_claim_id,
            &incarnation_id,
            &recipe_json,
            RecipeStage::Purpose,
        )
        .await?;
    }
    let placement_deadline = crate::media_pool::create_stage_deadline(START_DEADLINE);

    #[cfg(target_os = "linux")]
    let adaptive_software_source = source.as_ref().filter(|file| {
        #[cfg(all(target_arch = "x86_64", target_env = "gnu"))]
        if !start_plan
            .as_deref()
            .is_some_and(super::start_plan::StartPlan::bounded_origin)
            || !crate::media_sessions::AdaptivePreparePurpose::WholePlannerCreate
                .accepts_recipe(&remote_request)
        {
            return false;
        }
        planning_snapshot.is_some()
            && matches!(
                request.kind,
                crate::transcode::SessionKind::Transcode { .. }
            )
            && request.start_seconds == 0.0
            && request.subtitle_burn.is_none()
            && !request.hdr10
            && !native_subtitles
            && request.continuous_media.is_none()
            // The adaptive software preparation produces a muxed index. A
            // negotiated layout needs the ordinary layout settlement path.
            && request.vod_copy_layout.is_none()
            && request.rolling_hls_layout.is_none()
            && library_channel.is_none()
            && file.dolby_vision.is_empty()
    });
    #[cfg(target_os = "linux")]
    let needs_adaptive_software_prepare = |offer: &crate::media_pool::MediaOffer| {
        // The ordinary local start revalidates the selected cache and binds
        // the real retained owner. Adaptive prepare only owns a new R.
        offer.eligible
            && offer.encoder == "software"
            && !(offer.node_id == state.node_id && offer.cache_hit)
            && (!cfg!(all(target_arch = "x86_64", target_env = "gnu"))
                || offer.whole_planner_quote.is_some())
    };
    #[cfg(target_os = "linux")]
    let mut ranked_software_offers = None;
    let candidate_owner = request
        .candidate_context
        .as_ref()
        .and_then(|context| context.owner_node_id.clone());
    let mut owner_candidates = if let Some(owner) = candidate_owner.clone().or(pinned_owner) {
        vec![owner]
    } else if !state
        .media_pool
        .remote_placement_ready(&state, start_plan.as_deref())
        .await
    {
        vec![state.node_id.clone()]
    } else {
        let offer_source = source.as_ref().ok_or(ApiError::NotFound("file"))?;
        match MediaOfferRequest::new(
            offer_source,
            height,
            (request.start_seconds * 1_000.0).round().max(0.0) as i64,
            request.audio_index,
            request.subtitle_burn,
            request.hdr10,
            crate::transcode::split_copy_eligible(&request, offer_source),
        ) {
            Ok(offer_request) => {
                #[cfg(target_os = "linux")]
                let offer_request = {
                    let mut offer_request = offer_request;
                    if adaptive_software_source.is_some() {
                        offer_request.bounded_planning = true;
                        offer_request.finite_service = planning_snapshot
                            .as_ref()
                            .and_then(|snapshot| remote_request.finite_service_request(snapshot));
                    }
                    offer_request
                };
                let offers = state.media_pool.offers(&state, offer_request).await.offers;
                #[cfg(target_os = "linux")]
                if adaptive_software_source.is_some() {
                    ranked_software_offers = Some(
                        offers
                            .iter()
                            .filter(|offer| needs_adaptive_software_prepare(offer))
                            .map(|offer| (offer.node_id.clone(), offer.whole_planner_quote.clone()))
                            .collect(),
                    );
                }
                offers.into_iter().filter(|offer| offer.eligible).fold(
                    Vec::new(),
                    |mut candidates, offer| {
                        if !candidates.contains(&offer.node_id) {
                            candidates.push(offer.node_id);
                        }
                        candidates
                    },
                )
            }
            Err(_) => Vec::new(),
        }
    };
    if quality_negotiated {
        owner_candidates.retain(|owner| quality_owners.contains(owner));
    }
    // Cold snapshots and one-node recovery retain the established local
    // behavior. A non-empty ranked list is authoritative: an ineligible local
    // offer must not bypass an eligible peer or capacity refusal.
    if owner_candidates.is_empty() {
        owner_candidates.push(state.node_id.clone());
    }
    #[cfg(target_os = "linux")]
    if exact_fel {
        if planning_snapshot.is_none() || native_subtitles || library_channel.is_some() {
            return Err(ApiError::Conflict(
                "exact FEL preparation has no supported source plan".into(),
            ));
        }
        owner_candidates = state.media_pool.adaptive_fel_workers(&state, false).await;
        if owner_candidates.is_empty() {
            return Err(ApiError::ServiceUnavailable(
                "no eligible worker advertises exact FEL preparation".into(),
            ));
        }
    }
    let exact_local_hardware = owner_candidates.as_slice() == [state.node_id.as_str()]
        && candidate_owner.as_deref() == Some(state.node_id.as_str())
        && activation_predecessor.is_none()
        && matches!(&purpose, ServiceCreatePurpose::Native)
        && remote_request.initial_hardware_start_shape()
        && start_plan.as_ref().is_some_and(|plan| {
            plan.setting(plurx_core::store::keys::CLUSTER_MEDIA_POOL_ENABLED) == Some("1")
        });
    #[cfg(target_os = "linux")]
    let adaptive_software_offers: std::collections::HashMap<
        String,
        Option<crate::media_pool::AdaptiveWorkerQuote>,
    > = if let Some(offers) = ranked_software_offers {
        offers
    } else if let Some(file) = adaptive_software_source {
        match MediaOfferRequest::new(
            file,
            height,
            0,
            request.audio_index,
            request.subtitle_burn,
            request.hdr10,
            crate::transcode::split_copy_eligible(&request, file),
        ) {
            Ok(mut offer) => {
                offer.bounded_planning = true;
                let offers = if exact_local_hardware {
                    // This classification concerns just the selected local
                    // worker. Peer discovery belongs to its Busy result.
                    let deadline = placement_deadline.min(
                        crate::media_pool::create_stage_deadline(crate::media_pool::OFFER_DEADLINE),
                    );
                    tokio::time::timeout_at(
                        deadline,
                        crate::media_pool::local_offer(&state, &offer),
                    )
                    .await
                    .ok()
                    .into_iter()
                    .collect()
                } else {
                    state.media_pool.offers(&state, offer).await.offers
                };
                offers
                    .into_iter()
                    .filter(|offer| needs_adaptive_software_prepare(offer))
                    .map(|offer| (offer.node_id, offer.whole_planner_quote))
                    .collect()
            }
            Err(_) => std::collections::HashMap::new(),
        }
    } else {
        std::collections::HashMap::new()
    };
    // The ordinary catalog names the preferred owner. Only the initial
    // local owner may try one second, positively compatible hardware peer,
    // and only after its own actual pre-native capacity refusal.
    #[cfg(target_os = "linux")]
    let software_owns_start = adaptive_software_offers.contains_key(&state.node_id);
    #[cfg(not(target_os = "linux"))]
    let software_owns_start = false;
    let compatible_hardware_peers: std::collections::HashSet<_> =
        if exact_local_hardware && !software_owns_start {
            let exact = remote_request
                .candidate_catalog
                .as_ref()
                .expect("checked candidate");
            quality_catalog
                .as_ref()
                .into_iter()
                .flat_map(|catalog| &catalog.candidates)
                .filter(|row| {
                    row.node_id != state.node_id
                        && row.dispatch_supported
                        && !row.partial
                        && row.candidate.decoder_compatible
                        && row.candidate.id == exact.candidate.id
                        && row.candidate.recipe_digest == exact.candidate.recipe_digest
                        && row.candidate.planned_codec == exact.candidate.planned_codec
                        && row.binding.as_ref() == Some(&exact.binding)
                })
                .map(|row| row.node_id.as_str())
                .collect()
        } else {
            std::collections::HashSet::new()
        };
    let mut initial_hardware = if compatible_hardware_peers.is_empty() {
        None
    } else {
        crate::vodserve::InitialHardwareStart::local(placement_deadline)
            .and_then(|start| Some((start.grant_cutoff_unix_ms()?, start)))
    };
    crate::media_pool::mark_create_phase("placement");

    let mut started = None;
    let mut last_error = None;
    #[cfg(target_os = "linux")]
    let mut adaptive_selection: Option<AdaptiveOriginPrepared> = None;
    #[cfg(target_os = "linux")]
    let mut adaptive_context: Option<AdaptiveOriginContext> = None;
    // A refused plan is refuted for every candidate (review S1); a start
    // with no binding is confirmed at Authority once before a remote owner
    // takes it (review S2).
    let mut placement_ended = false;
    let mut unbound_confirmed = false;
    #[cfg(target_os = "linux")]
    let consider_local_trial =
        if !exact_fel && owner_candidates.as_slice() == [state.node_id.as_str()] {
            state.live_tv.local_dvr_trial_authority()
        } else {
            None
        };
    let mut pending_candidates = std::collections::VecDeque::from(owner_candidates);
    // Activity shows who was asked and why each one passed (cluster feature
    // visibility, "Activity roles").
    let placement_log = crate::http::internal_activity::PlacementLog::default();
    while let Some(candidate) = pending_candidates.pop_front() {
        if tokio::time::Instant::now() >= placement_deadline {
            last_error = Some(create_still_starting(
                "media worker placement exceeded its common deadline",
            ));
            break;
        }
        if initial_hardware
            .as_ref()
            .is_some_and(|(_, start)| !start.entry_is_live())
        {
            last_error = Some(create_still_starting(HARDWARE_CUTOFF_EXPIRED));
            break;
        }
        let initial_hardware_cutoff = initial_hardware.as_ref().map(|(cutoff, _)| *cutoff);
        #[cfg(target_os = "linux")]
        let software_offer = adaptive_software_offers.get(&candidate);
        #[cfg(target_os = "linux")]
        let whole_planner_offer = software_offer
            .filter(|_| !exact_fel && cfg!(all(target_arch = "x86_64", target_env = "gnu")))
            .and_then(Option::as_ref);
        #[cfg(target_os = "linux")]
        let adaptive_quote =
            if initial_hardware_cutoff.is_none() && (exact_fel || software_offer.is_some()) {
                if let Some(quote) = whole_planner_offer {
                    Some(quote.clone())
                } else {
                    tokio::time::timeout_at(
                        placement_deadline,
                        state.media_pool.adaptive_worker_quote(&state, &candidate),
                    )
                    .await
                    .map_err(|_| {
                        ApiError::ServiceUnavailable(
                            "adaptive worker quote exceeded the original placement deadline".into(),
                        )
                    })?
                }
            } else {
                None
            };
        #[cfg(target_os = "linux")]
        if initial_hardware_cutoff.is_none()
            && (exact_fel || software_offer.is_some())
            && adaptive_quote.is_none()
        {
            // A peer whose own admission cannot admit is passed over here;
            // that is a refusal of remote placement, not a silent skip.
            if candidate != state.node_id {
                if let Some(admission) = state
                    .media_pool
                    .peer_admission(&candidate)
                    .await
                    .filter(|admission| !admission.can_admit)
                {
                    crate::media_pool::REMOTE_PLACEMENT_NOTES.sync_scope(
                        placement_log.notes(),
                        || {
                            crate::media_pool::record_remote_placement(
                                crate::media_pool::RemotePlacementOutcome::AdmissionRefused,
                                &candidate,
                                &crate::cluster_features::admission_detail(&admission),
                            );
                        },
                    );
                }
            }
            last_error = Some(ApiError::ServiceUnavailable(format!(
                "media worker {candidate} has no current adaptive admission quote"
            )));
            continue;
        }
        #[cfg(target_os = "linux")]
        if let Some(quote) = adaptive_quote {
            use crate::media_sessions::AdaptivePreparePurpose;
            let purpose = if whole_planner_offer.is_some() {
                AdaptivePreparePurpose::WholePlannerCreate
            } else {
                AdaptivePreparePurpose::Create
            };
            // A peer this create could never grant is passed over BEFORE
            // Claim or Register, so no remote P/M is charged and the next
            // candidate -- local included -- places exactly as it would
            // without that peer.
            if let Some(error) =
                crate::media_pool::REMOTE_PLACEMENT_NOTES.sync_scope(placement_log.notes(), || {
                    adaptive_retry::remote_candidate_refusal(
                        &state.node_id,
                        &candidate,
                        placement_deadline,
                    )
                })
            {
                last_error = Some(error);
                continue;
            }
            // The root claim has entered the versioned attempt protocol.
            // A failed or uncertain result never falls through to legacy.
            request_guard.disarm();
            let prepare = crate::admission::CONSIDER_LOCAL_PLAYBACK_TRIAL.scope(
                consider_local_trial.clone(),
                prepare_adaptive_origin(
                    &state,
                    &mut adaptive_context,
                    &candidate,
                    quote,
                    source.as_ref().expect("adaptive source was checked"),
                    planning_snapshot
                        .as_ref()
                        .expect("adaptive snapshot was checked"),
                    &remote_request,
                    &request_claim_id,
                    &incarnation_id,
                    &fingerprint,
                    &recovery_epoch,
                    activation_predecessor.as_ref(),
                    expected_predecessor_incarnation_id.as_deref(),
                    recorded_ask_revision,
                    original_claim_deadline_ms,
                    placement_deadline,
                    purpose,
                ),
            );
            let selection = crate::media_pool::REMOTE_PLACEMENT_NOTES
                .scope(placement_log.notes(), prepare)
                .await;
            let mut selection = match selection {
                Ok(selection) => {
                    if candidate != state.node_id {
                        crate::media_pool::record_remote_placement(
                            crate::media_pool::RemotePlacementOutcome::Placed,
                            &candidate,
                            "",
                        );
                    }
                    selection
                }
                Err(AdaptiveOriginFailure::NextWorker(error)) => {
                    last_error = Some(error);
                    continue;
                }
                Err(
                    AdaptiveOriginFailure::Hold(error)
                    | AdaptiveOriginFailure::SettledDeferredFelCapacity(error),
                ) => return Err(error),
            };
            // The parsed preview's actual capacities were checked before
            // retention. Admit the second and final origin holder BEFORE
            // cloning preview/recipe-derived data into the create frame.
            adaptive_origin_funding = Some(
                selection
                    ._reply_permit
                    .as_mut()
                    .ok_or_else(|| {
                        ApiError::ServiceUnavailable(
                            "adaptive origin response funding is absent".into(),
                        )
                    })?
                    .fork_origin()
                    .map_err(|_| {
                        ApiError::ServiceUnavailable(
                            "adaptive origin response handoff refused".into(),
                        )
                    })?,
            );
            let info = selection.preview.clone();
            let generation = selection.worker.serving_generation;
            adaptive_selection = Some(selection);
            started = Some((candidate, info, None, Some(generation), None));
            break;
        }
        #[cfg(target_os = "linux")]
        if adaptive_context.is_some() {
            last_error = Some(ApiError::ServiceUnavailable(
                "adaptive request has no further eligible quoted worker".into(),
            ));
            continue;
        }
        let mut initial_hardware_busy = false;
        let result = if candidate == state.node_id {
            if !ingress_serving_authority.is_current(ingress_serving_generation) {
                last_error = Some(create_owner_transition(
                    "the local media worker has no serving authority",
                ));
                continue;
            }
            let admitted_serving_generation = ingress_serving_generation;
            // Session creation owns a child process before publishing the map
            // entry. An owned task reaches a verdict even if this request is
            // cancelled, and its returned guard cleans the exact late worker
            // if nobody receives it.
            let transcode = Arc::clone(&state.transcode);
            let worker_request = remote_request.request.clone();
            let user_name = user.username.clone();
            let guard_state = state.clone();
            let guard_owner = candidate.clone();
            let guard_incarnation = incarnation_id.clone();
            let guard_request = request_claim_id.clone();
            let guard_user = user.id;
            let worker_recovery = crate::transcode::SessionRecoveryIdentity {
                principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                    user_id: user.id,
                },
                incarnation_id: incarnation_id.clone(),
                recovery_epoch: recovery_epoch.clone(),
            };
            let worker_serving_authority = ingress_serving_authority.clone();
            let worker_plan = start_plan.clone();
            let initial_hardware = initial_hardware.as_ref().map(|(_, start)| start.clone());
            let mut start_task = crate::media_pool::spawn_create_worker(async move {
                let worker_start = transcode.create_cluster_session(
                    &worker_request,
                    &worker_recovery,
                    &user_name,
                    placement_deadline,
                    admitted_serving_generation,
                    worker_plan.as_deref(),
                );
                let started = crate::vodserve::INITIAL_HARDWARE_START
                    .scope(initial_hardware, worker_start)
                    .await?;
                let crate::transcode::ClusterSessionStart {
                    mut info,
                    replacement,
                    created,
                } = started;
                let degraded_processing = info.degraded_processing.take();
                let session_id = info.session_id.clone();
                let response = RemoteStartResponse::from(info);
                let guard = Some(if created {
                    StartedSessionGuard::new(
                        guard_state,
                        guard_owner,
                        guard_incarnation,
                        session_id,
                        plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                            user_id: guard_user,
                        },
                        guard_request,
                        Some(replacement),
                    )
                } else {
                    StartedSessionGuard::recovered(
                        guard_state,
                        guard_owner,
                        guard_incarnation,
                        session_id,
                        plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                            user_id: guard_user,
                        },
                        guard_request,
                        Some(replacement),
                    )
                });
                if !worker_serving_authority.is_current(admitted_serving_generation) {
                    return Err(crate::transcode::serving_fence_error(
                        "the local worker lost authority before shared-cache pinning",
                    ));
                }
                Ok((
                    response,
                    guard,
                    Some(admitted_serving_generation),
                    degraded_processing,
                ))
            });
            match tokio::time::timeout_at(placement_deadline, &mut start_task).await {
                Ok(Ok(result)) => result.map_err(|error| {
                    initial_hardware_busy =
                        crate::transcode::is_initial_hardware_capacity_error(&error);
                    session_start_error(id, error)
                }),
                Ok(Err(error)) => Err(ApiError::Internal(format!(
                    "local media worker task failed: {error}"
                ))),
                Err(_) => {
                    // The placement deadline is the owner's, not the viewer's:
                    // this create owns its claim, so it reaches here only when
                    // the claim's own window is spent and no activation could
                    // still land inside it. The late worker is abandoned — its
                    // dropped guard stops it and settles the claim — and a
                    // retry starts afresh rather than joining a dead owner.
                    tokio::spawn(async move {
                        // Dropping a successful output drops its armed guard.
                        let _ = start_task.await;
                    });
                    Err(create_still_starting(
                        "local media worker exceeded the placement deadline",
                    ))
                }
            }
        } else {
            if initial_hardware_cutoff.is_some()
                && !ingress_serving_authority.is_current(ingress_serving_generation)
            {
                last_error = Some(create_owner_transition(HARDWARE_INGRESS_LOST));
                break;
            }
            if remote_request.candidate_catalog.is_none() && !unbound_confirmed {
                if let Some(plan) = start_plan.as_deref() {
                    if let Err(error) =
                        super::start_plan::confirm_unbound_remote(&state.applied, plan).await
                    {
                        last_error = Some(error);
                        break;
                    }
                }
                unbound_confirmed = true;
            }
            remote_request.retained_output_receiver = state
                .media_pool
                .retained_output_receiver(&candidate)
                .await
                .then_some(1);
            let remote_upgrade = if processed_upgrade_applies
                && library_channel.is_none()
                && state
                    .media_pool
                    .remote_processed_upgrade_receiver(&candidate)
                    .await
            {
                super::processed_upgrade::RemoteUpgrade::from_ingress(
                    &request,
                    hdr10_requested,
                    candidate_auto_policy,
                    identity.as_ref(),
                    network_prior.as_ref(),
                    link_receipts::requested_receipt(&headers),
                )
            } else {
                None
            };
            let remote_start = if let Some((cutoff, start)) = initial_hardware.as_ref() {
                if !ingress_serving_authority.is_current(ingress_serving_generation) {
                    last_error = Some(create_owner_transition(HARDWARE_INGRESS_LOST));
                    break;
                }
                if start.grant_cutoff_unix_ms().is_none() {
                    last_error = Some(create_still_starting(HARDWARE_CUTOFF_EXPIRED));
                    break;
                }
                // Only typed local Busy transfers this one attempt. A lost
                // hardware peer reply ends placement with ownership unsettled.
                state
                    .media_sessions
                    .start_remote(
                        &candidate,
                        &remote_request,
                        None,
                        placement_deadline,
                        Some(*cutoff),
                        || {
                            use crate::media_sessions::RemoteStartFailure;
                            if !ingress_serving_authority.is_current(ingress_serving_generation) {
                                return Err(RemoteStartFailure::IngressFenced);
                            }
                            // Recheck strict grant authority without minting a later wire cutoff.
                            if start.grant_cutoff_unix_ms().is_none() {
                                return Err(RemoteStartFailure::OriginalDeadlineExpired);
                            }
                            Ok(())
                        },
                    )
                    .await
            } else {
                // Ordinary remote creation can recover a lost reply from
                // the same worker under this request's original incarnation.
                crate::media_sessions::start_remote_recovering_lost_reply(
                    placement_deadline,
                    || {
                        state.media_sessions.start_remote(
                            &candidate,
                            &remote_request,
                            remote_upgrade.as_ref(),
                            placement_deadline,
                            None,
                            || Ok(()),
                        )
                    },
                )
                .await
            };
            if let Err(failure) = &remote_start {
                placement_ended = super::start_plan::ends_placement(failure);
            }
            match remote_start {
                Ok(started) => {
                    let target_generation = started.info.activation_generation;
                    let guard = match started.ownership {
                        crate::media_sessions::RemoteSessionStartOwnership::Created
                        | crate::media_sessions::RemoteSessionStartOwnership::Recovered => {
                            Some(StartedSessionGuard::claim_only(
                                state.clone(),
                                candidate.clone(),
                                incarnation_id.clone(),
                                started.info.session_id.clone(),
                                plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
                                    user_id: user.id,
                                },
                                request_claim_id.clone(),
                            ))
                        }
                        crate::media_sessions::RemoteSessionStartOwnership::LegacyAmbiguous => {
                            return Err(ApiError::ServiceUnavailable(format!(
                                "media worker {candidate} does not support safe activation ownership"
                            )));
                        }
                    };
                    let Some(target_generation) = target_generation else {
                        return Err(ApiError::ServiceUnavailable(format!(
                            "media worker {candidate} did not return an activation generation"
                        )));
                    };
                    Ok((started.info, guard, Some(target_generation), None))
                }
                // The worker cannot take this start now. Every 503 its start
                // route answers is one a retry can outlive, so it is the
                // waitable answer here too rather than a codeless one.
                Err(crate::media_sessions::RemoteStartFailure::Unavailable) => {
                    Err(ApiError::TypedRetry {
                        status: StatusCode::SERVICE_UNAVAILABLE,
                        code: "transcode_capacity_pending",
                        message: format!("media worker {candidate} cannot take this start now"),
                        retry_after_seconds: crate::transcode::CAPACITY_RETRY_AFTER_MS
                            .div_ceil(1_000),
                    })
                }
                Err(crate::media_sessions::RemoteStartFailure::Terminal(code)) => {
                    Err(ApiError::typed(
                        StatusCode::SERVICE_UNAVAILABLE,
                        code,
                        format!("media worker {candidate} cannot take this start"),
                    ))
                }
                Err(crate::media_sessions::RemoteStartFailure::IngressFenced) => {
                    Err(create_owner_transition(HARDWARE_INGRESS_LOST))
                }
                Err(crate::media_sessions::RemoteStartFailure::OriginalDeadlineExpired) => {
                    Err(create_still_starting(HARDWARE_CUTOFF_EXPIRED))
                }
                Err(crate::media_sessions::RemoteStartFailure::Transport(error)) => {
                    Err(create_owner_transition(format!(
                        "media worker {candidate} could not start the session: {error:?}"
                    )))
                }
                // The worker's plan at this create's binding differs from
                // this node's even at Authority (D3b, contract §4.3): this
                // replica may be the stale side, so its view closes, no
                // further candidate is offered the refuted plan (placement
                // ends below), and the viewer's retry plans from Authority.
                Err(crate::media_sessions::RemoteStartFailure::PlanChanged) => Err(
                    super::start_plan::remote_plan_refused(&state.applied, &candidate),
                ),
            }
        };
        let hardware_peer = if let Some((_, start)) = initial_hardware
            .as_ref()
            .filter(|_| candidate == state.node_id)
        {
            initial_hardware_peer_after_busy(
                initial_hardware_busy,
                || ingress_serving_authority.is_current(ingress_serving_generation),
                async {
                    start.grant_cutoff_unix_ms()?;
                    let source = source.as_ref()?;
                    let offer = MediaOfferRequest::new(
                        source,
                        height,
                        (request.start_seconds * 1_000.0).round().max(0.0) as i64,
                        request.audio_index,
                        request.subtitle_burn,
                        request.hdr10,
                        crate::transcode::split_copy_eligible(&request, source),
                    )
                    .ok()?;
                    tokio::time::timeout_at(
                        placement_deadline,
                        state.media_pool.offers(&state, offer),
                    )
                    .await
                    .ok()?
                    .offers
                    .into_iter()
                    .find(|offer| {
                        offer.eligible
                            && offer.initial_hardware_vod
                            && compatible_hardware_peers.contains(offer.node_id.as_str())
                    })
                    .map(|offer| offer.node_id)
                },
            )
            .await?
        } else {
            None
        };
        match result {
            Ok((info, guard, serving_generation, degraded))
                if info.is_valid()
                    && (initial_hardware_cutoff.is_none()
                        || candidate == state.node_id
                        || info.vod) =>
            {
                started = Some((candidate, info, guard, serving_generation, degraded));
                break;
            }
            Ok((_info, _guard, _serving_generation, _degraded)) => {
                // The armed guard aborts an invalid local result just as the
                // peer transport rejects and aborts an invalid remote result.
                tracing::warn!(
                    target: "plurxd::http::hls",
                    owner_node_id = %candidate,
                    "media worker returned an invalid start contract"
                );
                last_error = Some(ApiError::ServiceUnavailable(format!(
                    "media worker {candidate} returned an invalid start contract"
                )));
                if initial_hardware_cutoff.is_some() {
                    break;
                }
            }
            Err(error) => {
                tracing::debug!(
                    target: "plurxd::http::hls",
                    owner_node_id = %candidate, "media worker start attempt failed"
                );
                last_error = Some(error);
                if placement_ended {
                    break;
                }
                if let Some((_, start)) = initial_hardware.as_ref() {
                    if !initial_hardware_busy || candidate != state.node_id {
                        break;
                    }
                    if !start.entry_is_live() {
                        last_error = Some(create_still_starting(HARDWARE_CUTOFF_EXPIRED));
                        break;
                    }
                    if let Some(peer) =
                        hardware_peer.filter(|_| start.grant_cutoff_unix_ms().is_some())
                    {
                        pending_candidates.push_back(peer);
                    } else {
                        // Busy precedes all local producer/reader effects.
                        // Without a signed peer, ordinary local admission may
                        // still proceed on the original claim and cutoff.
                        initial_hardware = None;
                        pending_candidates.push_back(candidate);
                    }
                }
            }
        }
    }
    crate::media_pool::mark_create_phase("dispatch");
    let Some((owner_node_id, info, guard, local_serving_generation, degraded_processing)) = started
    else {
        return Err(last_error
            .unwrap_or_else(|| create_owner_transition("no eligible media worker was available")));
    };
    placement_log.placed(
        &info.session_id,
        &owner_node_id,
        &state.node_id,
        crate::delivery::client_label(&headers),
    );
    #[cfg(target_os = "linux")]
    let adaptive_selected = adaptive_selection.is_some();
    #[cfg(not(target_os = "linux"))]
    let adaptive_selected = false;
    #[cfg(target_os = "linux")]
    if let Some(selected) = adaptive_selection.as_ref() {
        incarnation_id = selected.claim.key.route_incarnation_id.to_string();
        let parsed: RemoteStartRequest = serde_json::from_str(&selected.selected_recipe_json)?;
        if parsed
            .requested_heap_bytes()
            .and_then(|n| n.checked_add(std::mem::size_of::<RemoteStartRequest>()))
            .is_none_or(|n| {
                n > plurx_core::adaptive_resources::runtime::attempt_root::ENVELOPE_BYTES
            })
        {
            return Err(ApiError::ServiceUnavailable(
                "adaptive origin decoded recipe exceeds its actual capacity partition".into(),
            ));
        }
        if parsed.request.is_exact_adaptive_fel() {
            let actual = parsed.candidate_catalog.as_ref().ok_or_else(|| {
                ApiError::Conflict("the selected FEL worker has no actual candidate".into())
            })?;
            let context = request
                .candidate_context
                .as_mut()
                .ok_or_else(|| ApiError::Conflict("the selected FEL intent disappeared".into()))?;
            context.candidate_id = actual.candidate.id;
            context.recipe_digest = actual.candidate.recipe_digest;
            context.selected_candidate = actual.candidate.clone();
            context.owner_node_id = Some(selected.worker.node_id.clone());
            // Any origin link receipt is tied to the old worker's exact
            // identity and cannot be transferred to this output.
            link_source_binding = None;
        }
        remote_request = parsed;
    }
    request_guard.disarm();
    if let Some(reason) = degraded_processing {
        // The worker served the ordinary request the processed candidate
        // enhanced. Everything written or answered from here describes that
        // request: its candidate identity, its link binding and its recipe.
        let ordinary = request
            .candidate_context
            .as_ref()
            .and_then(|context| context.ordinary_request.as_deref())
            .cloned()
            .ok_or_else(|| {
                ApiError::Internal(
                    "the worker degraded a processed start that carried no ordinary request"
                        .to_owned(),
                )
            })?;
        processing_decline.get_or_insert_with(|| reason.to_string());
        plan_notes.push(processing_declined_note(&reason));
        request = ordinary;
        candidate_route = request
            .candidate_context
            .as_ref()
            .map(|context| context.selected_candidate.route);
        link_source_binding = ordinary_link_source_binding.take();
        remote_request.candidate_catalog = request.candidate_context.as_ref().and_then(|context| {
            Some(crate::media_sessions::CandidateCatalogContext {
                catalog_query: context.catalog_query.clone(),
                caps: context.canonical_caps.clone()?,
                candidate: context.selected_candidate.clone(),
                binding: context.planning_binding.clone()?,
            })
        });
        remote_request.candidate_id = request
            .candidate_context
            .as_ref()
            .map(|context| context.candidate_id);
        let mut worker_request = request.clone();
        worker_request.request_id = Some(incarnation_id.clone());
        remote_request.request = worker_request;
    }
    if !ingress_serving_authority.is_current(ingress_serving_generation) {
        return Err(ApiError::ServiceUnavailable(
            "the ingress node lost serving authority during worker placement".to_owned(),
        ));
    }
    if owner_node_id == state.node_id && !adaptive_selected {
        let provisional_pin_ms =
            i64::try_from(REMOTE_ACTIVATION_CONFIRMATION_WINDOW.as_millis()).unwrap_or(i64::MAX);
        if !pin_shared_session_for_local_start(
            placement_deadline,
            state.transcode.pin_shared_session(
                &info.session_id,
                &incarnation_id,
                1,
                unix_ms().saturating_add(provisional_pin_ms),
            ),
        )
        .await?
        {
            return Err(ApiError::ServiceUnavailable(
                "shared cache generation changed before session activation".to_owned(),
            ));
        }
        if owner_node_id == state.node_id
            && local_serving_generation
                .is_some_and(|generation| !ingress_serving_authority.is_current(generation))
        {
            return Err(ApiError::ServiceUnavailable(
                "the local media worker lost serving authority before activation".to_owned(),
            ));
        }
    }
    if !ingress_serving_authority.is_current(ingress_serving_generation) {
        return Err(ApiError::ServiceUnavailable(
            "the ingress node lost serving authority before owner assignment".to_owned(),
        ));
    }
    if !adaptive_selected {
        match tokio::time::timeout(
            OWNER_ASSIGNMENT_DEADLINE,
            state.store.assign_media_session_request_owner(
                &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: user.id },
                &request_claim_id,
                &incarnation_id,
                &owner_node_id,
                unix_ms(),
            ),
        )
        .await
        {
            Ok(Ok(true)) => {}
            Ok(Ok(false)) => {
                // The armed guard aborts the exact worker and fails this claim.
                return Err(ApiError::ServiceUnavailable(
                    "session ownership changed while placement was being committed".to_owned(),
                ));
            }
            Ok(Err(error)) => {
                return Err(session_store_error(
                    "assigning the media-session owner",
                    error,
                ));
            }
            Err(_) => {
                return Err(ApiError::ServiceUnavailable(
                    "session ownership assignment timed out".to_owned(),
                ));
            }
        }
    }
    if !ingress_serving_authority.is_current(ingress_serving_generation) {
        return Err(ApiError::ServiceUnavailable(
            "the ingress node lost serving authority before session activation".to_owned(),
        ));
    }
    // The grade the session actually built, not the one the body asked for:
    // the server refuses the HDR10 rung for a source or a rung that cannot
    // prove it, and the badge has to follow the encoder.
    let (delivered, delivered_profile) = session_delivered_processing_shape(
        source.as_ref(),
        &info.kind,
        info.grade,
        info.processed_dv_profile,
    );
    // A session being created is playback beginning — the honest moment for
    // the scrobble that used to fire from `/decision`. Read the normalized
    // route from the result: a bound Auto stall may have changed a copy request
    // into a lower transcode before the session was spawned.
    let method = match info.kind {
        crate::transcode::SessionKind::Copy { .. } => crate::delivery::Method::HlsCopy,
        crate::transcode::SessionKind::Transcode { .. } => crate::delivery::Method::Transcode,
    };
    let matching_vod = info.vod
        && remote_request
            .request
            .vod_copy_layout
            .as_ref()
            .is_some_and(|layout| {
                layout.encoded()
                    == matches!(info.kind, crate::transcode::SessionKind::Transcode { .. })
            });
    if !remote_request
        .request
        .seal_vod_copy_layout(info.vod_copy_layout.clone(), matching_vod)
    {
        return Err(ApiError::ServiceUnavailable(
            "the media worker did not seal the VOD copy layout".to_owned(),
        ));
    }
    request.split_audio = remote_request.request.split_audio;
    if let Some(layout) = info.rolling_hls_layout.clone() {
        remote_request.request.seal_rolling_delivery(
            layout,
            info.kind,
            info.audio_delivery.clone(),
        );
    }
    let native_split_master = request.transport.as_deref() == Some("native")
        && request
            .candidate_context
            .as_deref()
            .and_then(|context| context.canonical_caps.as_ref())
            .and_then(|caps| caps.hls_hevc_sample_entries.as_ref())
            .is_some_and(|entries| entries.iter().any(|entry| entry == "hev1"));
    let playlist_url =
        if request.continuous_media.is_some() || native_subtitles || native_split_master {
            // Give the multivariant playlist its own path. AVPlayer caches HLS
            // resources by URL and can otherwise conflate `index.m3u8?native=1`
            // with the child `index.m3u8` media playlist referenced by that
            // master. Keep the query form in `playlist` for clients holding an
            // older session response, but new sessions use the unambiguous path.
            let master = format!("/api/v1/hls/{}/master.m3u8", info.session_id);
            match native_subtitle {
                Some(index) => format!("{master}?subtitle={index}"),
                None => master,
            }
        } else {
            info.playlist_url
        };
    remote_request.retained_output = info.retained_output.clone();
    recipe_json = serde_json::to_string(&remote_request)?;
    #[cfg(target_os = "linux")]
    if let Some(selected) = adaptive_selection.as_ref() {
        recipe_json = selected.selected_recipe_json.clone();
    }
    let measured_candidate_outputs = if let (true, Some(_), Some(catalog)) = (
        quality_negotiated,
        candidate_decoder_caps.as_ref(),
        quality_catalog.as_ref(),
    ) {
        link_receipts::create_response_measured_outputs(
            &state.node_id,
            catalog,
            &request,
            info.audio_delivery.as_ref(),
            link_receipts::advisory_deadline(),
        )
    } else {
        None
    };
    if let Some(outputs) = measured_candidate_outputs.as_deref() {
        state.transcode.note_catalog_measurements_used(outputs);
    }
    let effective_processing =
        super::control::current_dv_report(&state, &info.session_id, &incarnation_id).await;
    let title_scan = session_title_scan(&state, source.as_ref()).await;
    let enhancement = session_enhancement_with_title(
        source.as_ref(),
        &info.kind,
        info.grade,
        info.processed_dv_profile,
        info.processed_fel,
        effective_processing.as_ref(),
        planning_snapshot,
        processing_decline.as_deref(),
        title_scan.as_ref(),
    );
    let hdr10plus = session_hdr10plus_rows(
        source.as_ref(),
        &info.kind,
        info.grade,
        info.hdr10plus_carried,
        info.hdr10plus_generated,
        hdr10plus_display,
    );
    let response = StartResponse {
        processed_upgrade: None,
        enhancement,
        hdr10plus,
        effective_processing,
        delivered_audio: info.audio_delivery.clone(),
        display_aware_auto_protocol: quality_negotiated.then(|| "route-v1".to_owned()),
        quality_candidate_id: request
            .candidate_context
            .as_ref()
            .map(|context| context.candidate_id),
        measured_candidate_outputs,
        quality_catalog_status: quality_catalog.as_ref().map(
            |catalog| serde_json::json!({"complete": catalog.complete, "causes": catalog.causes}),
        ),
        quality_candidates: quality_negotiated
            .then(|| public_quality_candidates(quality_catalog.as_ref(), &state.node_id)),
        session_id: info.session_id.clone(),
        playlist_url,
        duration_ms: info.duration_ms,
        start_seconds: info.start_seconds,
        media_origin_ms: Some((info.media_origin_seconds * 1000.0).round() as i64),
        height: info.target_height,
        encoder: info.encoder.clone(),
        vod: info.vod,
        startup_seek_ready_ms: if owner_node_id == state.node_id && info.vod {
            state.transcode.vod_startup_seek_ready_ms(
                &info.session_id,
                (request.start_seconds * 1_000.0).round() as i64,
            )
        } else {
            None
        },
        // Capped at what this node can actually serve for this file, not just
        // at the source height: an advertised rung is a promise, and the web
        // ABR controller upgrades into any rung the ladder lists. See
        // `capability_height_ceiling`.
        ladder: crate::transcode::advertised_ladder_with_audio(
            source_height,
            ladder_ceiling,
            info.audio_delivery.as_ref(),
        ),
        prior_kbps: super::super::stream::prior_for_candidate_policy(
            network_prior.as_ref(),
            candidate_auto_policy && request.candidate_context.is_some(),
        )
        .and_then(|prior| prior.sustained_kbps),
        delivered_dynamic_range: delivered.map(str::to_owned),
        delivered_dolby_vision_profile: delivered_profile,
        control: advertise_control.then(|| {
            crate::playback_control::ControlBootstrap::new(
                &info.session_id,
                &incarnation_id,
                1,
                info.control_lease_timeout_ms,
            )
            .expect("new media-session owner epochs begin at one")
        }),
        plan_notes: delivered_plan_notes(plan_notes, &request),
    };
    // `response_json` is the canonical durable session recipe/response. Keep
    // channel purpose in that row so restart and owner takeover cannot turn a
    // following session into ordinary VOD. `StartResponse` deliberately
    // ignores additive fields, preserving every existing recovery reader.
    let response_json =
        if library_channel.is_some() || planning_caps.is_some() || planning_overrides.is_some() {
            let mut value = serde_json::to_value(&response)?;
            let object = value
                .as_object_mut()
                .expect("StartResponse serializes as an object");
            if let Some(purpose) = library_channel.as_ref() {
                object.insert("library_channel".to_owned(), serde_json::to_value(purpose)?);
            }
            if let Some(caps) = planning_caps.as_ref() {
                object.insert(
                    PLANNING_CAPS_RESPONSE_FIELD.to_owned(),
                    serde_json::to_value(caps)?,
                );
            }
            if let Some(overrides) = planning_overrides.as_ref() {
                object.insert(
                    PLANNING_OVERRIDES_RESPONSE_FIELD.to_owned(),
                    serde_json::to_value(overrides)?,
                );
            }
            serde_json::to_string(&value)?
        } else {
            serde_json::to_string(&response)?
        };
    // The worker sealed its layout and retained output into the recipe after
    // the purpose was first recorded, and activation admits a channel session
    // only against the exact recipe bound to its claim, so bind the sealed one.
    if library_channel.is_some() {
        record_channel_session_recipe(
            &state,
            user.id,
            &request_claim_id,
            &incarnation_id,
            &recipe_json,
            RecipeStage::Sealed,
        )
        .await?;
    }
    let activation_now_ms = unix_ms();
    let activation = MediaSessionActivation {
        // The one mint for this start, from the local bound above placement.
        //
        // This used to call `recovery_epoch_for` here, with a comment saying a
        // local copy could be believed after the store had ruled otherwise.
        // That reasoning is about a *read*: the store decides the row's epoch,
        // an activation that loses a race keeps whatever the winning row had,
        // and `activation_route_matches` does not compare this field — all
        // still true, and all reasons to trust the route the store hands back
        // rather than this value. It was never a reason to mint twice, and
        // minting twice is what calling it here a second time now does, since
        // the session start above needs the same epoch this row is about to
        // be given.
        recovery_epoch: recovery_epoch.clone(),
        // The revision this create recorded, not the one that is current now.
        //
        // Re-reading here would defeat the compare: a control exchange that
        // advanced the ask while this create was in flight would be read back
        // as the expectation, and the pointer would advance to a session built
        // for the selection the viewer has left. What this activation was
        // decided against is what create wrote at its very first step.
        expected_desired_revision: recorded_ask_revision,
        incarnation_id: incarnation_id.clone(),
        session_id: info.session_id.clone(),
        principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser {
            user_id: user.id,
        },
        playback_id: request.playback_id.clone(),
        expected_predecessor_incarnation_id: expected_predecessor_incarnation_id.clone(),
        fence_predecessor,
        request_id: Some(request_claim_id.clone()),
        request_fingerprint: fingerprint,
        owner_node_id: owner_node_id.clone(),
        lease_expires_at_ms: activation_now_ms.saturating_add(LEASE_TTL_MS),
        recipe_json,
        response_json,
        publication_ready_at_ms: MEDIA_SESSION_PUBLICATION_BLOCKED,
        media_origin_ms: (info.media_origin_seconds * 1_000.0).round() as i64,
        now_ms: activation_now_ms,
    };
    #[cfg(target_os = "linux")]
    if adaptive_selected
        && crate::transcode::adaptive_attempts::origin_activation_requested_bytes(&activation)
            .is_none_or(|n| {
                n > plurx_core::adaptive_resources::runtime::attempt_root::CONTROL_BYTES
            })
    {
        return Err(ApiError::ServiceUnavailable(
            "adaptive origin activation actual capacities exceed its paid copy partition".into(),
        ));
    }
    // Actual adapter holders are: original activation, publication copy,
    // temporary guard copy (dropped immediately for adaptive), captured task
    // copy, and adoption copy. Five live adapter DTOs at most; eight paid
    // partitions leave explicit policy headroom, not extra proof for Store
    // command/cache graphs. EVERY clone checks actual capacities first.
    let publication_activation = clone_origin_activation(&activation, adaptive_selected)?;
    let mut publication_guard = ActivationPublicationGuard::new(
        state.clone(),
        clone_origin_activation(&publication_activation, adaptive_selected)?,
    );
    // An adopted adaptive route remains blocked until this ingress publishes
    // it. Its original worker owns any uncertain Adopt and cleanup; the
    // legacy guard must not independently abort that same route on timeout.
    if adaptive_selected {
        publication_guard.disarm();
    }
    // The detached owner keeps both serving serialization and exact worker
    // cleanup until the route is publishable or its fixed activation lease
    // expires. The Store future itself may outlive its caller, so every first
    // commit is BLOCKED and cannot be renewed or taken over before this owner
    // confirms it.
    let owner_activation_generation = local_serving_generation.ok_or_else(|| {
        ApiError::ServiceUnavailable("media worker omitted its activation authority".to_owned())
    })?;
    // The activation is awaited on this request's critical path, so its Store
    // operations are this request's: count them into its accounting (and the
    // read-budget line) even though the task is detached so it can outlive a
    // cancelled caller.
    let activation_counts = plurx_core::store::current_http_store_operations().unwrap_or_default();
    let activation_deadline = activation_lease_deadline(&publication_activation);
    // An adopted route is owned at its attempt's epoch (the ordinal), not 1.
    #[cfg(target_os = "linux")]
    let adoption_key = adaptive_selection
        .as_ref()
        .map(|selected| selected.claim.key.clone());
    #[cfg(not(target_os = "linux"))]
    let adoption_key: Option<plurx_core::store::adaptive_resource_attempts::AttemptKey> = None;
    #[cfg(target_os = "linux")]
    let adaptive_activation_task = if let Some(mut selected) = adaptive_selection {
        let funding = selected._reply_permit.take();
        if origin_activation_frame_bytes().is_none_or(|n| {
            n > plurx_core::adaptive_resources::runtime::attempt_root::COORDINATOR_BYTES
        }) {
            return Err(ApiError::ServiceUnavailable(
                "adaptive origin activation frame exceeds its paid partition".into(),
            ));
        }
        let activation_state = state.clone();
        let deadline = activation_lease_deadline(&activation);
        let activation = clone_origin_activation(&activation, true)?;
        let future = run_funded_origin_activation(
            activation_state,
            selected,
            activation,
            deadline,
            activation_counts.clone(),
        );
        if std::mem::size_of_val(&future)
            > plurx_core::adaptive_resources::runtime::attempt_root::COORDINATOR_BYTES
        {
            return Err(ApiError::ServiceUnavailable(
                "adaptive origin activation frame exceeds its paid partition".into(),
            ));
        }
        Some(tokio::spawn(FundedActivation {
            future: Some(Box::pin(future)),
            _funding: funding,
        }))
    } else {
        None
    };
    #[cfg(not(target_os = "linux"))]
    let adaptive_activation_task: Option<tokio::task::JoinHandle<Result<(), ApiError>>> = None;
    let mut activation_task = if let Some(task) = adaptive_activation_task {
        task
    } else if owner_node_id == state.node_id {
        let activation_state = state.clone();
        let activation_authority = ingress_serving_authority.clone();
        tokio::spawn(plurx_core::store::scope_http_store_operations(
            activation_counts,
            async move {
                activate_session_under_authority(
                    activation_state,
                    activation,
                    activation_predecessor,
                    activation_authority,
                    owner_activation_generation,
                    guard,
                    activation_deadline,
                )
                .await
                .map(|_| ())
            },
        ))
    } else {
        let activation_state = state.clone();
        let activation_owner = owner_node_id.clone();
        // `SessionRequest::retain_output` never crosses the worker wire, so a
        // playback that opted out at create tells its remote owner once the
        // session is confirmed, over the same relay the mid-playback switch
        // uses.
        let retain_output_off = request.retain_output == Some(false);
        tokio::spawn(plurx_core::store::scope_http_store_operations(
            activation_counts,
            async move {
                let request = crate::media_sessions::RemoteActivateRequest {
                    target_generation: owner_activation_generation,
                    activation,
                };
                activation_state
                    .media_sessions
                    .activate_remote(&activation_owner, &request, activation_deadline)
                    .await
                    .map_err(|error| {
                        ApiError::ServiceUnavailable(format!(
                        "media worker {activation_owner} could not activate the session: {error:?}"
                    ))
                    })?;
                let mut guard = guard;
                let route = match wait_for_publishable_activation(
                &activation_state,
                &request.activation,
                activation_deadline,
            )
            .await
            {
                PublishableActivationWait::Ready(route) => *route,
                PublishableActivationWait::Pending => {
                    if let Some(guard) = guard.as_mut() {
                        guard.disarm();
                    }
                    return Err(ApiError::typed(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "media_session_handoff_pending",
                        "the predecessor handoff remains durably owned; retry this request",
                    ));
                }
                PublishableActivationWait::Gone => return Err(ApiError::ServiceUnavailable(format!(
                    "media worker {activation_owner} did not confirm the session before its owner lease"
                ))),
            };
                activation_state.media_sessions.cache_route(route).await;
                if let Some(guard) = guard.as_mut() {
                    guard.disarm();
                }
                if retain_output_off {
                    relay_retain_output_off(
                        &activation_state,
                        &activation_owner,
                        &request.activation.session_id,
                    )
                    .await;
                }
                Ok(())
            },
        ))
    };
    match tokio::time::timeout_at(activation_deadline, &mut activation_task).await {
        Ok(Ok(Ok(_))) => crate::media_pool::mark_create_phase("activation"),
        Ok(Ok(Err(error))) => {
            if matches!(
                &error,
                ApiError::Typed {
                    code: "media_session_handoff_pending",
                    ..
                }
            ) {
                publication_guard.disarm();
                if continuous.is_some() {
                    return Err(continuous_handoff_pending(
                        &publication_activation.session_id,
                    ));
                }
            }
            return Err(error);
        }
        Ok(Err(error)) => {
            return Err(ApiError::Internal(format!(
                "media activation task failed: {error}"
            )))
        }
        Err(_) => {
            // The HTTP deadline never cancels either ownership decision. The
            // detached activation keeps its worker guard; this publication
            // guard abandons a completed-but-unpublished route, but disarms
            // when the durable predecessor handoff is intentionally pending.
            tokio::spawn(async move {
                match activation_task.await {
                    Ok(Ok(_)) => {}
                    Ok(Err(error))
                        if matches!(
                            &error,
                            ApiError::Typed {
                                code: "media_session_handoff_pending",
                                ..
                            }
                        ) =>
                    {
                        publication_guard.disarm();
                    }
                    Ok(Err(error)) => {
                        tracing::warn!(
                            target: "plurxd::http::hls",
                            ?error, "detached media activation settled unsuccessfully"
                        );
                    }
                    Err(error) => {
                        tracing::error!(
                            target: "plurxd::http::hls",
                            %error, "detached media activation task failed"
                        );
                    }
                }
            });
            return Err(ApiError::ServiceUnavailable(
                "session activation is still being reconciled".to_owned(),
            ));
        }
    }
    // The selected target owns and authority-fences the durable activation.
    // The ingress needs only to linearize publication of this successful
    // response against its own loss transition; retaining an ingress read
    // guard across remote RPC/polling would delay failover for the whole owner
    // lease. A retry through a healthy ingress can publish the starting claim if
    // this exact ingress loses authority before response publication.
    let publication_deadline = tokio::time::Instant::now() + ACTIVATION_STORE_DEADLINE;
    let _response_publication = ingress_serving_authority
        .commit_guard_before(ingress_serving_generation, publication_deadline.into_std())
        .await
        .ok_or_else(|| {
            ApiError::ServiceUnavailable(
                "the ingress lost serving authority before start response publication".to_owned(),
            )
        })?;
    let published_route = tokio::time::timeout_at(
        publication_deadline,
        state.store.publish_media_session_activation(
            &plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: user.id },
            &request_claim_id,
            &incarnation_id,
            unix_ms(),
        ),
    )
    .await
    .map_err(|_| {
        ApiError::ServiceUnavailable(
            "media-session response publication exceeded its fixed deadline".to_owned(),
        )
    })?
    .map_err(|error| session_store_error("publishing the media-session response", error))?
    .filter(|route| {
        let exact = adoption_key.as_ref().map_or_else(
            || route_matches_activation(route, &publication_activation),
            |key| route_matches_adoption(route, &publication_activation, key),
        ) && route.publication_ready_at_ms == 0;
        if !exact {
            tracing::warn!(
                target: "plurxd::http::hls",
                state = %route.state,
                owner_epoch = route.owner_epoch,
                publication_ready_at_ms = route.publication_ready_at_ms,
                lease_live = route.lease_expires_at_ms > unix_ms(),
                recipe_matches = route.recipe_json == publication_activation.recipe_json,
                response_matches = route.response_json == publication_activation.response_json,
                "media-session publication refused its exact activation projection"
            );
        }
        exact
    })
    .ok_or_else(|| {
        ApiError::ServiceUnavailable(
            "media-session response publication lost its exact activation".to_owned(),
        )
    })?;
    state
        .media_sessions
        .cache_route(published_route.clone())
        .await;
    if published_route.owner_node_id == state.node_id {
        state
            .media_sessions
            .seed_owned_lease(&published_route)
            .await;
        if processed_upgrade_applies && library_channel.is_none() {
            super::processed_upgrade::register(super::processed_upgrade::UpgradeIntent {
                user_id: user.id,
                playback_id: published_route.playback_id.clone(),
                session_id: published_route.session_id.clone(),
                incarnation_id: published_route.incarnation_id.clone(),
                request: request.clone(),
                hdr10_intent: hdr10_requested,
                auto_policy: candidate_auto_policy,
                network: identity.clone(),
                network_prior: network_prior.clone(),
                incumbent_receipt: link_receipts::requested_receipt(&headers).map(str::to_owned),
            });
        }
        if candidate_auto_policy {
            if let (Some(identity), Some(source), Some(context), Some(candidate_route)) = (
                identity.as_ref(),
                source.as_ref(),
                request.candidate_context.as_ref(),
                candidate_route,
            ) {
                if let Some(source) = link_receipts::binding_until(
                    identity,
                    source,
                    context.recipe_digest,
                    candidate_route,
                    link_receipts::advisory_deadline(),
                )
                .await
                {
                    if link_source_binding.as_ref() == Some(&source) {
                        state.link_receipts.register(link_receipts::SessionBinding {
                            source,
                            session: published_route.session_id.clone(),
                            incarnation: published_route.incarnation_id.clone(),
                            owner_epoch: published_route.owner_epoch,
                        });
                    }
                }
            }
        }
    }
    crate::playstart::note_create_owner(&published_route.owner_node_id);
    if library_channel.is_none() {
        let tag = crate::playstart::AttemptTag {
            attempt: request_claim_id.clone(),
            session_id: response.session_id.clone(),
        };
        // Here, not in the detached task below: the client's first-frame
        // report names this session and may not wait for that task.
        state
            .start_attempts
            .tag_session(user.id, id, &tag, Instant::now());
        crate::playstart::note_playback_started(
            &state,
            user.id,
            &user.username,
            id,
            method,
            Some(&request.playback_id),
            Some(tag),
        );
    }
    crate::media_pool::mark_create_phase("registration");
    publication_guard.disarm();
    Ok(FundedStartReply {
        response,
        #[cfg(target_os = "linux")]
        funding: adaptive_origin_funding.take(),
    })
}

pub(super) fn resolved_replay_is_live(route: &MediaSessionRoute, now_ms: i64) -> bool {
    route.state == "active"
        && route.publication_ready_at_ms == 0
        && route.lease_expires_at_ms > now_ms.saturating_add(MIN_RESOLVED_REPLAY_REMAINING_MS)
}

pub(super) fn route_matches_activation(
    route: &MediaSessionRoute,
    activation: &MediaSessionActivation,
) -> bool {
    route_matches_activation_at(route, activation, 1)
}

/// An adaptive route is minted by its attempt's Register at the attempt's
/// owner epoch, which the attempt contract fixes to its ordinal: a retried
/// candidate's first epoch is 2 or 3. Every other identity field is exact.
pub(super) fn route_matches_adoption(
    route: &MediaSessionRoute,
    activation: &MediaSessionActivation,
    key: &plurx_core::store::adaptive_resource_attempts::AttemptKey,
) -> bool {
    activation.incarnation_id == key.route_incarnation_id.to_string()
        && activation.session_id == key.session_id.to_string()
        && activation.owner_node_id == key.worker_node_id
        && route_matches_activation_at(route, activation, key.owner_epoch)
}

fn route_matches_activation_at(
    route: &MediaSessionRoute,
    activation: &MediaSessionActivation,
    owner_epoch: i64,
) -> bool {
    route.incarnation_id == activation.incarnation_id
        && route.session_id == activation.session_id
        && route.principal == activation.principal
        && route.playback_id == activation.playback_id
        && route.request_fingerprint == activation.request_fingerprint
        && route.owner_node_id == activation.owner_node_id
        && route.owner_epoch == owner_epoch
        && route.state == "active"
        && route.lease_expires_at_ms > unix_ms()
        && route.recipe_json == activation.recipe_json
        && route.response_json == activation.response_json
}

pub(super) fn replay_publication_matches(
    published: &MediaSessionRoute,
    observed: &MediaSessionRoute,
) -> bool {
    replay_route_identity_matches(published, observed)
        && published.state == "active"
        && published.publication_ready_at_ms == 0
        && published.lease_expires_at_ms > unix_ms()
}

fn replay_route_identity_matches(
    current: &MediaSessionRoute,
    observed: &MediaSessionRoute,
) -> bool {
    current.incarnation_id == observed.incarnation_id
        && current.session_id == observed.session_id
        && current.principal == observed.principal
        && current.playback_id == observed.playback_id
        && current.request_fingerprint == observed.request_fingerprint
        && current.recipe_json == observed.recipe_json
        && current.response_json == observed.response_json
        && current.media_origin_ms == observed.media_origin_ms
}

/// Lease time held back from a retried activation confirmation so the
/// committed-write recovery read always has budget.
///
/// The bounded idempotent-write retry can spend the entire remaining owner
/// lease on consensus timeouts. Spending it here is what
/// [`wait_for_confirmed_activation`] exists to survive, and that reader is
/// entered with the same lease deadline: without a reservation it observes
/// `now >= deadline`, returns `None` on its first statement, and abandons an
/// activation whose confirmation had in fact committed.
///
/// This is one complete consistent-read *attempt*, not a whole read: an
/// authority read that times out retries once more inside the Store, and
/// reserving that full envelope would leave the write itself under two
/// attempts. The reservation is therefore a target rather than a floor -- see
/// [`activation_confirmation_deadline`], which never takes more than half of
/// whatever lease is actually left, so a confirmation entered late keeps a
/// proportional share for recovery instead of losing the reservation entirely.
const ACTIVATION_CONFIRMATION_RECOVERY_MARGIN: Duration = ACTIVATION_STORE_DEADLINE;

const _: () = assert!(
    ACTIVATION_CONFIRMATION_RECOVERY_MARGIN.as_millis() * 2 <= LEASE_TTL_MS as u128,
    "the confirmation recovery reservation must leave most of the owner lease for the write"
);

/// Split the remaining owner lease between the confirmation write and the
/// recovery read that has to survive it.
///
/// Taking the margin only when the full margin fits is what an earlier cut of
/// this did, and it removed the reservation in exactly the case that needs it:
/// a preparation that ran long leaves under a margin of lease, the confirmation
/// takes all of it, and the recovery read is entered already expired. Half of
/// what is left is always available, so the reservation degrades instead.
fn activation_confirmation_deadline(lease_deadline: tokio::time::Instant) -> tokio::time::Instant {
    let remaining = lease_deadline.saturating_duration_since(tokio::time::Instant::now());
    lease_deadline - ACTIVATION_CONFIRMATION_RECOVERY_MARGIN.min(remaining / 2)
}

/// Translate the validated absolute route expiry on the same local clock
/// basis as `route_matches_activation`, once per owner. Pass the resulting
/// monotonic deadline through every await; the foreign request timestamp is
/// not the current time and must not mint another full lease on late entry.
pub(in crate::http) fn activation_lease_deadline(
    activation: &MediaSessionActivation,
) -> tokio::time::Instant {
    let monotonic_sample = tokio::time::Instant::now();
    activation_lease_deadline_at(activation.lease_expires_at_ms, unix_ms(), monotonic_sample)
}

pub(super) fn activation_lease_deadline_at(
    lease_expires_at_ms: i64,
    now_ms: i64,
    monotonic_sample: tokio::time::Instant,
) -> tokio::time::Instant {
    let remaining_ms = lease_expires_at_ms
        .saturating_sub(now_ms)
        .clamp(0, LEASE_TTL_MS);
    monotonic_sample + Duration::from_millis(u64::try_from(remaining_ms).unwrap_or_default())
}

fn spawn_activation_abandonment(state: AppState, activation: MediaSessionActivation) {
    tokio::spawn(async move {
        if let Err(error) = state
            .store
            .settle_media_session_activation(
                &activation,
                MediaSessionActivationSettlement::Abandon,
                unix_ms(),
            )
            .await
        {
            tracing::warn!(
                target: "plurxd::http::hls",
                %error, "provisional media activation abandonment failed"
            );
        }
    });
}

pub(super) async fn settle_activation_publication_cleanup(
    state: AppState,
    activation: MediaSessionActivation,
) {
    let remaining_ms = activation
        .lease_expires_at_ms
        .saturating_sub(unix_ms())
        .clamp(0, LEASE_TTL_MS);
    let deadline = tokio::time::Instant::now()
        + Duration::from_millis(u64::try_from(remaining_ms).unwrap_or_default());
    let mut settlement_attempt = 0_u64;
    loop {
        settlement_attempt = settlement_attempt.saturating_add(1);
        let now = tokio::time::Instant::now();
        let attempt_deadline = now + ACTIVATION_STORE_DEADLINE;
        match tokio::time::timeout_at(
            attempt_deadline,
            state.store.settle_media_session_activation(
                &activation,
                MediaSessionActivationSettlement::Abandon,
                unix_ms(),
            ),
        )
        .await
        {
            // Atomic response publication won the race. Preserve its worker;
            // an idempotent retry is now entitled to recover this route.
            Ok(Ok(Some(route)))
                if route.state == "active"
                    && route.publication_ready_at_ms == 0
                    && route.lease_expires_at_ms > unix_ms() =>
            {
                return;
            }
            // Abandonment won, the route disappeared, or ownership advanced.
            // Exact worker cleanup is idempotent in all three cases.
            Ok(Ok(_)) => {
                abort_started_session(
                    &state,
                    &activation.owner_node_id,
                    &activation.incarnation_id,
                    &activation.session_id,
                )
                .await;
                return;
            }
            Ok(Err(error)) => {
                if settlement_attempt == 1 || settlement_attempt.is_multiple_of(15) {
                    tracing::warn!(
                        target: "plurxd::http::hls",
                        %error,
                        settlement_attempt,
                        "activation response reaper is retrying exact settlement"
                    );
                }
            }
            Err(_) => {
                if settlement_attempt == 1 || settlement_attempt.is_multiple_of(15) {
                    tracing::warn!(
                        target: "plurxd::http::hls",
                        settlement_attempt,
                        "activation response reaper timed out exact settlement"
                    );
                }
            }
        }
        let retry_delay = if tokio::time::Instant::now() < deadline {
            Duration::from_millis(250)
        } else {
            Duration::from_secs(1)
        };
        tokio::time::sleep(retry_delay).await;
    }
}

pub(in crate::http) async fn activate_session_under_authority(
    state: AppState,
    activation: MediaSessionActivation,
    reconciled_predecessor: Option<MediaSessionRoute>,
    authority: crate::serving_fence::ServingAuthority,
    admitted_generation: u64,
    guard: Option<StartedSessionGuard>,
    lease_deadline: tokio::time::Instant,
) -> Result<MediaSessionActivationOutcome, ApiError> {
    // Both ingress paths already carry this exact identity in the validated
    // activation. Derive it here so settlement cannot receive a second,
    // potentially divergent predecessor while retaining the captured deadline.
    let predecessor_incarnation = activation.expected_predecessor_incarnation_id.clone();
    let serving_transition = authority
        .commit_guard_before(admitted_generation, lease_deadline.into_std())
        .await
        .ok_or_else(|| {
            ApiError::ServiceUnavailable(
                "the media owner lost serving authority before durable activation".to_owned(),
            )
        })?;
    let prepared = tokio::time::timeout_at(
        lease_deadline,
        state.store.activate_media_session(&activation),
    )
    .await;
    let mut outcome = match prepared {
        Ok(Ok(Some(outcome))) if route_matches_activation(&outcome.route, &activation) => outcome,
        Ok(Ok(Some(_))) | Ok(Ok(None)) => {
            spawn_activation_abandonment(state.clone(), activation.clone());
            drop(serving_transition);
            return Err(ApiError::ServiceUnavailable(
                "session ownership could not be prepared".to_owned(),
            ));
        }
        Ok(Err(store_error)) => {
            let error = session_store_error("preparing the media session", store_error);
            let Some(route) = wait_for_exact_activation(&state, &activation, lease_deadline).await
            else {
                spawn_activation_abandonment(state.clone(), activation.clone());
                drop(serving_transition);
                return Err(error);
            };
            MediaSessionActivationOutcome {
                route,
                predecessor: reconciled_predecessor,
            }
        }
        Err(_) => {
            // Prepare and Abandon are mutually excluding Store transactions.
            // If the late prepare wins it remains BLOCKED until Abandon
            // tombstones it; if Abandon wins the request predicate prevents
            // the late prepare from publishing any route.
            spawn_activation_abandonment(state.clone(), activation.clone());
            drop(serving_transition);
            return Err(ApiError::ServiceUnavailable(
                "session preparation exceeded its fixed owner lease".to_owned(),
            ));
        }
    };
    if tokio::time::Instant::now() >= lease_deadline {
        spawn_activation_abandonment(state.clone(), activation.clone());
        drop(serving_transition);
        return Err(ApiError::ServiceUnavailable(
            "session preparation exhausted its publication lease".to_owned(),
        ));
    }
    let confirmation_now_ms = unix_ms();
    let publication_ready_at_ms = predecessor_incarnation.as_ref().map_or(0, |_| {
        confirmation_now_ms.saturating_add(
            i64::try_from(TERMINAL_PROJECTION_SAFETY_WINDOW.as_millis()).unwrap_or(i64::MAX),
        )
    });
    // The confirmation write may retry inside the Store; the recovery read
    // below is the only path that can still observe a write that committed
    // behind a lost response, so it keeps its own reserved share of the lease.
    let confirmation_deadline = activation_confirmation_deadline(lease_deadline);
    let confirmation = tokio::time::timeout_at(
        confirmation_deadline,
        state.store.settle_media_session_activation(
            &activation,
            MediaSessionActivationSettlement::Confirm {
                publication_ready_at_ms,
            },
            confirmation_now_ms,
        ),
    )
    .await;
    let route = match confirmation {
        Ok(Ok(Some(route))) if route_matches_activation(&route, &activation) => route,
        Ok(Ok(Some(_))) | Ok(Ok(None)) | Ok(Err(_)) | Err(_) => {
            let confirmed =
                wait_for_confirmed_activation(&state, &activation, lease_deadline).await;
            let Some(route) = confirmed else {
                spawn_activation_abandonment(state.clone(), activation.clone());
                drop(serving_transition);
                return Err(ApiError::ServiceUnavailable(
                    "session confirmation did not settle before its fixed owner lease".to_owned(),
                ));
            };
            route
        }
    };
    outcome.route = route.clone();
    // Serving loss needs the write side of this transition, so the atomic
    // BLOCKED-to-ready/armed confirmation above linearizes before any loss.
    drop(serving_transition);
    state.media_sessions.cache_route(route.clone()).await;
    settle_activation_predecessor(
        &state,
        predecessor_incarnation,
        route,
        authority,
        admitted_generation,
        guard,
    )
    .await?;
    Ok(outcome)
}

async fn wait_for_exact_activation(
    state: &AppState,
    activation: &MediaSessionActivation,
    deadline: tokio::time::Instant,
) -> Option<MediaSessionRoute> {
    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return None;
        }
        match tokio::time::timeout_at(
            deadline,
            state
                .store
                .media_session_route_by_incarnation(&activation.incarnation_id),
        )
        .await
        {
            Ok(Ok(Some(route))) if route_matches_activation(&route, activation) => {
                return Some(route)
            }
            Ok(Ok(Some(_))) => return None,
            Ok(Ok(None)) | Ok(Err(_)) => {}
            Err(_) => return None,
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return None;
        }
        tokio::time::sleep(std::time::Duration::from_millis(250).min(remaining)).await;
    }
}

pub(in crate::http) async fn wait_for_confirmed_activation(
    state: &AppState,
    activation: &MediaSessionActivation,
    deadline: tokio::time::Instant,
) -> Option<MediaSessionRoute> {
    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return None;
        }
        match tokio::time::timeout_at(
            deadline,
            state
                .store
                .media_session_route_by_incarnation(&activation.incarnation_id),
        )
        .await
        {
            Ok(Ok(Some(route)))
                if route_matches_activation(&route, activation)
                    && route.publication_ready_at_ms != MEDIA_SESSION_PUBLICATION_BLOCKED =>
            {
                return Some(route)
            }
            Ok(Ok(Some(route)))
                if route_matches_activation(&route, activation)
                    && route.publication_ready_at_ms == MEDIA_SESSION_PUBLICATION_BLOCKED => {}
            Ok(Ok(Some(_))) => return None,
            Ok(Ok(None)) | Ok(Err(_)) => {}
            Err(_) => return None,
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return None;
        }
        tokio::time::sleep(Duration::from_millis(250).min(remaining)).await;
    }
}

enum PublishableActivationWait {
    Ready(Box<MediaSessionRoute>),
    Pending,
    Gone,
}

async fn wait_for_publishable_activation(
    state: &AppState,
    activation: &MediaSessionActivation,
    deadline: tokio::time::Instant,
) -> PublishableActivationWait {
    let mut observed_pending_handoff = false;
    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return if observed_pending_handoff {
                PublishableActivationWait::Pending
            } else {
                PublishableActivationWait::Gone
            };
        }
        match tokio::time::timeout_at(
            deadline,
            state
                .store
                .media_session_route_by_incarnation(&activation.incarnation_id),
        )
        .await
        {
            Ok(Ok(Some(route)))
                if route_matches_activation(&route, activation)
                    && route.publication_ready_at_ms == 0 =>
            {
                return PublishableActivationWait::Ready(Box::new(route));
            }
            Ok(Ok(Some(route)))
                if route_matches_activation(&route, activation)
                    && route.publication_ready_at_ms != MEDIA_SESSION_PUBLICATION_BLOCKED =>
            {
                observed_pending_handoff = true;
            }
            Ok(Ok(Some(route)))
                if route_matches_activation(&route, activation)
                    && route.publication_ready_at_ms == MEDIA_SESSION_PUBLICATION_BLOCKED => {}
            Ok(Ok(Some(_))) => return PublishableActivationWait::Gone,
            Ok(Ok(None)) | Ok(Err(_)) => {}
            Err(_) => {
                return if observed_pending_handoff {
                    PublishableActivationWait::Pending
                } else {
                    PublishableActivationWait::Gone
                };
            }
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return if observed_pending_handoff {
                PublishableActivationWait::Pending
            } else {
                PublishableActivationWait::Gone
            };
        }
        tokio::time::sleep(Duration::from_millis(250).min(remaining)).await;
    }
}

/// The recovery budget's identity for one activation.
///
/// Decided from the playback pointer, because that is the only thing that
/// knows whether this is a deliberate new play or a continuation of one
/// already in progress. A new play mints; every continuation — an automatic
/// reopen, a seek, a track change, an ownership handoff — carries its
/// predecessor's, and that is the entire difference between one automatic
/// decode recovery per playback and one per attempt.
///
/// What the epoch buys, stated exactly: under one `playback_id`, a new request
/// id, a new client session id, or a different owner node cannot present
/// themselves as a fresh playback and be granted a second budget. It does not
/// bound a client that varies `playback_id` itself — the ledger's key contains
/// `playback_id`, so a fresh one lands on a fresh row whatever the epoch is.
/// That client is bounded by the ordinary session caps (`MAX_CURRENT_PER_USER`
/// and the per-node active count), not by this.
///
/// An empty predecessor epoch is inherited as empty rather than replaced.
/// Those are sessions that started before the column existed and never had a
/// budget; minting here would hand a fresh allowance to every continuation of
/// one, which is exactly the failure this prevents, arriving through an
/// upgrade instead of through a client. They gain an epoch the next time
/// somebody deliberately presses play.
pub(super) fn recovery_epoch_for(predecessor: Option<&MediaSessionRoute>) -> String {
    predecessor.map_or_else(
        || uuid::Uuid::new_v4().to_string(),
        |route| route.recovery_epoch.clone(),
    )
}

pub(super) fn valid_playback_id(playback_id: &str) -> bool {
    !playback_id.trim().is_empty()
        && playback_id.len() <= 128
        && !playback_id
            .bytes()
            .any(|byte| matches!(byte, b'\r' | b'\n' | 0))
}

pub(super) async fn abort_started_session(
    state: &AppState,
    owner_node_id: &str,
    incarnation_id: &str,
    session_id: &str,
) {
    if owner_node_id == state.node_id {
        if !state
            .transcode
            .stop_session_for_owner(incarnation_id, session_id, 1, "cluster start aborted")
            .await
        {
            state
                .transcode
                .stop_vod_session_for_request(incarnation_id, session_id, "cluster start aborted")
                .await;
        }
    } else if let Err(error) = state
        .media_sessions
        .abort_remote(
            owner_node_id,
            &RemoteAbortRequest {
                incarnation_id: incarnation_id.to_owned(),
                session_id: session_id.to_owned(),
                expected_owner_epoch: 1,
                reason: None,
            },
        )
        .await
    {
        tracing::warn!(
            target: "plurxd::http::hls",
            error = ?error, "remote cluster-start abort did not settle"
        );
    }
}

/// Prime one rolling prepared successor under its already-reserved durable
/// capability.
///
/// Ordinary cluster creation deliberately mints a process-local session id.
/// Preparation has already minted the public id in the Store, so the worker
/// is adopted under that id before its cancellation guard is disarmed. The
/// guard moves through the same registry transaction: cancellation before the
/// move cleans the provisional id, and cancellation after it cleans the
/// durable id. Only a successfully adopted worker backed by the reserved row
/// is left for the preparation deadline/abort owner to settle.
pub(in crate::http) async fn prime_live_prepared_session(
    state: &AppState,
    recipe: &RemoteStartRequest,
    durable_session_id: &str,
    recovery_epoch: &str,
    expected_owner_epoch: i64,
    deadline: tokio::time::Instant,
) -> bool {
    if recipe.request.presentation != crate::transcode::Presentation::Live
        || tokio::time::Instant::now() >= deadline
    {
        return false;
    }
    let Some(_restart_admission) = state.cluster.try_restart_admission().await else {
        return false;
    };
    let authority = state.cluster.authority();
    let Some(admitted_generation) = authority.admit() else {
        return false;
    };
    let Some(user_id) = recipe.principal.local_user_id() else {
        return false;
    };
    let user = match state.store.get_user(user_id).await {
        Ok(Some(user)) => user,
        _ => return false,
    };
    let recovery = crate::transcode::SessionRecoveryIdentity {
        principal: recipe.principal.clone(),
        incarnation_id: recipe.incarnation_id.clone(),
        recovery_epoch: recovery_epoch.to_owned(),
    };
    let started = match state
        .transcode
        .create_cluster_prepared_session(
            &recipe.request,
            &recovery,
            &user.username,
            deadline,
            admitted_generation,
        )
        .await
    {
        Ok(started) => started,
        Err(error) => {
            tracing::warn!(
                target: "plurxd::http::hls",
                %error, "rolling prepared successor could not start"
            );
            return false;
        }
    };
    let crate::transcode::ClusterSessionStart {
        info,
        replacement,
        created,
    } = started;
    let mut guard = if created {
        StartedSessionGuard::worker_only(
            state.clone(),
            state.node_id.clone(),
            recipe.incarnation_id.clone(),
            info.session_id.clone(),
            recipe.principal.clone(),
            recipe.incarnation_id.clone(),
            Some(replacement),
        )
    } else {
        StartedSessionGuard::replayed(
            state.clone(),
            state.node_id.clone(),
            recipe.incarnation_id.clone(),
            info.session_id.clone(),
            recipe.principal.clone(),
            recipe.incarnation_id.clone(),
            Some(replacement),
        )
    };
    if !authority.is_current(admitted_generation) {
        return false;
    }
    let expires_at_ms = unix_ms().saturating_add(
        i64::try_from(
            deadline
                .saturating_duration_since(tokio::time::Instant::now())
                .as_millis(),
        )
        .unwrap_or(i64::MAX),
    );
    let pinned = super::super::internal_media_sessions::pin_shared_session_before_deadline(
        deadline,
        state.transcode.pin_shared_session(
            &info.session_id,
            &recipe.incarnation_id,
            expected_owner_epoch,
            expires_at_ms,
        ),
    )
    .await
    .unwrap_or(false);
    if !pinned || !authority.is_current(admitted_generation) {
        return false;
    }
    let Some(adoption) = state.transcode.session_adoption_token(durable_session_id) else {
        return false;
    };
    guard = match state
        .transcode
        .adopt_session_id_with_owner(&info.session_id, durable_session_id, adoption, guard)
        .await
    {
        Ok(guard) => guard,
        Err(_) => return false,
    };
    if !authority.is_current(admitted_generation) {
        return false;
    }
    guard.disarm();
    true
}

pub(super) async fn settle_activation_predecessor(
    state: &AppState,
    predecessor_incarnation: Option<String>,
    successor: MediaSessionRoute,
    authority: crate::serving_fence::ServingAuthority,
    admitted_generation: u64,
    mut guard: Option<StartedSessionGuard>,
) -> Result<(), ApiError> {
    // Before the early return, because a plain create for this playback is a
    // supersession too: a client that reopened without naming its predecessor
    // has still gone around the handoff, and the successor it abandoned would
    // otherwise run to the deadline. One call site rather than the two the plan
    // named — every activation reaches this function, and `keep` is what makes
    // the committed successor's own activation safe here.
    cancel_preparations_for_superseded_predecessor(
        &successor.playback_id,
        Some(successor.incarnation_id.as_str()),
    );
    let Some(predecessor_incarnation) = predecessor_incarnation else {
        if let Some(guard) = guard.as_mut() {
            guard.disarm();
        }
        return Ok(());
    };
    debug_assert_ne!(
        successor.publication_ready_at_ms,
        MEDIA_SESSION_PUBLICATION_BLOCKED
    );
    let fast_deadline = tokio::time::Instant::now() + PREDECESSOR_PROJECTION_FAST_WINDOW;
    if project_activation_predecessor_until(state, &predecessor_incarnation, fast_deadline).await {
        match complete_activation_handoff_until(
            state,
            &successor,
            MediaSessionProjectionCompletion::PredecessorAcknowledged,
            &authority,
            admitted_generation,
            fast_deadline,
        )
        .await
        {
            ActivationHandoffVerdict::Ready => {
                if let Some(guard) = guard.as_mut() {
                    guard.disarm();
                }
                return Ok(());
            }
            ActivationHandoffVerdict::SuccessorGone => {
                return Err(media_session_ended());
            }
            ActivationHandoffVerdict::Pending => {}
            ActivationHandoffVerdict::AuthorityLost => {
                return Err(ApiError::ServiceUnavailable(
                    "the media owner lost serving authority during session handoff".to_owned(),
                ));
            }
        }
    }

    // Keep the activated successor's cleanup guard and replacement permit in
    // a cancellation-independent owner. The caller gets a typed retry while
    // this owner continues; publication cannot proceed until either the exact
    // predecessor acknowledges terminal control or every response admitted
    // by that generation has crossed the safety boundary.
    let projection_state = state.clone();
    tokio::spawn(async move {
        let settled = settle_armed_activation_handoff(
            &projection_state,
            predecessor_incarnation,
            successor,
            authority,
            admitted_generation,
        )
        .await;
        if settled {
            if let Some(guard) = guard.as_mut() {
                guard.disarm();
            }
        }
        // Otherwise the armed guard performs exact worker cleanup. A serving
        // generation which has been lost can never publish the finite route.
    });
    Err(ApiError::typed(
        StatusCode::SERVICE_UNAVAILABLE,
        "media_session_handoff_pending",
        "the predecessor handoff remains durably owned; retry this request",
    ))
}

pub(super) async fn settle_armed_activation_handoff(
    state: &impl ActivationServices,
    predecessor_incarnation: String,
    successor: MediaSessionRoute,
    authority: crate::serving_fence::ServingAuthority,
    admitted_generation: u64,
) -> bool {
    let remaining_ms = successor
        .publication_ready_at_ms
        .saturating_sub(unix_ms())
        .max(0);
    let boundary_deadline = tokio::time::Instant::now()
        + Duration::from_millis(u64::try_from(remaining_ms).unwrap_or(u64::MAX));
    let projection = project_activation_predecessor_while_current(
        state,
        &predecessor_incarnation,
        boundary_deadline,
        Some(&successor),
    )
    .await;
    // A durably terminal or replaced successor has no publication to finish.
    // Release its admission owner without completing the predecessor fence.
    if matches!(projection, PredecessorProjection::SuccessorGone) {
        return true;
    }
    let acknowledged = matches!(projection, PredecessorProjection::Acknowledged);
    if acknowledged
        && matches!(
            complete_activation_handoff_until(
                state,
                &successor,
                MediaSessionProjectionCompletion::PredecessorAcknowledged,
                &authority,
                admitted_generation,
                boundary_deadline,
            )
            .await,
            ActivationHandoffVerdict::Ready | ActivationHandoffVerdict::SuccessorGone
        )
    {
        return true;
    }
    tracing::warn!(
        target: "plurxd::http::hls",
        incarnation = %predecessor_incarnation,
        safety_window_seconds = TERMINAL_PROJECTION_SAFETY_WINDOW.as_secs(),
        "predecessor acknowledgement was unavailable through the response-lifetime safety boundary"
    );
    matches!(
        complete_activation_handoff_until(
            state,
            &successor,
            MediaSessionProjectionCompletion::SafetyBoundaryElapsed {
                expected_not_before_ms: successor.publication_ready_at_ms,
            },
            &authority,
            admitted_generation,
            tokio::time::Instant::now() + ACTIVATION_STORE_DEADLINE,
        )
        .await,
        ActivationHandoffVerdict::Ready | ActivationHandoffVerdict::SuccessorGone
    )
}

pub(super) enum ActivationHandoffVerdict {
    Ready,
    SuccessorGone,
    Pending,
    AuthorityLost,
}

pub(super) async fn complete_activation_handoff_until(
    state: &impl ActivationServices,
    successor: &MediaSessionRoute,
    proof: MediaSessionProjectionCompletion,
    authority: &crate::serving_fence::ServingAuthority,
    admitted_generation: u64,
    deadline: tokio::time::Instant,
) -> ActivationHandoffVerdict {
    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return ActivationHandoffVerdict::Pending;
        }
        let attempt_deadline = (now + ACTIVATION_STORE_DEADLINE).min(deadline);
        let Some(serving_transition) = authority
            .commit_guard_before(admitted_generation, attempt_deadline.into_std())
            .await
        else {
            return ActivationHandoffVerdict::AuthorityLost;
        };
        match tokio::time::timeout_at(
            attempt_deadline,
            state.store().complete_media_session_handoff(
                &successor.incarnation_id,
                &successor.owner_node_id,
                successor.owner_epoch,
                proof,
                unix_ms(),
            ),
        )
        .await
        {
            Ok(Ok(Some(route))) => {
                drop(serving_transition);
                state.media_sessions().cache_route(route).await;
                return ActivationHandoffVerdict::Ready;
            }
            Ok(Ok(None)) => {
                drop(serving_transition);
                // A terminal or replaced successor no longer needs a
                // publication handoff; the armed cleanup guard may settle it.
                if let Ok(Ok(Some(route))) = tokio::time::timeout_at(
                    attempt_deadline,
                    state
                        .store()
                        .media_session_route_by_incarnation(&successor.incarnation_id),
                )
                .await
                {
                    if route.state != "active"
                        || route.owner_node_id != successor.owner_node_id
                        || route.owner_epoch != successor.owner_epoch
                    {
                        return ActivationHandoffVerdict::SuccessorGone;
                    }
                }
            }
            Ok(Err(error)) => {
                drop(serving_transition);
                tracing::warn!(
                    target: "plurxd::http::hls",
                    error = ?error,
                    incarnation = %successor.incarnation_id,
                    "successor publication-fence completion is retrying"
                );
            }
            Err(_) => drop(serving_transition),
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return ActivationHandoffVerdict::Pending;
        }
        tokio::time::sleep(PREDECESSOR_PROJECTION_RETRY_DELAY.min(remaining)).await;
    }
}

pub(super) async fn project_activation_predecessor_until(
    state: &impl ActivationServices,
    predecessor_incarnation: &str,
    deadline: tokio::time::Instant,
) -> bool {
    matches!(
        project_activation_predecessor_while_current(
            state,
            predecessor_incarnation,
            deadline,
            None
        )
        .await,
        PredecessorProjection::Acknowledged
    )
}

enum PredecessorProjection {
    Acknowledged,
    SuccessorGone,
    Pending,
}

async fn project_activation_predecessor_while_current(
    state: &impl ActivationServices,
    predecessor_incarnation: &str,
    deadline: tokio::time::Instant,
    successor: Option<&MediaSessionRoute>,
) -> PredecessorProjection {
    loop {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            return PredecessorProjection::Pending;
        }
        let read_deadline = (now + ACTIVATION_STORE_DEADLINE).min(deadline);
        if let Some(successor) = successor {
            if let Ok(Ok(Some(current))) = tokio::time::timeout_at(
                read_deadline,
                state
                    .store()
                    .media_session_route_by_incarnation(&successor.incarnation_id),
            )
            .await
            {
                if current.incarnation_id == successor.incarnation_id
                    && (current.state != "active"
                        || current.owner_node_id != successor.owner_node_id
                        || current.owner_epoch != successor.owner_epoch)
                {
                    return PredecessorProjection::SuccessorGone;
                }
            }
            // Unknown durable state never authorizes release or publication.
        }
        let route = tokio::time::timeout_at(
            read_deadline,
            state
                .store()
                .media_session_route_by_incarnation(predecessor_incarnation),
        )
        .await;
        if let Ok(Ok(Some(route))) = route {
            if route.incarnation_id == predecessor_incarnation && route.state == "ended" {
                let Some(terminal) = crate::vodserve::Terminal::from_durable_reason(
                    route.terminal_reason.as_deref(),
                ) else {
                    tracing::error!(
                        target: "plurxd::http::hls",
                        incarnation = %predecessor_incarnation,
                        terminal_reason = ?route.terminal_reason,
                        "ended activation predecessor has no valid durable terminal cause"
                    );
                    let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                    if remaining.is_zero() {
                        return PredecessorProjection::Pending;
                    }
                    tokio::time::sleep(PREDECESSOR_PROJECTION_RETRY_DELAY.min(remaining)).await;
                    continue;
                };
                let projection_deadline = (tokio::time::Instant::now()
                    + PREDECESSOR_PROJECTION_FAST_WINDOW)
                    .min(deadline);
                if matches!(
                    tokio::time::timeout_at(
                        projection_deadline,
                        stop_owned_session_because(
                            state,
                            &route,
                            terminal,
                            terminal.control_reason(),
                        ),
                    )
                    .await,
                    Ok(Ok(()))
                ) {
                    if let Some(proof) = state
                        .media_sessions()
                        .complete_terminal_projection(
                            &route,
                            MediaSessionProjectionCompletion::PredecessorAcknowledged,
                        )
                        .await
                        .filter(|proof| proof.terminal_projection_complete())
                    {
                        state.transcode().complete_session_release_durable(&proof);
                        return PredecessorProjection::Acknowledged;
                    }
                }
            }
        }
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return PredecessorProjection::Pending;
        }
        tokio::time::sleep(PREDECESSOR_PROJECTION_RETRY_DELAY.min(remaining)).await;
    }
}

/// Same teardown with an honest reason: a client DELETE is a release, not a
/// supersession, and the VOD tombstone cause keys off this string.
pub(super) async fn stop_owned_session_because(
    state: &impl ActivationServices,
    route: &MediaSessionRoute,
    terminal: crate::vodserve::Terminal,
    reason: &'static str,
) -> Result<(), PeerTransportError> {
    if route.owner_node_id == state.node_id() {
        state
            .transcode()
            .begin_session_terminal(&route.session_id, terminal, reason)
            .await;
        state
            .transcode()
            .complete_session_release(&route.session_id);
        Ok(())
    } else {
        state
            .media_sessions()
            .abort_remote(
                &route.owner_node_id,
                &RemoteAbortRequest {
                    incarnation_id: route.incarnation_id.clone(),
                    session_id: route.session_id.clone(),
                    expected_owner_epoch: route.owner_epoch,
                    reason: Some(reason.to_owned()),
                },
            )
            .await
    }
}

/// The real mapper, reachable from the accounting regressions in
/// `transcode.rs` so a genuinely returned refusal can be asserted end to end
/// rather than a hand-built string that already carries the class.
#[cfg(test)]
pub(crate) fn session_start_error_status_for_test(file_id: i64, error: String) -> StatusCode {
    session_start_error(file_id, error).into_response().status()
}

/// What the durable recipe says about this session's client teardown.
///
/// The recipe is the serialized create request, so this is the transport the
/// client named at create and nothing else — never the user agent, never a
/// guess from the playlist shape. A recipe an older node wrote carries no
/// transport at all and reads as conservative, which is the whole point: a
/// mixed-version cluster shortens nothing it cannot account for.
pub(super) fn exact_release_class(route: &MediaSessionRoute) -> crate::transcode::ReleaseClass {
    let transport =
        serde_json::from_str::<crate::media_sessions::RemoteStartRequest>(&route.recipe_json)
            .ok()
            .and_then(|recipe| recipe.request.transport);
    crate::transcode::ReleaseClass::from_transport(transport.as_deref())
}

pub(super) fn session_start_error(file_id: i64, error: String) -> ApiError {
    if crate::transcode::is_catalog_input_error(&error) {
        return ApiError::typed(
            StatusCode::SERVICE_UNAVAILABLE,
            "quality_catalog_unavailable",
            error,
        );
    }
    if error.contains("already used") {
        return ApiError::Conflict(error);
    }
    tracing::warn!(target: "plurxd::http::hls", file = file_id, "session create failed: {error}");
    // A sidecar this start needs is still being produced. Nothing is wrong and
    // nothing about the request should change — the only useful answer is
    // "ask again", which is what `startup_timeout` already means to every
    // client's create-retry ladder ("initialization media is not ready yet").
    // Before this it fell through to the generic arm as a codeless 503, so the
    // viewer got a terminal overlay for a file that was merely still loading.
    if crate::subtitles::is_sidecar_pending_error(&error) {
        return ApiError::TypedRetry {
            status: StatusCode::SERVICE_UNAVAILABLE,
            code: "startup_timeout",
            message: error,
            retry_after_seconds: SIDECAR_PENDING_RETRY_AFTER_SECS,
        };
    }
    // This source's Dolby Vision pixel proof did not finish — a probe timed
    // out, failed to start or exited non-zero. Nothing was learned about the
    // source and nothing was remembered, so the next start measures again:
    // the same "ask again" every client's create-retry ladder already reads
    // from `startup_timeout`. It used to be cached as "not Dolby Vision" and
    // answered `unsupported_build` for the life of the process.
    if crate::transcode::is_source_proof_pending_error(&error) {
        return ApiError::TypedRetry {
            status: StatusCode::SERVICE_UNAVAILABLE,
            code: "startup_timeout",
            message: error,
            retry_after_seconds: SOURCE_PROOF_PENDING_RETRY_AFTER_SECS,
        };
    }
    // Every capacity refusal carries a code. Left as a bare `{error}` sentence
    // a refusal was a codeless 503, which every client correctly refuses to
    // retry because a 503 nobody explained is not a "still building" answer —
    // so the one failure a retry would cure was the one never retried. A
    // waitable one (a slot, a CPU
    // share, a queue position or this player's previous start letting go) is
    // the `create_503_not_yet` answer every client's ladder already retries,
    // with the wait its class names. A terminal one (a height this worker
    // cannot encode, a scratch grant above the ceiling, a replacement that
    // spent its deadline) names itself so no client re-posts it unchanged.
    if let Some((refusal, message)) = crate::transcode::capacity_refusal(&error) {
        return match refusal {
            crate::transcode::CapacityRefusal::Waitable { retry_after_ms } => {
                ApiError::TypedRetry {
                    status: StatusCode::SERVICE_UNAVAILABLE,
                    code: "transcode_capacity_pending",
                    message: message.to_owned(),
                    retry_after_seconds: retry_after_ms.div_ceil(1_000).max(1),
                }
            }
            crate::transcode::CapacityRefusal::Terminal(code) => {
                ApiError::typed(StatusCode::SERVICE_UNAVAILABLE, code, message)
            }
        };
    }
    if crate::transcode::is_serving_fence_error(&error)
        || crate::transcode::is_start_infrastructure_error(&error)
    {
        return ApiError::ServiceUnavailable(error);
    }
    if let Some(reason) = crate::transcode::invalid_reopen_reason(&error) {
        return ApiError::BadRequest(reason.to_owned());
    }
    if let Some((code, reason)) = crate::transcode::vod_refusal(&error) {
        if code == "vod_family_capacity" {
            return ApiError::TypedRetry {
                status: StatusCode::SERVICE_UNAVAILABLE,
                code: "transcode_capacity_pending",
                message: reason.to_owned(),
                retry_after_seconds: crate::transcode::REPLACEMENT_WAIT_RETRY_AFTER_SECS,
            };
        }
        // What the local indexer found can carry source paths and ffmpeg's
        // stderr. The WARN above keeps it; the client is told what the code
        // means and nothing of the indexer's log.
        let reason = match code {
            "vod_index_unavailable" => {
                "this title has no fragment index on this node and will not get one \
                 until its source changes; play it through another engine"
            }
            _ => reason,
        };
        let (status, code) = match code {
            "vod_disabled" => (StatusCode::SERVICE_UNAVAILABLE, "vod_disabled"),
            "vod_index_pending" => (StatusCode::SERVICE_UNAVAILABLE, "vod_index_pending"),
            // Every shipped client answers `vod_index_pending` by falling
            // back (a progressive remux on the web), and none knows the
            // terminal code, so a VOD-only start keeps the public code with
            // the generic message above.
            "vod_index_unavailable" => (StatusCode::SERVICE_UNAVAILABLE, "vod_index_pending"),
            "hevc_configuration_unverified" => {
                (StatusCode::CONFLICT, "hevc_configuration_unverified")
            }
            "hevc_configuration_unsupported" => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "hevc_configuration_unsupported",
            ),
            "vod_transcode_unavailable" => {
                (StatusCode::NOT_IMPLEMENTED, "vod_transcode_unavailable")
            }
            "vod_subtitle_burn_unavailable" => {
                (StatusCode::NOT_IMPLEMENTED, "vod_subtitle_burn_unavailable")
            }
            "vod_source_unsupported" => {
                (StatusCode::UNPROCESSABLE_ENTITY, "vod_source_unsupported")
            }
            "vod_video_geometry_unknown" => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "vod_video_geometry_unknown",
            ),
            "vod_frame_cadence_unknown" => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "vod_frame_cadence_unknown",
            ),
            "vod_source_rescan_required" => (StatusCode::CONFLICT, "vod_source_rescan_required"),
            "vod_engine_unattested" => (StatusCode::SERVICE_UNAVAILABLE, "vod_engine_unattested"),
            "vod_audio_track_missing" => {
                (StatusCode::UNPROCESSABLE_ENTITY, "vod_audio_track_missing")
            }
            "vod_subtitle_track_missing" => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "vod_subtitle_track_missing",
            ),
            // The track exists but no decoder can read it (teletext, ARIB,
            // TTML, an unclassified codec). Picking another track is the fix.
            "vod_subtitle_undeliverable" => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "vod_subtitle_undeliverable",
            ),
            "vod_invalid_height" => (StatusCode::BAD_REQUEST, "vod_invalid_height"),
            "vod_recipe_unresolved" => (StatusCode::INTERNAL_SERVER_ERROR, "vod_recipe_unresolved"),
            "vod_reopen_required" => (StatusCode::CONFLICT, "vod_reopen_required"),
            "live_presentation_removed" => (StatusCode::GONE, "live_presentation_removed"),
            _ => return ApiError::Internal(error),
        };
        return ApiError::typed(status, code, reason);
    }
    // A build that lacks a filter is not a server fault to be swallowed as
    // "internal server error" — it is a fact about this install that the
    // person pressing play can act on (pick a different subtitle track, or
    // tell whoever runs the box to install a full ffmpeg). 501, because the
    // request is well-formed and this server simply cannot implement it.
    if let Some(reason) = crate::transcode::unsupported_build_reason(&error) {
        return ApiError::typed(StatusCode::NOT_IMPLEMENTED, "unsupported_build", reason);
    }
    ApiError::Internal(error)
}

fn session_store_error(operation: &'static str, error: plurx_core::error::StoreError) -> ApiError {
    tracing::warn!(
        target: "plurxd::http::hls",
        %error, operation, "media-session Store operation failed"
    );
    ApiError::ServiceUnavailable(format!("{operation}: {error}"))
}

#[cfg(test)]
mod processed_delivery_projection_tests;

#[cfg(test)]
mod quorum_candidate_tests;

/// Full expected Source file identity. Construction does not authorize a read.
#[allow(dead_code)]
#[derive(Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SourcePlaybackTarget {
    pub server_id: uuid::Uuid,
    pub catalogue_epoch: uuid::Uuid,
    pub library_id: plurx_core::sharing::SourceId,
    pub item_id: plurx_core::sharing::SourceId,
    pub file_id: plurx_core::sharing::SourceId,
    pub revision: plurx_core::sharing_catalogue_details::FileRevision,
}

/// Prepared by current Source authority and the actual shared planning engine.
/// No wire constructor, serialization, local account, physical readiness or
/// replicated-write authority is carried by this observation.
/// Immutable presentation selected by authenticated Source normalization and
/// bound with the exact durable invocation. Raw client capabilities cannot mint it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SourceCopyPresentation {
    FullVod,
    BoundedRange,
}

#[allow(dead_code)]
pub(crate) struct PreparedSourcePlayback {
    target: SourcePlaybackTarget,
    principal: plurx_core::playback_principal::PlaybackPrincipal,
    file: MediaFile,
    resolved: ResolvedPlan,
    source_fingerprint: String,
    source_invocation_fingerprint: Option<String>,
    source_presentation: Option<SourceCopyPresentation>,
    copy_head_caps: plurx_core::playback::DeviceCaps,
    processed_upgrade_requested: bool,
    processed_upgrade_offered: bool,
    processed_upgrade_ask: crate::transcode::ProcessedUpgradeAsk,
    decision: super::super::stream::DecisionResponse,
    /// The receiver affirmed Dolby Vision relay, and with it that its Start
    /// decoder relays the enhancement rows.
    relays_enhancement: bool,
}
#[allow(dead_code)]
impl PreparedSourcePlayback {
    pub(crate) fn processed_upgrade_requested(&self) -> bool {
        self.processed_upgrade_requested
    }
    pub(crate) fn processed_upgrade_ask(&self) -> &crate::transcode::ProcessedUpgradeAsk {
        &self.processed_upgrade_ask
    }
    /// The rung this plan resolved; a copy's output is still the source's.
    #[cfg(test)]
    pub(crate) fn resolved_height(&self) -> i64 {
        self.resolved.height
    }
    pub(crate) fn request(&self) -> &crate::transcode::SessionRequest {
        &self.resolved.request
    }
    /// The Source copy should carry the title's generated HDR10+: it strips
    /// Dolby Vision for a viewer whose caps report no peak to target.
    pub(crate) fn wants_generated_hdr10plus(&self) -> bool {
        crate::hdr10plus_copy_serving::wants_generated_for(
            &self.resolved.request.kind,
            Some(&self.copy_head_caps),
        )
    }
    pub(crate) fn file(&self) -> &MediaFile {
        &self.file
    }
    pub(crate) fn decision(&self) -> &super::super::stream::DecisionResponse {
        &self.decision
    }
    pub(crate) fn principal(&self) -> &plurx_core::playback_principal::PlaybackPrincipal {
        &self.principal
    }
    pub(crate) fn plan_notes(&self) -> &[String] {
        &self.resolved.plan_notes
    }
    /// The receiver affirmed Dolby Vision relay: the Start carries the
    /// enhancement rows.
    pub(crate) fn relay_enhancement(&mut self) {
        self.relays_enhancement = true;
    }
    /// A note the Source's own start policy adds to what this plan says.
    pub(crate) fn add_plan_note(&mut self, note: &str) {
        self.resolved.plan_notes.push(note.to_owned());
    }
    pub(crate) fn native_subtitles(&self) -> (bool, Option<i64>) {
        (
            self.resolved.native_subtitles,
            self.resolved.native_subtitle,
        )
    }
    pub(crate) fn bind_source_invocation(
        &mut self,
        binding: &plurx_core::sharing_source_sessions::SourceBindingHandle,
        presentation: SourceCopyPresentation,
    ) -> Result<(), ()> {
        if self
            .source_presentation
            .is_some_and(|current| current != presentation)
            || self
                .source_invocation_fingerprint
                .as_deref()
                .is_some_and(|current| current != binding.request_fingerprint())
            || binding.principal() != &self.principal
            || binding.source_server_id() != self.target.server_id
            || binding.catalogue_epoch() != self.target.catalogue_epoch
            || binding.library_id() != &self.target.library_id
            || binding.item_id() != &self.target.item_id
            || binding.file_id() != &self.target.file_id
            || binding.file_revision() != &self.target.revision
            || binding.playback_id() != self.resolved.request.playback_id
            || Some(binding.request_id()) != self.resolved.request.request_id.as_deref()
        {
            return Err(());
        }
        self.source_invocation_fingerprint = Some(binding.request_fingerprint().to_owned());
        self.source_presentation = Some(presentation);
        Ok(())
    }
    pub(crate) fn source_presentation(&self) -> Option<SourceCopyPresentation> {
        self.source_presentation
    }
    /// Validate declared bytes from this held object's selected copy head
    /// against the exact prepared recipe and client. This does not certify
    /// the whole elementary stream; the common kernel/Trace check each range.
    pub(crate) fn validate_copy_head(
        &self,
        init: &plurx_core::fmp4::Init,
    ) -> Result<(), CopyHeadRefusal> {
        let facts = plurx_core::fmp4::copy_video_sample_entry_facts(init)
            .map_err(|error| CopyHeadRefusal::HeadUnreadable(error.to_string()))?;
        self.validate_copy_head_facts(&facts)
    }
    /// [`Self::validate_copy_head`] over the head's parsed sample-entry facts.
    pub(crate) fn validate_copy_head_facts(
        &self,
        facts: &plurx_core::fmp4::CopyVideoSampleEntryFacts,
    ) -> Result<(), CopyHeadRefusal> {
        let crate::transcode::SessionKind::Copy {
            preserve_dolby_vision,
            convert_dolby_vision,
            ..
        } = self.resolved.request.kind
        else {
            return Err(CopyHeadRefusal::NotACopy);
        };
        validate_prepared_copy_head(
            &self.file,
            &self.copy_head_caps,
            (preserve_dolby_vision, convert_dolby_vision),
            facts,
        )
    }
    pub(crate) fn fingerprint(&self) -> &str {
        self.source_invocation_fingerprint
            .as_deref()
            .unwrap_or(&self.source_fingerprint)
    }
    /// Build the complete durable HLS response from the admitted engine facts.
    /// This describes the pending session; it grants neither readiness nor
    /// publication authority. The actor persists it before attaching a reader.
    pub(crate) async fn start_response(
        &self,
        state: &AppState,
        info: &crate::transcode::StartInfo,
        incarnation_id: &str,
        owner_epoch: i64,
    ) -> Result<StartResponse, ApiError> {
        let refused = || {
            ApiError::typed(
                StatusCode::SERVICE_UNAVAILABLE,
                "sharing_playback_response_unavailable",
                "Shared playback response is unavailable",
            )
        };
        let canonical_uuid = |value: &str| {
            uuid::Uuid::parse_str(value).is_ok_and(|id| {
                id.get_version_num() == 4
                    && id.get_variant() == uuid::Variant::RFC4122
                    && id.to_string() == value
            })
        };
        let media_origin_ms = source_media_origin_ms(
            self.source_presentation,
            info.media_origin_seconds,
            info.vod,
        )
        .ok_or_else(refused)?;
        if !canonical_uuid(&info.session_id)
            || !canonical_uuid(incarnation_id)
            || info.kind != self.resolved.request.kind
            || !info.start_seconds.is_finite()
            || info.start_seconds < 0.0
            || info.duration_ms.is_some_and(|duration| duration < 0)
            || info.playlist_url != format!("/api/v1/hls/{}/index.m3u8", info.session_id)
                && !(self.resolved.request.split_audio
                    && info.playlist_url == format!("/api/v1/hls/{}/master.m3u8", info.session_id))
        {
            return Err(refused());
        }
        let control = crate::playback_control::ControlBootstrap::new(
            &info.session_id,
            incarnation_id,
            owner_epoch,
            info.control_lease_timeout_ms,
        )
        .ok_or_else(refused)?;
        let ladder_ceiling = state
            .transcode
            .capability_height_ceiling_for_request(Some(&self.file), self.resolved.request.hdr10)
            .await;
        let quality_negotiated = self.resolved.request.candidate_context.is_some();
        let (delivered_dynamic_range, delivered_dolby_vision_profile) =
            session_delivered_processing_shape(
                Some(&self.file),
                &info.kind,
                info.grade,
                info.processed_dv_profile,
            );
        let playlist_url = source_start_playlist_url(
            &info.session_id,
            &info.playlist_url,
            self.resolved.native_subtitles,
            self.resolved.native_subtitle,
            delivered_dynamic_range,
        );
        let title_scan = if self.relays_enhancement {
            session_title_scan(state, Some(&self.file)).await
        } else {
            None
        };
        Ok(StartResponse {
            processed_upgrade: self.processed_upgrade_offered.then(|| "offered".to_owned()),
            // The FEL / RPU / DYN rows local playback shows. A receiver that
            // affirmed Dolby Vision relay decodes and relays them; an older
            // one round-trips the Start through a `StartResponse` that never
            // deserializes them and would refuse it, so it gets none.
            enhancement: self
                .relays_enhancement
                .then(|| {
                    session_enhancement_with_title(
                        Some(&self.file),
                        &info.kind,
                        info.grade,
                        info.processed_dv_profile,
                        info.processed_fel,
                        None,
                        None,
                        None,
                        title_scan.as_ref(),
                    )
                })
                .flatten(),
            hdr10plus: self
                .relays_enhancement
                .then(|| {
                    session_hdr10plus_rows(
                        Some(&self.file),
                        &info.kind,
                        info.grade,
                        Some(info.hdr10plus_carried),
                        Some(info.hdr10plus_generated),
                        self.resolved
                            .request
                            .candidate_context
                            .as_ref()
                            .and_then(|context| context.canonical_caps.as_ref())
                            .and_then(|caps| caps.display.as_ref())
                            .and_then(|display| display.hdr10plus),
                    )
                })
                .flatten(),
            effective_processing: None,
            delivered_audio: info.audio_delivery.clone(),
            measured_candidate_outputs: None,
            quality_catalog_status: self.resolved.quality_catalog.as_ref().map(
                |catalog| serde_json::json!({"complete":catalog.complete,"causes":catalog.causes}),
            ),
            display_aware_auto_protocol: quality_negotiated.then(|| "route-v1".to_owned()),
            quality_candidate_id: self
                .resolved
                .request
                .candidate_context
                .as_ref()
                .map(|context| context.candidate_id),
            quality_candidates: quality_negotiated.then(|| {
                public_quality_candidates(self.resolved.quality_catalog.as_ref(), &state.node_id)
            }),
            session_id: info.session_id.clone(),
            playlist_url,
            duration_ms: info.duration_ms,
            start_seconds: info.start_seconds,
            media_origin_ms: Some(media_origin_ms),
            height: info.target_height,
            encoder: info.encoder.to_owned(),
            vod: info.vod,
            startup_seek_ready_ms: None,
            ladder: crate::transcode::advertised_ladder(self.file.height, ladder_ceiling),
            prior_kbps: None,
            delivered_dynamic_range: delivered_dynamic_range.map(str::to_owned),
            delivered_dolby_vision_profile,
            control: Some(control),
            plan_notes: self.resolved.plan_notes.clone(),
        })
    }

    pub(crate) fn matches_assignment(
        &self,
        assignment: &plurx_core::sharing_source_sessions::SourceDispatchAssignment,
    ) -> bool {
        let binding = assignment.binding();
        binding.principal() == &self.principal
            && binding.source_server_id() == self.target.server_id
            && binding.catalogue_epoch() == self.target.catalogue_epoch
            && binding.library_id() == &self.target.library_id
            && binding.item_id() == &self.target.item_id
            && binding.file_id() == &self.target.file_id
            && binding.file_revision() == &self.target.revision
            && binding.playback_id() == self.resolved.request.playback_id
            && Some(binding.request_id()) == self.resolved.request.request_id.as_deref()
            && self.source_invocation_fingerprint.as_deref() == Some(binding.request_fingerprint())
    }
}

/// The URL a shared Start opens on. Native subtitles need the master for
/// their media group; an HDR or Dolby Vision session needs it for
/// `VIDEO-RANGE` and `SUPPLEMENTAL-CODECS`, which a bare media playlist cannot
/// say (a Profile 8.1 copy is `hvc1`, so without the master nothing tells the
/// player it is Dolby Vision). Local Apple playback always asks for native
/// subtitles and so always opens on the master; a shared client asks only
/// when a subtitle is selected, so the Source decides here, from what the
/// session delivers. Without prepared tracks the master admits none.
pub(crate) fn source_start_playlist_url(
    session_id: &str,
    index_url: &str,
    native_subtitles: bool,
    native_subtitle: Option<i64>,
    delivered_dynamic_range: Option<&str>,
) -> String {
    let master = format!("/api/v1/hls/{session_id}/master.m3u8");
    if native_subtitles {
        return match native_subtitle {
            Some(index) => format!("{master}?subtitle={index}"),
            None => master,
        };
    }
    match delivered_dynamic_range {
        Some("hdr10" | "hlg" | "dolby_vision") => master,
        _ => index_url.to_owned(),
    }
}

#[allow(dead_code)]
pub(crate) async fn prepare_source_playback<
    H: super::super::shared_source_playback::forwarding::AuthenticationHeaders + Send + Sync + ?Sized,
>(
    state: &AppState,
    headers: &H,
    target: SourcePlaybackTarget,
    body: CreateSession,
) -> Result<PreparedSourcePlayback, ApiError> {
    use plurx_core::{
        sharing_catalogue_details::CatalogueRevisionKey,
        store::sharing_catalogue_details::SourceDetailsRead,
    };
    let refused = |_stage: &str| {
        tracing::warn!(target: "plurxd::http::hls", stage = _stage, "Source preparation refused");
        ApiError::typed(
            StatusCode::SERVICE_UNAVAILABLE,
            "sharing_playback_authority_unavailable",
            "Shared playback authority is unavailable",
        )
    };
    if !crate::sharing::enabled(state.store.as_ref()).await?
        || target.server_id.is_nil()
        || target.catalogue_epoch.is_nil()
        || !valid_playback_id(&body.playback_id)
        || body
            .request_id
            .as_deref()
            .is_none_or(|id| id.is_empty() || id.len() > 128 || id.chars().any(char::is_control))
        || body
            .presentation
            .as_deref()
            .is_some_and(|value| value != "vod")
    {
        return Err(refused("initial_body_switch"));
    }
    if let Some(intent) = body.intent.as_ref() {
        intent
            .validate()
            .map_err(|error| ApiError::BadRequest(format!("intent: {error}")))?;
    }
    let caps = body
        .caps
        .as_ref()
        .filter(|caps| caps.v == plurx_core::playback::DeviceCaps::VERSION && !caps.is_empty())
        .cloned()
        .ok_or_else(|| refused("caps"))?;
    super::super::stream::validate_device_caps(&caps)?;
    let (hash, grant) = super::super::shared_library::authority(state, headers).await?;
    let viewer = super::super::shared_source_playback::viewer_hash(headers)?;
    let principal = plurx_core::playback_principal::PlaybackPrincipal::sharing(grant, &viewer)
        .map_err(|_| refused("viewer_shape"))?;
    let read_witness = || {
        state.store.source_item_file_witness(
            &hash,
            grant,
            target.item_id.clone(),
            target.file_id.clone(),
        )
    };
    let SourceDetailsRead::Authorized(witness) = read_witness().await? else {
        return Err(refused("current_witness"));
    };
    if !witness.matches_source_file(
        target.server_id,
        target.catalogue_epoch,
        &target.library_id,
        &target.item_id,
        &target.file_id,
    ) {
        return Err(refused("witness_tuple"));
    }
    let envelope = state
        .store
        .source_catalogue_revision_key(target.server_id, target.catalogue_epoch)
        .await?
        .ok_or_else(|| refused("key_absent"))?;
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
        return Err(refused("revision"));
    }
    // The ordinary file/planning store is entered only after the current grant
    // query produced this exact Source tuple. Foreign B IDs never reach it.
    let file_id = target
        .file_id
        .as_str()
        .parse::<i64>()
        .map_err(|_| refused("file_id"))?;
    let snapshot = state
        .store
        .playback_planning_snapshot(file_id, &crate::transcode::QUALITY_PLANNING_KEYS)
        .await?
        .ok_or_else(|| refused("planning_snapshot"))?;
    let file = snapshot.file.clone();
    let q = super::super::stream::Caps {
        caps_v2: Some(caps.clone()),
        audio: body.audio,
        subtitle: body.subtitle_burn.or(body.subtitle),
        audio_offset_ms: body.audio_offset_ms,
        force: body.overrides.as_ref().and_then(|o| o.force.clone()),
        ..Default::default()
    };
    let decision = super::super::stream::decision_for_source_file(state, file.clone(), q).await?;
    let node = super::super::stream::render_caps_from_snapshot(state, &snapshot);
    let review = review_client_plan(
        &caps,
        body.overrides.as_ref(),
        &file,
        &node,
        body.preserve_dolby_vision == Some(true),
        body.hdr10 == Some(true),
        unix_ms(),
    );
    let hdr10_requested = review.hdr10;
    let processed_upgrade = body.processed_upgrade;
    let processed_query =
        body.selection_catalog_request(&file, &caps, body.reviewed_copy_scope(Some(&review)));
    let mut resolved = resolve_plan_for_principal(
        FilePlanInputs {
            snapshot: Some(&snapshot),
            state,
            file_id,
            source: Some(&file),
            network_prior: None,
        },
        &principal,
        Some(review),
        body,
    )
    .await?;
    // A shared copy has no Auto candidate context, so its ask is the one any
    // start without a candidate derives — except that a Source's local Auto
    // candidate, when it has one, still names the route it runs.
    let mut processed_upgrade_ask = crate::transcode::ProcessedUpgradeAsk::accepted(
        caps.clone(),
        ordinary_rendition_height(Some(&file), &resolved.request)
            .ok_or_else(|| refused("processed_height"))?,
        ordinary_delivered_grade(Some(&file), &resolved.request),
        matches!(
            resolved.request.kind,
            crate::transcode::SessionKind::Copy { .. }
        ),
        processed_query,
    );
    if let Some(context) = resolved.request.candidate_context.as_ref() {
        processed_upgrade_ask.route = context.selected_candidate.route;
    }
    let destination = if processed_upgrade.is_some() {
        match crate::transcode::TranscodeManager::processed_upgrade_gates_with_ask(
            &resolved.request,
            &snapshot,
            hdr10_requested,
            Some(&processed_upgrade_ask),
        ) {
            Ok(destination) => destination,
            Err(reason) if processed_upgrade == Some(true) => {
                return Err(ApiError::Conflict(reason))
            }
            Err(reason) => {
                resolved
                    .plan_notes
                    .push(format!("Processed upgrade: {reason}"));
                None
            }
        }
    } else {
        None
    };
    if processed_upgrade == Some(true) {
        #[cfg(target_os = "linux")]
        {
            if destination.is_none() {
                return Err(ApiError::Conflict(
                    "processed upgrade no longer applies".into(),
                ));
            }
            let (mut trial, _) =
                crate::transcode::TranscodeManager::processed_qualification_input_with_ask(
                    &snapshot,
                    &resolved.request,
                    resolved.height,
                    &processed_upgrade_ask,
                )
                .map_err(ApiError::Conflict)?;
            // Source has its own held probe and current assignment. A local Auto
            // candidate's dispatch context is not its processed-trial authority.
            trial.candidate_context = None;
            resolved.request = trial;
        }
        #[cfg(not(target_os = "linux"))]
        return Err(ApiError::Conflict(
            "processed upgrades require a processing Source".into(),
        ));
    }
    // Source preparation must not run the local census, which starts
    // children outside any owner. The Source actor measures it under its own
    // preparation authority (`hevc_census::ensure_source_census`) before it
    // decides the copy; the census is not part of the file revision.
    let probe_json = snapshot.probe_json.as_deref();
    if probe_json.is_some_and(|probe| probe.len() > 1024 * 1024) {
        return Err(refused("stored_probe_bound"));
    }
    validate_hevc_copy_transport_from_probe(&file, &caps, &resolved.request, probe_json)?;
    if burn_would_discard_this_session_hdr(
        state,
        Some(&file),
        &resolved.request,
        hdr10_requested,
        resolved.height,
    )
    .await
    {
        return Err(ApiError::Unprocessable(
            serde_json::json!({"code":"hdr_subtitle_burn_refused","error":HDR_SUBTITLE_BURN_REFUSAL}),
        ));
    }
    let SourceDetailsRead::Authorized(current) = read_witness().await? else {
        return Err(refused("final_witness"));
    };
    if !current.matches_source_file(
        target.server_id,
        target.catalogue_epoch,
        &target.library_id,
        &target.item_id,
        &target.file_id,
    ) || key.file_revision(&current)? != target.revision
        || !crate::sharing::enabled(state.store.as_ref()).await?
        || super::super::shared_library::authority(state, headers).await? != (hash.clone(), grant)
    {
        return Err(refused("final_tuple_revision_switch_grant"));
    }
    let source_fingerprint = source_playback_fingerprint(
        &resolved.intent_fingerprint,
        resolved.native_subtitles,
        resolved.native_subtitle,
    );
    Ok(PreparedSourcePlayback {
        source_fingerprint,
        source_invocation_fingerprint: None,
        source_presentation: None,
        copy_head_caps: caps,
        processed_upgrade_requested: processed_upgrade == Some(true),
        processed_upgrade_offered: processed_upgrade == Some(false) && destination.is_some(),
        processed_upgrade_ask,
        target,
        principal,
        file,
        resolved,
        decision,
        relays_enhancement: false,
    })
}

/// What a rescan of the file could do about a refused copy head.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CopyHeadRefusalClass {
    /// The scan row lacks the fact the head is compared with. A rescan can
    /// record it.
    ScanFactMissing,
    /// The file's own container declaration is one this copy cannot carry:
    /// it disagrees with the scan of the same fenced bytes, or it is outside
    /// what the copy delivers. A rescan reads the same bytes again.
    SourceDeclaration,
    /// The head is what the scan promised; this client's capabilities do not
    /// admit it.
    Client,
}

/// The one condition that refused a copy head, with what the head declared
/// (`head`) and what the prepared playback expected (`scan` for a fact of the
/// scan row, `expected` for one derived from the delivery).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum CopyHeadRefusal {
    /// The head's video sample entry could not be read at all.
    HeadUnreadable(String),
    /// The prepared playback is not a copy.
    NotACopy,
    /// The head declares a codec profile no copy delivers.
    CodecProfileUnknown {
        codec: plurx_core::fmp4::VideoCodec,
        profile_idc: u8,
    },
    /// The head declares an empty picture.
    EmptyRaster {
        width: u16,
        height: u16,
    },
    Codec {
        head: &'static str,
        scan: Option<String>,
    },
    Profile {
        head: &'static str,
        scan: Option<String>,
    },
    Width {
        head: u16,
        scan: Option<i64>,
    },
    Height {
        head: u16,
        scan: Option<i64>,
    },
    BitDepth {
        head: u8,
        scan: Option<i64>,
    },
    /// Only 4:2:0 (`chroma_format_idc` 1) is delivered.
    ChromaFormat {
        head: u8,
    },
    /// Whether the head carries a Dolby Vision configuration record, against
    /// whether this delivery preserves the source's Dolby Vision.
    DolbyVisionConfig {
        head: bool,
        expected: bool,
    },
    /// A Dolby Vision delivery whose scan row names no profile.
    DolbyVisionProfileMissing,
    /// The delivered dynamic range is not one a copy head is checked for.
    DeliveredRangeUnknown {
        range: &'static str,
    },
    /// The head's H.273 transfer code (`None`: no `colr` box) against the
    /// transfer the delivery needs (`None`: the base layer's is unknown).
    Transfer {
        head: Option<u16>,
        expected: Option<plurx_core::playback::Transfer>,
    },
    /// No video entry of the client's capabilities admits this head.
    ClientDecoder {
        codec: &'static str,
        profile: &'static str,
        width: u16,
        height: u16,
        dolby_vision_profile: Option<u8>,
        transfer: Option<plurx_core::playback::Transfer>,
    },
    /// The HEVC sample entry's four bytes are not a tag.
    SampleEntryUnreadable {
        head: [u8; 4],
    },
    /// A Dolby Vision sample entry on a delivery that is not Dolby Vision.
    DolbyVisionSampleEntry {
        head: String,
    },
    /// The client names the HEVC sample entries it plays and this is not one.
    ClientSampleEntry {
        head: String,
        accepted: Vec<String>,
    },
}

impl CopyHeadRefusal {
    /// The condition's stable name: a closed identifier for logs and replies.
    pub(crate) fn condition(&self) -> &'static str {
        match self {
            Self::HeadUnreadable(_) => "head_unreadable",
            Self::NotACopy => "not_a_copy",
            Self::CodecProfileUnknown { .. } => "codec_profile_unknown",
            Self::EmptyRaster { .. } => "empty_raster",
            Self::Codec { .. } => "codec",
            Self::Profile { .. } => "profile",
            Self::Width { .. } => "width",
            Self::Height { .. } => "height",
            Self::BitDepth { .. } => "bit_depth",
            Self::ChromaFormat { .. } => "chroma_format",
            Self::DolbyVisionConfig { .. } => "dolby_vision_config",
            Self::DolbyVisionProfileMissing => "dolby_vision_profile_missing",
            Self::DeliveredRangeUnknown { .. } => "delivered_range_unknown",
            Self::Transfer { .. } => "transfer",
            Self::ClientDecoder { .. } => "client_decoder",
            Self::SampleEntryUnreadable { .. } => "sample_entry_unreadable",
            Self::DolbyVisionSampleEntry { .. } => "dolby_vision_sample_entry",
            Self::ClientSampleEntry { .. } => "client_sample_entry",
        }
    }

    /// The Source holds a fence on the scanned object while it copies, so a
    /// head that disagrees with a recorded scan fact disagrees with the same
    /// bytes the scan read: only a fact the scan never recorded is a rescan's
    /// to supply.
    pub(crate) fn class(&self) -> CopyHeadRefusalClass {
        use CopyHeadRefusalClass::{Client, ScanFactMissing, SourceDeclaration};
        match self {
            Self::Codec { scan: None, .. }
            | Self::Profile { scan: None, .. }
            | Self::Width { scan: None, .. }
            | Self::Height { scan: None, .. }
            | Self::BitDepth { scan: None, .. }
            | Self::DolbyVisionProfileMissing => ScanFactMissing,
            Self::NotACopy | Self::ClientDecoder { .. } | Self::ClientSampleEntry { .. } => Client,
            Self::HeadUnreadable(_)
            | Self::CodecProfileUnknown { .. }
            | Self::EmptyRaster { .. }
            | Self::Codec { .. }
            | Self::Profile { .. }
            | Self::Width { .. }
            | Self::Height { .. }
            | Self::BitDepth { .. }
            | Self::ChromaFormat { .. }
            | Self::DolbyVisionConfig { .. }
            | Self::DeliveredRangeUnknown { .. }
            | Self::Transfer { .. }
            | Self::SampleEntryUnreadable { .. }
            | Self::DolbyVisionSampleEntry { .. } => SourceDeclaration,
        }
    }
}

impl std::fmt::Display for CopyHeadRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        fn scan<T: std::fmt::Display>(value: &Option<T>) -> String {
            value
                .as_ref()
                .map_or_else(|| "not recorded".to_owned(), ToString::to_string)
        }
        write!(f, "{}: ", self.condition())?;
        match self {
            Self::HeadUnreadable(error) => write!(f, "{error}"),
            Self::NotACopy => f.write_str("the prepared playback is not a copy"),
            Self::CodecProfileUnknown { codec, profile_idc } => {
                write!(f, "head declares {codec:?} profile_idc {profile_idc}")
            }
            Self::EmptyRaster { width, height } => write!(f, "head declares {width}x{height}"),
            Self::Codec { head, scan: row } => {
                write!(f, "head codec {head}, scan codec {}", scan(row))
            }
            Self::Profile { head, scan: row } => {
                write!(f, "head profile {head}, scan profile {}", scan(row))
            }
            Self::Width { head, scan: row } => {
                write!(f, "head width {head}, scan width {}", scan(row))
            }
            Self::Height { head, scan: row } => {
                write!(f, "head height {head}, scan height {}", scan(row))
            }
            Self::BitDepth { head, scan: row } => {
                write!(f, "head depth {head}, scan depth {}", scan(row))
            }
            Self::ChromaFormat { head } => {
                write!(f, "head chroma_format_idc {head}, expected 1 (4:2:0)")
            }
            Self::DolbyVisionConfig { head, expected } => write!(
                f,
                "head Dolby Vision record present {head}, delivery expects {expected}"
            ),
            Self::DolbyVisionProfileMissing => {
                f.write_str("the scan names no profile for this Dolby Vision delivery")
            }
            Self::DeliveredRangeUnknown { range } => write!(f, "delivered range {range:?}"),
            Self::Transfer { head, expected } => write!(
                f,
                "head transfer code {}, delivery expects {}",
                head.map_or_else(|| "absent".to_owned(), |code| code.to_string()),
                expected.map_or_else(|| "an unknown base".to_owned(), |t| format!("{t:?}")),
            ),
            Self::ClientDecoder {
                codec,
                profile,
                width,
                height,
                dolby_vision_profile,
                transfer,
            } => write!(
                f,
                "no client video entry admits {codec} {profile} {width}x{height} \
                 dolby_vision_profile={dolby_vision_profile:?} transfer={transfer:?}"
            ),
            Self::SampleEntryUnreadable { head } => write!(f, "head sample entry bytes {head:?}"),
            Self::DolbyVisionSampleEntry { head } => write!(
                f,
                "head sample entry {head} on a delivery that is not Dolby Vision"
            ),
            Self::ClientSampleEntry { head, accepted } => {
                write!(f, "head sample entry {head}, client accepts {accepted:?}")
            }
        }
    }
}

/// Checks only declared decoder configuration/raster/color. Missing facts do
/// not acquire an optimistic source or decoder qualification. Each condition
/// refuses with its own [`CopyHeadRefusal`].
///
/// A Dolby Vision delivery (a preserve, or the Profile 7 → 8.1 conversion,
/// which also preserves) is checked against the client's Dolby Vision claim
/// rather than its HDR presentation list: some video entry must enumerate the
/// delivered profile (8 for a conversion). The head's transfer must be its
/// compatible base's (PQ for an HDR10 base, HLG for an HLG base, SDR for an
/// SDR base); a Profile 5 head has no compatible base, so its declared
/// transfer is accepted as is. A `dvh1`/`dvhe` sample entry is admitted by
/// that same Dolby Vision claim: `hls_hevc_sample_entries` can only name the
/// plain `hvc1`/`hev1` entries.
fn validate_prepared_copy_head(
    file: &MediaFile,
    caps: &plurx_core::playback::DeviceCaps,
    (preserve_dolby_vision, convert_dolby_vision): (bool, bool),
    facts: &plurx_core::fmp4::CopyVideoSampleEntryFacts,
) -> Result<(), CopyHeadRefusal> {
    use plurx_core::{
        fmp4::VideoCodec,
        playback::{PlaybackMethod, Transfer},
        transcode::OutputGrade,
    };
    let (codec, profile) = match (facts.codec, facts.profile_idc) {
        (VideoCodec::H264, 66)
            if facts
                .avc_profile_compatibility
                .is_some_and(|flags| flags & 0x40 != 0) =>
        {
            ("h264", "constrainedbaseline")
        }
        (VideoCodec::H264, 66) => ("h264", "baseline"),
        (VideoCodec::H264, 77) => ("h264", "main"),
        (VideoCodec::H264, 88) => ("h264", "extended"),
        (VideoCodec::H264, 100)
            if facts
                .avc_profile_compatibility
                .is_some_and(|flags| flags & 0x0c == 0x0c) =>
        {
            ("h264", "constrainedhigh")
        }
        (VideoCodec::H264, 100) => ("h264", "high"),
        (VideoCodec::H264, 110) => ("h264", "high10"),
        (VideoCodec::Hevc, 1) => ("hevc", "main"),
        (VideoCodec::Hevc, 2) => ("hevc", "main10"),
        (codec, profile_idc) => {
            return Err(CopyHeadRefusal::CodecProfileUnknown { codec, profile_idc })
        }
    };
    if facts.width == 0 || facts.height == 0 {
        return Err(CopyHeadRefusal::EmptyRaster {
            width: facts.width,
            height: facts.height,
        });
    }
    if file.video_codec.as_deref() != Some(codec) {
        return Err(CopyHeadRefusal::Codec {
            head: codec,
            scan: file.video_codec.clone(),
        });
    }
    let normalized_profile = file.video_profile.as_deref().map(|profile| {
        profile
            .chars()
            .filter(|c| !c.is_whitespace())
            .flat_map(char::to_lowercase)
            .collect::<String>()
    });
    // FFprobe can report the broader family even when the validated AVC
    // configuration proves its constrained subset.
    let profile_matches = normalized_profile.as_deref().is_some_and(|value| {
        value == profile
            || matches!(
                (value, profile),
                ("baseline", "constrainedbaseline") | ("high", "constrainedhigh")
            )
    });
    if !profile_matches {
        return Err(CopyHeadRefusal::Profile {
            head: profile,
            scan: file.video_profile.clone(),
        });
    }
    // A copy delivers the source's own pictures, and the Start reports the
    // scanned source height as its output, so the geometry checked here is
    // the source's. The plan's resolved height is a rung (an explicit ask
    // snapped, or Auto under this node's transcode ceiling, which a Dolby
    // Vision reshape keeps below 2160) that a processed upgrade encodes to;
    // it never names a copy's geometry and is not an input here.
    if file.width != Some(i64::from(facts.width)) {
        return Err(CopyHeadRefusal::Width {
            head: facts.width,
            scan: file.width,
        });
    }
    if file.height != Some(i64::from(facts.height)) {
        return Err(CopyHeadRefusal::Height {
            head: facts.height,
            scan: file.height,
        });
    }
    if file.bit_depth != Some(i64::from(facts.bit_depth)) {
        return Err(CopyHeadRefusal::BitDepth {
            head: facts.bit_depth,
            scan: file.bit_depth,
        });
    }
    if facts.chroma_format_idc != 1 {
        return Err(CopyHeadRefusal::ChromaFormat {
            head: facts.chroma_format_idc,
        });
    }
    let dolby_vision_config = preserve_dolby_vision && plurx_core::playback::is_dolby_vision(file);
    if facts.dolby_vision_config != dolby_vision_config {
        return Err(CopyHeadRefusal::DolbyVisionConfig {
            head: facts.dolby_vision_config,
            expected: dolby_vision_config,
        });
    }
    // `None`: the copied sample entry carries no `colr` box. A stream copy
    // writes one only when the source's colour is specified; otherwise the
    // colour stays in the original SPS (see the Source copy tests).
    let transfer = facts.color.map(|(_, transfer, _, _)| transfer);
    let range = plurx_core::playback::delivered_dynamic_range(
        file,
        PlaybackMethod::Remux,
        preserve_dolby_vision,
        OutputGrade::Sdr,
    );
    let actual_transfer = match transfer {
        Some(16) => Some(Transfer::Pq),
        Some(18) => Some(Transfer::Hlg),
        Some(1 | 6 | 13 | 14 | 15) => Some(Transfer::Sdr),
        _ => None,
    };
    // The Dolby Vision profile the delivered bytes carry; `None` for every
    // non-Dolby delivery (a strip, an HDR10/HLG/SDR copy).
    let dolby_vision_profile = match range {
        "dolby_vision" => Some(
            plurx_core::playback::delivered_dolby_vision_profile(
                file,
                PlaybackMethod::Remux,
                preserve_dolby_vision,
                convert_dolby_vision,
            )
            .ok_or(CopyHeadRefusal::DolbyVisionProfileMissing)?,
        ),
        _ => None,
    };
    let expected_transfer = match range {
        "hdr10" => Some(Transfer::Pq),
        "hlg" => Some(Transfer::Hlg),
        "sdr" => Some(Transfer::Sdr),
        "dolby_vision" => dolby_vision_base_transfer(file),
        range => return Err(CopyHeadRefusal::DeliveredRangeUnknown { range }),
    };
    // A head that makes no transfer claim: no `colr` box at all, or H.273
    // code 2 ("unspecified"). Many SDR encodes ship this way (an HDTV H.264
    // with only a BT.709 matrix copies with no `colr`). When the scan found
    // no HDR or Dolby Vision signalling, the prepared delivery is SDR, and the
    // copied bytes are exactly what Local plays as SDR. An HDR, HLG or Dolby
    // Vision expectation still needs its explicit code, and a reserved or
    // unknown code still refuses.
    let actual_transfer = match (actual_transfer, transfer) {
        (None, None | Some(2)) if expected_transfer == Some(Transfer::Sdr) => Some(Transfer::Sdr),
        (actual, _) => actual,
    };
    match (expected_transfer, actual_transfer) {
        (Some(expected), Some(actual)) if expected == actual => {}
        // Profile 5 alone has no compatible base; its head declares the
        // transfer. Every other Dolby Vision head must carry its known base.
        (None, _) if dolby_vision_profile == Some(5) => {}
        _ => {
            return Err(CopyHeadRefusal::Transfer {
                head: transfer,
                expected: expected_transfer,
            })
        }
    }
    if !caps.video.iter().any(|entry| {
        let profile_fits = if codec == "h264" {
            entry.accepts_h264_profile(Some(profile))
        } else {
            entry.profiles.is_empty() || entry.profiles.iter().any(|claim| claim == profile)
        };
        entry.codec == codec
            && profile_fits
            && caps.video_geometry_admission(
                entry,
                u32::from(facts.width),
                u32::from(facts.height),
                None,
            ) != Some(false)
            && match dolby_vision_profile {
                Some(delivered) => entry.dv_profiles.contains(&delivered),
                None => actual_transfer.is_some_and(|actual| entry.present.contains(&actual)),
            }
    }) {
        return Err(CopyHeadRefusal::ClientDecoder {
            codec,
            profile,
            width: facts.width,
            height: facts.height,
            dolby_vision_profile,
            transfer: actual_transfer,
        });
    }
    if codec == "hevc" {
        let tag = std::str::from_utf8(&facts.sample_entry).map_err(|_| {
            CopyHeadRefusal::SampleEntryUnreadable {
                head: facts.sample_entry,
            }
        })?;
        let dolby_vision_entry = matches!(tag, "dvh1" | "dvhe");
        if dolby_vision_entry {
            // Only a Dolby Vision delivery may carry a Dolby Vision sample
            // entry, and the profile claim checked above is what admits it.
            if dolby_vision_profile.is_none() {
                return Err(CopyHeadRefusal::DolbyVisionSampleEntry {
                    head: tag.to_owned(),
                });
            }
        } else if let Some(accepted) = caps
            .hls_hevc_sample_entries
            .as_ref()
            .filter(|entries| !entries.iter().any(|entry| entry == tag))
        {
            return Err(CopyHeadRefusal::ClientSampleEntry {
                head: tag.to_owned(),
                accepted: accepted.clone(),
            });
        }
    }
    Ok(())
}

/// The transfer a Dolby Vision copy's base layer declares, from the scan's
/// base-layer compatibility id (1 and 6 are HDR10, 4 is HLG, 2 is SDR), or
/// from its label for a row without the column. `None` for a source with no
/// compatible base (Profile 5), whose head declares its own transfer.
fn dolby_vision_base_transfer(file: &MediaFile) -> Option<plurx_core::playback::Transfer> {
    use plurx_core::playback::Transfer;
    match file.dolby_vision.bl_compat_id {
        Some(1 | 6) => return Some(Transfer::Pq),
        Some(4) => return Some(Transfer::Hlg),
        Some(2) => return Some(Transfer::Sdr),
        Some(_) => return None,
        None => {}
    }
    let label = file.hdr_format.as_deref()?;
    if label.contains("HLG-compatible") {
        Some(Transfer::Hlg)
    } else if label.contains("HDR10-compatible") {
        Some(Transfer::Pq)
    } else {
        None
    }
}

fn source_media_origin_ms(
    presentation: Option<SourceCopyPresentation>,
    seconds: f64,
    vod: bool,
) -> Option<i64> {
    let millis = (seconds * 1000.0).round();
    if !millis.is_finite() || millis.abs() > crate::playback_control::MAX_MEDIA_ORIGIN_MILLIS as f64
    {
        return None;
    }
    match presentation? {
        SourceCopyPresentation::FullVod if !vod || seconds != 0.0 => None,
        SourceCopyPresentation::BoundedRange if vod && seconds != 0.0 => None,
        _ => Some(millis as i64),
    }
}

// Source-only durable identity also freezes native presentation selection.
// The Local planner and its durable fingerprints keep their existing contract.
fn source_playback_fingerprint(base: &str, native: bool, selected: Option<i64>) -> String {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    digest.update(b"plurx.sharing-source-playback.v2\0");
    digest.update(base.as_bytes());
    digest.update([u8::from(native)]);
    match selected.filter(|_| native) {
        Some(index) => {
            digest.update([1]);
            digest.update(index.to_be_bytes());
        }
        None => digest.update([0]),
    }
    format!("{:x}", digest.finalize())
}

#[cfg(test)]
mod source_fingerprint_tests;

#[cfg(test)]
mod compatibility_service_policy_tests;

#[cfg(all(test, target_os = "linux"))]
mod funded_origin_response_tests {
    use super::*;
    use axum::response::IntoResponse;
    use http_body_util::BodyExt;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn origin_recipe() -> RemoteStartRequest {
        RemoteStartRequest {
            retained_output: None,
            retained_output_receiver: None,
            candidate_catalog: None,
            candidate_id: None,
            presentation_target: None,
            decoder_caps: None,
            protocol_version: crate::media_pool::PROTOCOL_VERSION,
            incarnation_id: "00000000-0000-4000-8000-0000000000a1".to_owned(),
            principal: plurx_core::playback_principal::PlaybackPrincipal::LocalUser { user_id: 7 },
            source_size: 123_456,
            source_mtime: 1_700_000_000,
            typeless_playlist: true,
            library_channel: None,
            request: crate::transcode::SessionRequest {
                split_audio: false,
                vod_copy_layout: None,
                rolling_hls_layout: None,
                dv_processing_destination: None,
                dv_refit_digest: None,
                source_telemetry: None,
                speaker_atmos_source: None,
                retain_output: None,
                continuous_media: None,
                quality_catalog: None,
                candidate_context: None,
                vod_only: false,
                passive_vod: false,
                finite_bitrate_limit_bps: None,
                control_sequence: None,
                file_id: 11,
                playback_id: "player-a".to_owned(),
                request_id: Some("00000000-0000-4000-8000-0000000000a1".to_owned()),
                automatic: true,
                previous_session_id: None,
                reopen_reason: None,
                kind: crate::transcode::SessionKind::Transcode { height: 720 },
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
                accepted_processed_ask: None,
                hdr10plus_known_peak: false,
            },
        }
    }

    #[test]
    fn origin_recipe_checks_actual_capacity_before_reservation_or_first_clone() {
        let mut recipe = origin_recipe();
        recipe
            .request
            .playback_id
            .reserve(plurx_core::adaptive_resources::runtime::attempt_root::ENVELOPE_BYTES);
        assert!(
            serde_json::to_vec(&recipe).expect("small wire value").len() < 4096,
            "small serialized length cannot hide the original heap capacity"
        );
        let reserved = std::cell::Cell::new(false);
        let result = clone_adaptive_origin_recipe(&recipe, || {
            reserved.set(true);
            Err("reservation must not run for the oversized original".into())
        });
        assert!(result.is_err());
        assert!(
            !reserved.get(),
            "actual source capacity is checked before reservation and clone"
        );
        let bounded = origin_recipe();
        assert!(clone_adaptive_origin_recipe(&bounded, || {
            reserved.set(true);
            Err("fixed original reply records are full".into())
        })
        .is_err());
        assert!(
            reserved.get(),
            "a bounded original still requires paid admission before clone"
        );
    }

    struct CompletedActivation {
        output: Option<ApiError>,
        dropped: Arc<AtomicBool>,
    }
    impl std::future::Future for CompletedActivation {
        type Output = Result<(), ApiError>;
        fn poll(
            mut self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Self::Output> {
            std::task::Poll::Ready(Err(self.output.take().expect("same original rich result")))
        }
    }
    impl Drop for CompletedActivation {
        fn drop(&mut self) {
            self.dropped.store(true, Ordering::Release);
        }
    }

    #[tokio::test]
    async fn unobserved_completed_activation_keeps_actual_error_backing_charged() {
        let (_dir, runtime, mut root, client) =
            plurx_core::adaptive_resources::runtime::attempt_root::bookkeeping_fixture().await;
        let before = runtime.accounting().expect("actual paid root").used;
        let permit = client.reserve_reply().expect("original activation custody");
        let others: Vec<_> = (1..64)
            .map(|_| client.reserve_reply().expect("remaining paid records"))
            .collect();
        let dropped = Arc::new(AtomicBool::new(false));
        let task = tokio::spawn(FundedActivation {
            future: Some(Box::pin(CompletedActivation {
                output: Some(ApiError::typed_detail(
                    StatusCode::CONFLICT,
                    "original-activation",
                    "same rich output",
                    serde_json::json!({"reason": "x".repeat(4096)}),
                )),
                dropped: Arc::clone(&dropped),
            })),
            _funding: Some(permit),
        });
        tokio::time::timeout(Duration::from_secs(1), async {
            while !task.is_finished() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("original task actually completes");
        assert!(
            dropped.load(Ordering::Acquire),
            "actual F and its Box are destroyed at Ready"
        );
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(
            client.reserve_reply().is_err(),
            "unobserved JoinHandle retains the actual funded error backing after F destruction"
        );
        assert_eq!(runtime.accounting().expect("same charge").used, before);
        drop(task); // Models cancellation of ingress without observing output.
        let reuse = tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                if let Ok(permit) = client.reserve_reply() {
                    break permit;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("actual unobserved output destruction permits reuse");
        drop((reuse, others, client));
        root.shutdown(std::time::Instant::now() + Duration::from_secs(1))
            .await
            .expect("original root closes");
    }

    #[tokio::test]
    async fn activation_error_preserves_wire_contract_and_oversize_failure_is_scalar() {
        let (_dir, _runtime, mut root, client) =
            plurx_core::adaptive_resources::runtime::attempt_root::bookkeeping_fixture().await;
        let error = ApiError::TypedRetry {
            status: StatusCode::SERVICE_UNAVAILABLE,
            code: "activation-retry",
            message: "same original error".into(),
            retry_after_seconds: 3,
        };
        let error = FundedActivation {
            future: Some(Box::pin(std::future::ready(Err(error)))),
            _funding: Some(client.reserve_reply().expect("paid original result")),
        }
        .await
        .expect_err("same original error");
        let response = error.into_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(
            response
                .headers()
                .get(axum::http::header::RETRY_AFTER)
                .expect("retry header"),
            "3"
        );
        let body = response
            .into_body()
            .collect()
            .await
            .expect("real response body")
            .to_bytes();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&body).expect("same wire shape"),
            serde_json::json!({"code": "activation-retry", "message": "same original error"})
        );
        drop(body);
        let oversized = ApiError::ServiceUnavailable(
            "x".repeat(plurx_core::adaptive_resources::runtime::attempt_root::REPLY_WIRE_BYTES),
        );
        let error = FundedActivation {
            future: Some(Box::pin(std::future::ready(Err(oversized)))),
            _funding: Some(client.reserve_reply().expect("paid oversize result")),
        }
        .await
        .expect_err("fixed response limit refuses actual backing");
        assert!(
            matches!(error, ApiError::AdaptiveOriginUnavailable),
            "failed publication cannot leave a heap-owning output after its permit dies"
        );
        drop((error, client));
        root.shutdown(std::time::Instant::now() + Duration::from_secs(1))
            .await
            .expect("original root closes");
    }

    #[tokio::test]
    async fn oversize_activation_fallback_http_body_keeps_exact_static_backing_after_root_release()
    {
        let (_dir, runtime, mut root, client) =
            plurx_core::adaptive_resources::runtime::attempt_root::bookkeeping_fixture().await;
        let oversized = ApiError::ServiceUnavailable(
            "x".repeat(plurx_core::adaptive_resources::runtime::attempt_root::REPLY_WIRE_BYTES),
        );
        let error = FundedActivation {
            future: Some(Box::pin(std::future::ready(Err(oversized)))),
            _funding: Some(client.reserve_reply().expect("paid original error output")),
        }
        .await
        .expect_err("actual serialized error exceeds its paid backing limit");
        let response = error.into_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        let fallback = response
            .into_body()
            .collect()
            .await
            .expect("actual fallback body")
            .to_bytes();
        let original_static = &crate::http::error::ADAPTIVE_ORIGIN_UNAVAILABLE_JSON;
        assert_eq!(
            fallback.as_ref(),
            original_static.as_slice(),
            "same fallback wire contract"
        );
        assert_eq!(fallback.as_ptr(), original_static.as_ptr(),
            "actual fallback transport uses static backing, not a fresh unprotected heap allocation");
        drop(client);
        root.shutdown(std::time::Instant::now() + Duration::from_secs(1))
            .await
            .expect("original root closes while only static fallback bytes remain");
        assert!(runtime
            .accounting()
            .expect("actual support released")
            .attempt_support
            .is_none());
        assert_eq!(fallback.as_ptr(), original_static.as_ptr());
        drop(fallback);
    }

    struct ActualActivation {
        dropped: Arc<AtomicBool>,
    }
    impl std::future::Future for ActualActivation {
        type Output = Result<(), ApiError>;
        fn poll(
            self: std::pin::Pin<&mut Self>,
            _: &mut std::task::Context<'_>,
        ) -> std::task::Poll<Self::Output> {
            std::task::Poll::Pending
        }
    }
    impl Drop for ActualActivation {
        fn drop(&mut self) {
            self.dropped.store(true, Ordering::Release);
        }
    }

    #[tokio::test]
    async fn origin_adapter_retains_actual_activation_and_http_backing_until_last_alias() {
        let (_dir, runtime, mut root, client) =
            plurx_core::adaptive_resources::runtime::attempt_root::bookkeeping_fixture().await;
        let before = runtime.accounting().expect("actual paid root").used;
        let mut activation_permit = client.reserve_reply().expect("one paid original response");
        let response_permit = activation_permit
            .fork_origin()
            .expect("one explicit origin handoff");
        assert!(
            activation_permit.fork_origin().is_err(),
            "cannot manufacture a third holder"
        );
        let dropped = Arc::new(AtomicBool::new(false));
        let activation = FundedActivation {
            future: Some(Box::pin(ActualActivation {
                dropped: Arc::clone(&dropped),
            })),
            _funding: Some(activation_permit),
        };
        let response: StartResponse = serde_json::from_value(serde_json::json!({
            "session_id": "funded-session", "playlist_url": "/api/v1/hls/funded-session/index.m3u8",
            "duration_ms": 1000, "start_seconds": 0.0, "height": 360, "encoder": "software", "vod": true, "ladder": []
        })).expect("actual ordinary wire DTO");
        let expected = serde_json::to_value(&response).expect("same ordinary JSON representation");
        let response = FundedStartReply {
            response,
            funding: Some(response_permit),
        }
        .into_response();
        assert_eq!(response.status(), StatusCode::OK);
        let bytes = response
            .into_body()
            .collect()
            .await
            .expect("actual axum transport body")
            .to_bytes();
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&bytes).expect("same wire JSON"),
            expected
        );
        let escaped = bytes.slice(1..4);
        drop(bytes);
        let others: Vec<_> = (1..64)
            .map(|_| client.reserve_reply().expect("other fixed reply records"))
            .collect();
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(!dropped.load(Ordering::Acquire));
        assert!(
            client.reserve_reply().is_err(),
            "actual activation capture keeps the original record"
        );
        drop(activation);
        assert!(
            dropped.load(Ordering::Acquire),
            "actual future/Box destruction precedes its funding alias"
        );
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(
            client.reserve_reply().is_err(),
            "HTTP backing alias still blocks actual header/backing destruction"
        );
        assert_eq!(
            runtime.accounting().expect("same fixed charge").used,
            before
        );
        drop(escaped);
        let reuse = tokio::time::timeout(Duration::from_secs(1), async {
            loop {
                if let Ok(permit) = client.reserve_reply() {
                    break permit;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("actual final backing destruction permits reuse");
        drop((reuse, others, client));
        root.shutdown(std::time::Instant::now() + Duration::from_secs(1))
            .await
            .expect("same original root fully closes");
        assert!(runtime
            .accounting()
            .expect("actual support released")
            .attempt_support
            .is_none());
    }
}

#[cfg(test)]
mod source_presentation_origin_tests {
    use super::{source_media_origin_ms, SourceCopyPresentation};

    #[test]
    fn bound_range_preserves_negative_origin_but_full_vod_keeps_zero() {
        assert_eq!(
            source_media_origin_ms(Some(SourceCopyPresentation::BoundedRange), -0.083, false),
            Some(-83)
        );
        assert_eq!(
            source_media_origin_ms(Some(SourceCopyPresentation::FullVod), 0.0, true),
            Some(0)
        );
        assert_eq!(
            source_media_origin_ms(Some(SourceCopyPresentation::FullVod), -0.083, true),
            None
        );
        assert_eq!(
            source_media_origin_ms(Some(SourceCopyPresentation::FullVod), 0.0, false),
            None
        );
        assert_eq!(
            source_media_origin_ms(Some(SourceCopyPresentation::BoundedRange), -0.083, true),
            None
        );
    }

    #[test]
    fn origin_requires_bound_mode_and_finite_safe_milliseconds() {
        assert_eq!(source_media_origin_ms(None, 0.0, true), None);
        for seconds in [
            f64::NAN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            9_007_199_254_741.0,
            -9_007_199_254_741.0,
        ] {
            assert_eq!(
                source_media_origin_ms(Some(SourceCopyPresentation::BoundedRange), seconds, false),
                None
            );
        }
    }
}

#[cfg(test)]
mod source_start_playlist_tests {
    use super::source_start_playlist_url;
    const SESSION: &str = "7d4f3c7e-6f5b-4a39-9a43-0f4f1d3f3a11";
    #[test]
    fn source_start_response_opens_hdr_and_dolby_vision_sessions_on_the_master() {
        let index = format!("/api/v1/hls/{SESSION}/index.m3u8");
        let master = format!("/api/v1/hls/{SESSION}/master.m3u8");
        for range in ["hdr10", "hlg", "dolby_vision"] {
            assert_eq!(
                source_start_playlist_url(SESSION, &index, false, None, Some(range)),
                master,
                "{range} without a subtitle opens on the master"
            );
        }
        for range in [Some("sdr"), None] {
            assert_eq!(
                source_start_playlist_url(SESSION, &index, false, None, range),
                index,
                "{range:?} keeps the media playlist"
            );
        }
        for range in [Some("sdr"), Some("hdr10"), Some("dolby_vision")] {
            assert_eq!(
                source_start_playlist_url(SESSION, &index, true, Some(2), range),
                format!("{master}?subtitle=2")
            );
            assert_eq!(
                source_start_playlist_url(SESSION, &index, true, None, range),
                master
            );
        }
    }
}
#[cfg(test)]
mod source_copy_head_tests {
    use super::*;
    fn file() -> MediaFile {
        MediaFile {
            id: 1,
            item_id: 1,
            path: "/source".into(),
            size: 1,
            mtime: 1,
            duration_ms: Some(1000),
            container: Some("mp4".into()),
            video_codec: Some("h264".into()),
            video_codec_tag: Some("avc1".into()),
            field_order: Some("progressive".into()),
            video_profile: Some("High".into()),
            width: Some(1920),
            height: Some(1080),
            bit_depth: Some(8),
            hdr: None,
            hdr_format: None,
            max_cll: None,
            max_fall: None,
            mastering_max_luminance: None,
            luminance_source: None,
            dolby_vision: Default::default(),
            bitrate: None,
            audio_streams: vec![],
            subtitle_streams: vec![],
            downloaded_subtitles: vec![],
            scanned_at: 1,
            audio_offset_ms: 0,
            probed: true,
        }
    }
    fn caps() -> plurx_core::playback::DeviceCaps {
        serde_json::from_value(serde_json::json!({"v":2,"video":[{"codec":"h264","profiles":["high"],"max_height":1080,"max_width":1920,"present":["sdr"]}]})).expect("capabilities fixture")
    }
    fn facts() -> plurx_core::fmp4::CopyVideoSampleEntryFacts {
        plurx_core::fmp4::CopyVideoSampleEntryFacts {
            codec: plurx_core::fmp4::VideoCodec::H264,
            sample_entry: *b"avc1",
            width: 1920,
            height: 1080,
            profile_idc: 100,
            avc_profile_compatibility: Some(0),
            level_idc: 40,
            bit_depth: 8,
            chroma_format_idc: 1,
            color: Some((1, 1, 1, false)),
            dolby_vision_config: false,
        }
    }
    #[test]
    fn prepared_copy_head_rejects_changed_geometry_profile_depth_and_grade() {
        let source = file();
        let caps = caps();
        let good = facts();
        assert!(validate_prepared_copy_head(&source, &caps, (false, false), &good).is_ok());
        let mut changed = good.clone();
        changed.width = 1280;
        assert!(validate_prepared_copy_head(&source, &caps, (false, false), &changed).is_err());
        let mut changed = good.clone();
        changed.height = 720;
        assert!(validate_prepared_copy_head(&source, &caps, (false, false), &changed).is_err());
        let mut changed = good.clone();
        changed.profile_idc = 77;
        assert!(validate_prepared_copy_head(&source, &caps, (false, false), &changed).is_err());
        let mut changed = good.clone();
        changed.bit_depth = 10;
        assert!(validate_prepared_copy_head(&source, &caps, (false, false), &changed).is_err());
        let mut changed = good.clone();
        changed.color = Some((9, 16, 9, false));
        assert!(validate_prepared_copy_head(&source, &caps, (false, false), &changed).is_err());
    }
    /// Production 2026-11-22: an HDTV-720p H.264 ("Kiss Kiss, Cam Cam", M6
    /// file 3057) declares a BT.709 matrix but transfer and primaries 2
    /// ("unspecified"), and its stream copy writes no `colr` box. Every shared
    /// growing start refused it as `vod_source_rescan_required` at
    /// `growing.copy_head_caps`.
    #[test]
    fn prepared_copy_head_accepts_an_unspecified_transfer_for_an_sdr_delivery() {
        let source = file();
        let caps = caps();
        let mut unspecified = facts();
        unspecified.color = Some((2, 2, 1, false));
        assert!(validate_prepared_copy_head(&source, &caps, (false, false), &unspecified).is_ok());
        // The real copy of that file writes no `colr` box at all.
        let mut absent = facts();
        absent.color = None;
        assert!(validate_prepared_copy_head(&source, &caps, (false, false), &absent).is_ok());
        // A reserved or unknown code still makes no admissible claim.
        let mut reserved = facts();
        reserved.color = Some((1, 3, 1, false));
        assert!(validate_prepared_copy_head(&source, &caps, (false, false), &reserved).is_err());
        // An SDR head is not admitted to an HDR-only decoder claim.
        let mut hdr_only = caps.clone();
        hdr_only.video[0].present = vec![plurx_core::playback::Transfer::Pq];
        assert!(
            validate_prepared_copy_head(&source, &hdr_only, (false, false), &unspecified).is_err()
        );
    }
    #[test]
    fn prepared_copy_head_rechecks_specific_decoder_profile_and_geometry_claim() {
        let source = file();
        let good = facts();
        let mut caps = caps();
        caps.video[0].max_width = Some(1280);
        assert!(validate_prepared_copy_head(&source, &caps, (false, false), &good).is_err());
        caps.video[0].max_width = Some(1920);
        caps.video[0].profiles = vec!["main".into()];
        assert!(validate_prepared_copy_head(&source, &caps, (false, false), &good).is_err());
    }

    #[test]
    fn prepared_copy_head_requires_avc_constraints_for_constrained_decoder_claims() {
        for (id, flags, broad, constrained) in [
            (66, 0x40, "Baseline", "constrainedbaseline"),
            (100, 0x0c, "High", "constrainedhigh"),
        ] {
            let mut source = file();
            source.video_profile = Some(broad.into());
            let mut head = facts();
            head.profile_idc = id;
            let mut device = caps();
            device.video[0].profiles = vec![constrained.into()];
            assert!(matches!(
                validate_prepared_copy_head(&source, &device, (false, false), &head),
                Err(CopyHeadRefusal::ClientDecoder { .. })
            ));
            head.avc_profile_compatibility = Some(flags);
            assert!(validate_prepared_copy_head(&source, &device, (false, false), &head).is_ok());
            device.video[0].profiles = vec![broad.to_ascii_lowercase()];
            assert!(validate_prepared_copy_head(&source, &device, (false, false), &head).is_ok());
        }
    }

    /// A 4K HEVC Main10 Dolby Vision source with the given profile, base
    /// compatibility id and label.
    fn dolby_vision_file(profile: i64, compat: i64, label: &str) -> MediaFile {
        MediaFile {
            container: Some("matroska".into()),
            video_codec: Some("hevc".into()),
            video_codec_tag: Some("hvc1".into()),
            video_profile: Some("Main 10".into()),
            width: Some(3840),
            height: Some(2160),
            bit_depth: Some(10),
            hdr: Some("dolby_vision".into()),
            hdr_format: Some(label.into()),
            dolby_vision: plurx_core::domain::DolbyVisionFacts {
                profile: Some(profile),
                level: Some(6),
                bl_compat_id: Some(compat),
                el_present: Some(profile == 7),
                rpu_present: Some(true),
            },
            ..file()
        }
    }
    fn dolby_vision_head(
        sample_entry: [u8; 4],
        transfer: u16,
    ) -> plurx_core::fmp4::CopyVideoSampleEntryFacts {
        plurx_core::fmp4::CopyVideoSampleEntryFacts {
            codec: plurx_core::fmp4::VideoCodec::Hevc,
            sample_entry,
            width: 3840,
            height: 2160,
            profile_idc: 2,
            avc_profile_compatibility: None,
            level_idc: 153,
            bit_depth: 10,
            chroma_format_idc: 1,
            color: Some((9, transfer, 9, false)),
            dolby_vision_config: true,
        }
    }
    /// An Apple TV-shaped claim: HEVC Main10 4K presenting SDR and PQ, with
    /// the given Dolby Vision profiles enumerated.
    fn dolby_vision_caps(profiles: &[u8]) -> plurx_core::playback::DeviceCaps {
        serde_json::from_value(serde_json::json!({"v":2,"video":[{"codec":"hevc","profiles":["main","main10"],"max_height":2160,"max_width":3840,"present":["sdr","pq"],"dv_profiles":profiles}],"hls_hevc_sample_entries":["hvc1"],"dv_transport":"hls"})).expect("Dolby Vision capabilities fixture")
    }
    /// Production 2026-11-28: Air (M6 file 7020, Dolby Vision Profile 5).
    /// Its `hvcC` header bytes 17 and 18 declare 8-bit while its SPS and the
    /// scan row say 10-bit. The shared start refused it at
    /// `growing.copy_head_caps` as `source_rescan_required` with no reason,
    /// although a rescan reads 10-bit again and the header stays 8-bit.
    #[test]
    fn copy_head_depth_mismatch_names_its_condition_and_is_not_a_rescan() {
        use crate::transcode::source_actor::SourceWorkerError;
        let source = dolby_vision_file(5, 0, "Dolby Vision · Profile 5");
        let caps = dolby_vision_caps(&[5]);
        let mut head = dolby_vision_head(*b"dvh1", 16);
        validate_prepared_copy_head(&source, &caps, (true, false), &head)
            .expect("the same head at the scanned depth passes every condition");
        head.bit_depth = 8;
        let refusal = validate_prepared_copy_head(&source, &caps, (true, false), &head)
            .expect_err("an 8-bit header over a 10-bit scan refuses");
        assert_eq!(
            refusal,
            CopyHeadRefusal::BitDepth {
                head: 8,
                scan: Some(10)
            }
        );
        assert_eq!(refusal.condition(), "bit_depth");
        assert_eq!(
            refusal.to_string(),
            "bit_depth: head depth 8, scan depth 10"
        );
        assert_eq!(refusal.class(), CopyHeadRefusalClass::SourceDeclaration);
        let class = SourceWorkerError::from(&refusal);
        assert_eq!(
            class,
            SourceWorkerError::SourceDeclarationUnsupported("bit_depth")
        );
        assert_ne!(class, SourceWorkerError::RescanRequired);
    }
    /// `RescanRequired` is true only for a fact the scan never recorded, and
    /// a client that cannot take the scanned head is refused as unsupported.
    #[test]
    fn copy_head_refusal_classes_say_what_a_rescan_can_change() {
        use crate::transcode::source_actor::SourceWorkerError;
        let caps = caps();
        let good = facts();
        let mut unscanned = file();
        unscanned.bit_depth = None;
        let refusal = validate_prepared_copy_head(&unscanned, &caps, (false, false), &good)
            .expect_err("a scan row with no depth cannot confirm the head");
        assert_eq!(
            refusal,
            CopyHeadRefusal::BitDepth {
                head: 8,
                scan: None
            }
        );
        assert_eq!(
            refusal.to_string(),
            "bit_depth: head depth 8, scan depth not recorded"
        );
        assert_eq!(
            SourceWorkerError::from(&refusal),
            SourceWorkerError::RescanRequired
        );
        let mut narrow = caps.clone();
        narrow.video[0].max_width = Some(1280);
        let refusal = validate_prepared_copy_head(&file(), &narrow, (false, false), &good)
            .expect_err("the client's geometry claim does not admit the head");
        assert_eq!(refusal.condition(), "client_decoder");
        assert_eq!(
            SourceWorkerError::from(&refusal),
            SourceWorkerError::Unsupported
        );
        let mut chroma = good.clone();
        chroma.chroma_format_idc = 2;
        let refusal = validate_prepared_copy_head(&file(), &caps, (false, false), &chroma)
            .expect_err("only 4:2:0 is delivered");
        assert_eq!(
            SourceWorkerError::from(&refusal),
            SourceWorkerError::SourceDeclarationUnsupported("chroma_format")
        );
    }
    #[test]
    fn source_copy_head_admits_profile8_preserve_for_a_client_that_enumerates_8() {
        let source = dolby_vision_file(8, 1, "Dolby Vision · Profile 8.1 (HDR10-compatible)");
        let head = dolby_vision_head(*b"hvc1", 16);
        let caps = dolby_vision_caps(&[8]);
        assert!(validate_prepared_copy_head(&source, &caps, (true, false), &head).is_ok());
        // An HLG-compatible 8.4 carries an HLG base.
        let hlg = dolby_vision_file(8, 4, "Dolby Vision · Profile 8.4 (HLG-compatible)");
        assert!(validate_prepared_copy_head(
            &hlg,
            &caps,
            (true, false),
            &dolby_vision_head(*b"hvc1", 18)
        )
        .is_ok());
        assert!(
            validate_prepared_copy_head(&hlg, &caps, (true, false), &head).is_err(),
            "a PQ head is not the HLG base the scan recorded"
        );
        // The strip of the same source is an HDR10 head with no record.
        let mut stripped = head.clone();
        stripped.dolby_vision_config = false;
        assert!(validate_prepared_copy_head(&source, &caps, (false, false), &stripped).is_ok());
        assert!(
            validate_prepared_copy_head(&source, &caps, (true, false), &stripped).is_err(),
            "a preserve must carry the Dolby Vision record"
        );
    }
    #[test]
    fn source_copy_head_admits_profile7_converted_to_8_1() {
        let source = dolby_vision_file(7, 6, "Dolby Vision · Profile 7 (HDR10-compatible)");
        let head = dolby_vision_head(*b"hvc1", 16);
        // The conversion delivers 8.1, so a client that enumerates only 8
        // takes it; one that enumerates only 7 does not.
        assert!(validate_prepared_copy_head(
            &source,
            &dolby_vision_caps(&[8]),
            (true, true),
            &head
        )
        .is_ok());
        assert!(validate_prepared_copy_head(
            &source,
            &dolby_vision_caps(&[7]),
            (true, true),
            &head
        )
        .is_err());
    }
    #[test]
    fn source_copy_head_admits_profile5_dvh1_for_a_dolby_vision_client() {
        let source = dolby_vision_file(5, 0, "Dolby Vision · Profile 5");
        let caps = dolby_vision_caps(&[5, 8]);
        // No compatible base: whatever transfer the promoted head declares.
        for transfer in [16, 2] {
            assert!(
                validate_prepared_copy_head(
                    &source,
                    &caps,
                    (true, false),
                    &dolby_vision_head(*b"dvh1", transfer)
                )
                .is_ok(),
                "transfer {transfer}"
            );
        }
        // `dvh1` is admitted by the Dolby Vision claim, never for a plain
        // HEVC delivery.
        let hdr10 = MediaFile {
            hdr: Some("hdr10".into()),
            hdr_format: Some("HDR10".into()),
            dolby_vision: Default::default(),
            ..source.clone()
        };
        let mut plain = dolby_vision_head(*b"dvh1", 16);
        plain.dolby_vision_config = false;
        assert!(validate_prepared_copy_head(&hdr10, &caps, (false, false), &plain).is_err());
        plain.sample_entry = *b"hvc1";
        assert!(validate_prepared_copy_head(&hdr10, &caps, (false, false), &plain).is_ok());
    }
    #[test]
    fn source_copy_head_requires_a_known_base_for_every_profile_but_5() {
        // A Profile 8 row whose base compatibility is unknown or none: no
        // base transfer to check, so the head is refused, whatever it says.
        let caps = dolby_vision_caps(&[8]);
        for (compat, label) in [
            (0, "Dolby Vision · Profile 8"),
            (3, "Dolby Vision · Profile 8"),
        ] {
            let source = dolby_vision_file(8, compat, label);
            for transfer in [16, 18, 1, 2] {
                assert!(
                    validate_prepared_copy_head(
                        &source,
                        &caps,
                        (true, false),
                        &dolby_vision_head(*b"hvc1", transfer)
                    )
                    .is_err(),
                    "compat {compat} transfer {transfer}"
                );
            }
        }
    }
    #[test]
    fn source_copy_head_refuses_dolby_vision_for_a_client_without_the_profile() {
        let profile8 = dolby_vision_file(8, 1, "Dolby Vision · Profile 8.1 (HDR10-compatible)");
        let profile5 = dolby_vision_file(5, 0, "Dolby Vision · Profile 5");
        for caps in [dolby_vision_caps(&[]), dolby_vision_caps(&[7])] {
            assert!(validate_prepared_copy_head(
                &profile8,
                &caps,
                (true, false),
                &dolby_vision_head(*b"hvc1", 16)
            )
            .is_err());
            assert!(validate_prepared_copy_head(
                &profile5,
                &caps,
                (true, false),
                &dolby_vision_head(*b"dvh1", 16)
            )
            .is_err());
        }
    }
}
