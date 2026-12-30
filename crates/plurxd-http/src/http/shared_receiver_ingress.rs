//! Authenticated Shared Start on the public media router. The receiver actor
//! owns dispatch, persistence and physical cleanup.
use super::{
    error::ApiError,
    extract::{AuthUser, RawToken},
    hls::CreateSession,
    shared_receiver_playback::{log_start_refusal, ReceiverStartError},
    shared_receiver_refusal::{ReceiverStartReason, ReceiverStartStep},
};
use crate::state::AppState;
use axum::{
    body::{to_bytes, Body},
    extract::{Path, State},
    http::{header, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use plurx_core::{
    sharing_file_locators::FileLocatorReference,
    sharing_receiver_sessions::{ReceiverProducerKind, ReceiverSessionIntent, RemoteSourceRecipe},
};
use serde_json::Value;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use uuid::Uuid;

/// Installed on the public media group. The real pinned B-to-Source fixture
/// qualifies relay, status, control, delivery grant and confirmed End.
pub(crate) fn start_router() -> Router<AppState> {
    Router::new()
        .route(
            "/shared/imports/{import}/files/{locator}/hls/sessions",
            post(start),
        )
        .route(
            "/shared/imports/{import}/files/{locator}/playback",
            post(start),
        )
}
fn invalid() -> ApiError {
    let code = "sharing_invalid_request";
    ApiError::typed(StatusCode::BAD_REQUEST, code, viewer_sentence(code))
}
/// The sentence a viewer reads for each shared decision and Start code. The
/// native players show the `message` they are answered verbatim, and the web
/// shows its own closed table (`web/core/shared-decision.js` `refusal`); this
/// is that table's wording, and `tests/sharing/protocol-cases.json`
/// `start_refusals.sentences` holds both to it. Every sentence is this
/// server's literal: a Source's refusal reaches here as a closed code only.
pub(crate) const VIEWER_SENTENCES: &[(&str, &str)] = &[
    ("sharing_start_unresolved", "The sharing host could not confirm playback preparation."),
    ("sharing_start_receiver_refused", "This server could not finish preparing shared playback."),
    ("sharing_start_source_failed", "The sharing host could not finish preparing playback."),
    ("sharing_start_source_invalid", "The sharing host answered in a way this server could not use."),
    ("sharing_start_stopped", "Shared playback stopped before it was ready. Try again."),
    ("sharing_start_unavailable", "The sharing host is unavailable for playback."),
    ("sharing_start_deadline", "The sharing host took too long to prepare playback."),
    ("sharing_start_capacity", "This server is busy with other shared playback. Try again shortly."),
    ("sharing_start_conflict", "This shared playback request changed. Reopen the item and try again."),
    ("sharing_start_unsupported", "This shared playback change is not available yet."),
    ("sharing_start_dolby_vision_unsupported", "The sharing host cannot prepare this Dolby Vision title yet."),
    ("sharing_decision_unavailable", "The sharing host could not determine how to play this file."),
    ("sharing_decision_busy", "The sharing host is busy. Try again shortly."),
    ("copy_range_input_limit", "This file's video is too large for the sharing host to stream as it is. Convert it to play."),
    ("copy_observation_skew", "The sharing host could not keep this file's audio and video in step to stream it as it is. Convert it to play."),
    ("hevc_configuration_unsupported", "This file's HEVC video settings are ones the sharing host cannot stream as they are. Convert it to play."),
    ("source_declaration_unsupported", "This file's video header describes it differently from its pictures, so the sharing host cannot stream it as it is. Convert it to play."),
    ("copy_recipe_disagrees", "The sharing host could not copy this file's video the way it planned to stream it. Convert it to play."),
    ("copy_target_exceeded", "This file's keyframes are too far apart for the sharing host to stream it as it is. Convert it to play."),
    ("copy_clock_unknown", "The sharing host could not read this file's timing to stream it."),
    ("copy_sync_unverified", "The sharing host could not line up this file's audio and video at that position."),
    // A request this server cannot verify, such as a locator from before the
    // share changed: the viewer reopens the item for a fresh one.
    ("sharing_invalid_request", "This shared playback request is no longer valid. Reopen the item and try again."),
    ("startup_timeout", "The sharing host is still preparing this stream."),
    ("media_session_overloaded", "The sharing host is busy starting other streams. Retrying shortly."),
    // A Plex server that will not play a file directly for this viewer. The
    // client decides once more with force=transcode, so a viewer reads this
    // only when that re-decide is refused too.
    ("sharing_plex_direct_unavailable", "This Plex server will not play this file directly."),
];
/// What a viewer reads for a code the table does not name: the web's own
/// fallback for a Start it cannot explain.
pub(crate) const VIEWER_FALLBACK_SENTENCE: &str = "Shared playback could not prepare.";
pub(crate) fn viewer_sentence(code: &str) -> &'static str {
    VIEWER_SENTENCES
        .iter()
        .find(|(known, _)| *known == code)
        .map_or(VIEWER_FALLBACK_SENTENCE, |(_, sentence)| sentence)
}
/// The viewer's answer for a failed Start: its code, and this server's own
/// sentence for that code, never a Source's text. A Start ends on a named
/// reason (`as_start_result`), so none is answered as "unresolved"; that code
/// is still in the tables because an older server answers it.
pub(crate) fn actor_error(error: ReceiverStartError) -> ApiError {
    let (status, code) = match error.as_start_result() {
        ReceiverStartError::Refused(reason) => {
            (StatusCode::SERVICE_UNAVAILABLE, reason.viewer_code())
        }
        ReceiverStartError::Unsupported => (
            StatusCode::UNPROCESSABLE_ENTITY,
            "sharing_start_unsupported",
        ),
        ReceiverStartError::DolbyVisionUnsupported => (
            StatusCode::UNPROCESSABLE_ENTITY,
            super::shared_source_playback::SHARING_START_DOLBY_VISION_UNSUPPORTED,
        ),
        // The Source's own refusal of the title, relayed as it is.
        ReceiverStartError::SourceRefused(code) => (StatusCode::UNPROCESSABLE_ENTITY, code),
        ReceiverStartError::Conflict => (StatusCode::CONFLICT, "sharing_start_conflict"),
        ReceiverStartError::Capacity => (StatusCode::TOO_MANY_REQUESTS, "sharing_start_capacity"),
        ReceiverStartError::Deadline => (StatusCode::SERVICE_UNAVAILABLE, "sharing_start_deadline"),
        // The first three are `as_start_result`'s: never a Start's result.
        ReceiverStartError::Unresolved
        | ReceiverStartError::Unknown
        | ReceiverStartError::Ending => (
            StatusCode::SERVICE_UNAVAILABLE,
            ReceiverStartReason::Unconfirmed.viewer_code(),
        ),
        ReceiverStartError::Unavailable | ReceiverStartError::PeerUnavailable => {
            (StatusCode::SERVICE_UNAVAILABLE, "sharing_start_unavailable")
        }
        ReceiverStartError::ResourceBusy { retry_after_secs } => {
            return super::shared_receiver_playback::resource_busy_response(retry_after_secs);
        }
        // The same code and `Retry-After` a local create answers, so the
        // client's create ladder retries it with the same `request_id`.
        ReceiverStartError::NotYet(retry) => {
            return retry.response(viewer_sentence(retry.code.as_str()));
        }
    };
    ApiError::typed(status, code, viewer_sentence(code))
}
/// The same answer naming where the Start stopped and why. A client reads
/// only `code` and `message`; `step`, `reason` and the Source's own closed
/// code and stage are for whoever is asked why it failed.
fn named(answer: ApiError, step: &'static str, reason: &'static str) -> ApiError {
    let (status, code, message, mut detail) = match answer {
        ApiError::Typed {
            status,
            code,
            message,
        } => (status, code, message, serde_json::Map::new()),
        ApiError::TypedDetail {
            status,
            code,
            message,
            detail,
        } => (status, code, message, detail),
        answer => return answer,
    };
    detail.insert("step".into(), step.into());
    detail.insert("reason".into(), reason.into());
    ApiError::TypedDetail {
        status,
        code,
        message,
        detail,
    }
}
/// Answer one viewer's Start with its failure, and log what was answered. A
/// typed "not yet" is not a refusal: the attempt lives on.
fn refuse(step: ReceiverStartStep, error: ReceiverStartError) -> ApiError {
    let error = error.as_start_result();
    if !matches!(
        error,
        ReceiverStartError::NotYet(_) | ReceiverStartError::ResourceBusy { .. }
    ) {
        log_start_refusal("viewer", step, error);
    }
    let mut answer = named(actor_error(error), step.name(), error.reason());
    if let (
        ApiError::TypedDetail { detail, .. },
        ReceiverStartError::Refused(ReceiverStartReason::SourceFailed {
            status,
            code,
            stage,
        }),
    ) = (&mut answer, error)
    {
        detail.insert("source_status".into(), status.into());
        detail.insert("source_code".into(), code.into());
        if let Some(stage) = stage {
            detail.insert("source_stage".into(), stage.into());
        }
    }
    answer
}
/// A Start refused before an attempt exists: what this server looked for and
/// did not find. Nothing was asked of the sharing host, so it is not blamed.
fn refuse_unadmitted(reason: &'static str) -> ApiError {
    let step = "admission";
    tracing::warn!(target: "plurx::sharing", answered = "viewer", step, reason, "receiver Start refused");
    let code = ReceiverStartReason::AuthorityAbsent.viewer_code();
    named(
        ApiError::typed(StatusCode::SERVICE_UNAVAILABLE, code, viewer_sentence(code)),
        step,
        reason,
    )
}
/// A Start whose request this server cannot verify.
fn refuse_request(answer: ApiError, reason: &'static str) -> ApiError {
    let step = "request";
    tracing::warn!(target: "plurx::sharing", answered = "viewer", step, reason, "receiver Start refused");
    named(answer, step, reason)
}
struct RetainedRequest {
    value: Value,
    request_id: String,
    playback_id: String,
}
fn provided_fields(input: &Value, typed: &Value) -> bool {
    match (input, typed) {
        (Value::Object(a), Value::Object(b)) => a
            .iter()
            .all(|(k, v)| b.get(k).is_some_and(|t| provided_fields(v, t))),
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| provided_fields(a, b))
        }
        (Value::Number(a), Value::Number(b)) if b.is_f64() => a.as_f64() == b.as_f64(),
        _ => input == typed,
    }
}
fn parse_request(bytes: &[u8]) -> Result<RetainedRequest, ApiError> {
    if bytes.is_empty() || bytes.len() > 128 * 1024 {
        return Err(invalid());
    }
    let mut json = serde_json::Deserializer::from_slice(bytes);
    let value =
        super::sharing_decision_decode::bounded_decision_value(&mut json).map_err(|_| invalid())?;
    json.end().map_err(|_| invalid())?;
    if !value.is_object() || serde_json::to_vec(&value).map_err(|_| invalid())?.len() > 24 * 1024 {
        return Err(invalid());
    }
    let typed: CreateSession = serde_json::from_value(value.clone()).map_err(|_| invalid())?;
    if !provided_fields(
        &value,
        &serde_json::to_value(&typed).map_err(|_| invalid())?,
    ) {
        return Err(invalid());
    }
    let request_id = typed.request_id.ok_or_else(invalid)?;
    let id = Uuid::parse_str(&request_id).map_err(|_| invalid())?;
    if id.get_version_num() != 4
        || id.get_variant() != uuid::Variant::RFC4122
        || id.to_string() != request_id
        || typed.playback_id.is_empty()
        || typed.playback_id.len() > 128
        || typed.playback_id.chars().any(char::is_control)
    {
        return Err(invalid());
    }
    // Closed presentation: the ordinary VOD Start, or direct play. Anything
    // else is refused here rather than forwarded for the Source to refuse.
    if typed.presentation.as_deref().is_some_and(|value| {
        value != "vod" && value != super::sharing_direct_wire::DIRECT_PRESENTATION
    }) {
        return Err(invalid());
    }
    // Only B's server-owned prepared successor may request processed output.
    // A public client cannot enter that branch or claim receiver affirmation.
    if typed.processed_upgrade.is_some() {
        return Err(invalid());
    }
    // An explicit `preserve_dolby_vision` ask is forwarded untouched: the
    // Source's shared planner derives the delivery from the player's caps
    // (the ask only clamps), and B never re-plans.
    let caps = typed.caps.ok_or_else(invalid)?;
    super::stream::validate_device_caps(&caps)?;
    if caps.v != plurx_core::playback::DeviceCaps::VERSION || caps.is_empty() {
        return Err(invalid());
    }
    Ok(RetainedRequest {
        value,
        request_id,
        playback_id: typed.playback_id,
    })
}
/// Initial play/resume only until the B-to-Source control translation is qualified.
/// Null is preserved as supplied; non-null controls are refused, never erased.
/// The catalogue scope one shared Start proves its authority over: the
/// import's current generations and the one library the file is in. `None`
/// for an import without a remote grant.
pub(crate) fn receiver_scope(
    import: &plurx_core::sharing::StoredImport,
    library: &plurx_core::sharing::SourceId,
) -> Option<plurx_core::store::sharing_catalogue::ReceiverCatalogueScope> {
    let summary = &import.summary;
    Some(
        plurx_core::store::sharing_catalogue::ReceiverCatalogueScope {
            import_id: summary.id,
            source_server_id: summary.source_server_id,
            catalogue_epoch: summary.catalogue_epoch,
            lifecycle_generation: summary.lifecycle_generation,
            assignment_generation: summary.assignment_generation,
            endpoint_generation: summary.endpoint_generation,
            claim_id: summary.claim_id,
            remote_grant_id: summary.remote_grant_id?,
            libraries: vec![library.clone()],
        },
    )
}

