//! Plex's own watched state for a viewer's own Plex account (T4d; T4
//! design §4.2 and §4.3, review amendment 10).
//!
//! Cinema's `sharing_watch` stays the only history Cinema reads (plan §8).
//! What this module adds is the courtesy of telling Plex, and the one read
//! back:
//!
//! - **Scrobble at End.** A session playing under the viewer's own account
//!   (Importer or Viewer, never Admin) whose last applied beat was watched,
//!   and whose Cinema watch still says so, scrobbles at its End, after the
//!   stop and the stopped timeline. A committed successor takes the
//!   predecessor's watched state over, so a playback scrobbles once, at
//!   its last End. Playback never unscrobbles.
//! - **The watched route.** After `viewer_watched` commits for a Plex
//!   import, [`PlexMarks::request`] sends Plex what Cinema now says, in the
//!   background, under the viewer's own account only.
//! - **Resume fallback.** [`resume`] reads the viewer's own `viewOffset`
//!   when Cinema holds no history for the item. It writes nothing.
//!
//! None of these ever changes an answer or a settlement: a failure is
//! logged and counted (`plurx_plex_source_watch_marks_total`). Under Admin
//! nothing is sent or read: the administrator's account hears only the
//! session's timelines, and Plex scrobbles it on its own near the end (F8).

use std::collections::{BTreeMap, HashMap};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use plurx_core::sharing::{ImportKind, SourceId};
use plurx_core::store::sharing_catalogue::RemoteWatch;
use plurx_plex::{PlexToken, PmsClient, PmsError};
use uuid::Uuid;

use super::account::{PlayingAccount, TokenSource};
use super::metrics::{marked, MarkOutcome, MarkTrigger};
use super::reader::PlexReader;
use crate::state::AppState;

/// The longest one scrobble or unscrobble may take.
pub(crate) const MARK_TIMEOUT: Duration = Duration::from_secs(5);
/// How long the watched route's background task waits before it reads
/// Cinema's watch, so a quick toggle sends only where it ended.
pub(crate) const MARK_SETTLE: Duration = Duration::from_millis(500);
/// The longest one watched-route sync may take, account choice included.
const MARK_BOUND: Duration = Duration::from_secs(15);
/// At most this many (user, import, item) marks pending on a node; past it
/// a mark is skipped and counted, never queued without bound.
const MAX_PENDING: usize = 256;
/// At most this many watched-route marks in flight to Plex servers at once
/// on a node; the rest wait their turn (inside [`MARK_BOUND`]).
const MAX_SENDING: usize = 4;
/// The longest the resume fallback may add to an item's detail.
pub(crate) const RESUME_TIMEOUT: Duration = Duration::from_secs(2);
/// At most this many users remembered as having a plex.tv lookup that
/// timed out in the resume fallback.
const MAX_LOOKUPS_REMEMBERED: usize = 1024;
/// The largest integer every client decodes exactly (2^53 - 1).
const MAX_SAFE: i64 = 9_007_199_254_740_991;

/// What Plex is told.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mark {
    Scrobble,
    Unscrobble,
}

impl Mark {
    fn of(watched: bool) -> Self {
        if watched {
            Mark::Scrobble
        } else {
            Mark::Unscrobble
        }
    }
}

/// Whether an account is the viewer's own: their own link (Viewer) or the
/// importing account itself (Importer). Admin is the administrator's
/// account played on another viewer's behalf: nothing is marked or read
/// there.
pub(crate) fn own(account: &PlayingAccount) -> bool {
    account.source != TokenSource::Admin
}

/// Send one mark, bounded by [`MARK_TIMEOUT`], and count it.
pub(crate) async fn send(
    client: &PmsClient,
    token: &PlexToken,
    rating_key: &str,
    mark: Mark,
    trigger: MarkTrigger,
) -> Result<(), PmsError> {
    let sent = async {
        match mark {
            Mark::Scrobble => client.scrobble(token, rating_key).await,
            Mark::Unscrobble => client.unscrobble(token, rating_key).await,
        }
    };
    let result = tokio::time::timeout(MARK_TIMEOUT, sent)
        .await
        .unwrap_or_else(|_| Err(PmsError::Transport("the Plex server did not answer".into())));
    let outcome = match &result {
        Ok(()) => MarkOutcome::Ok,
        Err(PmsError::Unauthorized | PmsError::Forbidden) => MarkOutcome::Refused,
        Err(_) => MarkOutcome::Failed,
    };
    marked(trigger, mark, outcome);
    result
}

type MarkKey = (i64, Uuid, SourceId);

/// The watched route's pending marks, single-flight per (user, import,
/// item) on this node, and the resume fallback's memory of plex.tv
/// lookups that timed out.
pub(crate) struct PlexMarks {
    /// `Some(mark)`: another request, for `mark`, arrived while the task
    /// for that key was running.
    pending: Mutex<BTreeMap<MarkKey, Option<Mark>>>,
    sending: tokio::sync::Semaphore,
    lookups_timed_out: Mutex<HashMap<i64, Instant>>,
}

