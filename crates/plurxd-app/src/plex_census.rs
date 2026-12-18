//! The durable half of the Plex façade census (C-07 §8.5, §8.7).
//!
//! `plurx_plex_requests_total` is an in-process counter: it starts at zero
//! every time `plurxd` starts. §8.5's closing rule needs seven consecutive,
//! gap-free days of it on every node, and on this fleet's deploy cadence no
//! process lives a week — every node restarted within ten minutes of every
//! other on 2026-10-02 and read zero with 8–20 minutes of coverage. So the
//! question "has any Plex-family client called this node" could never be
//! closed by reading the counter, however carefully. §8.5 named the fix:
//! persist the 56 cells.
//!
//! This is that, and nothing more:
//!
//! * The 56 cumulative counts, the census start time, the unclean-stop count
//!   and the time the node was not counting live in one small JSON file,
//!   `plex-census.json`, in the node's data directory — beside `node.id` and
//!   the credential key, the other node-local state that must survive a
//!   restart. It is deliberately **not** a Store row, replicated or sidecar: a
//!   census of one node's requests must not be replicated (one node's answer
//!   would overwrite another's), and the node-local telemetry sidecar is
//!   reached through the Store on both backends, so persisting 57 integers
//!   there would take a schema bump on each backend and new Store methods, and
//!   would make a measure-only instrument depend on the store being healthy
//!   enough to write.
//! * Nothing is written on the request path. A request is still one relaxed
//!   atomic add on the existing cell. A daemon background loop writes the file
//!   every minute, and the daemon writes it once more after the HTTP
//!   server has stopped — marking the stop clean only when every connection
//!   drained, since a connection still open could still be counted.
//! * **Unobserved time.** Every start adds the stretch from the file's last
//!   write to its own first trustworthy clock reading to `gap_seconds`,
//!   whether the previous process stopped cleanly or not: clean downtime, a
//!   crash window, and a whole lifetime whose writes all failed are all time
//!   this node was not counting. Census time is therefore
//!   `now − started − gap`. A crash additionally loses the counts recorded
//!   after the last write, so the persisted counts are a **lower bound** on
//!   façade usage — exactly what "is any cell non-zero" needs — and the
//!   unclean stop is counted in `unclean_stops`.
//! * **Clock floor.** A clock earlier than the daemon's build source date
//!   is not trusted, and neither is a clock
//!   that cannot be read. Until the clock reaches the floor, a new census has
//!   no start time, no unobserved time is added, and nothing is written: a
//!   census started near 1970 would otherwise fake its seven days.
//! * **Unusable files.** A file that does not parse, is over the size cap,
//!   names another format version or carries an unknown field starts a new
//!   census with the reason logged at WARN. Any other read error is retried
//!   once and, if it persists, does the same. Either way the old file is kept
//!   aside as `plex-census.json.corrupt-<unix seconds>`, never overwriting an
//!   earlier one, and the daemon never refuses to start over it.
//! * **Rollback.** Cells for a handler added by a later build are carried and
//!   written back by an earlier one, so rolling back across a *new handler*
//!   keeps its count. A change of the file's format version is not: an
//!   earlier build reads a newer version as unusable and starts a new census.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// The façade handler labels stored in the durable census.
pub const PLEX_HANDLERS: [&str; 14] = [
    "root",
    "identity",
    "library_root",
    "sections",
    "section_all",
    "metadata",
    "children",
    "image",
    "part",
    "photo_transcode",
    "timeline",
    "scrobble",
    "unscrobble",
    "search",
];
/// The outcome labels stored in the durable census.
pub const PLEX_OUTCOMES: [&str; 4] = ["ok", "not_found", "unauthorized", "error"];

/// The outcome after the transport adapter classifies a request.
#[derive(Clone, Copy)]
#[repr(usize)]
pub enum PlexOutcome {
    Ok = 0,
    NotFound = 1,
    Unauthorized = 2,
    Error = 3,
}

