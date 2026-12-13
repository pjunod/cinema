//! Telemetry for the progressive remux — the `/stream.mp4` path.
//!
//! Every other way plurx delivers video is a session with a status endpoint,
//! so the player can ask how the server side is doing. The progressive remux
//! was the exception: `video.src = url`, one ffmpeg on the end of one HTTP
//! response, and nothing to ask. That is Chrome's whole remux path, which made
//! the stats overlay's Server section disappear on the browser most people use
//! — on precisely the high-bitrate files where "is the encoder keeping up" is
//! the question.
//!
//! This is deliberately not the HLS session manager. That machinery exists to
//! manage a *segment directory*: publishing, retention, an ahead-window, a
//! process to suspend when the client is far enough ahead. A progressive
//! stream has none of those — it has one pipe, paced by TCP backpressure, and
//! two numbers worth reporting (how fast ffmpeg is producing, how fast bytes
//! are leaving). Modelling it as a session would have meant a session kind
//! where most of the fields are `None`.
//!
//! The id is the client's, not a capability: the player already has a stable
//! playback id, and passes it on the stream URL. Lookups are scoped to the
//! owning user so the id being guessable buys nothing — the worst a guess
//! gets you is your own stream's byte count.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::meter::Meter;
use crate::transcode::Progress;

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Above this many live streams for one user, the oldest registration is
/// dropped rather than accumulating. Reaching it means something is leaking
/// registrations, since a browser holds one stream per open player.
const MAX_PER_USER: usize = 8;
const MARKER_AMBIGUITY_TTL: Duration = Duration::from_secs(60);
const MAX_MARKER_AMBIGUITIES: usize = 256;

#[derive(Debug, Default)]
struct RecentMarkerAmbiguities {
    entries: HashMap<(i64, i64), Instant>,
    /// When the exact ledger is saturated, every sessionless beacon is
    /// ambiguous until the newest unrepresented retirement could no longer
    /// arrive. Bounded memory must fail closed, not evict live provenance.
    overflow_ambiguous_until: Option<Instant>,
}

/// One in-flight progressive remux.
#[derive(Debug)]
pub struct Stream {
    pub user_id: i64,
    /// Who to name on the activity page. Carried rather than looked up at read
    /// time because the id is all this registry otherwise holds, and turning a
    /// number into a name would put a store read on a page that re-polls every
    /// couple of seconds.
    pub user_name: String,
    /// [`crate::delivery::client_label`] of the request that opened it.
    pub client: Option<&'static str>,
    /// The player's latest progress beat for this item, if any.
    position: Mutex<Option<crate::delivery::ReportedPosition>>,
    pub file_id: i64,
    /// Carried from the already-loaded file at stream start so a frequent
    /// activity poll never needs a file lookup merely to discover its parent.
    pub item_id: i64,
    /// The pace this remux was started at, in multiples of realtime (`0` =
    /// unpaced). Without it a reader cannot tell a server sitting at its speed
    /// limit from one that is barely coping: both report the same number.
    pub readrate: f64,
    /// ffmpeg's `-progress` telemetry: encode speed and produced content.
    pub progress: Arc<Progress>,
    /// What this remux sends, set once its plan is known; see
    /// [`plurx_core::playback::sent_stream`].
    sent_stream: std::sync::OnceLock<plurx_core::playback::sent_stream::SentStream>,
    /// Bytes actually written to the HTTP response.
    pub delivery: Meter,
    /// Unix seconds, for the same "started at" the HLS sessions report.
    started_unix: i64,
    /// Registration order, so the per-user cap can evict the oldest.
    seq: i64,
    /// Cancelled by an administrator's Activity Stop. The remux's process
    /// owner ends the child and the response body on it.
    pub(crate) stop: tokio_util::sync::CancellationToken,
}