impl Default for PlexMarks {
    fn default() -> Self {
        Self {
            pending: Mutex::default(),
            sending: tokio::sync::Semaphore::new(MAX_SENDING),
            lookups_timed_out: Mutex::default(),
        }
    }
}

/// Frees a pending key if its task ends any way but its own normal exit
/// (a panic, an abort at shutdown), so later requests are not ignored.
struct PendingKey {
    state: AppState,
    key: MarkKey,
    held: bool,
}

impl PendingKey {
    /// The task's normal exit removed the key itself, under the lock.
    fn release(&mut self) {
        self.held = false;
    }
}

impl Drop for PendingKey {
    fn drop(&mut self) {
        if self.held {
            self.state.sharing.plex_marks.pending().remove(&self.key);
        }
    }
}

impl PlexMarks {
    fn pending(&self) -> MutexGuard<'_, BTreeMap<MarkKey, Option<Mark>>> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Tell Plex what Cinema now says about `item` for `user` (`watched`
    /// is what this request set), in the background (T4d, amendment 10).
    /// One task per (user, import, item) on this node: a request while it
    /// runs makes it read Cinema's watch once more when it is done, and it
    /// sends only what differs from what it last sent, so quick toggles end
    /// in Cinema's final state with no repeats.
    pub(crate) fn request(
        &self,
        state: &AppState,
        import: Uuid,
        library: SourceId,
        item: SourceId,
        user: i64,
        watched: bool,
    ) {
        let key = (user, import, item);
        let requested = Mark::of(watched);
        {
            let mut pending = self.pending();
            if let Some(again) = pending.get_mut(&key) {
                *again = Some(requested);
                return;
            }
            if pending.len() >= MAX_PENDING {
                drop(pending);
                tracing::warn!(target: "plurx::sharing", %import,
                    "too many Plex watched marks pending; this one is not sent");
                marked(MarkTrigger::Watched, requested, MarkOutcome::Skipped);
                return;
            }
            pending.insert(key.clone(), None);
        }
        let mut guard = PendingKey {
            state: state.clone(),
            key,
            held: true,
        };
        tokio::spawn(async move {
            let state = guard.state.clone();
            let key = guard.key.clone();
            let mut wanted = requested;
            let mut sent = None;
            loop {
                tokio::time::sleep(MARK_SETTLE).await;
                if let Some(Some(again)) =
                    state.sharing.plex_marks.pending().insert(key.clone(), None)
                {
                    wanted = again;
                }
                match tokio::time::timeout(MARK_BOUND, sync(&state, &key, &library, sent, wanted))
                    .await
                {
                    Ok(Some(mark)) => sent = Some(mark),
                    Ok(None) => {}
                    Err(_) => {
                        tracing::warn!(target: "plurx::sharing", import = %key.1,
                            "Plex watched mark timed out");
                        marked(MarkTrigger::Watched, wanted, MarkOutcome::Failed);
                    }
                }
                let mut pending = state.sharing.plex_marks.pending();
                match pending.get(&key) {
                    Some(Some(again)) => wanted = *again,
                    _ => {
                        pending.remove(&key);
                        guard.release();
                        return;
                    }
                }
            }
        });
    }

    /// Whether any mark is pending, for tests.
    #[cfg(test)]
    pub(crate) fn idle(&self) -> bool {
        self.pending().is_empty()
    }

    /// Whether `user`'s plex.tv lookup timed out in the resume fallback
    /// within [`crate::plex_account::UNREACHABLE_TTL`].
    fn lookup_timed_out(&self, user: i64) -> bool {
        self.lookups_timed_out
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&user)
            .is_some_and(|at| at.elapsed() < crate::plex_account::UNREACHABLE_TTL)
    }

    /// Remember that `user`'s plex.tv lookup timed out in the resume
    /// fallback. Only the fallback skips on it: the account manager's own
    /// answers (and any Start) are untouched.
    fn remember_lookup_timeout(&self, user: i64) {
        let mut lookups = self
            .lookups_timed_out
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        lookups.retain(|_, at| at.elapsed() < crate::plex_account::UNREACHABLE_TTL);
        if lookups.len() < MAX_LOOKUPS_REMEMBERED || lookups.contains_key(&user) {
            lookups.insert(user, Instant::now());
        }
    }
}

/// Count a watched-route mark that failed before it reached Plex.
fn failed(mark: Mark) -> Option<Mark> {
    marked(MarkTrigger::Watched, mark, MarkOutcome::Failed);
    None
}

