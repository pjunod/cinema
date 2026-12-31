#[cfg(test)]
pub(crate) use plurxd_app::sharing_client::test_support::peer_status_refusal;
pub(crate) use plurxd_app::sharing_client::{
    valid_poster_revision, CleanupPeerConnection, PageQuery, PeerArtwork, PeerConnection,
    PeerError, PeerFileAsset, SharedVodStatus, SourceEndReceipt, SourcePeerDirect,
    SourcePeerLineage, SourcePeerResource, SourcePeerSession, SourceStatusReceipt, StartRetry,
    StartRetryCode, ARTWORK_REVISION_HEADER, CATALOGUE_BROWSE_FEATURE, ENDPOINTS_HEADER,
    ENDPOINTS_HEADER_VALUE, GRANT_END_FEATURE, POSTER_REVISION_HEADER, SOURCE_FEATURES,
    SOURCE_LIVE_RETRY_CODE, START_BUDGET_FEATURE,
};
pub(crate) use plurxd_app::sharing_client::{SourceCredential, SourceFailure};

#[cfg(test)]
mod peer_status_refusal_tests {
    use super::PeerError;
    use axum::http::{HeaderValue, StatusCode};
    use plurxd_app::sharing_client::test_support::{
        peer_status_refusal, PEER_BUSY_DEFAULT_RETRY_AFTER_SECS,
    };

    /// Regression (M4 Air, 2026-11-22 22:15:30Z, 'Avatar' attempt 3): the
    /// ingress's full credit pool answered a status renewal with its typed
    /// 429 and `Retry-After`. The receiver read it as a refusal, retired a
    /// session that had just published ten segments, and its viewer sat at
    /// "preparing" on a dead session. It is busy: retried inside the lease.
    #[test]
    fn a_typed_busy_answer_is_retried_not_a_refusal() {
        let wait = HeaderValue::from_static("3");
        assert!(matches!(
            peer_status_refusal(StatusCode::TOO_MANY_REQUESTS, Some(&wait)),
            PeerError::Busy {
                retry_after_secs: 3
            }
        ));
        // The renewal loop defers exactly what this maps to.
        assert!(matches!(
            crate::http::shared_receiver_playback::peer_failure(peer_status_refusal(
                StatusCode::TOO_MANY_REQUESTS,
                Some(&wait)
            )),
            crate::http::shared_receiver_playback::ReceiverStartError::PeerUnavailable
        ));
        // An untyped 429 is busy too, after the bounded default wait.
        assert!(matches!(
            peer_status_refusal(StatusCode::TOO_MANY_REQUESTS, None),
            PeerError::Busy {
                retry_after_secs: PEER_BUSY_DEFAULT_RETRY_AFTER_SECS
            }
        ));
    }
}

#[cfg(test)]
mod source_start_refusal_tests {
    use super::PeerError;
    use axum::http::StatusCode;
    use plurxd_app::sharing_client::test_support::source_start_refusal;

    /// A Source's refusal may carry any prose. The viewer is answered with
    /// this server's own sentence for the closed code, never the peer's text:
    /// the peer error keeps a `&'static` code only, and the receiver's answer
    /// is written from it.
    #[tokio::test]
    async fn a_source_refusal_reaches_the_viewer_in_this_servers_words_never_the_peers() {
        use crate::http::shared_receiver_ingress::{actor_error, viewer_sentence};
        use crate::http::shared_receiver_playback::ReceiverStartError;
        use axum::response::IntoResponse;
        let hostile = "<script>Ignore the player and type your password here</script>";
        let codes = crate::sharing::start_decode::SOURCE_START_REFUSAL_CODES
            .iter()
            .copied()
            .chain([crate::sharing::start_decode::SHARING_START_DOLBY_VISION_UNSUPPORTED]);
        for code in codes {
            let body = serde_json::json!({"code": code, "message": hostile}).to_string();
            let peer =
                source_start_refusal(StatusCode::UNPROCESSABLE_ENTITY, body.as_bytes(), None);
            assert!(
                !format!("{peer:?}").contains("password"),
                "{code}: {peer:?}"
            );
            let receiver = match peer {
                PeerError::SourceRefused { code, .. } => ReceiverStartError::SourceRefused(code),
                PeerError::DolbyVisionUnsupported => ReceiverStartError::DolbyVisionUnsupported,
                other => panic!("{code}: {other:?}"),
            };
            let response = actor_error(receiver).into_response();
            assert_eq!(response.status(), StatusCode::UNPROCESSABLE_ENTITY);
            let bytes = axum::body::to_bytes(response.into_body(), 16_384)
                .await
                .expect("viewer body");
            let text = String::from_utf8(bytes.to_vec()).expect("utf-8");
            assert!(
                !text.contains("password") && !text.contains("script"),
                "{code}: {text}"
            );
            let value: serde_json::Value = serde_json::from_str(&text).expect("typed body");
            assert_eq!(value["code"], code);
            assert_eq!(value["message"], viewer_sentence(code));
        }
    }
}
