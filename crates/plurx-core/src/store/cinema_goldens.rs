//! Cinema Shared Libraries SQL that the Plex source connector must not edit.
//!
//! Plex imports and sessions share some of Cinema's tables but use their own
//! statements (plan §3.3, §3.4). These pins make any change to Cinema's text
//! a deliberate, reviewed act rather than a side effect of Plex work. If one
//! fails, the change is to Cinema itself: review it as such, then record the
//! new digest here.

use sha2::{Digest, Sha256};

fn digest(text: &str) -> String {
    hex::encode(Sha256::digest(text.as_bytes()))
}

fn assert_pinned(name: &str, text: &str, pinned: &str) {
    let actual = digest(text);
    assert_eq!(
        actual, pinned,
        "Cinema SQL `{name}` changed; this is a change to Cinema, not to Plex. \
         Review it as one, then pin {actual}"
    );
}

#[test]
fn cinema_receiver_session_authority_is_unchanged() {
    assert_pinned(
        "authority_predicate",
        &super::sharing_receiver_sessions::authority_predicate(),
        "d184699e4ba1784eb02597178fb8b57273b5fe67168427dcaa7e048d757d6a9c",
    );
}

#[test]
fn cinema_receiver_orphan_shape_is_unchanged() {
    assert_pinned(
        "orphan_shape",
        &super::sharing_receiver_orphans::orphan_shape("$1", "$2", "$3"),
        "557797fa82508294f729e892388c54d42bbf39a26ea4e2c9f4c19d9ac9a53283",
    );
}

#[test]
fn cinema_import_insert_is_unchanged() {
    assert_pinned(
        "CINEMA_IMPORT_INSERT",
        super::sharing::CINEMA_IMPORT_INSERT,
        "7680c2cc2d76ed994bb267af839cdd1f471865237d8f9ba14653272258f23d8e",
    );
}

/// Cinema's receiver progress writer, as the SQL it actually issues (read,
/// then transaction) for an applied beat and for a non-applied one (replay,
/// stale and conflict share it). The writer core is shared with Plex's
/// `save_plex_progress`; Cinema's text must not move with it.
pub(super) fn assert_receiver_progress_sql(outcome: &str, issued: &[String]) {
    let pinned = match outcome {
        "applied" => "d3ee8479ee348b17b9483503bc8b6f22077fc653964fd7f1d6b362ad48e1f46a",
        "replay" => "904738461b5dd3c4585a6b6a71b5c87c0bdec39c20e7c88bbcca0e63cc7a5399",
        other => panic!("no pinned Cinema progress SQL for {other}"),
    };
    assert_pinned(
        &format!("save_receiver_progress ({outcome})"),
        &issued.join("\n"),
        pinned,
    );
}
