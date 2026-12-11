//! Who is watching what, right now, by which route.
//!
//! Three of the four ways plurx delivers video already keep a record of
//! themselves, and the activity page simply never asked two of them:
//! an HLS transcode and an HLS copy-remux are both real sessions in
//! [`crate::transcode::TranscodeManager`], and a progressive `/stream.mp4`
//! remux is a [`crate::progressive::Stream`]. Each of those has an exact
//! lifetime — a session reap, a `StreamGuard` drop — and this module does not
//! try to improve on it. Listing them is a read, not a registry.
//!
//! Direct play is the one with nothing at all: `serve_file_range` opens a
//! file, writes bytes and forgets. So [`DirectPlays`] holds exactly the
//! deliveries that have no machinery of their own — which today is exactly
//! that one, hence the name — and the seam that fills it
//! ([`crate::playstart::note_playback_started`]) is told the
//! method of every delivery — including the three it deliberately does not
//! record — so that the choice is visible at each call site instead of being
//! implied by which handler you happen to be reading.
//!
//! **A request is not a session.** Direct play is a storm of ranged 206s: a
//! browser that seeks three times issues dozens of short requests against one
//! file, and one-entry-per-request would put a dozen phantom viewers on the
//! activity page for one person on one sofa. Entries are therefore keyed by
//! the *player*, not the request — the client's own playback id where it sends
//! one, and otherwise the file, which is stable across the whole storm — and
//! they are kept alive by a heartbeat rather than closed by an event, because
//! there is no event: a viewer who closes the tab mid-film sends nothing at
//! all.
//!
//! **The lock is a `std::sync::Mutex`, and it has to be.** The neighbouring
//! registries disagree on purpose: `TranscodeManager.sessions` is a
//! `tokio::sync::Mutex` (its holders await across the critical section),
//! while `progressive::Streams` is a `std::sync::Mutex` because a `Drop` impl
//! deregisters and a `Drop` cannot await. Unifying the three into one map
//! would have forced one of those two answers onto the other, and forcing the
//! async one would have made `StreamGuard::drop` impossible to write. The
//! unification is therefore at the *read* — `activity_detail` is async, joins
//! all three sources, and each keeps the lock discipline its own lifetime
//! needs.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

/// How often a player reports its position (`POST /items/{id}/progress`),
/// taken from the slowest client that ships: Android beats every 10s
/// (`PlayerScreen.kt`, `delay(10_000)`) and Apple every 10s of advanced
/// position (`PlayerController.swift`, `currentMs - lastReportedMs >= 10_000`).
/// The web player is twice as chatty at 5s (`index.html`, the 5000ms player
/// timer). The slowest one is the one an idle rule has to survive.
pub const BEACON_INTERVAL: Duration = Duration::from_secs(10);

/// How many consecutive silent beats mean the player is gone rather than
/// stuttering. One missed beacon is a GC pause, a Wi-Fi roam or a request that
/// lost a race; three in a row is nobody there. Fewer than two would evict
/// live viewers on a single hiccup, which reads to an admin as playback that
/// keeps dropping out.
pub const MISSED_BEACONS: u32 = 3;

/// Idle timeout for a delivery with no session of its own: 30s, derived from
/// the beacon cadence above rather than picked.
pub const IDLE_TIMEOUT: Duration = idle_timeout(BEACON_INTERVAL, MISSED_BEACONS);

/// Above this many live direct plays for one user the oldest is dropped.
/// A person has one player per device; reaching this means a client is
/// rotating playback ids, and an unbounded map is how that becomes a leak.
const MAX_PER_USER: usize = 8;

/// How long an administrator's Stop keeps refusing the same player. A
/// stopped player's own retry logic (a browser re-issuing its range request,
/// a remux re-opened on the same stream id) must not quietly resume what an
/// operator just ended; a fresh play mints a fresh playback id and is
/// unaffected. Only players with a playback id are remembered: a `file:{id}`
/// key is shared by every later play of that file, so it gets no tombstone
/// (see [`DirectPlays::stop`]). Ten minutes outlasts every client retry
/// ladder that ships.
pub(crate) const STOP_TOMBSTONE_TTL: Duration = Duration::from_secs(10 * 60);
/// Bound on remembered stops. Each is one admin click, so reaching this means
/// something is clicking in a loop; the oldest is forgotten first.
const MAX_STOP_TOMBSTONES: usize = 256;

/// How long a progress beat's position stays worth showing. Players beat
/// every 5-10 s ([`BEACON_INTERVAL`]); a position older than this is a
/// paused or vanished player's last word, not where it is now.
pub const POSITION_FRESHNESS: Duration = Duration::from_secs(60);

/// The last position a player reported, and when it arrived.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ReportedPosition {
    pub position_ms: i64,
    pub at: Instant,
}

