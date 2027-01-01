//! API error type: every handler returns `Result<_, ApiError>`, and this maps
//! failures to a JSON `{ "error": "..." }` body with the right status.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use plurx_core::error::StoreError;
use serde_json::json;

#[cfg(target_os = "linux")]
pub static ADAPTIVE_ORIGIN_UNAVAILABLE_JSON: [u8; 92] =
    *br#"{"code":"media_owner_transition","message":"the start answer exceeded its reserved storage"}"#;

/// Why a start was refused before it had a session, for a refusal whose code
/// covers several causes. Closed words only, never the server's text: the
/// refused client keeps it in its problem report. The list every client carries
/// is `start_causes` in `diagnostics-codes-v1.json`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartCause {
    /// The activation's outcome was not known yet.
    ActivationReconciling,
    /// The media could not be prepared on a chosen server in time.
    AdaptivePreparation,
    /// The server that took the request lost its authority to serve.
    IngressAuthorityLost,
    /// No server could take this start.
    NoEligibleWorker,
    /// The start's reserved resources were not available.
    OriginCapacity,
    /// The session's owner changed while it was being assigned.
    OwnerAssignmentLost,
    /// The server preparing the media lost its authority to serve.
    OwnerAuthorityLost,
    /// Choosing a server took too long.
    PlacementDeadline,
    /// An earlier answer to this request was no longer current.
    ReplayNotCurrent,
    /// The finished start could not be published.
    ResponsePublication,
    /// The shared cache entry changed before the session began.
    SharedCacheChanged,
    /// A file, proof or encoder this start needs was not available.
    StartInfrastructure,
    /// The database refused or did not answer.
    StoreUnavailable,
    /// The refusing step has not been given a cause.
    Unclassified,
    /// The chosen server did not confirm the session.
    WorkerActivationFailed,
    /// The chosen server's answer was unusable.
    WorkerContractInvalid,
    /// The chosen server answered, but refused or failed the start.
    WorkerRefused,
    /// The chosen server could not be reached or did not answer in time.
    WorkerUnreachable,
}

impl StartCause {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::ActivationReconciling => "activation_reconciling",
            Self::AdaptivePreparation => "adaptive_preparation",
            Self::IngressAuthorityLost => "ingress_authority_lost",
            Self::NoEligibleWorker => "no_eligible_worker",
            Self::OriginCapacity => "origin_capacity",
            Self::OwnerAssignmentLost => "owner_assignment_lost",
            Self::OwnerAuthorityLost => "owner_authority_lost",
            Self::PlacementDeadline => "placement_deadline",
            Self::ReplayNotCurrent => "replay_not_current",
            Self::ResponsePublication => "response_publication",
            Self::SharedCacheChanged => "shared_cache_changed",
            Self::StartInfrastructure => "start_infrastructure",
            Self::StoreUnavailable => "store_unavailable",
            Self::Unclassified => "unclassified",
            Self::WorkerActivationFailed => "worker_activation_failed",
            Self::WorkerContractInvalid => "worker_contract_invalid",
            Self::WorkerRefused => "worker_refused",
            Self::WorkerUnreachable => "worker_unreachable",
        }
    }
}

/// The response header that carries a [`StartCause`].
pub const START_CAUSE_HEADER: &str = "x-plurx-start-cause";
/// What a refused start answers with. Every client's create ladder retries it.
const START_REFUSED_CODE: &str = "media_owner_transition";
pub const START_REFUSED_RETRY_AFTER_SECS: u64 = 1;

