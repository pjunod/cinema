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
//! - `plurx_plex_source_refusals_total{surface,code}`: typed refusals a
//!   Plex decision or Start (`playback`), or a viewer's catalogue read of a
//!   Plex import (`browse`), answered a viewer with.
//! - `plurx_plex_source_viewer_reads_total{result}`: catalogue reads
//!   (a page, an image, an item, a library list) viewers' own tokens asked
//!   to make of a Plex server (T4c), `admitted` within the server's
//!   per-second budget (after waiting up to a second) or `throttled`.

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
/// Where a refusal was answered: a decision or Start, or a catalogue read.
const SURFACES: [&str; 2] = ["playback", "browse"];
static REFUSAL_COUNTS: [[AtomicU64; 18]; 2] = [const { [const { AtomicU64::new(0) }; 18] }; 2];

fn count_refusal(surface: usize, code: &str) {
    let index = REFUSALS
        .iter()
        .position(|c| *c == code)
        .unwrap_or(REFUSALS.len() - 1);
    REFUSAL_COUNTS[surface][index].fetch_add(1, Ordering::Relaxed);
}

/// Count the refusal a Plex decision or Start answered with.
pub(crate) fn refused(error: &ApiError) {
    count_refusal(0, error.code().unwrap_or("other"));
}

/// Count a viewer's catalogue read of a Plex import refused for their own
/// Plex account or the server's viewer budget (T4c). Other failures are
/// the Source's, counted by `requests_total`.
pub(crate) fn browse_refused(error: &crate::sharing_client::PeerError) {
    use crate::sharing_client::PeerError;
    match error {
        PeerError::ViewerAccount(refusal) => {
            count_refusal(1, refusal.answer().code().unwrap_or("other"));
        }
        PeerError::Busy { .. } => count_refusal(1, "sharing_metadata_capacity"),
        _ => {}
    }
}

/// Viewer-token requests, admitted or throttled by the server's budget.
const VIEWER_READS: [&str; 2] = ["admitted", "throttled"];
static VIEWER_READ_COUNTS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Count one viewer-token request against a server's budget.
pub(crate) fn viewer_read(admitted: bool) {
    VIEWER_READ_COUNTS[usize::from(!admitted)].fetch_add(1, Ordering::Relaxed);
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
        "# HELP plurx_plex_source_refusals_total Typed refusals this node answered viewers with for Plex imports, by surface (playback: a decision or Start; browse: a catalogue read) and code.\n\
         # TYPE plurx_plex_source_refusals_total counter\n",
    );
    for (surface, label) in SURFACES.iter().enumerate() {
        for (index, code) in REFUSALS.iter().enumerate() {
            let _ = writeln!(
                out,
                "plurx_plex_source_refusals_total{{surface=\"{label}\",code=\"{code}\"}} {}",
                REFUSAL_COUNTS[surface][index].load(Ordering::Relaxed)
            );
        }
    }
    out.push_str(
        "# HELP plurx_plex_source_viewer_reads_total Catalogue reads viewers' own Plex tokens asked to make of a Plex server from this node, admitted within the server's per-second budget or throttled past it.\n\
         # TYPE plurx_plex_source_viewer_reads_total counter\n",
    );
    for (index, result) in VIEWER_READS.iter().enumerate() {
        let _ = writeln!(
            out,
            "plurx_plex_source_viewer_reads_total{{result=\"{result}\"}} {}",
            VIEWER_READ_COUNTS[index].load(Ordering::Relaxed)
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
        viewer_read(false);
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
        browse_refused(&crate::sharing_client::PeerError::ViewerAccount(
            crate::plex_source::account::ViewerAccountRefusal::LinkRequired,
        ));
        browse_refused(&crate::sharing_client::PeerError::Unavailable);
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
            requests
                + ACCOUNTS.len()
                + DECISIONS.len()
                + SURFACES.len() * REFUSALS.len()
                + VIEWER_READS.len()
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
            value(
                "plurx_plex_source_refusals_total{surface=\"playback\",code=\"sharing_plex_token_rejected\"}"
            ) >= 1
        );
        assert!(
            value("plurx_plex_source_refusals_total{surface=\"playback\",code=\"other\"}") >= 1
        );
        assert!(
            value(
                "plurx_plex_source_refusals_total{surface=\"browse\",code=\"sharing_plex_viewer_link_required\"}"
            ) >= 1
        );
        assert!(value("plurx_plex_source_viewer_reads_total{result=\"throttled\"}") >= 1);
        assert_eq!(value("plurx_plex_source_sessions{account=\"viewer\"}"), 0);
        // No label names anything outside its closed set.
        for line in &samples {
            for banned in ["import=", "server=", "user=", "uuid", "http"] {
                assert!(!line.contains(banned), "{line}");
            }
        }
    }
}