impl ReportedPosition {
    /// `(position_ms, age_ms)` while the report is fresh, else `None`.
    pub(crate) fn fresh(self, now: Instant) -> Option<(i64, i64)> {
        let age = now.saturating_duration_since(self.at);
        (age <= POSITION_FRESHNESS).then(|| {
            (
                self.position_ms,
                i64::try_from(age.as_millis()).unwrap_or(i64::MAX),
            )
        })
    }
}

/// A short, human label for the client that made a media request, from a
/// closed vocabulary: "Apple TV", "iPhone", "iPad", "Mac", "Android TV",
/// "Android", "Web", or `None` when the request does not say.
///
/// Closed on purpose. The `User-Agent` is caller text and can carry anything,
/// so only these fixed words ever reach the Activity page; the header itself
/// is never echoed. Native players are recognised by their media stacks
/// (`AppleCoreMedia`, ExoPlayer/Media3) and by the device they name.
pub fn client_label(headers: &axum::http::HeaderMap) -> Option<&'static str> {
    let agent = headers.get(axum::http::header::USER_AGENT)?.to_str().ok()?;
    client_label_for(agent)
}

/// The vocabulary [`client_label`] answers from, for checking a peer's label.
pub(crate) fn known_client_label(label: &str) -> Option<&'static str> {
    [
        "Apple TV",
        "iPhone",
        "iPad",
        "Mac",
        "Android TV",
        "Android",
        "Web",
    ]
    .into_iter()
    .find(|known| *known == label)
}

pub(crate) fn deserialize_known_client_label<'de, D>(
    deserializer: D,
) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let value: Option<String> = serde::Deserialize::deserialize(deserializer)?;
    Ok(value.and_then(|label| known_client_label(&label).map(str::to_owned)))
}

pub(crate) fn client_label_for(agent: &str) -> Option<&'static str> {
    let has = |needle: &str| agent.contains(needle);
    if has("AppleTV") || has("Apple TV") || has("tvOS") {
        return Some("Apple TV");
    }
    if has("iPad") {
        return Some("iPad");
    }
    if has("iPhone") || has("iPod") {
        return Some("iPhone");
    }
    if has("Android") || has("ExoPlayer") || has("Media3") || has("Dalvik") {
        let tv = has("Android TV")
            || has("AndroidTV")
            || has("AFT")
            || has("BRAVIA")
            || has("SHIELD")
            || has("GoogleTV")
            || has("Chromecast");
        return Some(if tv { "Android TV" } else { "Android" });
    }
    if has("Macintosh") || has("Mac OS X") || has("macOS") {
        return Some(if has("Mozilla/") && !has("AppleCoreMedia") {
            "Web"
        } else {
            "Mac"
        });
    }
    if has("Mozilla/") {
        return Some("Web");
    }
    None
}

/// Stop-id prefix for direct plays; progressive remuxes use `remux`.
pub(crate) const DIRECT_STOP_PREFIX: &str = "direct";

/// The Activity page's stop handle for a delivery with no session: a one-way
/// digest of the registry identity, never the playback id itself (a Jellyfin
/// play id behind it is a capability). `prefix` names the registry so one
/// `kind: "direct"` stop can find the row in either.
pub(crate) fn one_way_stop_id(prefix: &str, user_id: i64, id: &str) -> String {
    let mut digest = Sha256::new();
    digest.update(prefix.as_bytes());
    digest.update([0]);
    digest.update(user_id.to_le_bytes());
    digest.update([0]);
    digest.update(id.as_bytes());
    format!("{prefix}-{}", hex::encode(digest.finalize()))
}

/// Whether `id` has the exact shape [`one_way_stop_id`] produces for
/// `prefix`: a peer row or a request body naming anything else is refused.
pub(crate) fn valid_stop_id(prefix: &str, id: &str) -> bool {
    id.strip_prefix(prefix)
        .and_then(|rest| rest.strip_prefix('-'))
        .is_some_and(|digest| {
            digest.len() == 64
                && digest
                    .bytes()
                    .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
        })
}

/// Stops an administrator made, by stop id, until [`STOP_TOMBSTONE_TTL`].
#[derive(Debug, Default)]
pub(crate) struct StopTombstones {
    entries: Mutex<HashMap<String, Instant>>,
}

impl StopTombstones {
    pub(crate) fn remember(&self, stop_id: &str) {
        let Ok(mut entries) = self.entries.lock() else {
            return;
        };
        let now = Instant::now();
        entries.retain(|_, expires| *expires > now);
        if entries.len() >= MAX_STOP_TOMBSTONES && !entries.contains_key(stop_id) {
            if let Some(oldest) = entries
                .iter()
                .min_by_key(|(_, expires)| **expires)
                .map(|(id, _)| id.clone())
            {
                entries.remove(&oldest);
            }
        }
        entries.insert(stop_id.to_owned(), now + STOP_TOMBSTONE_TTL);
    }