#[derive(Debug)]
pub enum ApiError {
    NotFound(&'static str),
    BadRequest(String),
    Unauthorized,
    Forbidden,
    Conflict(String),
    UnsupportedMedia(String),
    ServiceUnavailable(String),
    /// A 422 whose body carries more than a sentence — the caller needs the
    /// data to fix the request, not just to read about it. Used for "path is
    /// not under any library root", which lists the roots so a path-mapping
    /// mistake between two applications diagnoses itself.
    Unprocessable(serde_json::Value),
    /// Stable machine-readable errors for APIs whose clients need to choose a
    /// recovery action. Existing endpoints keep their legacy `{error}` body
    /// until their native-client contracts migrate deliberately.
    Typed {
        status: StatusCode,
        code: &'static str,
        message: String,
    },
    TypedRetry {
        status: StatusCode,
        code: &'static str,
        message: String,
        retry_after_seconds: u64,
    },
    /// A 503 `media_owner_transition` that also names its cause.
    StartRefused {
        cause: StartCause,
        message: String,
    },
    /// A typed error whose recovery needs data the client cannot recompute —
    /// the durable film position a lost playback session reached, say. The
    /// extra fields join `code` and `message` in the same object, so a client
    /// that reads only those two is unaffected by their presence.
    TypedDetail {
        status: StatusCode,
        code: &'static str,
        message: String,
        detail: serde_json::Map<String, serde_json::Value>,
    },
    /// Shares the original charged diagnostic through HTTP body cancellation.
    FiniteMaterialization(std::sync::Arc<crate::waitpool::FiniteWaitFailure>),
    Internal(String),
    /// Adaptive activation errors use the original core-held backing. Rich
    /// task output has already been destroyed before its funding alias leaves.
    #[cfg(target_os = "linux")]
    AdaptiveOrigin {
        status: StatusCode,
        code: Option<&'static str>,
        start_cause: Option<StartCause>,
        retry_after_seconds: Option<u64>,
        body: bytes::Bytes,
    },
    /// Scalar failure when the original paid response cannot be published.
    #[cfg(target_os = "linux")]
    AdaptiveOriginUnavailable,
}

impl ApiError {
    pub fn typed(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self::Typed {
            status,
            code,
            message: message.into(),
        }
    }

    /// A typed error carrying recovery data alongside its code and message.
    ///
    /// `detail` is data, not a body: `code` and `message` are written last and
    /// win, so a detail field can never rename the error a client dispatches
    /// on. The contract is one flat object, so anything else is dropped and
    /// debug-asserted — a caller that passes an array would otherwise ship a
    /// typed error silently missing the recovery data it exists to carry.
    pub fn typed_detail(
        status: StatusCode,
        code: &'static str,
        message: impl Into<String>,
        detail: serde_json::Value,
    ) -> Self {
        debug_assert!(
            detail.is_object(),
            "a typed detail body must be a flat object"
        );
        let detail = match detail {
            serde_json::Value::Object(fields) => fields,
            _ => serde_json::Map::new(),
        };
        Self::TypedDetail {
            status,
            code,
            message: message.into(),
            detail,
        }
    }

    /// The HTTP status this error answers with, for a record of a refusal that
    /// carries no `code`.
    pub fn http_status(&self) -> StatusCode {
        self.parts().0
    }

    /// The sentence this error answers with.
    pub fn refusal_text(&self) -> String {
        self.parts().1
    }

    /// The machine-readable `code` a typed error carries, if it is one.
    pub fn code(&self) -> Option<&'static str> {
        match self {
            ApiError::Typed { code, .. }
            | ApiError::TypedRetry { code, .. }
            | ApiError::TypedDetail { code, .. } => Some(code),
            ApiError::StartRefused { .. } => Some(START_REFUSED_CODE),
            #[cfg(target_os = "linux")]
            ApiError::AdaptiveOriginUnavailable => Some(START_REFUSED_CODE),
            ApiError::FiniteMaterialization(failure) => Some(failure.code()),
            #[cfg(target_os = "linux")]
            ApiError::AdaptiveOrigin { code, .. } => *code,
            _ => None,
        }
    }

    /// Why a start was refused, when the refusing step named it.
    pub fn start_cause(&self) -> Option<StartCause> {
        match self {
            ApiError::StartRefused { cause, .. } => Some(*cause),
            #[cfg(target_os = "linux")]
            ApiError::AdaptiveOrigin { start_cause, .. } => *start_cause,
            #[cfg(target_os = "linux")]
            ApiError::AdaptiveOriginUnavailable => Some(StartCause::OriginCapacity),
            _ => None,
        }
    }

