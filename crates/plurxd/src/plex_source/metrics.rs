//! The Plex source connector's `/metrics` series (plan §11, T5; ask
//! A-D66818FD for the budget they observe). Every series is node-local and
//! every label is a closed set: never an import, server, connection,
//! account or user.
//!
//! - `plurx_plex_source_requests_total{endpoint,outcome}`: every request to
//!   plex.tv or a Plex Media Server, counted where `plurx-plex` sends it.
//! - `plurx_plex_source_sessions{account}`: Plex sessions this node holds,
//!   by whose token plays them. The import's transcode budget is
//!   cluster-wide; this gauge is one node's share of it.
//! - `plurx_plex_source_decisions_total{result}`: Plex's answers to a
//!   Start's playback decision.
//! - `plurx_plex_source_refusals_total{code}`: typed refusals a Plex
//!   decision or Start answered a viewer with.

use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};

use super::account::TokenSource;
use crate::http::error::ApiError;

/// Plex's answer to a Start's decision.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Decision {
    Accepted,
    RemoteNotAllowed,
    Refused,
    Error,
}

const DECISIONS: [(Decision, &str); 4] = [
    (Decision::Accepted, "accepted"),
    (Decision::RemoteNotAllowed, "remote_not_allowed"),
    (Decision::Refused, "refused"),
    (Decision::Error, "error"),
];
static DECISION_COUNTS: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];

pub(crate) fn decided(result: Decision) {
    if let Some(index) = DECISIONS.iter().position(|(d, _)| *d == result) {
        DECISION_COUNTS[index].fetch_add(1, Ordering::Relaxed);
    }
}

/// The codes a Plex decision or Start answers with; anything else is
/// counted as `other`, never as itself.
const REFUSALS: [&str; 18] = [
    "sharing_plex_viewer_link_required",
    "sharing_plex_viewer_address_unverified",
    "sharing_plex_remote_not_allowed",
    "sharing_plex_subtitle_unsupported",
    "sharing_plex_viewer_relink_required",
    "sharing_plex_viewer_not_permitted",
    "sharing_plex_viewer_token_rejected",
    "sharing_plex_token_rejected",
    "sharing_plex_account_unavailable",
    "sharing_start_capacity",
    "sharing_start_unavailable",
    "sharing_start_unsupported",
    "sharing_start_conflict",
    "sharing_invalid_request",
    "sharing_decision_unavailable",
    "sharing_decision_busy",
    "sharing_metadata_capacity",
    "other",
];
static REFUSAL_COUNTS: [AtomicU64; 18] = [const { AtomicU64::new(0) }; 18];

/// Count the refusal a Plex decision or Start answered with.
pub(crate) fn refused(error: &ApiError) {
    let code = error.code().unwrap_or("other");
    let index = REFUSALS
        .iter()
        .position(|c| *c == code)
        .unwrap_or(REFUSALS.len() - 1);
    REFUSAL_COUNTS[index].fetch_add(1, Ordering::Relaxed);
}

const ACCOUNTS: [(TokenSource, &str); 3] = [
    (TokenSource::Importer, "importer"),
    (TokenSource::Admin, "admin"),
    (TokenSource::Viewer, "viewer"),
];

/// The Plex source connector's series, for `/metrics`.
pub(crate) fn prometheus(sessions: &super::playback::PlexSessions) -> String {
    let mut out = String::from(
        "# HELP plurx_plex_source_requests_total Requests the Plex source connector sent to plex.tv and Plex Media Servers on this node, by endpoint and HTTP outcome (transport: no answer; cancelled: the caller stopped waiting).\n\
         # TYPE plurx_plex_source_requests_total counter\n",
    );
    for (endpoint, outcome, count) in plurx_plex::metrics::requests() {
        let _ = writeln!(
            out,
            "plurx_plex_source_requests_total{{endpoint=\"{endpoint}\",outcome=\"{outcome}\"}} {count}"
        );
    }
    out.push_str(
        "# HELP plurx_plex_source_sessions Plex sessions this node holds, by whose token plays them. Node-local: an import's transcode budget is cluster-wide, so add every node's value.\n\
         # TYPE plurx_plex_source_sessions gauge\n",
    );
    let held = sessions.by_account();
    for (source, label) in ACCOUNTS {
        let count = held.iter().filter(|s| **s == source).count();
        let _ = writeln!(
            out,
            "plurx_plex_source_sessions{{account=\"{label}\"}} {count}"
        );
    }
    out.push_str(
        "# HELP plurx_plex_source_decisions_total Plex's answers to the playback decisions this node's Starts asked for.\n\
         # TYPE plurx_plex_source_decisions_total counter\n",
    );
    for (index, (_, label)) in DECISIONS.iter().enumerate() {
        let _ = writeln!(
            out,
            "plurx_plex_source_decisions_total{{result=\"{label}\"}} {}",
            DECISION_COUNTS[index].load(Ordering::Relaxed)
        );
    }
    out.push_str(
        "# HELP plurx_plex_source_refusals_total Typed refusals this node's Plex decisions and Starts answered viewers with, by code.\n\
         # TYPE plurx_plex_source_refusals_total counter\n",
    );
    for (index, code) in REFUSALS.iter().enumerate() {
        let _ = writeln!(
            out,
            "plurx_plex_source_refusals_total{{code=\"{code}\"}} {}",
            REFUSAL_COUNTS[index].load(Ordering::Relaxed)
        );
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_series_renders_each_closed_label_once_and_nothing_else() {
        decided(Decision::RemoteNotAllowed);
        refused(&ApiError::typed(
            axum::http::StatusCode::CONFLICT,
            "sharing_plex_token_rejected",
            "x",
        ));
        refused(&ApiError::typed(
            axum::http::StatusCode::CONFLICT,
            "some_future_code",
            "x",
        ));
        let text = prometheus(&Default::default());
        let samples: Vec<&str> = text.lines().filter(|l| !l.starts_with('#')).collect();
        let mut names: Vec<&str> = samples
            .iter()
            .map(|l| l.rsplit_once(' ').expect("value").0)
            .collect();
        let total = names.len();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), total, "a label set rendered twice");
        let requests = plurx_plex::metrics::requests().len();
        assert_eq!(
            total,
            requests + ACCOUNTS.len() + DECISIONS.len() + REFUSALS.len()
        );
        assert!(!text.contains("some_future_code"));
        assert!(text.contains("endpoint=\"pms_segment\",outcome=\"cancelled\"}"));
        assert!(text.contains("Node-local"));
        let value = |series: &str| -> u64 {
            samples
                .iter()
                .find_map(|l| l.strip_prefix(series))
                .and_then(|v| v.trim().parse().ok())
                .expect(series)
        };
        assert!(value("plurx_plex_source_decisions_total{result=\"remote_not_allowed\"}") >= 1);
        assert!(
            value("plurx_plex_source_refusals_total{code=\"sharing_plex_token_rejected\"}") >= 1
        );
        assert!(value("plurx_plex_source_refusals_total{code=\"other\"}") >= 1);
        assert_eq!(value("plurx_plex_source_sessions{account=\"viewer\"}"), 0);
        // No label names anything outside its closed set.
        for line in &samples {
            for banned in ["import=", "server=", "user=", "uuid", "http"] {
                assert!(!line.contains(banned), "{line}");
            }
        }
    }
}