const CELLS: usize = PLEX_HANDLERS.len() * PLEX_OUTCOMES.len();
/// The census file, a direct child of the node's data directory.
const CENSUS_FILE: &str = "plex-census.json";
const ASIDE_PREFIX: &str = "plex-census.json.corrupt-";
/// A well-formed file is about 2.5 KiB; anything past this is not one.
const MAX_FILE_BYTES: u64 = 16 * 1024;
/// Cells a newer build wrote for a handler this build does not know are kept
/// and written back, so rolling back across a new handler cannot erase its
/// non-zero count. They are never exposed (the label space stays closed), and
/// their number is bounded so the file cannot grow without limit.
const MAX_CARRIED_CELLS: usize = 64;
const FORMAT_VERSION: u32 = 1;

/// The census cells, one per `(handler, outcome)`.
///
/// Held on `AppState` behind an `Arc`, not in a process-wide `static`, so a
/// router counts only the requests that router served. In production that is
/// the same thing — one state per process — but it is what lets a test assert
/// an exact delta: a process-global counter is also moved by every other test
/// in the binary that sends façade traffic, on libtest's parallel threads, and
/// the adversarial review of PR #462 measured that race failing 34 runs in
/// 400.
///
/// `cells` are this process's counts and keep the in-process meaning of
/// `plurx_plex_requests_total`. `ledger` is the durable census (C-07 §8.5):
/// restored once at startup from the node's data directory,
/// it adds what earlier processes counted, so one read of
/// `plurx_plex_requests_since_census_total` covers every restart since the
/// census began. A router built without a restore (every test router) has no
/// ledger and exposes the process counter alone.
pub struct PlexCensus {
    cells: [AtomicU64; CELLS],
    ledger: std::sync::OnceLock<CensusLedger>,
}

impl Default for PlexCensus {
    fn default() -> Self {
        Self {
            cells: std::array::from_fn(|_| AtomicU64::new(0)),
            ledger: std::sync::OnceLock::new(),
        }
    }
}

impl PlexCensus {
    pub fn record(&self, handler: usize, outcome: PlexOutcome) {
        self.cells[handler * PLEX_OUTCOMES.len() + outcome as usize]
            .fetch_add(1, Ordering::Relaxed);
    }

    pub fn prometheus(&self) -> String {
        let mut out = String::from(
            "# HELP plurx_plex_requests_total Plex-compat façade requests by handler and outcome, since this process started. The census that decides whether the façade gets further work.\n\
             # TYPE plurx_plex_requests_total counter\n",
        );
        for (handler_index, handler) in PLEX_HANDLERS.iter().enumerate() {
            for (outcome_index, outcome) in PLEX_OUTCOMES.iter().enumerate() {
                let count = self.cells[handler_index * PLEX_OUTCOMES.len() + outcome_index]
                    .load(Ordering::Relaxed);
                out.push_str(&format!(
                    "plurx_plex_requests_total{{handler=\"{handler}\",outcome=\"{outcome}\"}} {count}\n"
                ));
            }
        }
        if let Some(ledger) = self.ledger.get() {
            out.push_str(&ledger.prometheus(&self.cells));
        }
        out
    }

    /// Restore the durable census from `data_dir` and write it back at once,
    /// marked as running, so a crash before the first periodic write still
    /// leaves a bounded gap. Never fails: an unusable file starts a new census
    /// with the reason logged. `floor_unix_s` is the earliest clock reading
    /// trusted (the build's source date); below it, or with no clock, nothing
    /// is written until a later write sees a trustworthy one. Called once,
    /// before the listener accepts; the returned start is what was logged.
    pub async fn restore_durable(
        &self,
        data_dir: &std::path::Path,
        now_unix_s: Option<u64>,
        floor_unix_s: u64,
    ) -> CensusStart {
        let (ledger, start) = CensusLedger::restore(data_dir, now_unix_s, floor_unix_s).await;
        ledger.log_start(&start);
        if self.ledger.set(ledger).is_err() {
            tracing::warn!("the Plex façade census was already restored in this process");
            return start;
        }
        if let Err(error) = self.flush_durable(now_unix_s, false).await {
            tracing::warn!(
                %error,
                "could not write the Plex façade census at startup; the periodic write retries"
            );
        }
        start
    }

    /// Write the durable census; `clean` records a clean stop and is final.
    /// `Ok(false)` when there is no ledger, the clean stop already landed, or
    /// the clock is unreadable or below the build's source date.
    pub async fn flush_durable(
        &self,
        now_unix_s: Option<u64>,
        clean: bool,
    ) -> std::io::Result<bool> {
        match self.ledger.get() {
            Some(ledger) => ledger.flush(&self.cells, now_unix_s, clean).await,
            None => Ok(false),
        }
    }