fn initial_request(request: &RetainedRequest) -> Result<(), ApiError> {
    if [
        "previous_session_id",
        "control_sequence",
        "reopen_reason",
        "intent",
    ]
    .iter()
    .any(|key| request.value.get(key).is_some_and(|value| !value.is_null()))
    {
        return Err(invalid());
    }
    Ok(())
}
fn prepare(
    scope: plurx_core::store::sharing_catalogue::ReceiverCatalogueScope,
    reference: FileLocatorReference,
    user: i64,
    login_hash: String,
    request: &RetainedRequest,
) -> Result<(ReceiverSessionIntent, String), ApiError> {
    initial_request(request)?;
    if user <= 0
        || reference.item.import_id != scope.import_id
        || reference.item.server_id != scope.source_server_id
        || reference.item.catalogue_epoch != scope.catalogue_epoch
        || reference.lifecycle_generation != scope.lifecycle_generation
        || scope.libraries.as_slice() != [reference.item.library_id.clone()]
    {
        return Err(invalid());
    }
    let source_request_id = Uuid::new_v4();
    let recipe = RemoteSourceRecipe {
        kind: ReceiverProducerKind::RemoteSource,
        version: 1,
        reference: reference.item.clone(),
        lifecycle_generation: reference.lifecycle_generation,
        file_id: reference.file_id.clone(),
        file_revision: reference.revision.clone(),
        source_request_id,
        parent_login_hash: login_hash.clone(),
        request_json: request.value.to_string(),
    };
    let intent = ReceiverSessionIntent {
        scope,
        user_id: user,
        login_hash,
        recipe,
        source_position_ms: 0,
    };
    let wrapper = crate::sharing::receiver_source_wrapper(&intent.recipe).map_err(|_| invalid())?;
    crate::sharing::receiver_source_request(&intent, &wrapper).map_err(|_| invalid())?;
    Ok((intent, wrapper))
}
#[allow(clippy::too_many_arguments)]
async fn start(
    AuthUser(user): AuthUser,
    RawToken(token): RawToken,
    State(state): State<AppState>,
    Path((import, locator)): Path<(String, String)>,
    connection: Option<axum::Extension<crate::SharingConnectionCancellation>>,
    super::auth::ClientPeer(peer): super::auth::ClientPeer,
    headers: axum::http::HeaderMap,
    body: Body,
) -> Result<Response, ApiError> {
    // The viewer's start clock, through the local create's own rule: this
    // answer comes by its deadline, and the attempt and its Source Start are
    // worked on for the viewer's whole remaining start. A client that sends
    // none (today's native players) keeps the fixed bounds and refusals.
    let clock =
        super::hls::startup_allowance(&headers).map(crate::media_pool::CreateStartupBudget::new);
    let unverified = |reason| move || refuse_request(invalid(), reason);
    let store_failed = |error: plurx_core::error::StoreError| {
        tracing::warn!(target: "plurx::sharing", %error, "receiver Start store read failed");
        refuse_unadmitted(ReceiverStartReason::StoreUnavailable.name())
    };
    let import_id = Uuid::parse_str(&import).map_err(|_| unverified("import_id")())?;
    if import_id.is_nil() || import_id.to_string() != import {
        return Err(unverified("import_id")());
    }
    let import = state
        .store
        .sharing_import(import_id)
        .await
        .map_err(store_failed)?
        .ok_or_else(|| refuse_unadmitted("import_absent"))?;
    if import.summary.state != "active" {
        return Err(refuse_unadmitted("import_inactive"));
    }
    if !crate::sharing::kind_enabled(state.store.as_ref(), import.summary.kind)
        .await
        .map_err(store_failed)?
    {
        return Err(refuse_unadmitted(match import.summary.kind {
            plurx_core::sharing::ImportKind::Cinema => "sharing_disabled",
            plurx_core::sharing::ImportKind::Plex => "plex_source_disabled",
        }));
    }
    let key = super::shared_artwork::receiver_key(&state)
        .await
        .map_err(|_| refuse_unadmitted("locator_key_unavailable"))?
        .ok_or_else(|| refuse_unadmitted("locator_key_absent"))?;
    let reference = key
        .verify(&locator, import_id, import.summary.lifecycle_generation)
        .map_err(|_| unverified("locator")())?;
    let bytes = tokio::time::timeout(Duration::from_secs(15), to_bytes(body, 128 * 1024))
        .await
        .map_err(|_| unverified("body_timeout")())?
        .map_err(|_| unverified("body")())?;
    let request = parse_request(&bytes).map_err(|answer| refuse_request(answer, "shape"))?;
    let scope = receiver_scope(&import, &reference.item.library_id)
        .ok_or_else(|| refuse_unadmitted("grant_absent"))?;
    // Plex imports play through the `plex_source` producer, never through
    // Cinema's receiver actor (Plex plan §7, playback §4); the locator,
    // request and scope above are the same.
    if import.summary.kind == plurx_core::sharing::ImportKind::Plex {
        initial_request(&request).map_err(|answer| refuse_request(answer, "recipe"))?;
        return crate::plex_source::playback::start(
            &state,
            crate::plex_source::playback::StartInput {
                user_id: user.id,
                login_hash: plurx_core::auth::hash_token(&token),
                import,
                scope,
                reference,
                request: request.value,
                request_id: request.request_id,
                playback_id: request.playback_id,
                headers,
                peer,
                viewer_admin: user.is_admin,
            },
        )
        .await
        .inspect_err(crate::plex_source::metrics::refused);
    }
    let (intent, wrapper) = prepare(
        scope,
        reference,
        user.id,
        plurx_core::auth::hash_token(&token),
        &request,
    )
    .map_err(|answer| refuse_request(answer, "recipe"))?;
    // AuthUser can be revoked while the body is being read. This fresh opaque
    // proof is B metadata authority only; Source checks revision before work.
    let _authority = state
        .store
        .prepare_receiver_session_authority(intent.clone())
        .await
        .map_err(store_failed)?
        .ok_or_else(|| refuse_unadmitted("authority_absent"))?;
    let connection = connection.ok_or_else(|| refuse_unadmitted("connection_absent"))?;
    let shared_state = Arc::new(state.clone());
    let actor = state
        .sharing
        .receiver_starts
        .begin(
            Arc::clone(&shared_state),
            intent,
            request.request_id,
            request.playback_id,
            wrapper,
            clock.clone(),
        )
        .map_err(|error| refuse(ReceiverStartStep::Registered, error))?;
    let answer_by = clock.as_ref().map_or_else(
        || Instant::now() + Duration::from_secs(305),
        |clock| clock.deadline.into_std(),
    );
    let (response, _waiter) = actor
        .wait_published(&shared_state, answer_by, clock.is_some())
        .await
        .map_err(|error| refuse(actor.step(), error))?;
    actor
        .protect_start_response(
            Arc::new(state),
            &connection.0,
            ([(header::CACHE_CONTROL, "no-store")], Json(response)).into_response(),
        )
        .await
        .map_err(|(step, error)| refuse(step, error))
}