    fn parts(&self) -> (StatusCode, String) {
        match self {
            ApiError::NotFound(what) => (StatusCode::NOT_FOUND, format!("{what} not found")),
            ApiError::BadRequest(msg) => (StatusCode::BAD_REQUEST, msg.clone()),
            ApiError::Unauthorized => (StatusCode::UNAUTHORIZED, "authentication required".into()),
            ApiError::Forbidden => (StatusCode::FORBIDDEN, "admin privileges required".into()),
            ApiError::Conflict(msg) => (StatusCode::CONFLICT, msg.clone()),
            ApiError::UnsupportedMedia(msg) => (StatusCode::UNSUPPORTED_MEDIA_TYPE, msg.clone()),
            ApiError::ServiceUnavailable(msg) | ApiError::StartRefused { message: msg, .. } => {
                (StatusCode::SERVICE_UNAVAILABLE, msg.clone())
            }
            // Handled in `into_response`, which needs the whole body.
            ApiError::Unprocessable(v) => (StatusCode::UNPROCESSABLE_ENTITY, v.to_string()),
            ApiError::Typed {
                status, message, ..
            }
            | ApiError::TypedDetail {
                status, message, ..
            }
            | ApiError::TypedRetry {
                status, message, ..
            } => (*status, message.clone()),
            ApiError::FiniteMaterialization(failure) => {
                (failure.status(), failure.message().to_owned())
            }
            #[cfg(target_os = "linux")]
            ApiError::AdaptiveOrigin { status, .. } => (*status, "adaptive origin error".into()),
            #[cfg(target_os = "linux")]
            ApiError::AdaptiveOriginUnavailable => (
                StatusCode::SERVICE_UNAVAILABLE,
                "adaptive origin error response exceeded its paid storage".into(),
            ),
            ApiError::Internal(msg) => {
                // Detail is logged, not leaked to the client.
                tracing::error!(error = %msg, "internal error");
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "internal server error".into(),
                )
            }
        }
    }
}

/// The typed `code` an [`ApiError`] answered with, carried on the response so
/// a layer that never sees the error itself (the playback failure log in
/// `http::hls::fence`) can still say which refusal a client received.
///
/// Every typed code is one the diagnostic vocabulary lists
/// (`plurx_core::diagnostics::api_error_code`): a client's report names the
/// refusal it received only by that list. Built only through [`Self::new`],
/// which refuses an unlisted code under test, so a new code cannot reach a
/// client without joining the list
/// (`crates/plurx-core/tests/fixtures/diagnostics-codes-v1.json`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ApiErrorCode(&'static str);

impl ApiErrorCode {
    pub fn new(code: &'static str) -> Self {
        #[cfg(any(test, feature = "test-support"))]
        assert!(
            plurx_core::diagnostics::api_error_code(code),
            "typed code `{code}` is missing from crates/plurx-core/tests/fixtures/diagnostics-codes-v1.json"
        );
        // A developer's debug daemon says so without turning the refusal into a
        // dropped connection. An integration-test daemon is built with
        // `test-support`, so there the assert above fails the test instead.
        #[cfg(all(debug_assertions, not(any(test, feature = "test-support"))))]
        if !plurx_core::diagnostics::api_error_code(code) {
            tracing::error!(
                code,
                "typed code is missing from diagnostics-codes-v1.json; reports name it `unlisted`"
            );
        }
        Self(code)
    }

    pub fn code(self) -> &'static str {
        self.0
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let code = self.code();
        let start_cause = self.start_cause();
        let mut response = self.render();
        if let Some(cause) = start_cause {
            response.headers_mut().insert(
                START_CAUSE_HEADER,
                axum::http::HeaderValue::from_static(cause.as_str()),
            );
        }
        if let Some(code) = code {
            response.extensions_mut().insert(ApiErrorCode::new(code));
        }
        response
    }
}