    #[cfg(feature = "test-support")]
    pub fn since_census(&self) -> Option<[u64; CELLS]> {
        self.ledger
            .get()
            .map(|ledger| ledger.since_census(&self.cells))
    }
}

mod wire {
    use serde::{Deserialize, Serialize};
    use std::collections::BTreeMap;

    #[derive(Debug, Serialize, Deserialize)]
    #[serde(deny_unknown_fields)]
    pub struct CensusFile {
        pub version: u32,
        /// Unix seconds this census began on this node.
        pub started_unix_s: u64,
        /// Unix seconds of the write that produced this file.
        pub last_flush_unix_s: u64,
        /// True only on the write the daemon makes after its HTTP server stopped
        /// with every connection drained.
        pub stopped_cleanly: bool,
        pub unclean_stops: u64,
        /// Seconds since `started_unix_s` this node was not counting.
        pub gap_seconds: u64,
        /// `"<handler>/<outcome>"` → requests since `started_unix_s`.
        pub cells: BTreeMap<String, u64>,
    }
}

use wire::CensusFile;

fn cell_key(index: usize) -> String {
    format!(
        "{}/{}",
        PLEX_HANDLERS[index / PLEX_OUTCOMES.len()],
        PLEX_OUTCOMES[index % PLEX_OUTCOMES.len()]
    )
}

fn cell_index(key: &str) -> Option<usize> {
    let (handler, outcome) = key.split_once('/')?;
    let handler = PLEX_HANDLERS.iter().position(|known| *known == handler)?;
    let outcome = PLEX_OUTCOMES.iter().position(|known| *known == outcome)?;
    Some(handler * PLEX_OUTCOMES.len() + outcome)
}

/// How this process's census began.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CensusStart {
    /// The file was read; `unclean` says the previous process never recorded
    /// a clean stop.
    Continued { unclean: bool },
    /// A new census, and why; `unusable` when something was at the census
    /// path but could not be used (and was kept aside), rather than nothing.
    Fresh { reason: String, unusable: bool },
}

/// What a write needs exclusively.
struct WriterState {
    /// `true` once the clean-stop write landed: later writes are no-ops, so a
    /// periodic write that loses the race cannot overwrite the clean mark.
    finished: bool,
    /// The previous file's last write, until the first trustworthy clock
    /// reading turns the stretch since it into unobserved time.
    unaccounted_since: Option<u64>,
}

/// The persisted census for this node, restored once at startup.
struct CensusLedger {
    data_dir: PathBuf,
    /// Earliest trusted clock reading (this build's source date).
    floor_unix_s: u64,
    /// 0 until the first trustworthy clock reading of a new census.
    started_unix_s: AtomicU64,
    unclean_stops: u64,
    gap_seconds: AtomicU64,
    /// Counts since the census began that earlier processes recorded. This
    /// process's own counts are the live cells; the census is their sum.
    base: [u64; CELLS],
    carried: BTreeMap<String, u64>,
    last_flush_unix_s: AtomicU64,
    flush_failures: AtomicU64,
    writer: tokio::sync::Mutex<WriterState>,
}

enum Loaded {
    File(CensusFile),
    Missing,
    /// Something is at the census path and could not be used.
    Unusable(String),
}

fn parse(bytes: &[u8]) -> Result<CensusFile, String> {
    let file: CensusFile =
        serde_json::from_slice(bytes).map_err(|error| format!("not a census file: {error}"))?;
    if file.version != FORMAT_VERSION {
        return Err(format!(
            "census format v{} is not the v{FORMAT_VERSION} this build reads",
            file.version
        ));
    }
    if file.cells.len() > CELLS + MAX_CARRIED_CELLS {
        return Err(format!(
            "{} cells is more than any build writes",
            file.cells.len()
        ));
    }
    Ok(file)
}