/// What the player asks for while its stats overlay is open.
#[derive(Debug, Serialize)]
pub struct StreamInfo {
    pub file_id: i64,
    pub started_unix: i64,
    /// Cumulative encode rate as a multiple of realtime, as ffmpeg reports it.
    pub speed: Option<f64>,
    /// Rate over the last few seconds — the one that says whether the server
    /// is keeping up *now*.
    pub recent_speed: Option<f64>,
    /// Content produced so far, ms from this stream's start offset.
    pub out_time_ms: Option<i64>,
    pub delivered_bytes: i64,
    /// Recent delivery rate in bits per second, or `None` before a window has
    /// closed. Bits because that is the unit a viewer's link is sold in and
    /// the unit the overlay already prints bitrates in.
    pub delivered_bps: Option<i64>,
    /// Age of that rate in ms — see `SessionInfo::delivered_idle_ms`.
    pub delivered_idle_ms: i64,
    /// The configured pace, so a client can say "at its limit" rather than
    /// implying the machine is the constraint.
    pub readrate: f64,
    /// What this remux sends, keyed to its `stream=` id. Absent until the
    /// remux's plan is recorded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sent_stream: Option<plurx_core::playback::sent_stream::SentStream>,
}

impl Stream {
    /// Record this remux's plan. The first record stands: one registration
    /// is one remux, and its plan does not change while it runs.
    pub(crate) fn describe(&self, sent: plurx_core::playback::sent_stream::SentStream) {
        let _ = self.sent_stream.set(sent);
    }

    fn info(&self) -> StreamInfo {
        StreamInfo {
            file_id: self.file_id,
            started_unix: self.started_unix,
            speed: self.progress.speed(),
            recent_speed: self.progress.recent_speed(),
            out_time_ms: self.progress.out_time_ms(),
            delivered_bytes: self.delivery.total_bytes(),
            delivered_bps: self.delivery.recent_bps().map(|b| b * 8),
            delivered_idle_ms: self.delivery.idle_for_ms(),
            readrate: self.readrate,
            sent_stream: self.sent_stream.get().cloned(),
        }
    }
}

/// The live registry. Entries are removed by [`StreamGuard`] when the response
/// body is dropped, which is the same moment `kill_on_drop` takes the ffmpeg
/// down — so an entry outliving its stream would have to outlive the process
/// producing it.
#[derive(Debug, Default)]
pub struct Streams {
    live: Mutex<HashMap<String, Arc<Stream>>>,
    recent_marker_ambiguities: Mutex<RecentMarkerAmbiguities>,
    seq: AtomicI64,
    stopped: crate::delivery::StopTombstones,
}

/// Stop-id prefix for progressive remuxes (`remux-<sha256>`).
pub const REMUX_STOP_PREFIX: &str = "remux";

fn stop_id(user_id: i64, id: &str) -> String {
    crate::delivery::one_way_stop_id(REMUX_STOP_PREFIX, user_id, id)
}

impl Streams {
    pub fn new() -> Arc<Streams> {
        Arc::new(Streams::default())
    }