    /// A poisoned lock admits: a stop that cannot be read back must not
    /// refuse every viewer on the server.
    pub(crate) fn stopped(&self, stop_id: &str) -> bool {
        let Ok(entries) = self.entries.lock() else {
            return false;
        };
        entries
            .get(stop_id)
            .is_some_and(|expires| *expires > Instant::now())
    }
}

/// The timeout a beacon cadence implies. A `const fn` so the number above is
/// a derivation anyone can check, not a constant somebody once chose.
pub const fn idle_timeout(beacon: Duration, missed: u32) -> Duration {
    let ms = beacon.as_secs() * 1_000 + beacon.subsec_millis() as u64;
    Duration::from_millis(ms * missed as u64)
}

/// Is a delivery last heard from `idle` ago still on somebody's screen?
///
/// The one rule, in one place, used by both the read and the prune that rides
/// along with it. Two copies of it would eventually disagree, and the two
/// failure shapes are opposite: a reader stricter than the pruner hides live
/// viewers, a pruner stricter than the reader deletes rows mid-page.
pub fn is_live(idle: Duration, timeout: Duration) -> bool {
    idle < timeout
}

/// How a file is reaching a viewer. The activity array labels every entry with
/// one of these; the strings are the wire contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    /// The file itself, ranged, byte for byte.
    Direct,
    /// `/stream.mp4` — one ffmpeg repackaging into fragmented MP4 on one pipe.
    Remux,
    /// An HLS session that copies the video and only repackages it.
    HlsCopy,
    /// An HLS session that is re-encoding the picture.
    Transcode,
}

impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Method::Direct => "direct",
            Method::Remux => "remux",
            Method::HlsCopy => "hls-copy",
            Method::Transcode => "transcode",
        }
    }

    /// The playback-metrics vocabulary for this method: `hls-copy` is a
    /// remux delivered as HLS, so the two share `remux`.
    pub fn metric_label(self) -> &'static str {
        match self {
            Method::Direct => "direct_play",
            Method::Remux | Method::HlsCopy => "remux",
            Method::Transcode => "transcode",
        }
    }

    /// True when nothing else in the process is keeping this delivery's
    /// lifetime, so [`DirectPlays`] has to. Written as a match rather than
    /// `== Direct` so a fifth delivery method cannot be added without
    /// answering the question.
    pub fn needs_registry(self) -> bool {
        match self {
            Method::Direct => true,
            Method::Remux | Method::HlsCopy | Method::Transcode => false,
        }
    }
}

/// One player, not one request — see the module doc on the 206 storm.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Key {
    user_id: i64,
    /// The client's playback id when it sent one, else `file:{id}`.
    id: String,
}

/// Select the newest stable ids while retaining only `limit` cloned keys.
/// The root of this heap is the worst retained candidate: the oldest start,
/// then the lexicographically largest id. This makes replacement O(log limit)
/// and keeps diagnostics from allocating in proportion to a damaged registry.
pub(crate) fn newest_ids_bounded<'a>(
    entries: impl Iterator<Item = (&'a str, i64)>,
    limit: usize,
) -> Vec<String> {
    if limit == 0 {
        return Vec::new();
    }
    let mut selected = BinaryHeap::new();
    for (id, started_unix) in entries {
        let candidate = (Reverse(started_unix), id);
        if selected.len() < limit {
            selected.push((candidate.0, candidate.1.to_owned()));
        } else if selected
            .peek()
            .is_some_and(|worst| candidate < (worst.0, worst.1.as_str()))
        {
            selected.pop();
            selected.push((candidate.0, candidate.1.to_owned()));
        }
    }
    let mut ids = selected.into_iter().map(|(_, id)| id).collect::<Vec<_>>();
    ids.sort();
    ids
}

impl Key {
    /// A client that sends its playback id gets one entry per player, so two
    /// tabs on one account are two viewers. One that does not — an old build,
    /// an AirPlay target, `curl` — falls back to the file, which is still
    /// stable across the range storm and merely merges two simultaneous plays
    /// of the same file by the same person. Undercounting is the safe error
    /// here; the phantom-viewer direction is the one that makes the page a lie.
    pub fn new(user_id: i64, file_id: i64, playback_id: Option<&str>) -> Key {
        let id = match playback_id.map(str::trim).filter(|s| !s.is_empty()) {
            Some(pb) => pb.to_owned(),
            None => format!("file:{file_id}"),
        };
        Key { user_id, id }
    }

    /// Whether the client named this player, rather than the key falling
    /// back to `file:{id}`.
    fn has_playback_id(&self) -> bool {
        !self.id.starts_with("file:")
    }

    /// The one-way Activity stop handle for this player.
    pub fn stop_id(&self) -> String {
        one_way_stop_id(DIRECT_STOP_PREFIX, self.user_id, &self.id)
    }
}