/// One watched-route sync: read Cinema's watch now and, under the viewer's
/// own account, send it unless it is what this task last sent. Returns the
/// mark Plex accepted, if any. Every failure is counted (`wanted` labels
/// one before Cinema's watch is read); only an unchanged mark, an import
/// that is not Plex's (or gone), the administrator's account and a viewer
/// with no link are not.
async fn sync(
    state: &AppState,
    (user, import, item): &MarkKey,
    library: &SourceId,
    last: Option<Mark>,
    wanted: Mark,
) -> Option<Mark> {
    let watch = match state
        .store
        .remote_watch(*import, library.clone(), item.clone(), *user)
        .await
    {
        Ok(watch) => watch,
        Err(error) => {
            tracing::warn!(target: "plurx::sharing", %import, %error,
                "Plex watched mark: Cinema's watch could not be read");
            return failed(wanted);
        }
    };
    let mark = Mark::of(watch.is_some_and(|w| w.watched));
    if last == Some(mark) {
        return None;
    }
    let stored = match state.store.sharing_import(*import).await {
        Ok(Some(stored)) => stored,
        Ok(None) => return None,
        Err(error) => {
            tracing::warn!(target: "plurx::sharing", %import, %error,
                "Plex watched mark: the import could not be read");
            return failed(mark);
        }
    };
    if stored.summary.kind != ImportKind::Plex {
        return None;
    }
    let reader =
        match PlexReader::open(&state.sharing.plex, &state.sharing.key, state, &stored).await {
            Ok(reader) => reader,
            Err(error) => {
                tracing::warn!(target: "plurx::sharing", %import, ?error,
                    "Plex watched mark: the server could not be reached");
                return failed(mark);
            }
        };
    let account = match super::account::choose(state, &reader, *user, false).await {
        Ok((account, _)) => account,
        Err(error) => {
            let code = error.code();
            tracing::debug!(target: "plurx::sharing", %import, ?code,
                "no Plex account to mark watched state under");
            match code {
                Some("sharing_plex_viewer_link_required") => {}
                Some("sharing_plex_account_unavailable" | "sharing_start_unavailable") => {
                    marked(MarkTrigger::Watched, mark, MarkOutcome::Failed);
                }
                _ => marked(MarkTrigger::Watched, mark, MarkOutcome::Refused),
            }
            return None;
        }
    };
    if !own(&account) {
        return None;
    }
    let Ok(client) = reader.playback_client(MARK_TIMEOUT) else {
        tracing::warn!(target: "plurx::sharing", %import,
            "Plex watched mark: no client for the server");
        return failed(mark);
    };
    let Ok(_turn) = state.sharing.plex_marks.sending.acquire().await else {
        return failed(mark);
    };
    match send(
        &client,
        &account.token,
        item.as_str(),
        mark,
        MarkTrigger::Watched,
    )
    .await
    {
        Ok(()) => Some(mark),
        Err(error) => {
            // A rejected viewer token is forgotten, so the next Start asks
            // plex.tv again; nothing else changes.
            if matches!(error, PmsError::Unauthorized) && account.source == TokenSource::Viewer {
                state.plex_accounts.evict(*user);
            }
            tracing::warn!(target: "plurx::sharing", %import, ?mark, %error,
                "Plex watched mark failed");
            None
        }
    }
}

/// Where the viewer left `item` off in their own Plex account, when Cinema
/// holds no history for it (T4d resume fallback). Best effort and bounded
/// by [`RESUME_TIMEOUT`]: only under the viewer's own account, charged to
/// the server's viewer budget (spent: no fallback); any failure is simply
/// no watch, never a refusal, and nothing is recorded (not even a plex.tv
/// refusal on the link). A plex.tv lookup that timed out is not tried
/// again for the user for [`crate::plex_account::UNREACHABLE_TTL`], so a
/// slow plex.tv does not slow every detail. Writes nothing: the client
/// seeds its beats from `sequence` 0, so its first beat creates Cinema's
/// history.
pub(crate) async fn resume(
    state: &AppState,
    import: Uuid,
    item: &SourceId,
    user: i64,
) -> Option<RemoteWatch> {
    let marks = &state.sharing.plex_marks;
    if marks.lookup_timed_out(user) {
        return None;
    }
    let deadline = tokio::time::Instant::now() + RESUME_TIMEOUT;
    let stored = tokio::time::timeout_at(deadline, state.store.sharing_import(import))
        .await
        .ok()?
        .ok()??;
    if stored.summary.kind != ImportKind::Plex {
        return None;
    }
    let reader = tokio::time::timeout_at(
        deadline,
        PlexReader::open(&state.sharing.plex, &state.sharing.key, state, &stored),
    )
    .await
    .ok()?
    .ok()?;
    let account = match tokio::time::timeout_at(
        deadline,
        super::account::chosen_quietly(state, &reader, user),
    )
    .await
    {
        Ok(account) => account?,
        Err(_) => {
            marks.remember_lookup_timeout(user);
            return None;
        }
    };
    if !own(&account) {
        return None;
    }
    tokio::time::timeout_at(deadline, async {
        if !state
            .sharing
            .plex
            .admit_viewer(&reader.record().client_identifier)
            .await
        {
            return None;
        }
        let viewed = reader
            .viewed_as(&account.token, item.as_str())
            .await
            .ok()??;
        watch_of(&viewed)
    })
    .await
    .ok()
    .flatten()
}

