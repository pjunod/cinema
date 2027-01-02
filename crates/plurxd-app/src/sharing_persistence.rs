//! Answer persistence is negotiated per verified connection. Start and End
//! keep their own closed envelopes and never use this exchange.
use super::*;
use axum::http::Response;
use hyper::body::Incoming;

pub const FEATURE: &str = "answer_persistence_v1";
pub const HEADER: &str = "x-plurx-receiver-persistence";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Terminal {
    Revoked,
    Ended,
    Superseded,
    TitleRemoved,
}

impl Terminal {
    pub fn code(self) -> &'static str {
        match self {
            Self::Revoked => "revoked",
            Self::Ended => "ended",
            Self::Superseded => "superseded",
            Self::TitleRemoved => "title_removed",
        }
    }
}

#[derive(Deserialize, serde::Serialize)]
#[serde(tag = "persistence", rename_all = "snake_case", deny_unknown_fields)]
pub enum Answer {
    Terminal { code: Terminal },
    Transient { code: String, retry_after_ms: u32 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LiveRetry {
    pub pending: bool,
    pub retry_after_ms: u32,
}

impl LiveRetry {
    pub const RECONNECTING: Self = Self {
        pending: false,
        retry_after_ms: 1000,
    };
    pub fn code(self) -> &'static str {
        if self.pending {
            "segment_pending"
        } else {
            "sharing_source_reconnecting"
        }
    }
}

// Only the closed terminal envelope is affirmative. Missing, truncated,
// over-budget and future answers all leave the session intact.
fn refusal(
    resource: bool,
    status: StatusCode,
    retry: Option<&HeaderValue>,
    bytes: &[u8],
) -> PeerError {
    let fallback = (peer_retry_after_secs(retry).max(1) * 1000) as u32;
    match serde_json::from_slice::<Answer>(bytes) {
        Ok(Answer::Terminal { code }) => PeerError::LiveTerminal(code),
        Ok(Answer::Transient { code, .. })
            if resource
                && status == StatusCode::SERVICE_UNAVAILABLE
                && code == "sharing_start_unsupported" =>
        {
            PeerError::Rejected(StatusCode::UNPROCESSABLE_ENTITY)
        }
        Ok(Answer::Transient {
            code,
            retry_after_ms,
        }) => PeerError::LiveRetry(LiveRetry {
            pending: code == "segment_pending",
            retry_after_ms: retry_after_ms.clamp(1, 10000),
        }),
        Err(_) => PeerError::LiveRetry(LiveRetry {
            pending: false,
            retry_after_ms: fallback,
        }),
    }
}

/// Per-session receipt of authenticated response heads and body progress.
/// Neither credentials nor a grant are retained here.
#[derive(Clone, Default)]
pub struct Contact(Arc<std::sync::Mutex<Observations>>);

#[derive(Default)]
struct Observations {
    authenticated: Option<tokio::time::Instant>,
    progress: Option<tokio::time::Instant>,
}

impl Contact {
    /// Even a refusal demonstrates transport reachability.
    pub fn received(&self) {
        self.observe_channel(tokio::time::Instant::now());
    }

    pub fn observe_channel(&self, at: tokio::time::Instant) {
        let mut observations = self.0.lock().expect("Source contact");
        observations.authenticated = observations.authenticated.max(Some(at));
    }

    /// Only a validated status, accepted control or media delivery proves the session is
    /// still serving. A responsive guard may be returning errors forever.
    pub fn session_progress(&self) {
        let mut observations = self.0.lock().expect("Source contact");
        let now = Some(tokio::time::Instant::now());
        observations.authenticated = now;
        observations.progress = now;
    }

    pub fn last_authenticated_at(&self) -> Option<tokio::time::Instant> {
        self.0.lock().expect("Source contact").authenticated
    }

    pub fn last_progress_at(&self) -> Option<tokio::time::Instant> {
        self.0.lock().expect("Source contact").progress
    }
}

impl PeerConnection {
    pub fn observe_answers(&mut self, contact: &Contact) {
        self.contact = Some(contact.clone());
    }

    pub fn answer_persistence(&self) -> bool {
        self.persistence
    }

    // The caller's existing operation deadline includes the bounded error read.
    pub(super) async fn live_exchange(
        &mut self,
        mut request: Request<Body>,
        allow_range: bool,
    ) -> Result<Response<Incoming>, PeerError> {
        if self.persistence {
            request
                .headers_mut()
                .insert(HEADER, HeaderValue::from_static("v1"));
        }
        let resource = request.uri().path().ends_with("/resources");
        let response = self
            .sender
            .send_request(request)
            .await
            .map_err(|_| PeerError::Unavailable)?;
        if let Some(contact) = &self.contact {
            contact.received();
        }
        let status = response.status();
        // Direct bytes and ranged resources validate 206/416 in their own decoders.
        if !self.persistence
            || status == StatusCode::OK
            || (allow_range
                && matches!(
                    status,
                    StatusCode::PARTIAL_CONTENT | StatusCode::RANGE_NOT_SATISFIABLE
                ))
        {
            return Ok(response);
        }
        let retry = response.headers().get(header::RETRY_AFTER).cloned();
        let bytes = axum::body::to_bytes(Body::new(response.into_body()), 4096)
            .await
            .unwrap_or_default();
        Err(refusal(resource, status, retry.as_ref(), &bytes))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negotiated_only_closed_terminal_answers_retire() {
        for status in [
            StatusCode::BAD_GATEWAY,
            StatusCode::SERVICE_UNAVAILABLE,
            StatusCode::GATEWAY_TIMEOUT,
            StatusCode::FORBIDDEN,
        ] {
            for bytes in [
                "",
                "proxy",
                r#"{"code":"ended"}"#,
                r#"{"code":"new","persistence":"terminal"}"#,
                r#"{"code":"ended","persistence":"terminal","retry_after_ms":1}"#,
                r#"{"code":"ended","persistence":"terminal","code":"ended"}"#,
                r#"{"code":"ended","persistence":"terminal""#,
            ] {
                assert!(matches!(
                    refusal(true, status, None, bytes.as_bytes()),
                    PeerError::LiveRetry(_)
                ));
            }
        }
        let cases: serde_json::Value =
            serde_json::from_str(include_str!("../../../tests/sharing/protocol-cases.json"))
                .unwrap();
        for code in cases[FEATURE]["terminal"].as_array().unwrap() {
            let bytes =
                serde_json::to_vec(&serde_json::json!({"persistence":"terminal","code":code}))
                    .unwrap();
            assert!(
                matches!(refusal(true, StatusCode::GONE,None,&bytes), PeerError::LiveTerminal(name) if name.code() == code.as_str().unwrap())
            );
        }
        assert!(matches!(
            refusal(
                true,
                StatusCode::SERVICE_UNAVAILABLE,
                None,
                br#"{"code":"segment_pending","persistence":"transient","retry_after_ms":750}"#
            ),
            PeerError::LiveRetry(LiveRetry {
                pending: true,
                retry_after_ms: 750
            })
        ));
    }
}