#[cfg(test)]
mod tests {
    use super::*;
    use plurx_core::{
        sharing::SourceId, sharing_catalogue::SharedReference,
        sharing_catalogue_details::FileRevision, store::sharing_catalogue::ReceiverCatalogueScope,
    };
    use tower::ServiceExt;
    /// The viewer is answered with the Source's own refusal of the title, not
    /// this receiver's "unresolved".
    #[test]
    fn a_source_refusal_of_the_title_reaches_the_viewer_as_its_code() {
        let answer = actor_error(ReceiverStartError::SourceRefused("copy_range_input_limit"));
        assert!(
            matches!(
                answer,
                ApiError::Typed {
                    status: StatusCode::UNPROCESSABLE_ENTITY,
                    code: "copy_range_input_limit",
                    ..
                }
            ),
            "{answer:?}"
        );
    }

    fn answer(error: &ApiError) -> (&'static str, &str) {
        match error {
            ApiError::Typed { code, message, .. }
            | ApiError::TypedRetry { code, message, .. }
            | ApiError::TypedDetail { code, message, .. } => (code, message),
            other => panic!("untyped viewer answer {other:?}"),
        }
    }

    /// `tests/sharing/protocol-cases.json` `start_refusals`, which the web's
    /// table and both native players are held to as well: every code's
    /// sentence, the fallback, and every coded row's `message` are this
    /// server's, and every Start failure answers its own code's sentence.
    #[test]
    fn viewer_sentences_match_the_fixture_for_every_start_and_decision_code() {
        let fixture = crate::sharing_protocol_fixture::fixture();
        let group = &fixture["start_refusals"];
        let sentences = group["sentences"].as_object().expect("fixture sentences");
        assert_eq!(sentences.len(), VIEWER_SENTENCES.len());
        for (code, sentence) in VIEWER_SENTENCES {
            assert_eq!(sentences[*code].as_str(), Some(*sentence), "{code}");
        }
        assert_eq!(group["fallback"].as_str(), Some(VIEWER_FALLBACK_SENTENCE));
        let rows = crate::sharing_protocol_fixture::rows(&group["rows"], "start_refusals");
        let mut coded = 0;
        for row in rows {
            let (Some(code), Some(message)) =
                (row["code"].as_str(), row["body"]["message"].as_str())
            else {
                continue;
            };
            if matches!(row["status"].as_u64(), Some(401 | 403)) {
                continue;
            }
            coded += 1;
            assert_eq!(message, viewer_sentence(code), "{}", row["id"]);
        }
        assert!(coded >= 10, "{coded} coded rows");

        let mut failures = vec![
            ReceiverStartError::Unavailable,
            ReceiverStartError::Capacity,
            ReceiverStartError::Conflict,
            ReceiverStartError::Unresolved,
            ReceiverStartError::Unknown,
            ReceiverStartError::PeerUnavailable,
            ReceiverStartError::Ending,
            ReceiverStartError::Deadline,
            ReceiverStartError::Unsupported,
            ReceiverStartError::DolbyVisionUnsupported,
        ];
        failures.extend(ReceiverStartReason::ALL.map(ReceiverStartError::from));
        for retry in [
            crate::sharing_client::StartRetryCode::StartupTimeout,
            crate::sharing_client::StartRetryCode::Overloaded,
        ] {
            failures.push(ReceiverStartError::NotYet(
                crate::sharing_client::StartRetry {
                    code: retry,
                    retry_after_secs: 1,
                },
            ));
        }
        failures.extend(
            super::super::shared_source_playback::SOURCE_START_REFUSAL_CODES
                .iter()
                .map(|code| ReceiverStartError::SourceRefused(code)),
        );
        for failure in failures {
            let error = actor_error(failure);
            let (code, message) = answer(&error);
            assert_eq!(message, viewer_sentence(code), "{code}");
            assert_ne!(
                message, VIEWER_FALLBACK_SENTENCE,
                "{code} has no sentence of its own"
            );
        }
        // The answers that are not an actor failure: a Start refused before an attempt, its
        // invalid request, and the decision's invalid request.
        for (route, refused) in [
            ("start invalid", invalid()),
            ("start unadmitted", refuse_unadmitted("import_absent")),
            ("start unverified", refuse_request(invalid(), "shape")),
            ("decision invalid", super::super::shared_playback::invalid()),
        ] {
            let (code, message) = answer(&refused);
            assert_eq!(message, viewer_sentence(code), "{route}");
            assert_ne!(message, VIEWER_FALLBACK_SENTENCE, "{route}");
        }
    }