/// The watch an item's own view state answers: a position only when Plex
/// holds one, never watched, sequence 0 (nothing Cinema wrote), and
/// `lastViewedAt` (seconds) in milliseconds.
pub(crate) fn watch_of(viewed: &plurx_plex::pms::Metadata) -> Option<RemoteWatch> {
    let position_ms = viewed.view_offset.filter(|o| (1..=MAX_SAFE).contains(o))?;
    Some(RemoteWatch {
        position_ms,
        duration_ms: viewed.duration.filter(|d| (1..=MAX_SAFE).contains(d)),
        watched: false,
        sequence: 0,
        updated_at_ms: viewed
            .last_viewed_at
            .and_then(|s| s.checked_mul(1000))
            .filter(|ms| (0..=MAX_SAFE).contains(ms))
            .unwrap_or(0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plex_resume_point_is_an_unwatched_sequence_zero_watch_in_milliseconds() {
        let viewed = plurx_plex::pms::Metadata {
            view_offset: Some(41_000),
            duration: Some(90_015),
            last_viewed_at: Some(1_796_400_000),
            ..Default::default()
        };
        let watch = watch_of(&viewed).expect("a position");
        assert_eq!(
            watch,
            RemoteWatch {
                position_ms: 41_000,
                duration_ms: Some(90_015),
                watched: false,
                sequence: 0,
                updated_at_ms: 1_796_400_000_000,
            }
        );
        // No position, a zero one or one past 2^53: no watch at all.
        for offset in [None, Some(0), Some(-5), Some(MAX_SAFE + 1)] {
            let viewed = plurx_plex::pms::Metadata {
                view_offset: offset,
                ..viewed.clone()
            };
            assert_eq!(watch_of(&viewed), None, "{offset:?}");
        }
        // A missing or absurd time is 0, never an overflow.
        let viewed = plurx_plex::pms::Metadata {
            last_viewed_at: Some(i64::MAX),
            duration: None,
            ..viewed
        };
        let watch = watch_of(&viewed).expect("a position");
        assert_eq!((watch.updated_at_ms, watch.duration_ms), (0, None));
    }

    /// `tests/sharing/protocol-cases.json` `item_watch`, which web, Swift
    /// and Kotlin read too: B's resume point from the synthetic Plex view
    /// state is exactly the `plex-own-resume` row, and without a time and a
    /// duration the `plex-own-resume-no-time` row; every row's next beat
    /// follows its sequence.
    #[test]
    fn sharing_protocol_fixture_item_watch_is_what_b_answers_from_a_plex_resume_point() {
        let fixture = crate::sharing_protocol_fixture::fixture();
        let rows =
            crate::sharing_protocol_fixture::rows(&fixture["item_watch"]["rows"], "item_watch");
        let path = format!(
            "{}/../plurx-plex/tests/fixtures/pms/t4d-metadata-movie-1-viewed-synthetic.json",
            env!("CARGO_MANIFEST_DIR")
        );
        let body: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).expect("fixture")).expect("json");
        let viewed: plurx_plex::pms::Metadata =
            serde_json::from_value(body["MediaContainer"]["Metadata"][0].clone())
                .expect("metadata");
        let answered = |viewed: &plurx_plex::pms::Metadata| {
            serde_json::to_value(watch_of(viewed).expect("a position")).expect("watch")
        };
        // The same view state when Plex answers no time and no duration.
        let untimed = plurx_plex::pms::Metadata {
            last_viewed_at: None,
            duration: None,
            ..viewed.clone()
        };
        let mut b_rows = Vec::new();
        for row in rows {
            assert_eq!(
                row["first_beat_sequence"].as_i64(),
                row["watch"]["sequence"].as_i64().map(|s| s + 1),
                "{}",
                row["id"]
            );
            if crate::sharing_protocol_fixture::b_layer(row) {
                let id = row["id"].as_str().expect("id");
                let expected = match id {
                    "plex-own-resume" => answered(&viewed),
                    "plex-own-resume-no-time" => answered(&untimed),
                    other => panic!("no B source for {other}"),
                };
                assert_eq!(row["watch"], expected, "{id}");
                b_rows.push(id);
            }
        }
        assert_eq!(b_rows, ["plex-own-resume", "plex-own-resume-no-time"]);
    }
}
