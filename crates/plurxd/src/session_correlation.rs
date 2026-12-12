use sha2::{Digest, Sha256};

/// Stable non-secret correlation for bearer session capabilities. Raw UUIDs
/// authorize playback and therefore never belong in logs, traces, metrics, or
/// diagnostics even though they look like ordinary identifiers.
pub(crate) fn session_log_id(session_id: &str) -> String {
    let digest = Sha256::digest(session_id.as_bytes());
    format!("s-{}", hex::encode(digest))
}