impl ApiError {
    #[cfg(target_os = "linux")]
    pub fn fund_origin(
        self,
        funding: plurx_core::adaptive_resources::runtime::attempt_root::ReplyPermit,
    ) -> Self {
        // Keep the permit outside the rich error and every temporary JSON DTO.
        // The existing wire status/code/retry/body are retained exactly. The
        // core then owns the original bytes independently of task completion.
        let code = self.code();
        let start_cause = self.start_cause();
        let retry_after_seconds = match &self {
            Self::StartRefused { .. } => Some(START_REFUSED_RETRY_AFTER_SECS),
            Self::TypedRetry {
                retry_after_seconds,
                ..
            } => Some(*retry_after_seconds),
            Self::AdaptiveOrigin {
                retry_after_seconds,
                ..
            } => *retry_after_seconds,
            _ => None,
        };
        let (status, encoded) = match &self {
            Self::FiniteMaterialization(failure) => (failure.status(), Ok(failure.body().to_vec())),
            Self::AdaptiveOrigin { status, body, .. } => (*status, Ok(body.to_vec())),
            Self::Unprocessable(body) => {
                (StatusCode::UNPROCESSABLE_ENTITY, serde_json::to_vec(body))
            }
            Self::Typed {
                status,
                code,
                message,
            }
            | Self::TypedRetry {
                status,
                code,
                message,
                ..
            } => (
                *status,
                serde_json::to_vec(&json!({ "code": code, "message": message })),
            ),
            Self::StartRefused { message, .. } => (
                StatusCode::SERVICE_UNAVAILABLE,
                serde_json::to_vec(&json!({ "code": START_REFUSED_CODE, "message": message })),
            ),
            Self::TypedDetail {
                status,
                code,
                message,
                detail,
            } => {
                let mut detail = detail.clone();
                detail.insert("code".to_owned(), json!(code));
                detail.insert("message".to_owned(), json!(message));
                (*status, serde_json::to_vec(&detail))
            }
            _ => {
                let (status, message) = self.parts();
                (status, serde_json::to_vec(&json!({ "error": message })))
            }
        };
        drop(self); // Actual rich output precedes publish and permit release.
        match encoded
            .ok()
            .and_then(|bytes| funding.publish_serialized(bytes).ok())
        {
            Some(body) => Self::AdaptiveOrigin {
                status,
                code,
                start_cause,
                retry_after_seconds,
                body,
            },
            None => Self::AdaptiveOriginUnavailable,
        }
    }

    fn render(self) -> Response {
        #[cfg(target_os = "linux")]
        if matches!(self, Self::AdaptiveOriginUnavailable) {
            // Publication already refused and consumed the original permit.
            // Keep this fixed fallback in static storage through transport;
            // constructing another Json body would create unprotected heap.
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                [
                    (axum::http::header::CONTENT_TYPE, "application/json"),
                    (axum::http::header::RETRY_AFTER, "1"),
                ],
                bytes::Bytes::from_static(&ADAPTIVE_ORIGIN_UNAVAILABLE_JSON),
            )
                .into_response();
        }
        #[cfg(target_os = "linux")]
        if let Self::AdaptiveOrigin {
            status,
            retry_after_seconds,
            body,
            ..
        } = self
        {
            let mut response = (
                status,
                [(axum::http::header::CONTENT_TYPE, "application/json")],
                body,
            )
                .into_response();
            if let Some(seconds) = retry_after_seconds {
                if let Ok(value) = seconds.to_string().parse() {
                    response
                        .headers_mut()
                        .insert(axum::http::header::RETRY_AFTER, value);
                }
            }
            return response;
        }
        if let ApiError::FiniteMaterialization(failure) = self {
            return (
                failure.status(),
                [(axum::http::header::CONTENT_TYPE, "application/json")],
                failure.body(),
            )
                .into_response();
        }
        if let ApiError::Unprocessable(body) = self {
            return (StatusCode::UNPROCESSABLE_ENTITY, Json(body)).into_response();
        }
        if let ApiError::StartRefused { message, .. } = self {
            return ApiError::TypedRetry {
                status: StatusCode::SERVICE_UNAVAILABLE,
                code: START_REFUSED_CODE,
                message,
                retry_after_seconds: START_REFUSED_RETRY_AFTER_SECS,
            }
            .render();
        }
        if let ApiError::Typed {
            status,
            code,
            message,
        } = self
        {
            return (status, Json(json!({ "code": code, "message": message }))).into_response();
        }
        if let ApiError::TypedDetail {
            status,
            code,
            message,
            mut detail,
        } = self
        {
            // Written last so a detail field cannot shadow the two keys every
            // typed client dispatches on.
            detail.insert("code".to_owned(), json!(code));
            detail.insert("message".to_owned(), json!(message));
            return (status, Json(serde_json::Value::Object(detail))).into_response();
        }
        if let ApiError::TypedRetry {
            status,
            code,
            message,
            retry_after_seconds,
        } = self
        {
            let mut response =
                (status, Json(json!({ "code": code, "message": message }))).into_response();
            if let Ok(value) = retry_after_seconds.to_string().parse() {
                response
                    .headers_mut()
                    .insert(axum::http::header::RETRY_AFTER, value);
            }
            return response;
        }
        let (status, message) = self.parts();
        (status, Json(json!({ "error": message }))).into_response()
    }
}