    /// AC-10: whatever step a Start stops at and whatever stopped it, the
    /// viewer's answer names both, and is never "unresolved".
    #[tokio::test]
    async fn every_start_refusal_answers_its_step_and_reason_and_none_is_unresolved() {
        let mut errors = vec![
            ReceiverStartError::Unavailable,
            ReceiverStartError::Capacity,
            ReceiverStartError::Conflict,
            ReceiverStartError::Unresolved,
            ReceiverStartError::Unknown,
            ReceiverStartError::PeerUnavailable,
            ReceiverStartError::Ending,
            ReceiverStartError::Deadline,
            ReceiverStartError::Unsupported,
            ReceiverStartError::DolbyVisionUnsupported,
            ReceiverStartError::SourceRefused("copy_range_input_limit"),
        ];
        errors.extend(ReceiverStartReason::ALL.map(ReceiverStartError::from));
        let mut steps = std::collections::BTreeSet::new();
        for step in ReceiverStartStep::ALL {
            assert!(steps.insert(step.name()), "{step:?} shares a name");
            for error in &errors {
                let response = refuse(step, *error).into_response();
                let body = to_bytes(response.into_body(), 16_384).await.expect("body");
                let body: Value = serde_json::from_slice(&body).expect("typed body");
                assert_eq!(body["step"], step.name());
                assert_eq!(body["reason"], error.as_start_result().reason());
                assert_ne!(body["reason"], "unresolved");
                assert_ne!(body["code"], "sharing_start_unresolved", "{error:?}");
                assert_ne!(body["message"], VIEWER_FALLBACK_SENTENCE, "{error:?}");
            }
        }
    }