async fn load(path: &Path) -> Loaded {
    // The size cap is a property of the file, not a read failure: decide it
    // before reading, so an oversized file is "unusable" and is not retried.
    if let Ok(metadata) = tokio::fs::symlink_metadata(path).await {
        if metadata.is_file() && metadata.len() > MAX_FILE_BYTES {
            return Loaded::Unusable(format!(
                "{} bytes is over the {MAX_FILE_BYTES}-byte census cap",
                metadata.len()
            ));
        }
    }
    let mut last_error = None;
    // A transient read error (EIO, EMFILE) must not reset a census on its own:
    // retry once before giving up on the file.
    for _ in 0..2 {
        match plurx_core::fs_secure::read_bounded_regular(path, MAX_FILE_BYTES).await {
            Ok(bytes) => {
                return match parse(&bytes) {
                    Ok(file) => Loaded::File(file),
                    Err(reason) => Loaded::Unusable(reason),
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Loaded::Missing,
            Err(error) => last_error = Some(error),
        }
    }
    let error = last_error.map_or_else(|| "no error recorded".to_owned(), |e| e.to_string());
    Loaded::Unusable(format!("unreadable after a retry: {error}"))
}

/// Move whatever is at the census path to a name no earlier copy holds.
async fn keep_aside(data_dir: &Path, path: &Path, now_unix_s: Option<u64>) {
    let stamp = now_unix_s.map_or_else(|| "unknown-clock".to_owned(), |now| now.to_string());
    for attempt in 0..16u32 {
        let name = if attempt == 0 {
            format!("{ASIDE_PREFIX}{stamp}")
        } else {
            format!("{ASIDE_PREFIX}{stamp}-{attempt}")
        };
        let aside = data_dir.join(&name);
        match tokio::fs::symlink_metadata(&aside).await {
            Ok(_) => continue,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::warn!(%error, aside = %aside.display(), "could not check the census aside name");
                return;
            }
        }
        if let Err(error) = tokio::fs::rename(path, &aside).await {
            tracing::warn!(%error, "could not keep the unusable census file aside");
        }
        return;
    }
    tracing::warn!("sixteen census aside names in this second are taken; the unusable file stays");
}

impl CensusLedger {
    /// Read the census file in `data_dir`, or begin a new census. Never fails:
    /// an unusable file is a logged new census, not a refusal. No unobserved
    /// time is added and no start time is set here; the first write does both
    /// at the first trustworthy clock reading.
    async fn restore(
        data_dir: &Path,
        now_unix_s: Option<u64>,
        floor_unix_s: u64,
    ) -> (Self, CensusStart) {
        let path = data_dir.join(CENSUS_FILE);
        let ledger = |started: u64,
                      unclean_stops: u64,
                      gap: u64,
                      base: [u64; CELLS],
                      carried: BTreeMap<String, u64>,
                      last_flush: u64,
                      unaccounted_since: Option<u64>| Self {
            data_dir: data_dir.to_owned(),
            floor_unix_s,
            started_unix_s: AtomicU64::new(started),
            unclean_stops,
            gap_seconds: AtomicU64::new(gap),
            base,
            carried,
            last_flush_unix_s: AtomicU64::new(last_flush),
            flush_failures: AtomicU64::new(0),
            writer: tokio::sync::Mutex::new(WriterState {
                finished: false,
                unaccounted_since,
            }),
        };
        match load(&path).await {
            Loaded::File(file) => {
                let mut base = [0; CELLS];
                let mut carried = BTreeMap::new();
                for (key, count) in file.cells {
                    match cell_index(&key) {
                        Some(index) => base[index] = count,
                        None if carried.len() < MAX_CARRIED_CELLS => {
                            carried.insert(key, count);
                        }
                        None => {}
                    }
                }
                if !carried.is_empty() {
                    tracing::warn!(
                        cells = carried.len(),
                        "the Plex façade census file holds cells for handlers this build does not \
                         know; they are kept and written back but not exposed"
                    );
                }
                let unclean = !file.stopped_cleanly;
                let unclean_stops = if unclean {
                    file.unclean_stops.saturating_add(1)
                } else {
                    file.unclean_stops
                };
                if unclean {
                    tracing::warn!(
                        last_flush_unix_s = file.last_flush_unix_s,
                        unclean_stops,
                        "the previous process stopped without recording a clean Plex façade \
                         census; requests after its last write are lost"
                    );
                }
                (
                    ledger(
                        file.started_unix_s,
                        unclean_stops,
                        file.gap_seconds,
                        base,
                        carried,
                        file.last_flush_unix_s,
                        Some(file.last_flush_unix_s),
                    ),
                    CensusStart::Continued { unclean },
                )
            }
            Loaded::Missing => (
                ledger(0, 0, 0, [0; CELLS], BTreeMap::new(), 0, None),
                CensusStart::Fresh {
                    reason: "no census file".to_owned(),
                    unusable: false,
                },
            ),
            Loaded::Unusable(reason) => {
                keep_aside(data_dir, &path, now_unix_s).await;
                (
                    ledger(0, 0, 0, [0; CELLS], BTreeMap::new(), 0, None),
                    CensusStart::Fresh {
                        reason,
                        unusable: true,
                    },
                )
            }
        }
    }

    /// Say once how this census began: INFO for a continued census or a first
    /// one, WARN when something was there and could not be used.
    fn log_start(&self, start: &CensusStart) {
        let path = self.data_dir.join(CENSUS_FILE);
        match start {
            CensusStart::Continued { unclean } => tracing::info!(
                started_unix_s = self.started_unix_s.load(Ordering::Relaxed),
                unclean_stops = self.unclean_stops,
                gap_seconds = self.gap_seconds.load(Ordering::Relaxed),
                previous_stop_unclean = *unclean,
                "continuing the Plex façade census"
            ),
            CensusStart::Fresh {
                reason,
                unusable: false,
            } => tracing::info!(
                path = %path.display(),
                %reason,
                "starting a new Plex façade census"
            ),
            CensusStart::Fresh {
                reason,
                unusable: true,
            } => tracing::warn!(
                path = %path.display(),
                %reason,
                "starting a new Plex façade census: the census file was unusable and is kept aside"
            ),
        }
    }

    /// The census: what earlier processes persisted plus this process's live
    /// cells. Monotone, because both halves are.
    fn since_census(&self, live: &[AtomicU64; CELLS]) -> [u64; CELLS] {
        std::array::from_fn(|index| {
            self.base[index].saturating_add(live[index].load(Ordering::Relaxed))
        })
    }

    /// Write the census. `clean` marks the stop clean and is the last write
    /// this process makes; any later call is a no-op that returns `false`.
    /// A clock that cannot be read or is below the build's source date writes
    /// nothing and returns `false`: the counts stay in memory.
    async fn flush(
        &self,
        live: &[AtomicU64; CELLS],
        now_unix_s: Option<u64>,
        clean: bool,
    ) -> io::Result<bool> {
        let mut writer = self.writer.lock().await;
        if writer.finished {
            return Ok(false);
        }
        let Some(now) = now_unix_s.filter(|now| *now >= self.floor_unix_s) else {
            return Ok(false);
        };
        // The first trustworthy reading: a new census starts here, and the
        // stretch since the previous file's last write was not counted.
        if self.started_unix_s.load(Ordering::Relaxed) == 0 {
            self.started_unix_s.store(now, Ordering::Relaxed);
        }
        if let Some(since) = writer.unaccounted_since.take() {
            self.gap_seconds
                .fetch_add(now.saturating_sub(since), Ordering::Relaxed);
        }
        let mut cells = self.carried.clone();
        for (index, count) in self.since_census(live).into_iter().enumerate() {
            cells.insert(cell_key(index), count);
        }
        let file = CensusFile {
            version: FORMAT_VERSION,
            started_unix_s: self.started_unix_s.load(Ordering::Relaxed),
            last_flush_unix_s: now,
            stopped_cleanly: clean,
            unclean_stops: self.unclean_stops,
            gap_seconds: self.gap_seconds.load(Ordering::Relaxed),
            cells,
        };
        let written = match serde_json::to_vec_pretty(&file) {
            Ok(bytes) => {
                plurx_core::fs_secure::atomic_write_child(&self.data_dir, CENSUS_FILE, &bytes).await
            }
            Err(error) => Err(io::Error::other(error)),
        };
        match written {
            Ok(()) => {
                self.last_flush_unix_s.store(now, Ordering::Relaxed);
                writer.finished = clean;
                Ok(true)
            }
            Err(error) => {
                self.flush_failures.fetch_add(1, Ordering::Relaxed);
                Err(error)
            }
        }
    }

    fn prometheus(&self, live: &[AtomicU64; CELLS]) -> String {
        let mut out = String::from(
            "# HELP plurx_plex_requests_since_census_total Plex-compat façade requests by handler and outcome since this node's census began (plurx_plex_census_started_seconds), persisted across restarts. A lower bound: a crash loses the requests after the last write, so it can read lower after an unclean restart; use plurx_plex_requests_total for rates.\n\
             # TYPE plurx_plex_requests_since_census_total counter\n",
        );
        for (index, count) in self.since_census(live).into_iter().enumerate() {
            let handler = PLEX_HANDLERS[index / PLEX_OUTCOMES.len()];
            let outcome = PLEX_OUTCOMES[index % PLEX_OUTCOMES.len()];
            out.push_str(&format!(
                "plurx_plex_requests_since_census_total{{handler=\"{handler}\",outcome=\"{outcome}\"}} {count}\n"
            ));
        }
        out.push_str(&format!(
            "# HELP plurx_plex_census_started_seconds Unix time this node's Plex façade census began; 0 until the clock reaches this build's source date. It moves only when the census file was missing or unusable at startup.\n\
             # TYPE plurx_plex_census_started_seconds gauge\n\
             plurx_plex_census_started_seconds {}\n\
             # HELP plurx_plex_census_last_flush_seconds Unix time of the last successful census write on this node; 0 before the first.\n\
             # TYPE plurx_plex_census_last_flush_seconds gauge\n\
             plurx_plex_census_last_flush_seconds {}\n\
             # HELP plurx_plex_census_unclean_stops_total Processes on this node that stopped without a clean census write (a crash, a kill, a failed final write, or a drain that timed out) since the census began.\n\
             # TYPE plurx_plex_census_unclean_stops_total counter\n\
             plurx_plex_census_unclean_stops_total {}\n\
             # HELP plurx_plex_census_gap_seconds Seconds since the census began that this node was not counting: every stretch from a process's last census write to the next start, clean downtime and crash windows alike, including whole lifetimes whose writes all failed. Census time is now minus plurx_plex_census_started_seconds minus this.\n\
             # TYPE plurx_plex_census_gap_seconds gauge\n\
             plurx_plex_census_gap_seconds {}\n\
             # HELP plurx_plex_census_flush_failures_total Census writes that failed in this process. The counts stay in memory and the next write retries them.\n\
             # TYPE plurx_plex_census_flush_failures_total counter\n\
             plurx_plex_census_flush_failures_total {}\n",
            self.started_unix_s.load(Ordering::Relaxed),
            self.last_flush_unix_s.load(Ordering::Relaxed),
            self.unclean_stops,
            self.gap_seconds.load(Ordering::Relaxed),
            self.flush_failures.load(Ordering::Relaxed),
        ));
        out
    }
}

/// Helpers for the daemon's existing census regression tests.
#[cfg(feature = "test-support")]
pub mod test_support {
    use super::{Ordering, PlexCensus};

    pub use super::wire::CensusFile;

    pub const CELLS: usize = super::CELLS;
    pub const CENSUS_FILE: &str = super::CENSUS_FILE;
    pub const ASIDE_PREFIX: &str = super::ASIDE_PREFIX;
    pub const MAX_FILE_BYTES: u64 = super::MAX_FILE_BYTES;
    pub const FORMAT_VERSION: u32 = super::FORMAT_VERSION;

    pub fn cell_key(index: usize) -> String {
        super::cell_key(index)
    }

    pub fn cell_index(key: &str) -> Option<usize> {
        super::cell_index(key)
    }

    pub fn parse(bytes: &[u8]) -> Result<CensusFile, String> {
        super::parse(bytes)
    }

    pub struct LedgerObservation {
        pub gap_seconds: u64,
        pub started_unix_s: u64,
        pub unclean_stops: u64,
    }

    pub fn ledger(census: &PlexCensus) -> Option<LedgerObservation> {
        let ledger = census.ledger.get()?;
        Some(LedgerObservation {
            gap_seconds: ledger.gap_seconds.load(Ordering::Relaxed),
            started_unix_s: ledger.started_unix_s.load(Ordering::Relaxed),
            unclean_stops: ledger.unclean_stops,
        })
    }
}