    /// Register a stream under a client-chosen id, replacing any previous
    /// registration for that id. Returns the shared handle to feed, plus a
    /// guard that deregisters on drop.
    pub fn register(
        self: &Arc<Self>,
        id: &str,
        user_id: i64,
        (user_name, client): (&str, Option<&'static str>),
        file_id: i64,
        item_id: i64,
        readrate: f64,
    ) -> (Arc<Stream>, StreamGuard) {
        let stream = Arc::new(Stream {
            user_id,
            user_name: user_name.to_owned(),
            client,
            position: Mutex::new(None),
            file_id,
            item_id,
            readrate,
            progress: Arc::new(Progress::new()),
            sent_stream: std::sync::OnceLock::new(),
            // A progressive stream copies the video; it is the remux path.
            delivery: Meter::for_method("remux"),
            started_unix: now_unix(),
            seq: self.seq.fetch_add(1, Relaxed),
            stop: tokio_util::sync::CancellationToken::new(),
        });
        {
            let mut live = self.live.lock().expect("streams mutex");
            live.insert(id.to_owned(), Arc::clone(&stream));
            // A seek re-opens the stream under the same id, so the common case
            // is a replacement, not growth. The cap is for the case where
            // something stops dropping guards.
            let mine: Vec<(String, i64)> = live
                .iter()
                .filter(|(_, s)| s.user_id == user_id)
                .map(|(k, s)| (k.clone(), s.seq))
                .collect();
            if mine.len() > MAX_PER_USER {
                let mut mine = mine;
                mine.sort_by_key(|(_, seq)| *seq);
                for (key, _) in mine.iter().take(mine.len() - MAX_PER_USER) {
                    if let Some(removed) = live.remove(key) {
                        self.remember_marker_ambiguity(removed.user_id, removed.file_id);
                    }
                    tracing::warn!(stream = %key, user = user_id, "evicted a progressive stream registration over the cap");
                }
            }
        }
        let guard = StreamGuard {
            streams: Arc::clone(self),
            id: id.to_owned(),
            seq: stream.seq,
            stop: stream.stop.clone(),
        };
        (stream, guard)
    }

    /// Whether `id` may start a remux for this user. `false` for
    /// [`crate::delivery::STOP_TOMBSTONE_TTL`] after an administrator stopped
    /// that stream: a seek or retry re-opens under the same id and must not
    /// quietly resume what an operator ended. A fresh play has a fresh id.
    pub fn admits(&self, id: &str, user_id: i64) -> bool {
        !self.stopped.stopped(&stop_id(user_id, id))
    }

    /// An administrator's Activity Stop for the remux `stop_id` names: its
    /// process owner kills ffmpeg and ends the response body, which then
    /// deregisters it exactly as a closed connection would.
    pub fn stop(&self, stop_id_wanted: &str) -> bool {
        if !crate::delivery::valid_stop_id(REMUX_STOP_PREFIX, stop_id_wanted) {
            return false;
        }
        let Ok(live) = self.live.lock() else {
            return false;
        };
        let Some(stream) = live
            .iter()
            .find(|(id, stream)| stop_id(stream.user_id, id) == stop_id_wanted)
            .map(|(_, stream)| Arc::clone(stream))
        else {
            return false;
        };
        drop(live);
        self.stopped.remember(stop_id_wanted);
        stream.stop.cancel();
        true
    }

    /// A progress beat from this viewer for this item: every remux of it is
    /// at `position_ms` now. The beat carries the absolute film position (the
    /// player adds its stream's start offset), which is what the page shows.
    pub fn note_position(&self, user_id: i64, item_id: i64, position_ms: i64) {
        let Ok(live) = self.live.lock() else {
            return;
        };
        let at = Instant::now();
        for stream in live
            .values()
            .filter(|stream| stream.user_id == user_id && stream.item_id == item_id)
        {
            if let Ok(mut position) = stream.position.lock() {
                *position = Some(crate::delivery::ReportedPosition { position_ms, at });
            }
        }
    }

    /// Status for `id`, but only for the user who owns it.
    pub fn status(&self, id: &str, user_id: i64) -> Option<StreamInfo> {
        let live = self.live.lock().expect("streams mutex");
        live.get(id)
            .filter(|s| s.user_id == user_id)
            .map(|s| s.info())
    }

    /// Exact O(1) count for restart drain evidence. The response-body guard
    /// owns registration, so zero means no progressive remux remains alive.
    pub fn active_count(&self) -> usize {
        self.live.lock().map_or(usize::MAX, |live| live.len())
    }

    /// Whether a progressive remux could own a sessionless playback beacon.
    /// Marker telemetry uses this as an ambiguity guard before assigning an
    /// old client's event to a VOD session with the same user and file.
    pub fn contains_delivery(&self, user_id: i64, file_id: i64) -> bool {
        let Ok(live) = self.live.lock() else {
            return true;
        };
        if live
            .values()
            .any(|stream| stream.user_id == user_id && stream.file_id == file_id)
        {
            return true;
        }
        let Ok(mut recent) = self.recent_marker_ambiguities.lock() else {
            return true;
        };
        let now = Instant::now();
        recent.entries.retain(|_, deadline| *deadline > now);
        if recent
            .overflow_ambiguous_until
            .is_some_and(|deadline| deadline <= now)
        {
            recent.overflow_ambiguous_until = None;
        }
        recent.overflow_ambiguous_until.is_some()
            || recent.entries.contains_key(&(user_id, file_id))
    }

    fn remember_marker_ambiguity(&self, user_id: i64, file_id: i64) {
        let Ok(mut recent) = self.recent_marker_ambiguities.lock() else {
            return;
        };
        let now = Instant::now();
        let deadline = now + MARKER_AMBIGUITY_TTL;
        recent.entries.retain(|_, deadline| *deadline > now);
        if recent
            .overflow_ambiguous_until
            .is_some_and(|deadline| deadline <= now)
        {
            recent.overflow_ambiguous_until = None;
        }
        if let Some(existing) = recent.entries.get_mut(&(user_id, file_id)) {
            *existing = deadline;
        } else if recent.entries.len() < MAX_MARKER_AMBIGUITIES {
            recent.entries.insert((user_id, file_id), deadline);
        } else {
            recent.overflow_ambiguous_until = Some(
                recent
                    .overflow_ambiguous_until
                    .map_or(deadline, |existing| existing.max(deadline)),
            );
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn expire_marker_ambiguities(&self) {
        if let Ok(mut recent) = self.recent_marker_ambiguities.lock() {
            recent.entries.clear();
            recent.overflow_ambiguous_until = None;
        }
    }

    /// Remove `id`, but only if it is still the registration `seq` made.
    ///
    /// A seek re-registers under the same id and the superseded guard is
    /// dropped *after* the replacement is in place — without this check it
    /// would delete its successor on the way out, and the overlay would go
    /// blank every time somebody scrubbed.
    fn remove_if_current(&self, id: &str, seq: i64) {
        let mut live = self.live.lock().expect("streams mutex");
        if live.get(id).is_some_and(|s| s.seq == seq) {
            if let Some(removed) = live.remove(id) {
                self.remember_marker_ambiguity(removed.user_id, removed.file_id);
            }
        }
    }

    /// Every live remux, for the activity page.
    ///
    /// This registry always knew who was streaming; nothing had ever asked it
    /// to say so — `status` answers about one id, to its owner, and there was
    /// no way to enumerate. Listing is a plain read of the same map, so an
    /// entry appears and disappears exactly with its `StreamGuard`: there is
    /// no second lifetime here to fall out of step with the first.
    ///
    /// Ordered newest first so a page that re-polls does not reshuffle.
    pub fn list(&self) -> Vec<StreamListing> {
        self.list_bounded(usize::MAX)
    }

    /// A diagnostics-safe prefix that does not clone or inspect an unbounded
    /// registry before the caller applies its response cap.
    pub fn list_bounded(&self, limit: usize) -> Vec<StreamListing> {
        let live = self.live.lock().expect("streams mutex");
        let selected = crate::delivery::newest_ids_bounded(
            live.iter()
                .map(|(id, stream)| (id.as_str(), stream.started_unix)),
            limit,
        );
        let mut out: Vec<StreamListing> = selected
            .into_iter()
            .filter_map(|id| live.get(&id).map(|stream| (id, stream)))
            .map(|(id, s)| {
                let fresh = s
                    .position
                    .lock()
                    .ok()
                    .and_then(|position| *position)
                    .and_then(|position| position.fresh(Instant::now()));
                (id, s, fresh)
            })
            .map(|(id, s, fresh)| StreamListing {
                stop_id: stop_id(s.user_id, &id),
                id: id.clone(),
                user_name: s.user_name.clone(),
                client: s.client,
                position_ms: fresh.map(|(position, _)| position),
                position_age_ms: fresh.map(|(_, age)| age),
                file_id: s.file_id,
                item_id: s.item_id,
                started_unix: s.started_unix,
                delivered_bytes: s.delivery.total_bytes(),
                delivered_bps: s.delivery.recent_bps().map(|b| b * 8),
                delivered_idle_ms: s.delivery.idle_for_ms(),
            })
            .collect();
        out.sort_by(|a, b| b.started_unix.cmp(&a.started_unix).then(a.id.cmp(&b.id)));
        out
    }
}

/// One live remux as the activity page sees it — who, what, since when.
/// Deliberately not [`StreamInfo`]: that is the player's own health overlay
/// for its own stream, and encoder speeds belong to the viewer of that stream
/// rather than to a list of who is watching.
#[derive(Debug, Clone)]
pub struct StreamListing {
    pub id: String,
    /// One-way Activity stop handle (`remux-<sha256>`); never the stream id.
    pub stop_id: String,
    pub user_name: String,
    pub client: Option<&'static str>,
    /// Last progress beat within [`crate::delivery::POSITION_FRESHNESS`].
    pub position_ms: Option<i64>,
    pub position_age_ms: Option<i64>,
    pub file_id: i64,
    pub item_id: i64,
    pub started_unix: i64,
    pub delivered_bytes: i64,
    pub delivered_bps: Option<i64>,
    pub delivered_idle_ms: i64,
}

/// Deregisters its stream when dropped. Held by the response body, so it
/// outlives the request handler and dies with the connection.
#[derive(Clone)]
pub struct StreamGuard {
    streams: Arc<Streams>,
    id: String,
    seq: i64,
    /// The registered stream's admin stop: whoever owns the process behind
    /// this registration ends it when an admin stops the stream.
    stop: tokio_util::sync::CancellationToken,
}

impl StreamGuard {
    /// The admin stop of the stream this guard registered.
    pub fn stop(&self) -> &tokio_util::sync::CancellationToken {
        &self.stop
    }
}

impl Drop for StreamGuard {
    fn drop(&mut self) {
        self.streams.remove_if_current(&self.id, self.seq);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stream_is_visible_to_its_owner_and_gone_when_dropped() {
        let streams = Streams::new();
        let (stream, guard) = streams.register("pb-1", 7, ("paul", None), 42, 5, 4.0);
        assert_eq!(
            stream.delivery.method(),
            "remux",
            "a progressive stream's bytes are remux bytes"
        );
        stream.delivery.note(2_000_000);

        let info = streams.status("pb-1", 7).expect("owner sees it");
        assert_eq!(info.file_id, 42);
        assert_eq!(info.delivered_bytes, 2_000_000);

        // The id is the client's own playback id, so it is guessable. Scoping
        // by user is what makes that not matter.
        assert!(
            streams.status("pb-1", 8).is_none(),
            "another user cannot read it"
        );

        drop(guard);
        assert!(streams.status("pb-1", 7).is_none(), "deregistered on drop");
        assert_eq!(streams.list().len(), 0);
    }

    #[test]
    fn re_opening_the_same_id_replaces_rather_than_accumulates() {
        // A seek tears the stream down and opens another under the same
        // playback id. Two entries would mean the overlay could read the dead
        // one's frozen numbers.
        let streams = Streams::new();
        let (first, g1) = streams.register("pb-1", 7, ("paul", None), 42, 5, 4.0);
        first.delivery.note(999);
        let (_second, _g2) = streams.register("pb-1", 7, ("paul", None), 42, 5, 4.0);
        assert_eq!(streams.list().len(), 1);
        assert_eq!(
            streams.status("pb-1", 7).expect("live").delivered_bytes,
            0,
            "the new stream's counters, not the old one's"
        );
        drop(g1); // the superseded guard must not take the live entry with it
        assert_eq!(streams.list().len(), 1);
        assert!(
            streams.status("pb-1", 7).is_some(),
            "the replacement survives"
        );
        drop(_g2);
        assert_eq!(streams.list().len(), 0);
    }

    #[test]
    fn one_user_cannot_grow_the_registry_without_bound() {
        let streams = Streams::new();
        let mut guards = Vec::new();
        for n in 0..(MAX_PER_USER + 4) {
            let (_s, g) = streams.register(&format!("pb-{n}"), 7, ("paul", None), 42, 5, 4.0);
            guards.push(g);
        }
        assert_eq!(streams.list().len(), MAX_PER_USER);
        assert!(streams.status("pb-0", 7).is_none(), "oldest evicted first");
        assert!(streams.status("pb-11", 7).is_some(), "newest kept");
    }

    #[test]
    fn bounded_listing_keeps_the_actual_newest_entries_past_the_wire_limit() {
        let streams = Streams::new();
        let mut guards = Vec::new();
        for n in 0..600_i64 {
            let id = format!("pb-{n:04}");
            let (stream, guard) = streams.register(&id, n, ("viewer", None), n, n, 4.0);
            drop(stream);
            let mut live = streams.live.lock().expect("streams mutex");
            Arc::get_mut(live.get_mut(&id).expect("registered stream"))
                .expect("registry owns the only stream Arc")
                .started_unix = n;
            drop(live);
            guards.push(guard);
        }

        let listed = streams.list_bounded(512);
        assert_eq!(listed.len(), 512);
        assert_eq!(listed.first().expect("newest").file_id, 599);
        assert_eq!(listed.last().expect("oldest retained").file_id, 88);
        assert!(listed.iter().all(|stream| stream.file_id >= 88));
    }

    #[test]
    fn progressive_marker_prewarm_ambiguity_saturation_fails_closed() {
        let streams = Streams::new();
        let deadline = Instant::now() + MARKER_AMBIGUITY_TTL;
        {
            let mut recent = streams
                .recent_marker_ambiguities
                .lock()
                .expect("recent marker ambiguities");
            recent
                .entries
                .extend((0..MAX_MARKER_AMBIGUITIES as i64).map(|id| ((id, id), deadline)));
        }

        streams.remember_marker_ambiguity(i64::MAX, i64::MAX);

        let recent = streams
            .recent_marker_ambiguities
            .lock()
            .expect("recent marker ambiguities");
        assert_eq!(recent.entries.len(), MAX_MARKER_AMBIGUITIES);
        assert!(recent.overflow_ambiguous_until.is_some());
        drop(recent);
        assert!(
            streams.contains_delivery(-1, -1),
            "an unrepresented retirement makes every placeholder ambiguous"
        );
    }

    #[test]
    fn an_admin_stop_cancels_the_remux_and_refuses_its_reopen() {
        let streams = Streams::new();
        let (stream, guard) = streams.register("player-1", 7, ("paul", None), 42, 5, 1.0);
        let listing = streams.list();
        let stop_id = listing[0].stop_id.clone();
        assert!(crate::delivery::valid_stop_id(REMUX_STOP_PREFIX, &stop_id));
        assert!(!stop_id.contains("player-1"), "the stop handle is one-way");
        assert!(!streams.stop("remux-0"));
        assert!(streams.stop(&stop_id));
        assert!(stream.stop.is_cancelled(), "the process owner ends on it");
        assert!(!streams.admits("player-1", 7), "a seek cannot reopen it");
        assert!(streams.admits("player-1", 8), "another user's id is theirs");
        assert!(streams.admits("player-2", 7), "a fresh play is unaffected");
        drop(guard);
        assert!(streams.list().is_empty());
        assert!(!streams.stop(&stop_id));
    }
}