#[derive(Debug)]
struct Entry {
    user_name: String,
    /// The first request's [`client_label`]; a player is one device however
    /// many requests it makes.
    client: Option<&'static str>,
    /// The latest progress beat for this player, if any has arrived.
    position: Option<ReportedPosition>,
    file_id: i64,
    item_id: i64,
    started_unix: i64,
    last_seen: Instant,
    /// Registration order, so the per-user cap can evict the oldest.
    seq: u64,
}

/// One live delivery that has no session of its own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Live {
    pub registry_id: String,
    /// One-way stop handle for Activity (`direct-<sha256>`).
    pub stop_id: String,
    pub user_name: String,
    pub client: Option<&'static str>,
    pub file_id: i64,
    pub item_id: i64,
    pub started_unix: i64,
    pub idle_seconds: u64,
    /// The player's last reported position and that report's age, present
    /// only within [`POSITION_FRESHNESS`].
    pub position_ms: Option<i64>,
    pub position_age_ms: Option<i64>,
}

/// The registry. See the module doc for why the lock is synchronous.
#[derive(Debug, Default)]
pub struct DirectPlays {
    live: Mutex<HashMap<Key, Entry>>,
    seq: std::sync::atomic::AtomicU64,
    /// One stop token per player while any of its range bodies is in flight.
    /// Held by the bodies, not by the listing: a long range read can outlive
    /// the listing's idle expiry, and a Stop must still reach it.
    bodies: Mutex<HashMap<Key, std::sync::Weak<CancellationToken>>>,
    stopped: StopTombstones,
}

impl DirectPlays {
    pub fn new() -> Arc<DirectPlays> {
        Arc::new(DirectPlays::default())
    }

    /// Record a delivery, or refresh one already known.
    ///
    /// Idempotent on purpose: every range request in the storm arrives here,
    /// and a version of this that inserted afresh each time would restart the
    /// "started" clock on every seek — an hour into a film the page would say
    /// it began four seconds ago.
    ///
    /// A player an administrator stopped is not re-listed, whichever request
    /// of its storm arrives late.
    pub fn record(
        &self,
        key: Key,
        user_name: &str,
        client: Option<&'static str>,
        file_id: i64,
        item_id: i64,
    ) {
        self.record_at(key, user_name, client, file_id, item_id, Instant::now());
    }

    /// Whether this player may be served. `false` for
    /// [`STOP_TOMBSTONE_TTL`] after an administrator stopped it.
    pub fn admits(&self, key: &Key) -> bool {
        !self.stopped.stopped(&key.stop_id())
    }

    /// The token one range body of this player ends on. Shared by every body
    /// of the player in flight; `None` once the player has been stopped.
    pub fn body_stop(&self, key: &Key) -> Option<Arc<CancellationToken>> {
        if !self.admits(key) {
            return None;
        }
        let Ok(mut bodies) = self.bodies.lock() else {
            return Some(Arc::new(CancellationToken::new()));
        };
        if let Some(token) = bodies.get(key).and_then(std::sync::Weak::upgrade) {
            return Some(token);
        }
        bodies.retain(|_, token| token.strong_count() > 0);
        let token = Arc::new(CancellationToken::new());
        bodies.insert(key.clone(), Arc::downgrade(&token));
        Some(token)
    }