    /// A refusal that already carries its own detail keeps it beside the step.
    #[test]
    fn a_refused_request_keeps_its_own_detail_and_names_its_step() {
        let answer = refuse_request(
            ApiError::typed_detail(
                StatusCode::BAD_REQUEST,
                "invalid_capabilities",
                "too many",
                serde_json::json!({"clause": "video_entries"}),
            ),
            "recipe",
        );
        let ApiError::TypedDetail { code, detail, .. } = answer else {
            panic!("untyped {answer:?}");
        };
        assert_eq!(code, "invalid_capabilities");
        assert_eq!(detail["clause"], "video_entries");
        assert_eq!(detail["step"], "request");
        assert_eq!(detail["reason"], "recipe");
    }

    /// The Source's own closed code, stage and status travel beside this
    /// server's code; a Source that named none adds only what it did say.
    #[tokio::test]
    async fn a_source_failure_carries_its_code_stage_and_status_to_the_viewer() {
        let failed = |stage| ReceiverStartReason::SourceFailed {
            status: 503,
            code: "sharing_start_unresolved",
            stage,
        };
        for stage in [Some("activation_write"), None] {
            let (head, body) = refuse(ReceiverStartStep::SourceExchange, failed(stage).into())
                .into_response()
                .into_parts();
            assert_eq!(head.status, StatusCode::SERVICE_UNAVAILABLE);
            let body = to_bytes(body, 16_384).await.expect("body");
            let body: Value = serde_json::from_slice(&body).expect("typed body");
            assert_eq!(body["code"], "sharing_start_source_failed");
            assert_eq!(body["step"], "source_exchange");
            assert_eq!(body["reason"], "source_failed");
            assert_eq!(body["source_status"], 503);
            assert_eq!(body["source_code"], "sharing_start_unresolved");
            assert_eq!(body.get("source_stage").and_then(Value::as_str), stage);
        }
    }