impl From<serde_json::Error> for ApiError {
    fn from(err: serde_json::Error) -> Self {
        ApiError::Internal(err.to_string())
    }
}

/// The typed code of a refusal while a job group is draining: queued and
/// running work continues, new work of the group is declined.
pub(crate) const GROUP_DRAINING: &str = "group_draining";

impl ApiError {
    /// The 409 a route answers when its work's group is draining.
    pub fn group_draining(group: &str) -> Self {
        let name = match group {
            "library" => "Library work",
            "analysis" => "Analysis",
            "dv" => "Dolby Vision work",
            "prep" => "Media preparation",
            "subtitles" => "Subtitle work",
            "housekeeping" => "Housekeeping",
            _ => "Background work",
        };
        ApiError::Typed {
            status: StatusCode::CONFLICT,
            code: GROUP_DRAINING,
            message: format!(
                "{name} is draining: queued work continues, new requests are declined"
            ),
        }
    }
}

impl From<StoreError> for ApiError {
    fn from(err: StoreError) -> Self {
        use plurx_core::error::AnalysisAdmissionRefusal::*;
        let StoreError::AnalysisAdmission(reason) = err else {
            return ApiError::Internal(err.to_string());
        };
        let (status, code) = match reason {
            QueueFull => (StatusCode::TOO_MANY_REQUESTS, "analysis_queue_full"),
            BacklogFull => (StatusCode::TOO_MANY_REQUESTS, "analysis_backlog_full"),
            SourceChanged => (StatusCode::CONFLICT, "analysis_source_changed"),
            PredictionExpired => (StatusCode::CONFLICT, "analysis_prediction_stale"),
            GenerationConflict => (StatusCode::CONFLICT, "analysis_generation_conflict"),
            StateChanged => (StatusCode::CONFLICT, "analysis_state_changed"),
            Draining => (StatusCode::CONFLICT, GROUP_DRAINING),
        };
        ApiError::Typed {
            status,
            code,
            message: reason.to_string(),
        }
    }
}

#[cfg(test)]
mod start_refusal_tests {
    use super::*;

    const ALL: [StartCause; 18] = [
        StartCause::ActivationReconciling,
        StartCause::AdaptivePreparation,
        StartCause::IngressAuthorityLost,
        StartCause::NoEligibleWorker,
        StartCause::OriginCapacity,
        StartCause::OwnerAssignmentLost,
        StartCause::OwnerAuthorityLost,
        StartCause::PlacementDeadline,
        StartCause::ReplayNotCurrent,
        StartCause::ResponsePublication,
        StartCause::SharedCacheChanged,
        StartCause::StartInfrastructure,
        StartCause::StoreUnavailable,
        StartCause::Unclassified,
        StartCause::WorkerActivationFailed,
        StartCause::WorkerContractInvalid,
        StartCause::WorkerRefused,
        StartCause::WorkerUnreachable,
    ];

    #[test]
    fn every_start_cause_is_one_the_clients_carry() {
        let list: serde_json::Value =
            serde_json::from_str(plurx_core::diagnostics::API_ERROR_CODES_JSON).expect("list");
        let sent: Vec<_> = ALL.iter().map(|cause| cause.as_str()).collect();
        assert_eq!(list["start_causes"], json!(sent));
    }

    #[tokio::test]
    async fn a_refused_start_answers_its_code_and_names_its_cause_in_a_header() {
        let response = ApiError::StartRefused {
            cause: StartCause::StoreUnavailable,
            message: "reading the file: /CANARY_PATH/film.mkv".into(),
        }
        .into_response();
        assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(response.headers()[START_CAUSE_HEADER], "store_unavailable");
        assert_eq!(response.headers()[axum::http::header::RETRY_AFTER], "1");
        assert_eq!(
            response
                .extensions()
                .get::<ApiErrorCode>()
                .map(|c| c.code()),
            Some("media_owner_transition")
        );
        let body = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .expect("body");
        let body: serde_json::Value = serde_json::from_slice(&body).expect("JSON");
        assert_eq!(body["code"], "media_owner_transition");
    }

    #[test]
    fn a_refusal_with_its_own_code_names_no_start_cause() {
        let response = ApiError::typed(StatusCode::SERVICE_UNAVAILABLE, "startup_timeout", "wait")
            .into_response();
        assert!(response.headers().get(START_CAUSE_HEADER).is_none());
    }
}