    /// An administrator's Stop: end every in-flight body of the player
    /// `stop_id` names and take it off the page. A direct play has no process
    /// to kill; the bytes it is being handed are the stream, so ending them
    /// is ending playback.
    ///
    /// Only a player with its own playback id is also refused further range
    /// requests for [`STOP_TOMBSTONE_TTL`]: its next play mints a new id, so
    /// the refusal reaches that one player alone. A player without one is
    /// keyed by `file:{id}`, which every later play of that file by that
    /// person shares — refusing the key would refuse a fresh play too — so
    /// its Stop ends the bodies and keeps no tombstone.
    pub fn stop(&self, stop_id: &str) -> bool {
        if !valid_stop_id(DIRECT_STOP_PREFIX, stop_id) {
            return false;
        }
        let mut matched: Vec<Key> = self
            .live
            .lock()
            .map(|live| {
                live.keys()
                    .filter(|key| key.stop_id() == stop_id)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        if let Ok(bodies) = self.bodies.lock() {
            matched.extend(
                bodies
                    .iter()
                    .filter(|(key, token)| token.strong_count() > 0 && key.stop_id() == stop_id)
                    .map(|(key, _)| key.clone()),
            );
        }
        if matched.is_empty() {
            return false;
        }
        // Tombstone before cancelling, so a request racing this Stop is
        // refused rather than handed a fresh token after the old one ended.
        if matched.iter().any(Key::has_playback_id) {
            self.stopped.remember(stop_id);
        }
        if let Ok(mut live) = self.live.lock() {
            live.retain(|key, _| key.stop_id() != stop_id);
        }
        if let Ok(mut bodies) = self.bodies.lock() {
            bodies.retain(|key, token| {
                if key.stop_id() != stop_id {
                    return true;
                }
                if let Some(token) = token.upgrade() {
                    token.cancel();
                }
                false
            });
        }
        true
    }

    fn record_at(
        &self,
        key: Key,
        user_name: &str,
        client: Option<&'static str>,
        file_id: i64,
        item_id: i64,
        now: Instant,
    ) {
        if !self.admits(&key) {
            return;
        }
        let Ok(mut live) = self.live.lock() else {
            return; // a poisoned lock must not take the stream down with it
        };
        if let Some(entry) = live.get_mut(&key) {
            entry.last_seen = now;
            entry.client = entry.client.or(client);
            return;
        }
        let seq = self.seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let user_id = key.user_id;
        live.insert(
            key,
            Entry {
                user_name: user_name.to_owned(),
                client,
                position: None,
                file_id,
                item_id,
                started_unix: now_unix(),
                last_seen: now,
                seq,
            },
        );
        // Drop anything already expired before judging the cap, so a person
        // who watched eight things today is not evicted by their own history.
        live.retain(|_, e| is_live(now.saturating_duration_since(e.last_seen), IDLE_TIMEOUT));
        let mut mine: Vec<(Key, u64)> = live
            .iter()
            .filter(|(k, _)| k.user_id == user_id)
            .map(|(k, e)| (k.clone(), e.seq))
            .collect();
        if mine.len() > MAX_PER_USER {
            mine.sort_by_key(|(_, seq)| *seq);
            for (key, _) in mine.iter().take(mine.len() - MAX_PER_USER) {
                live.remove(key);
                tracing::warn!(
                    playback = %key.id, user = key.user_id,
                    "evicted a direct-play registration over the cap"
                );
            }
        }
    }

    /// The progress beacon: every direct play this viewer has of this item is
    /// still on screen.
    ///
    /// This is what keeps a *paused* player listed. A viewer who has buffered
    /// the rest of the film makes no further range requests at all, so without
    /// the beacon they would drop off the page while still sitting in front of
    /// it — and the beacon is the only signal that arrives from a player that
    /// has stopped fetching.
    ///
    /// `position_ms` is the beat's own position, kept so the Activity page can
    /// say where a direct play is; `None` for a heartbeat that carries none.
    pub fn touch_item(&self, user_id: i64, item_id: i64, position_ms: Option<i64>) {
        let Ok(mut live) = self.live.lock() else {
            return;
        };
        let now = Instant::now();
        for entry in live
            .iter_mut()
            .filter(|(k, e)| k.user_id == user_id && e.item_id == item_id)
            .map(|(_, e)| e)
        {
            entry.last_seen = now;
            if let Some(position_ms) = position_ms {
                entry.position = Some(ReportedPosition {
                    position_ms,
                    at: now,
                });
            }
        }
    }

    /// Compatibility heartbeats and stop target only their validated native key.
    pub fn touch_key(&self, key: &Key, position_ms: Option<i64>) {
        if let Ok(mut live) = self.live.lock() {
            if let Some(entry) = live.get_mut(key) {
                let now = Instant::now();
                entry.last_seen = now;
                if let Some(position_ms) = position_ms {
                    entry.position = Some(ReportedPosition {
                        position_ms,
                        at: now,
                    });
                }
            }
        }
    }
    pub fn remove_key(&self, key: &Key) {
        if let Ok(mut live) = self.live.lock() {
            live.remove(key);
        }
    }

    /// Everything still live, newest first, pruning what is not as it goes.
    ///
    /// The read *is* the sweep. A background reaper would be a second clock to
    /// keep in step with this one, and the only thing it would buy is
    /// forgetting sooner on a server nobody is looking at — where the map is
    /// already bounded by the per-user cap.
    pub fn list(&self) -> Vec<Live> {
        self.list_at(Instant::now())
    }

    /// A diagnostics-safe prefix. It deliberately does not sweep the whole
    /// map: the ordinary `list` path owns cleanup, while a peer request must
    /// not turn an unbounded household registry into unbounded work.
    pub fn list_bounded(&self, limit: usize) -> Vec<Live> {
        let now = Instant::now();
        let Ok(live) = self.live.lock() else {
            return Vec::new();
        };
        let mut selected = BinaryHeap::new();
        if limit == 0 {
            return Vec::new();
        }
        for (key, entry) in live.iter().filter(|(_, entry)| {
            is_live(now.saturating_duration_since(entry.last_seen), IDLE_TIMEOUT)
        }) {
            let candidate = (Reverse(entry.started_unix), key);
            if selected.len() < limit {
                selected.push((candidate.0, candidate.1.clone()));
            } else if selected
                .peek()
                .is_some_and(|worst| candidate < (worst.0, &worst.1))
            {
                selected.pop();
                selected.push((candidate.0, candidate.1.clone()));
            }
        }
        let mut out = selected
            .into_iter()
            .filter_map(|(_, key)| live.get(&key).map(|entry| (key, entry)))
            .map(|(key, entry)| Live {
                registry_id: format!("{}:{}", key.user_id, key.id),
                stop_id: key.stop_id(),
                user_name: entry.user_name.clone(),
                client: entry.client,
                file_id: entry.file_id,
                item_id: entry.item_id,
                started_unix: entry.started_unix,
                idle_seconds: now.saturating_duration_since(entry.last_seen).as_secs(),
                position_ms: entry.position.and_then(|p| p.fresh(now)).map(|p| p.0),
                position_age_ms: entry.position.and_then(|p| p.fresh(now)).map(|p| p.1),
            })
            .collect::<Vec<_>>();
        out.sort_by(|left, right| {
            right
                .started_unix
                .cmp(&left.started_unix)
                .then(left.file_id.cmp(&right.file_id))
                .then(left.user_name.cmp(&right.user_name))
        });
        out
    }

    fn list_at(&self, now: Instant) -> Vec<Live> {
        let Ok(mut live) = self.live.lock() else {
            return Vec::new();
        };
        live.retain(|_, e| is_live(now.saturating_duration_since(e.last_seen), IDLE_TIMEOUT));
        let mut out: Vec<Live> = live
            .iter()
            .map(|(key, e)| Live {
                registry_id: format!("{}:{}", key.user_id, key.id),
                stop_id: key.stop_id(),
                user_name: e.user_name.clone(),
                client: e.client,
                file_id: e.file_id,
                item_id: e.item_id,
                started_unix: e.started_unix,
                idle_seconds: now.saturating_duration_since(e.last_seen).as_secs(),
                position_ms: e.position.and_then(|p| p.fresh(now)).map(|p| p.0),
                position_age_ms: e.position.and_then(|p| p.fresh(now)).map(|p| p.1),
            })
            .collect();
        // A HashMap hands entries back in whatever order it likes, and an
        // activity page that reshuffles every two-second poll is unreadable.
        out.sort_by(|a, b| {
            b.started_unix
                .cmp(&a.started_unix)
                .then(a.file_id.cmp(&b.file_id))
        });
        out
    }

    /// Age every entry by `by`, so a test can watch expiry happen without
    /// sleeping through it.
    #[cfg(test)]
    pub fn backdate(&self, by: Duration) {
        let Ok(mut live) = self.live.lock() else {
            return;
        };
        for entry in live.values_mut() {
            entry.last_seen -= by;
            if let Some(position) = entry.position.as_mut() {
                position.at -= by;
            }
        }
    }
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_idle_timeout_is_derived_from_the_beacon_not_chosen() {
        assert_eq!(
            idle_timeout(Duration::from_secs(10), 3),
            Duration::from_secs(30)
        );
        // Sub-second cadences must not truncate to nothing — the derivation
        // works in ms so a future 500ms beacon still produces a real timeout.
        assert_eq!(
            idle_timeout(Duration::from_millis(500), 3),
            Duration::from_millis(1_500)
        );
        assert_eq!(IDLE_TIMEOUT, Duration::from_secs(30));
        assert!(
            IDLE_TIMEOUT >= BEACON_INTERVAL * 2,
            "a timeout under two beats evicts live viewers on one hiccup"
        );
    }

    #[test]
    fn liveness_is_a_boundary_not_a_feeling() {
        let t = Duration::from_secs(30);
        assert!(is_live(Duration::ZERO, t), "just heard from");
        assert!(is_live(Duration::from_secs(29), t), "two beats missed");
        assert!(
            !is_live(t, t),
            "exactly at the timeout is expired — the third beat did not arrive"
        );
        assert!(!is_live(Duration::from_secs(31), t));
    }

    #[test]
    fn a_beacons_worth_of_silence_never_expires_anyone() {
        // The property that matters: whatever the constants become, one
        // missed beat must not remove a viewer who is still watching.
        assert!(is_live(BEACON_INTERVAL, IDLE_TIMEOUT));
        assert!(is_live(BEACON_INTERVAL * 2, IDLE_TIMEOUT));
        assert!(!is_live(BEACON_INTERVAL * MISSED_BEACONS, IDLE_TIMEOUT));
    }

    #[test]
    fn the_range_storm_is_one_viewer() {
        let pb = DirectPlays::new();
        // Forty range requests for one file, the shape a seeking browser makes.
        for _ in 0..40 {
            pb.record(Key::new(7, 42, None), "paul", None, 42, 5);
        }
        assert_eq!(pb.list().len(), 1, "one player, not forty");
        // A second player on the same account is a second viewer, and only
        // because it identified itself.
        pb.record(Key::new(7, 42, Some("pb-tab-2")), "paul", None, 42, 5);
        assert_eq!(pb.list().len(), 2);
        // As is somebody else entirely.
        pb.record(Key::new(8, 42, None), "sam", None, 42, 5);
        assert_eq!(pb.list().len(), 3);
    }

    #[test]
    fn an_entry_expires_after_the_idle_timeout_and_a_beacon_saves_it() {
        let pb = DirectPlays::new();
        let start = Instant::now();
        pb.record_at(Key::new(7, 42, None), "paul", None, 42, 5, start);

        // Two beats of silence: still watching, just quiet.
        assert_eq!(pb.list_at(start + BEACON_INTERVAL * 2).len(), 1);
        // The third never comes.
        assert!(pb.list_at(start + IDLE_TIMEOUT).is_empty());

        // A beacon inside the window resets the clock — this is the paused
        // player that has buffered the whole film and fetches nothing.
        pb.record_at(Key::new(7, 42, None), "paul", None, 42, 5, start);
        pb.touch_item(7, 5, None);
        assert_eq!(pb.list().len(), 1, "the beacon kept it");
        pb.backdate(IDLE_TIMEOUT);
        assert!(pb.list().is_empty(), "and only the beacon was keeping it");
    }

    #[test]
    fn a_beacon_for_another_item_does_not_keep_this_one_alive() {
        let pb = DirectPlays::new();
        pb.record(Key::new(7, 42, None), "paul", None, 42, 5);
        pb.backdate(IDLE_TIMEOUT - Duration::from_secs(1));
        pb.touch_item(7, 999, None); // a different item
        pb.backdate(Duration::from_secs(1));
        assert!(pb.list().is_empty());
        // And a beacon from another viewer of the same item does not either.
        pb.record(Key::new(7, 42, None), "paul", None, 42, 5);
        pb.backdate(IDLE_TIMEOUT - Duration::from_secs(1));
        pb.touch_item(8, 5, None);
        pb.backdate(Duration::from_secs(1));
        assert!(pb.list().is_empty());
    }

    #[test]
    fn the_started_clock_survives_a_seek() {
        let pb = DirectPlays::new();
        let start = Instant::now();
        pb.record_at(Key::new(7, 42, None), "paul", None, 42, 5, start);
        let began = pb.list().first().expect("live").started_unix;
        pb.record_at(
            Key::new(7, 42, None),
            "paul",
            None,
            42,
            5,
            start + IDLE_TIMEOUT / 2,
        );
        assert_eq!(
            pb.list().first().expect("live").started_unix,
            began,
            "a seek is the same play, not a new one"
        );
    }

    #[test]
    fn one_user_cannot_grow_the_registry_without_bound() {
        let pb = DirectPlays::new();
        for n in 0..(MAX_PER_USER + 4) {
            pb.record(
                Key::new(7, 42, Some(&format!("pb-{n}"))),
                "paul",
                None,
                42,
                5,
            );
        }
        assert_eq!(pb.list().len(), MAX_PER_USER, "the oldest were evicted");
    }

    #[test]
    fn bounded_direct_listing_keeps_the_actual_newest_entries() {
        let pb = DirectPlays::new();
        for n in 0..600_i64 {
            pb.record(Key::new(n, n, None), "viewer", None, n, n);
        }
        {
            let mut live = pb.live.lock().expect("direct-play registry");
            for entry in live.values_mut() {
                entry.started_unix = entry.file_id;
            }
        }

        let listed = pb.list_bounded(512);
        assert_eq!(listed.len(), 512);
        assert_eq!(listed.first().expect("newest").file_id, 599);
        assert_eq!(listed.last().expect("oldest retained").file_id, 88);
        assert!(listed.iter().all(|play| play.file_id >= 88));
    }

    #[test]
    fn shared_top_k_selector_is_stable_above_the_activity_limit() {
        let ids = (0..600_i64)
            .map(|n| (format!("session-{n:04}"), n))
            .collect::<Vec<_>>();
        let selected =
            newest_ids_bounded(ids.iter().map(|(id, started)| (id.as_str(), *started)), 512);
        assert_eq!(selected.len(), 512);
        assert!(selected.iter().any(|id| id == "session-0599"));
        assert!(selected.iter().any(|id| id == "session-0088"));
        assert!(!selected.iter().any(|id| id == "session-0087"));
    }

    #[test]
    fn every_method_has_a_distinct_label_and_knows_who_keeps_it() {
        let all = [
            Method::Direct,
            Method::Remux,
            Method::HlsCopy,
            Method::Transcode,
        ];
        let labels: Vec<&str> = all.iter().map(|m| m.as_str()).collect();
        assert_eq!(labels, ["direct", "remux", "hls-copy", "transcode"]);
        assert!(Method::Direct.needs_registry());
        assert!(
            all.iter().filter(|m| m.needs_registry()).count() == 1,
            "only the delivery with no machinery of its own is registered here"
        );
    }

    #[test]
    fn an_admin_stop_ends_the_players_bodies_and_refuses_its_retries() {
        let pb = DirectPlays::new();
        let key = Key::new(7, 42, Some("jellyfin-direct:capability-like"));
        pb.record(key.clone(), "paul", None, 42, 5);
        let listed = pb.list();
        let stop_id = listed[0].stop_id.clone();
        assert!(valid_stop_id(DIRECT_STOP_PREFIX, &stop_id), "{stop_id}");
        assert!(
            !stop_id.contains("capability-like"),
            "the stop handle is one-way"
        );
        let body = pb.body_stop(&key).expect("an unstopped player is served");
        let second = pb.body_stop(&key).expect("one token per player");
        assert!(Arc::ptr_eq(&body, &second));

        assert!(!pb.stop("direct-not-a-digest"));
        assert!(pb.stop(&stop_id));
        assert!(body.is_cancelled(), "in-flight bodies end on the stop");
        assert!(pb.list().is_empty(), "the row leaves the page");
        assert!(!pb.admits(&key));
        assert!(pb.body_stop(&key).is_none(), "a retry is refused");
        pb.record(key.clone(), "paul", None, 42, 5);
        assert!(pb.list().is_empty(), "a late request does not re-list it");
        assert!(
            pb.admits(&Key::new(7, 42, Some("a-fresh-play"))),
            "a fresh play is not affected"
        );
        assert!(!pb.stop(&stop_id), "nothing left to stop");
    }

    #[test]
    fn a_stop_without_a_playback_id_keeps_no_tombstone() {
        let pb = DirectPlays::new();
        let key = Key::new(7, 42, None);
        pb.record(key.clone(), "paul", None, 42, 5);
        let body = pb.body_stop(&key).expect("served");
        assert!(pb.stop(&key.stop_id()));
        assert!(body.is_cancelled(), "the stop still ends the bytes");
        assert!(pb.list().is_empty(), "and takes the row off the page");
        assert!(
            pb.admits(&key),
            "a later play of the same file shares the key and is not refused"
        );
        let next = pb.body_stop(&key).expect("a fresh play is served");
        assert!(!next.is_cancelled());
    }

    #[test]
    fn a_stop_reaches_a_body_that_outlived_its_listing() {
        let pb = DirectPlays::new();
        let key = Key::new(7, 42, None);
        pb.record(key.clone(), "paul", None, 42, 5);
        let body = pb.body_stop(&key).expect("served");
        pb.backdate(IDLE_TIMEOUT);
        assert!(pb.list().is_empty());
        assert!(pb.stop(&key.stop_id()));
        assert!(body.is_cancelled());
    }

    #[test]
    fn a_direct_play_names_its_client_and_its_fresh_position() {
        let pb = DirectPlays::new();
        let key = Key::new(7, 42, Some("pb-1"));
        pb.record(key.clone(), "dana", Some("Apple TV"), 42, 5);
        let row = pb.list().remove(0);
        assert_eq!(row.client, Some("Apple TV"));
        assert_eq!(row.position_ms, None, "no beat yet");
        pb.touch_item(7, 5, Some(61_000));
        let row = pb.list().remove(0);
        assert_eq!(row.position_ms, Some(61_000));
        assert!(row.position_age_ms.is_some_and(|age| age < 1_000));
        pb.touch_key(&key, Some(72_000));
        assert_eq!(pb.list()[0].position_ms, Some(72_000));
        // Still listed (a range request keeps it live) but the beat is stale.
        pb.backdate(POSITION_FRESHNESS + Duration::from_secs(1));
        pb.record(key, "dana", None, 42, 5);
        let row = pb.list().remove(0);
        assert_eq!(row.client, Some("Apple TV"), "the first label is kept");
        assert_eq!((row.position_ms, row.position_age_ms), (None, None));
    }

    #[test]
    fn client_labels_come_from_a_closed_vocabulary() {
        for (agent, label) in [
            ("AppleCoreMedia/1.0.0.21J354 (Apple TV; U; CPU OS 17_0 like Mac OS X; en_us)", Some("Apple TV")),
            ("AppleCoreMedia/1.0.0.21A329 (iPhone; U; CPU OS 17_0 like Mac OS X; en_us)", Some("iPhone")),
            ("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 Safari/605.1.15", Some("Web")),
            ("Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/120.0 Safari/537.36", Some("Web")),
            ("ExoPlayerLib/2.19.1 (Linux; Android 12; SHIELD Android TV)", Some("Android TV")),
            ("plurx/1.0 (Linux; Android 14; Pixel 8)", Some("Android")),
            ("curl/8.4.0 10.0.0.5 secret-token", None),
        ] {
            assert_eq!(client_label_for(agent), label, "{agent}");
        }
    }
}