    fn request() -> Value {
        serde_json::json!({"playback_id":"actual-client-instance","request_id":Uuid::new_v4(),"start":17,"copy":true,"height":1080,"quality_auto":false,"presentation":"vod","transport":"native","subtitle":null,"audio":1,"audio_offset_ms":250,"block_budget_secs":12,"preserve_dolby_vision":false,"hdr10":false,"native_subtitles":true,"previous_session_id":Uuid::new_v4(),"reopen_reason":"stall","control_sequence":9,"caps":{"v":2,"video":[{"codec":"h264","max_height":2160,"present":["sdr"]}],"audio":["aac"],"containers":["mp4"],"transports":["hls","progressive"]}})
    }
    fn context() -> (ReceiverCatalogueScope, FileLocatorReference) {
        let source = Uuid::new_v4();
        let epoch = Uuid::new_v4();
        let import = Uuid::new_v4();
        let library = SourceId::parse("0").expect("zero");
        let reference = FileLocatorReference {
            item: SharedReference {
                import_id: import,
                server_id: source,
                catalogue_epoch: epoch,
                library_id: library.clone(),
                item_id: SourceId::parse("9007199254740993").expect("lossless"),
            },
            lifecycle_generation: 3,
            file_id: SourceId::parse("9223372036854775807").expect("lossless"),
            revision: FileRevision::parse(&"a".repeat(64)).expect("revision"),
        };
        let scope = ReceiverCatalogueScope {
            import_id: import,
            source_server_id: source,
            catalogue_epoch: epoch,
            lifecycle_generation: 3,
            assignment_generation: 2,
            endpoint_generation: 1,
            claim_id: Uuid::new_v4(),
            remote_grant_id: Uuid::new_v4(),
            libraries: vec![library],
        };
        (scope, reference)
    }
    #[test]
    fn public_receiver_ingress_rejects_client_processed_upgrade_flags() {
        for flag in [Value::Bool(false), Value::Bool(true)] {
            let mut value = request();
            value["processed_upgrade"] = flag;
            assert!(parse_request(&serde_json::to_vec(&value).expect("encode")).is_err());
        }
    }
    #[test]
    fn sharing_receiver_ingress_preserves_complete_original_request_and_lossless_source_context() {
        let mut value = request();
        for key in [
            "previous_session_id",
            "control_sequence",
            "reopen_reason",
            "intent",
        ] {
            value[key] = Value::Null;
        }
        let request =
            parse_request(&serde_json::to_vec(&value).expect("encode")).expect("whole DTO");
        let (scope, reference) = context();
        let (intent, wrapper) = prepare(
            scope.clone(),
            reference.clone(),
            7,
            "b".repeat(64),
            &request,
        )
        .expect("captured context");
        assert_eq!(intent.recipe.request_json, value.to_string());
        assert_eq!(intent.source_position_ms, 0);
        assert!(request.value["start"].is_i64());
        assert!(request.value.get("subtitle").is_some_and(Value::is_null));
        assert!(request.value.get("aac").is_none());
        let source: Value = serde_json::from_str(&wrapper).expect("wrapper");
        let mut expected = value.clone();
        expected["request_id"] = intent.recipe.source_request_id.to_string().into();
        expected["playback_id"] = crate::sharing::receiver_playback_id(&intent.recipe).into();
        assert_eq!(source["session"], expected);
        assert_eq!(source["reference"]["library_id"], "0");
        assert_eq!(source["reference"]["file_id"], "9223372036854775807");
        assert_ne!(
            intent.recipe.source_request_id.to_string(),
            request.request_id
        );
        let (retry, _) = prepare(
            scope.clone(),
            reference.clone(),
            7,
            "b".repeat(64),
            &request,
        )
        .expect("retry context");
        assert_ne!(
            retry.recipe.source_request_id,
            intent.recipe.source_request_id
        );
        assert_eq!(
            intent.recipe.request_fingerprint().expect("identity"),
            retry.recipe.request_fingerprint().expect("identity")
        );
        let mut wrong = reference.clone();
        wrong.item.server_id = Uuid::new_v4();
        assert!(prepare(scope.clone(), wrong, 7, "b".repeat(64), &request).is_err());
        let mut wrong = reference.clone();
        wrong.lifecycle_generation += 1;
        assert!(prepare(scope, wrong, 7, "b".repeat(64), &request).is_err());
    }
    #[test]
    fn sharing_receiver_ingress_forwards_a_dolby_vision_ask_for_the_source_to_plan() {
        let mut value = request();
        for key in [
            "previous_session_id",
            "control_sequence",
            "reopen_reason",
            "intent",
        ] {
            value[key] = Value::Null;
        }
        value["preserve_dolby_vision"] = Value::Bool(true);
        value["caps"] = serde_json::json!({"v":2,"video":[{"codec":"hevc","profiles":["main10"],"max_height":2160,"present":["sdr","pq"],"dv_profiles":[8]}],"audio":["aac"],"containers":["mp4"],"transports":["hls"],"dv_transport":"hls"});
        let request = parse_request(&serde_json::to_vec(&value).expect("encode"))
            .expect("a Dolby Vision ask is the Source's to plan, not B's to refuse");
        let (scope, reference) = context();
        let (intent, wrapper) =
            prepare(scope, reference, 7, "b".repeat(64), &request).expect("captured context");
        assert_eq!(intent.recipe.request_json, value.to_string());
        let source: Value = serde_json::from_str(&wrapper).expect("wrapper");
        assert_eq!(
            source["session"]["preserve_dolby_vision"],
            Value::Bool(true)
        );
        assert_eq!(
            source["session"]["caps"]["video"][0]["dv_profiles"],
            serde_json::json!([8])
        );
    }
    #[test]
    fn receiver_source_wrapper_matches_ingress_prepare() {
        let mut value = request();
        for key in [
            "previous_session_id",
            "control_sequence",
            "reopen_reason",
            "intent",
        ] {
            value[key] = Value::Null;
        }
        let request =
            parse_request(&serde_json::to_vec(&value).expect("encode")).expect("whole DTO");
        let (scope, reference) = context();
        let (intent, wrapper) = prepare(scope, reference.clone(), 7, "b".repeat(64), &request)
            .expect("captured context");
        // Independent construction from the live client request, as ingress
        // built it before the wrapper was shared with crash recovery.
        let target = super::super::hls::SourcePlaybackTarget {
            server_id: reference.item.server_id,
            catalogue_epoch: reference.item.catalogue_epoch,
            library_id: reference.item.library_id.clone(),
            item_id: reference.item.item_id.clone(),
            file_id: reference.file_id.clone(),
            revision: reference.revision.clone(),
        };
        let mut session = request.value.clone();
        session["request_id"] = intent.recipe.source_request_id.to_string().into();
        session["playback_id"] = crate::sharing::receiver_playback_id(&intent.recipe).into();
        let original = serde_json::json!({"reference":target,"session":session}).to_string();
        assert_eq!(wrapper, original);
        // Recovery has only the durable recipe; it rebuilds the same bytes.
        let durable: RemoteSourceRecipe =
            serde_json::from_str(&serde_json::to_string(&intent.recipe).expect("persist"))
                .expect("durable recipe");
        assert_eq!(
            crate::sharing::receiver_source_wrapper(&durable).expect("recovered wrapper"),
            original
        );
        let target = crate::sharing::receiver_source_request(&intent, &original)
            .expect("exact private Source request");
        assert!(crate::sharing_client::SourcePeerSession::new(target, original.as_bytes()).is_ok());
    }
    #[test]
    fn sharing_receiver_ingress_refuses_recovery_controls_without_erasing_intent() {
        let value = request();
        let retained = parse_request(&serde_json::to_vec(&value).expect("encode"))
            .expect("complete ordinary DTO remains parseable");
        assert_eq!(retained.value, value);
        let (scope, reference) = context();
        assert!(prepare(scope, reference, 7, "b".repeat(64), &retained).is_err());
        for (key, unsupported) in [
            ("previous_session_id", Value::String(String::new())),
            ("control_sequence", Value::from(0)),
            ("reopen_reason", Value::String("stall".into())),
            (
                "intent",
                serde_json::to_value(plurx_core::playback::MediaIntentEnvelope {
                    lifetime_id: "actual-player-lifetime".into(),
                    recipe_revision: 1,
                    destination_revision: 1,
                    transport_revision: 1,
                    selection: plurx_core::playback::DesiredSelection {
                        quality: plurx_core::playback::DesiredQuality::Auto {
                            height: None,
                            candidate_id: None,
                        },
                        codec: plurx_core::playback::DesiredCodec::Auto,
                        dynamic_range: plurx_core::playback::DesiredDynamicRange::Auto,
                        audio_track: None,
                        audio_offset_ms: 0,
                        subtitles: plurx_core::playback::DesiredSubtitles::Off,
                    },
                })
                .expect("whole intent"),
            ),
        ] {
            let mut initial = value.clone();
            for control in [
                "previous_session_id",
                "control_sequence",
                "reopen_reason",
                "intent",
            ] {
                initial.as_object_mut().expect("object").remove(control);
            }
            initial[key] = unsupported;
            let retained = parse_request(&serde_json::to_vec(&initial).expect("encode"))
                .expect("well-typed control");
            assert!(initial_request(&retained).is_err(), "{key}");
            assert_eq!(retained.value, initial, "refusal must not rewrite intent");
            initial[key] = Value::Null;
            let retained = parse_request(&serde_json::to_vec(&initial).expect("encode"))
                .expect("null control");
            assert!(initial_request(&retained).is_ok());
            assert_eq!(retained.value["start"], 17);
            assert_eq!(retained.value["height"], 1080);
        }
    }
    #[test]
    fn sharing_receiver_ingress_refuses_duplicate_unknown_and_oversized_start_shapes() {
        let value = request();
        for field in ["source_url", "file_id", "queue", "viewer"] {
            let mut wrong = value.clone();
            wrong[field] = true.into();
            assert!(
                parse_request(&serde_json::to_vec(&wrong).expect("encode")).is_err(),
                "{field}"
            );
        }
        let mut wrong = value.clone();
        wrong["caps"]["video"][0]["unknown"] = true.into();
        assert!(parse_request(&serde_json::to_vec(&wrong).expect("encode")).is_err());
        for bad in [
            Value::Null,
            Value::String("00000000-0000-0000-0000-000000000000".into()),
            Value::String(Uuid::new_v4().to_string().to_uppercase()),
        ] {
            let mut wrong = value.clone();
            wrong["request_id"] = bad;
            assert!(parse_request(&serde_json::to_vec(&wrong).expect("encode")).is_err());
        }
        let mut wrong = value.clone();
        wrong.as_object_mut().expect("object").remove("caps");
        assert!(parse_request(&serde_json::to_vec(&wrong).expect("encode")).is_err());
        let mut wrong = value.clone();
        wrong["playback_id"] = "x".repeat(25 * 1024).into();
        assert!(parse_request(&serde_json::to_vec(&wrong).expect("encode")).is_err());
        let encoded = value.to_string();
        let duplicate = format!("{{\"request_id\":\"{}\",{}", Uuid::new_v4(), &encoded[1..]);
        assert!(parse_request(duplicate.as_bytes()).is_err());
        let trailing = format!("{encoded} {{}}");
        assert!(parse_request(trailing.as_bytes()).is_err());
        assert!(parse_request(&vec![b' '; 128 * 1024 + 1]).is_err());
    }
    #[tokio::test]
    async fn sharing_receiver_ingress_aliases_require_account_auth_on_the_public_router() {
        let state = super::super::source_actor_test_state();
        let user = state
            .store
            .create_user("ingress-account", "fixture-hash", false)
            .await
            .expect("real B account");
        let token = "ingress-original-login";
        state
            .store
            .create_token(&plurx_core::auth::hash_token(token), user.id, None)
            .await
            .expect("actual login");
        let app = start_router().with_state(state.clone());
        let prefix = format!("/shared/imports/{}/files/unsigned", Uuid::new_v4());
        for suffix in ["hls/sessions", "playback"] {
            let request = axum::http::Request::builder()
                .method("POST")
                .uri(format!("{prefix}/{suffix}?session={}", Uuid::new_v4()))
                .body(Body::empty())
                .expect("request");
            assert_eq!(
                app.clone()
                    .oneshot(request)
                    .await
                    .expect("response")
                    .status(),
                StatusCode::UNAUTHORIZED
            );
            let request = axum::http::Request::builder()
                .method("POST")
                .uri(format!("{prefix}/{suffix}"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .expect("request");
            assert_eq!(
                app.clone()
                    .oneshot(request)
                    .await
                    .expect("response")
                    .status(),
                StatusCode::SERVICE_UNAVAILABLE,
                "authenticated missing import has no Source work"
            );
            let request = axum::http::Request::builder()
                .method("POST")
                .uri(format!("/api/v1{prefix}/{suffix}"))
                .header(header::AUTHORIZATION, format!("Bearer {token}"))
                .body(Body::empty())
                .expect("request");
            assert_eq!(
                super::super::router(state.clone())
                    .oneshot(request)
                    .await
                    .expect("public response")
                    .status(),
                StatusCode::SERVICE_UNAVAILABLE,
                "the public route is installed and finds no import"
            );
            let request = axum::http::Request::builder()
                .method("POST")
                .uri(format!("/api/v1{prefix}/{suffix}"))
                .body(Body::empty())
                .expect("request");
            assert_eq!(
                super::super::router(state.clone())
                    .oneshot(request)
                    .await
                    .expect("public response")
                    .status(),
                StatusCode::UNAUTHORIZED
            );
        }
    }
    /// A Plex import passes the same ingress gate as a Cinema one: its own
    /// switch, then the receiver's locator key, before any body or Plex work.
    /// (A Plex Start itself is `plex_source::playback`'s flow tests.)
    #[tokio::test]
    async fn plex_imports_pass_the_receiver_ingress_gate() {
        let state = super::super::source_actor_test_state();
        let user = state
            .store
            .create_user("plex-ingress", "fixture-hash", false)
            .await
            .expect("B account");
        let token = "plex-ingress-login";
        state
            .store
            .create_token(&plurx_core::auth::hash_token(token), user.id, None)
            .await
            .expect("login");
        let id = super::super::plex_import_test_fixture(&state, user.id).await;
        let app = start_router().with_state(state.clone());
        for (enabled, reason) in [
            ("false", "plex_source_disabled"),
            ("true", "locator_key_absent"),
        ] {
            state
                .store
                .put_setting(plurx_core::store::keys::PLEX_SOURCE_ENABLED, enabled)
                .await
                .expect("switch");
            for suffix in ["hls/sessions", "playback"] {
                let request = axum::http::Request::builder()
                    .method("POST")
                    .uri(format!("/shared/imports/{id}/files/unsigned/{suffix}"))
                    .header(header::AUTHORIZATION, format!("Bearer {token}"))
                    .body(Body::empty())
                    .expect("request");
                let response = app.clone().oneshot(request).await.expect("response");
                assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
                assert_eq!(
                    response
                        .extensions()
                        .get::<super::super::error::ApiErrorCode>()
                        .map(|code| code.code()),
                    Some("sharing_start_receiver_refused"),
                    "{enabled} {suffix}"
                );
                let body = to_bytes(response.into_body(), 16_384).await.expect("body");
                let body: Value = serde_json::from_slice(&body).expect("typed body");
                assert_eq!(body["step"], "admission", "{enabled} {suffix}");
                assert_eq!(body["reason"], reason, "{enabled} {suffix}");
            }
        }
    }
}
