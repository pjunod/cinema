//! The sweep that makes scrub preview sets.
//!
//! For files nobody opened it is the lowest class of work on a node. A run holds one CPU thread, the
//! node's single background lane and an idle-reader lease on the source, for
//! at most [`RUN`]; then it lets go for [`GAP`] so any waiting job gets the
//! lane first. Inside a run it stops, killing the frame it is decoding, when a
//! viewer or an offline download wants capacity here, or when other readers
//! hold every slot the operator gave the media root. A backlog of queued work
//! alone does not stop it: a real library always has one. What it had finished
//! stays: a set is published sheet by sheet and resumed after its last sheet,
//! across restarts too.
//!
//! Order: files a viewer opened that have no set, then the library newest
//! first. A file a viewer opened does not wait for an idle node: somebody is
//! watching it and may scrub any moment. It is made beside playback, on one
//! thread nobody holds, and stops when a viewer's start lacks capacity. It is
//! read as viewer preparation, so background
//! readers make way for it as they do for a subtitle a viewer picked. A file
//! another node holds a set for is left to that node. A file whose root has no
//! room is put aside with what it has, and files on other roots go on.
//! Nobody waits for a picture, so either class leaves when a viewer waits for
//! any other read of the root.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use plurx_core::cluster::coordination::{LeaseClaim, StoreCoordinator};
use plurx_core::domain::MediaFile;
use plurx_core::store::background_jobs_resources::{
    BackgroundSourceOwner, BackgroundSourceRegistration,
};
use plurx_core::store::Store;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::{
    allotment, entries, generation, read_manifest, remove, tile_filter, write_manifest, HeldSet,
    Manifest, ScrubPreviews, Stored, Waiting, COLUMNS, MAX_SHEET_BYTES, ROWS, SHEET_QUALITY,
    TILES_PER_SHEET, TILE_BOX,
};
use crate::fragment_admission::FragmentAdmission;

/// How long one run keeps the background lane.
const RUN: Duration = Duration::from_secs(20);
/// How long the lane is then free. Job workers that only try the lane slow
/// down to about one try in 30 s, so nearly every try finds it free.
const GAP: Duration = Duration::from_secs(30);
/// The same between runs for a file a viewer opened.
const WANTED_GAP: Duration = Duration::from_secs(8);
/// How long to wait after finding the node or the source busy.
const BUSY: Duration = Duration::from_secs(20);
/// The same for a file a viewer opened. Playback fills its buffer and then
/// leaves the source alone for a while, and this has to find those times.
const WANTED_BUSY: Duration = Duration::from_secs(10);
/// How long a file a viewer opened stands in line for the background lane.
const LANE_WAIT: Duration = Duration::from_secs(15);
/// How long its turn is kept while the store and the storage answer.
const LANE_HOLD: Duration = Duration::from_secs(5);
/// How long it stands in line again when they took longer: the source is held.
const LANE_WAIT_AGAIN: Duration = Duration::from_secs(2);
/// When to look again at a file a viewer opened and another node is making.
const RECHECK: Duration = Duration::from_secs(30);
const RECHECK_MAX: usize = 64;
/// How long to wait with nothing left to do, between looks for new files.
const REST: Duration = Duration::from_secs(60);
/// The whole library is walked again this often, for replaced files.
const FULL_WALK: Duration = Duration::from_secs(6 * 60 * 60);
/// The lease outlives a run, the frame it ends on and the sheet it writes.
/// Kept short: after a crash it holds back jobs on the root until it lapses.
const LEASE: Duration = Duration::from_secs(45);
/// A frame that takes longer comes from storage that is not answering.
const FRAME_TIMEOUT: Duration = Duration::from_secs(15);
/// A stopped child is gone well within this. One that is not hangs in the
/// storage and uses no processor, so the lane is given back without it.
const KILL_GRACE: Duration = Duration::from_secs(1);
/// A node that needs longer to open a file is not the one to ask.
const OPEN_WAIT: Duration = Duration::from_secs(1);
const LOCAL_POLL: Duration = Duration::from_millis(100);
const SOURCE_POLL: Duration = Duration::from_secs(2);
/// Files looked at before a turn gives way to the clock.
const LOOKS_PER_TURN: usize = 200;
/// Sets kept in memory while their root has no room for a reader.
const ASIDE_MAX: usize = 8;
/// Files passed over because their root had no room are looked at again after
/// this long at the latest.
const REWALK: Duration = Duration::from_secs(5 * 60);
const PAGE: i64 = 50;
/// Shorter than this there is nothing to scrub through.
const SHORTEST_MS: i64 = 60_000;
/// A file changed more recently may still be a recording being written.
const SETTLED_SECS: i64 = 600;
/// A peer's unfinished set untouched for this long was left behind.
const ABANDONED_MS: i64 = 60 * 60 * 1000;
const HELD_ELSEWHERE_FOR: Duration = Duration::from_secs(6 * 60 * 60);
const HELD_ELSEWHERE_MAX: usize = 20_000;
/// A file that could not be made is tried again after this long.
const FAILED_FOR: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// Frames in a row that may time out before the file is put aside.
const STALLS: u32 = 3;
/// Roughly what one tile costs in a sheet, to make room before starting.
const TILE_BYTES: u64 = 8 * 1024;

/// What the daemon supplies: its settings view and its peers.
#[async_trait::async_trait]
pub trait SweepHost: Send + Sync {
    /// The operator's switch.
    async fn enabled(&self) -> bool;
    /// The sets other reachable nodes hold for this revision of the file.
    async fn elsewhere(&self, file_id: i64, generation: &str) -> Vec<(String, HeldSet)>;
}

#[derive(Clone)]
pub struct SweepDeps {
    pub store: Arc<dyn Store>,
    pub node_id: String,
    pub transcode: Arc<crate::transcode::TranscodeManager>,
    pub runtime_cache: PathBuf,
    pub previews: Arc<ScrubPreviews>,
    pub host: Arc<dyn SweepHost>,
}

pub async fn run(deps: SweepDeps, shutdown: CancellationToken) {
    let mut sweep = Sweep::new(deps);
    loop {
        let (pause, wakeable) = sweep.turn(&shutdown).await;
        let woken = async {
            if !wakeable {
                std::future::pending::<()>().await;
            }
            // A call answered during the last turn is still pending here.
            loop {
                sweep.deps.previews.wake.notified().await;
                if sweep.is_asked() {
                    return;
                }
            }
        };
        tokio::select! {
            biased;
            () = shutdown.cancelled() => return,
            () = tokio::time::sleep(pause) => {}
            () = woken => {}
        }
    }
}

/// A set being made. The sheet in progress is kept across runs in memory.
struct Build {
    file: MediaFile,
    filter: String,
    dir: PathBuf,
    /// The note that this file cannot have a set, under these tools.
    note: PathBuf,
    wanted: bool,
    stored: Stored,
    next_tile: u32,
    /// The sheet in progress, once the first frame gave the tile its size.
    canvas: Vec<u8>,
    /// The last good tile, repeated where a frame cannot be decoded.
    last: Vec<u8>,
    failed: u32,
    stalled: u32,
    /// Set when the file has no usable keyframes near a mark.
    exact: bool,
}

/// Why a run ended.
#[derive(Debug, PartialEq, Eq)]
enum Ended {
    Finished,
    /// Out of time, or told to yield; carry on later.
    Paused,
    /// The node or its lane belongs to someone else now.
    Busy,
    /// The media root has no room for this reader now.
    SourceTaken,
    /// The playback cache has no room for another sheet.
    Full,
    /// What it knew is out of date: the row changed or its sheets were
    /// removed. The file is looked at again.
    Stale,
    /// The file changed, went away or stopped answering. Nothing is noted.
    Dropped(&'static str),
    /// The file cannot be decoded.
    Failed(String),
}

enum Pick {
    Build(Box<Build>),
    More,
    Nothing,
}

enum Look {
    Take(Box<Build>),
    Skip,
}

enum Room {
    Made,
    /// Every set held is in better use than this file's would be.
    Full,
    /// The cache could not be read, or a set is being read just now.
    Unknown,
}

/// A set waiting for room on its root.
struct Aside {
    due: Instant,
    root: PathBuf,
    build: Box<Build>,
}

struct Sweep {
    deps: SweepDeps,
    build: Option<Box<Build>>,
    page: VecDeque<MediaFile>,
    /// Where the walk continues; `None` between walks.
    before: Option<i64>,
    /// The walk stops at this id: everything at or below was looked at.
    floor: i64,
    /// The newest id a finished walk covered.
    covered: i64,
    newest_seen: i64,
    full_walk_at: Instant,
    /// Set when the allotment is full of sets in better use than what the
    /// walk offers, so only files a viewer wants are considered.
    full: bool,
    later: VecDeque<(i64, Instant)>,
    elsewhere: HashMap<(i64, String), Instant>,
    aside: Vec<Aside>,
    /// Roots that had no room for an idle reader, and until when that holds.
    taken: HashMap<PathBuf, Instant>,
    /// The same for a file a viewer opened.
    closed: HashMap<PathBuf, Instant>,
    /// Files viewers opened that cannot be made here yet, and when to look.
    recheck: Vec<(i64, Instant)>,
    /// The walk passed over a file since it last started.
    passed_over: bool,
    /// When to walk again for files passed over.
    rewalk_at: Option<Instant>,
    library_roots: Vec<PathBuf>,
}

impl Sweep {
    fn new(deps: SweepDeps) -> Self {
        Self {
            deps,
            build: None,
            page: VecDeque::new(),
            before: Some(i64::MAX),
            floor: 0,
            covered: 0,
            newest_seen: 0,
            full_walk_at: Instant::now() + FULL_WALK,
            full: false,
            later: VecDeque::new(),
            elsewhere: HashMap::new(),
            aside: Vec::new(),
            taken: HashMap::new(),
            closed: HashMap::new(),
            recheck: Vec::new(),
            passed_over: false,
            rewalk_at: None,
            library_roots: Vec::new(),
        }
    }

    /// One step, and how long to wait before the next. The flag says a file a
    /// viewer asks for may cut the wait short.
    async fn turn(&mut self, shutdown: &CancellationToken) -> (Duration, bool) {
        let next = self.step(shutdown).await;
        // One whose root is closed keeps this node from nothing else.
        let now = Instant::now();
        let open = self
            .aside
            .iter()
            .filter(|aside| self.ready_at(aside) <= now)
            .map(|aside| &aside.build);
        *super::locked(&self.deps.previews.engaged) = open
            .chain(&self.build)
            .filter(|build| build.wanted)
            .map(|build| build.file.id)
            .collect();
        next
    }

    async fn step(&mut self, shutdown: &CancellationToken) -> (Duration, bool) {
        if !self.deps.host.enabled().await {
            self.set_building(None);
            self.set_waiting(None);
            if self.build.take().is_some() || !self.aside.is_empty() {
                self.aside.clear();
                self.recheck.clear();
                // Their files are behind the walk.
                self.passed_over = true;
                self.rewalk_at = Some(Instant::now());
            }
            return (REST, false);
        }
        // The player of the file at hand asks again now and then.
        if let Some(build) = self.build.as_ref().filter(|build| build.wanted) {
            super::locked(&self.deps.previews.wanted).retain(|id| *id != build.file.id);
        }
        let now = Instant::now();
        self.recheck.retain(|(file_id, due)| {
            let wait = *due > now;
            if !wait {
                self.deps.previews.want(*file_id);
            }
            wait
        });
        // A file someone is about to scrub goes before one nobody opened, and
        // several such files take turns, one run each. The sheets already
        // written stay and are resumed later.
        let asked = self.is_asked();
        let now = Instant::now();
        let urgent = asked
            || self
                .aside
                .iter()
                .any(|aside| aside.build.wanted && self.ready_at(aside) <= now);
        let idle = self.deps.transcode.pretranscode_worker_idle();
        if !idle && !urgent && self.build.as_ref().is_none_or(|build| !build.wanted) {
            self.set_waiting(Some(Waiting::Node));
            return (self.until_wanted(BUSY), true);
        }
        if urgent {
            if let Some(build) = self.build.take() {
                // Its root has room, so it goes on right after.
                self.put_aside(build, Duration::ZERO).await;
            }
        }
        if self.build.is_none() && !asked {
            self.build = self.due_aside(!idle);
        }
        // A peer may have picked the same file before either had a sheet.
        if let Some(build) = self.build.take() {
            if self.is_held_elsewhere(&build).await {
                self.set_building(None);
                return (GAP, true);
            }
            self.build = Some(build);
        }
        if self.build.is_none() {
            match self.pick(!idle).await {
                Ok(Pick::Build(build)) => self.build = Some(build),
                Ok(Pick::Nothing) if !idle => {
                    self.set_waiting(Some(Waiting::Node));
                    return (self.until_wanted(BUSY), true);
                }
                Ok(Pick::More) => return (Duration::from_millis(200), false),
                Ok(Pick::Nothing) => {
                    let next = self.aside.iter().map(|aside| self.ready_at(aside)).min();
                    let wait =
                        next.map_or(REST, |due| due.saturating_duration_since(Instant::now()));
                    if next.is_none() {
                        self.set_waiting(None);
                    }
                    let wait = wait.clamp(Duration::from_secs(1), REST);
                    return (self.until_wanted(wait), true);
                }
                Err(error) => {
                    tracing::debug!(target: "plurxd::scrub_previews", %error, "catalogue read failed");
                    return (BUSY, false);
                }
            }
        }
        let Some(mut build) = self.build.take() else {
            return (GAP, false);
        };
        self.set_building(Some(&build));
        let ended = self.run_build(&mut build, shutdown).await;
        let file_id = build.file.id;
        // A file a viewer opens in the meantime need not wait out the gap
        // after a run for nobody.
        let (gap, busy, wakeable) = if build.wanted {
            (WANTED_GAP, WANTED_BUSY, false)
        } else {
            (GAP, BUSY, true)
        };
        self.set_waiting(match ended {
            Ended::Busy => Some(Waiting::Node),
            Ended::SourceTaken => Some(Waiting::Source),
            _ => None,
        });
        match ended {
            Ended::Paused => {
                self.set_building(Some(&build));
                self.build = Some(build);
                return (gap, wakeable);
            }
            Ended::Busy => {
                self.build = Some(build);
                return (busy, wakeable);
            }
            Ended::SourceTaken => {
                // Other roots may have room, so this one alone waits.
                let root = self.root_of(&build.file).await;
                let now = Instant::now();
                if build.wanted {
                    self.closed.insert(root.clone(), now + busy);
                }
                self.taken.insert(root, now + BUSY);
                self.put_aside(build, busy).await;
                self.set_building(None);
                return (WANTED_GAP, true);
            }
            Ended::Stale => self.look_again(&build, GAP),
            Ended::Finished => {
                self.deps
                    .previews
                    .sets_built
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                tracing::debug!(target: "plurxd::scrub_previews", file_id,
                    tiles = build.stored.manifest.tile_count, bytes = build.stored.bytes,
                    "scrub preview set finished");
                // Its root had room, so files passed over there may have it.
                if self.passed_over {
                    self.rewalk_at = Some(Instant::now());
                }
            }
            Ended::Full => self.full |= !build.wanted,
            Ended::Dropped(reason) => {
                tracing::debug!(target: "plurxd::scrub_previews", file_id, reason,
                    "scrub preview set put aside");
            }
            Ended::Failed(reason) => {
                self.deps
                    .previews
                    .sets_failed
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                tracing::warn!(target: "plurxd::scrub_previews", file_id, reason,
                    "scrub previews could not be made");
                let _ = remove(&build.dir).await;
                note_failure(&build.note, &reason).await;
            }
        }
        self.set_building(None);
        (gap, wakeable)
    }

    /// How long to rest, at most `rest`, when a file a viewer opened may be
    /// due before that.
    fn until_wanted(&self, rest: Duration) -> Duration {
        let aside = self
            .aside
            .iter()
            .filter(|aside| aside.build.wanted)
            .map(|aside| self.ready_at(aside));
        let due = aside.chain(self.recheck.iter().map(|(_, due)| *due)).min();
        due.map_or(rest, |due| {
            due.saturating_duration_since(Instant::now())
                .clamp(Duration::from_secs(1), rest)
        })
    }

    /// A viewer opened a file this sweep has not looked at yet.
    fn is_asked(&self) -> bool {
        !super::locked(&self.deps.previews.wanted).is_empty()
    }

    fn set_waiting(&self, why: Option<Waiting>) {
        *super::locked(&self.deps.previews.waiting) = why;
    }

    /// Keep a set, with its unfinished sheet, until its root may have room.
    async fn put_aside(&mut self, build: Box<Build>, wait: Duration) {
        if self.aside.len() >= ASIDE_MAX {
            // A file nobody opened gives up its place to one somebody did.
            let place = self.aside.iter().position(|aside| !aside.build.wanted);
            let Some(at) = place.filter(|_| build.wanted) else {
                self.look_again(&build, wait);
                return;
            };
            let gone = self.aside.swap_remove(at).build;
            self.look_again(&gone, wait);
        }
        let root = self.root_of(&build.file).await;
        self.aside.push(Aside {
            due: Instant::now() + wait,
            root,
            build,
        });
    }

    /// Start over with a file, from the sheets it has.
    fn look_again(&mut self, build: &Build, wait: Duration) {
        if build.wanted {
            self.want_later(build.file.id, wait);
        } else {
            self.look_later(build.file.id, wait);
        }
    }

    fn want_later(&mut self, file_id: i64, wait: Duration) {
        self.recheck.retain(|(id, _)| *id != file_id);
        if self.recheck.len() < RECHECK_MAX {
            self.recheck.push((file_id, Instant::now() + wait));
        }
    }

    /// When a set put aside may be tried: one try per root at a time, or a
    /// few of them on one root would leave no turn for the others.
    fn ready_at(&self, aside: &Aside) -> Instant {
        let refused = if aside.build.wanted {
            &self.closed
        } else {
            &self.taken
        };
        refused
            .get(&aside.root)
            .map_or(aside.due, |until| aside.due.max(*until))
    }

    /// The set put aside that is due, one a viewer wants first, or only such.
    fn due_aside(&mut self, only_wanted: bool) -> Option<Box<Build>> {
        let now = Instant::now();
        let next = self
            .aside
            .iter()
            .enumerate()
            .filter(|(_, aside)| !only_wanted || aside.build.wanted)
            .filter(|(_, aside)| self.ready_at(aside) <= now)
            .min_by_key(|(_, aside)| (!aside.build.wanted, aside.due))
            .map(|(at, _)| at)?;
        Some(self.aside.swap_remove(next).build)
    }

    /// The library root a file is under, or its folder when none is known.
    async fn root_of(&mut self, file: &MediaFile) -> PathBuf {
        if self.library_roots.is_empty() {
            self.library_roots = match self.deps.store.list_libraries().await {
                Ok(all) => all.into_iter().flat_map(|library| library.paths).collect(),
                Err(_) => Vec::new(),
            };
        }
        let path = Path::new(&file.path);
        self.library_roots
            .iter()
            .filter(|root| path.starts_with(root))
            .max_by_key(|root| root.components().count())
            .cloned()
            .unwrap_or_else(|| path.parent().unwrap_or(path).to_owned())
    }

    /// Whether the walk should pass over this file for now.
    async fn root_is_taken(&mut self, file: &MediaFile) -> bool {
        let now = Instant::now();
        self.taken.retain(|_, until| *until > now);
        if self.taken.is_empty() {
            return false;
        }
        let root = self.root_of(file).await;
        self.taken.contains_key(&root)
    }

    fn set_building(&self, build: Option<&Build>) {
        if let Some(build) = build.filter(|build| build.wanted) {
            let mut engaged = super::locked(&self.deps.previews.engaged);
            if !engaged.contains(&build.file.id) {
                engaged.push(build.file.id);
            }
        }
        *super::locked(&self.deps.previews.building) = build.map(|build| {
            (
                build.file.id,
                build.stored.manifest.ready_tiles,
                build.stored.manifest.tile_count,
            )
        });
    }

    fn look_later(&mut self, file_id: i64, after: Duration) {
        if self.later.iter().any(|(id, _)| *id == file_id) {
            return;
        }
        if self.later.len() < 256 {
            self.later.push_back((file_id, Instant::now() + after));
        } else {
            self.passed_over = true;
            self.rewalk_at.get_or_insert(Instant::now() + REWALK);
        }
    }

    /// The next file to make a set for: any, or only one a viewer opened.
    async fn pick(&mut self, only_wanted: bool) -> Result<Pick, plurx_core::error::StoreError> {
        for _ in 0..LOOKS_PER_TURN {
            let store = Arc::clone(&self.deps.store);
            let (file, wanted) = if let Some(id) = self.deps.previews.next_wanted() {
                match store.get_file(id).await {
                    Ok(file) => (file, true),
                    Err(error) => {
                        self.deps.previews.want(id);
                        return Err(error);
                    }
                }
            } else if only_wanted {
                return Ok(Pick::Nothing);
            } else if let Some(at) = self
                .later
                .iter()
                .position(|(_, due)| *due <= Instant::now())
            {
                let (id, _) = self.later.remove(at).unwrap_or((0, Instant::now()));
                (store.get_file(id).await?, false)
            } else {
                match self.next_in_walk().await? {
                    Some(file) => (Some(file), false),
                    None => return Ok(Pick::Nothing),
                }
            };
            let Some(file) = file else { continue };
            match self.look(file, wanted).await {
                Look::Take(build) => return Ok(Pick::Build(build)),
                Look::Skip => {}
            }
        }
        Ok(Pick::More)
    }

    /// The next file of the library walk, newest first. Between full walks
    /// only files added since the last one are visited.
    async fn next_in_walk(&mut self) -> Result<Option<MediaFile>, plurx_core::error::StoreError> {
        if let Some(file) = self.page.pop_front() {
            return Ok(self.visit(file));
        }
        if self.before.is_none() {
            let now = Instant::now();
            let due = now >= self.full_walk_at;
            let again = self.rewalk_at.is_some_and(|at| at <= now);
            let full = due || again;
            let newest = self.deps.store.video_files_before(i64::MAX, 1).await?;
            let newest = newest.first().map_or(0, |file| file.id);
            if !full && newest <= self.covered {
                return Ok(None);
            }
            self.floor = if full { 0 } else { self.covered };
            self.full = false;
            self.before = Some(i64::MAX);
            if full {
                self.passed_over = false;
                self.rewalk_at = None;
                self.library_roots.clear();
            }
            if due {
                self.full_walk_at = now + FULL_WALK;
                self.tidy().await;
            }
        }
        let page = self
            .deps
            .store
            .video_files_before(self.before.unwrap_or(i64::MAX), PAGE)
            .await?;
        self.before = page.last().map(|file| file.id);
        self.page = page.into();
        match self.page.pop_front() {
            Some(file) => Ok(self.visit(file)),
            None => {
                self.end_walk();
                Ok(None)
            }
        }
    }

    fn visit(&mut self, file: MediaFile) -> Option<MediaFile> {
        if file.id <= self.floor || self.full {
            self.end_walk();
            return None;
        }
        self.newest_seen = self.newest_seen.max(file.id);
        Some(file)
    }

    fn end_walk(&mut self) {
        self.before = None;
        self.page.clear();
        self.covered = self.newest_seen;
        if self.passed_over {
            self.rewalk_at.get_or_insert(Instant::now() + REWALK);
        }
    }

    /// Remove sets of files that were deleted or replaced.
    async fn tidy(&self) {
        for entry in entries(&self.deps.previews.root).await.unwrap_or_default() {
            let Ok(file) = self.deps.store.get_file(entry.file_id).await else {
                return;
            };
            let current = file.map(|file| format!("{}-{}", file.id, generation(&file)));
            let name = entry.path.file_name().and_then(|name| name.to_str());
            if !current.is_some_and(|current| {
                name.is_some_and(|name| {
                    name.strip_prefix(&current)
                        .is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
                })
            }) {
                let _ = remove(&entry.path).await;
            }
        }
    }

    /// Whether this file should get a set here now.
    async fn look(&mut self, file: MediaFile, wanted: bool) -> Look {
        let duration = file.duration_ms.unwrap_or(0);
        if duration < SHORTEST_MS || file.video_codec.is_none() {
            return Look::Skip;
        }
        let settled = crate::clock::clock_ms() / 1000 - file.mtime;
        if settled < SETTLED_SECS {
            let wait = u64::try_from(SETTLED_SECS - settled.max(0)).unwrap_or(0) + 5;
            self.look_later(file.id, Duration::from_secs(wait));
            return Look::Skip;
        }
        // A file a viewer opened has a better claim than those readers.
        if !wanted && self.root_is_taken(&file).await {
            self.passed_over = true;
            return Look::Skip;
        }
        // Already begun, and waiting for its own turn.
        if let Some(at) = self
            .aside
            .iter()
            .position(|aside| aside.build.file.id == file.id)
        {
            if wanted {
                let mut build = self.aside.swap_remove(at).build;
                if same_revision(&build.file, &file) {
                    build.wanted = true;
                    return Look::Take(build);
                }
            } else {
                return Look::Skip;
            }
        }
        let tools = crate::still_picture::tools().await;
        let Ok(filter) = tile_filter(&file, tools) else {
            return Look::Skip;
        };
        let generation = generation(&file);
        let dir = self.deps.previews.set_dir(file.id, &generation);
        let note = failure_note(&dir, tools);
        let stored = read_manifest(&dir).await;
        if stored
            .as_ref()
            .is_some_and(|stored| stored.manifest.complete())
            || failed_recently(&note).await
        {
            return Look::Skip;
        }
        let key = (file.id, generation.clone());
        // A viewer asked and no node answered, so what was held is gone.
        if wanted {
            self.elsewhere.remove(&key);
        }
        if self
            .elsewhere
            .get(&key)
            .is_some_and(|seen| seen.elapsed() < HELD_ELSEWHERE_FOR)
        {
            return Look::Skip;
        }
        if self
            .leave_to_a_peer(
                key,
                &dir,
                stored
                    .as_ref()
                    .map_or(0, |stored| stored.manifest.ready_tiles),
                wanted,
            )
            .await
        {
            return Look::Skip;
        }
        let stored = stored.unwrap_or_else(|| Stored {
            manifest: Manifest::planned(generation, duration),
            bytes: 0,
            written_ms: crate::clock::clock_ms(),
        });
        match self.make_room(&file, &dir, &stored, wanted).await {
            Room::Made => {}
            Room::Full => {
                self.full |= !wanted;
                return Look::Skip;
            }
            Room::Unknown => return Look::Skip,
        }
        let next_tile = stored.manifest.ready_tiles;
        Look::Take(Box::new(Build {
            file,
            filter,
            dir,
            note,
            wanted,
            stored,
            next_tile,
            canvas: Vec::new(),
            last: Vec::new(),
            failed: 0,
            stalled: 0,
            exact: false,
        }))
    }

    /// Whether a peer has this set, or is making it and goes first. Sheets
    /// here are then a duplicate and are removed.
    async fn leave_to_a_peer(
        &mut self,
        key: (i64, String),
        dir: &Path,
        ready: u32,
        wanted: bool,
    ) -> bool {
        let peers = self.deps.host.elsewhere(key.0, &key.1).await;
        if !left_to_a_peer(&peers, &key.1, &self.deps.node_id, ready, wanted) {
            return false;
        }
        if wanted && !peers.iter().any(|(_, set)| set.manifest.complete()) {
            // That node may stop: a viewer of its own, a restart.
            self.want_later(key.0, RECHECK);
        }
        if ready > 0 {
            let _ = remove(dir).await;
        }
        if self.elsewhere.len() >= HELD_ELSEWHERE_MAX {
            self.elsewhere.clear();
        }
        self.elsewhere.insert(key, Instant::now());
        true
    }

    async fn is_held_elsewhere(&mut self, build: &Build) -> bool {
        let manifest = &build.stored.manifest;
        let key = (build.file.id, manifest.generation.clone());
        self.leave_to_a_peer(key, &build.dir, manifest.ready_tiles, build.wanted)
            .await
    }

    /// Fit one more set in the allotment, giving up the least recently used
    /// sets if this file has the better claim.
    async fn make_room(&self, file: &MediaFile, dir: &Path, stored: &Stored, wanted: bool) -> Room {
        let Some(budget) = crate::playback_cache::lookup(&self.deps.previews.root) else {
            return Room::Made;
        };
        let Ok(ceiling) = budget.ceiling_bytes().await else {
            return Room::Unknown;
        };
        let Ok(held) = entries(&self.deps.previews.root).await else {
            return Room::Unknown;
        };
        let need = u64::from(stored.manifest.tile_count) * TILE_BYTES;
        let claim = if wanted {
            SystemTime::now()
        } else {
            SystemTime::UNIX_EPOCH
                + Duration::from_secs(u64::try_from(file.scanned_at).unwrap_or(0))
        };
        let Some(victims) = victims(held, dir, need, allotment(ceiling), claim) else {
            return Room::Full;
        };
        for victim in victims {
            if remove(&victim).await.is_err() {
                return Room::Unknown;
            }
        }
        Room::Made
    }

    async fn run_build(&self, build: &mut Build, shutdown: &CancellationToken) -> Ended {
        if !build.wanted {
            // Asked first because it costs nothing, and given back at once:
            // the store and the storage may be slow to answer, and a viewer's
            // start must never wait for them behind this lane.
            if self.deps.transcode.admit_scrub_previews().await.is_none() {
                return Ended::Busy;
            }
            return self.run_registered(build, &Turn::default(), shutdown).await;
        }
        let turn = tokio::select! {
            turn = self.deps.transcode.wanted_scrub_previews_turn(LANE_WAIT) => turn,
            () = shutdown.cancelled() => None,
        };
        if turn.is_none() {
            return Ended::Busy;
        }
        // Kept while the store and the storage answer, so nobody gets ahead,
        // but not for long. No capacity is held meanwhile.
        let turn = Turn::new(turn);
        let run = self.run_registered(build, &turn, shutdown);
        tokio::pin!(run);
        tokio::select! {
            ended = &mut run => return ended,
            () = tokio::time::sleep(LANE_HOLD) => drop(super::locked(&turn).take()),
        }
        run.await
    }

    async fn run_registered(
        &self,
        build: &mut Build,
        turn: &Turn,
        shutdown: &CancellationToken,
    ) -> Ended {
        let store = Arc::clone(&self.deps.store);
        let Ok(coordinator) = StoreCoordinator::new(Arc::clone(&store), self.deps.node_id.clone())
        else {
            return Ended::Busy;
        };
        let class = if build.wanted {
            "scrub-read"
        } else {
            "idle-read"
        };
        let resource = format!("{class}:{}:0", self.deps.node_id);
        let Ok(LeaseClaim::Acquired(lease)) = coordinator.acquire(&resource, LEASE).await else {
            return Ended::Busy;
        };
        let (file_id, source_size, source_mtime) =
            (build.file.id, build.file.size, build.file.mtime);
        let owner = if build.wanted {
            BackgroundSourceOwner::ReadAttestation {
                lease,
                file_id,
                source_size,
                source_mtime,
            }
        } else {
            BackgroundSourceOwner::IdleReader {
                lease,
                file_id,
                source_size,
                source_mtime,
            }
        };
        let registered = store
            .register_background_source_custody(owner.clone(), crate::clock::clock_ms())
            .await;
        let Ok(BackgroundSourceRegistration::Registered(custody)) = registered else {
            crate::background_jobs::settle_read_lease(&store, &owner, None, false).await;
            // A file whose row changed can never register; the rest waits.
            return match store.get_file(build.file.id).await {
                Ok(Some(now)) if same_revision(&now, &build.file) => Ended::SourceTaken,
                Ok(_) => Ended::Stale,
                Err(_) => Ended::Busy,
            };
        };
        let ended = self.make_tiles(build, &owner, turn, shutdown).await;
        // Every child has been waited for, so nothing here reads the source,
        // and the lane is free again however long the store takes.
        crate::background_jobs::settle_read_lease(&store, &owner, Some(custody), true).await;
        ended
    }

    /// The lane and one thread: beside playback for a file a viewer opened,
    /// else only on a node with nothing to do.
    async fn admit(&self, wanted: bool, turn: &Turn) -> Option<FragmentAdmission> {
        let transcode = &self.deps.transcode;
        if !wanted {
            return transcode.admit_scrub_previews().await;
        }
        let kept = super::locked(turn).take();
        let turn = match kept {
            Some(turn) => turn,
            None => {
                transcode
                    .wanted_scrub_previews_turn(LANE_WAIT_AGAIN)
                    .await?
            }
        };
        transcode.admit_wanted_scrub_previews(turn).await
    }

    async fn make_tiles(
        &self,
        build: &mut Build,
        owner: &BackgroundSourceOwner,
        turn: &Turn,
        shutdown: &CancellationToken,
    ) -> Ended {
        // Held for the whole run, so nothing evicts sheets the manifest is
        // about to count.
        let Ok(_pin) = crate::playback_cache::pin(&build.dir) else {
            return Ended::Busy;
        };
        let ready = build.stored.manifest.ready_tiles;
        let on_disk = read_manifest(&build.dir).await;
        if ready > 0 && on_disk.is_none_or(|stored| stored.manifest.ready_tiles != ready) {
            return Ended::Stale;
        }
        let Ok(fence) = crate::source_fence::open_source_playback_fence(&build.file, None).await
        else {
            return Ended::Dropped("the file cannot be opened here");
        };
        let Some(admission) = self.admit(build.wanted, turn).await else {
            return Ended::Busy;
        };
        let _running = Running::start(&self.deps.previews);
        let until = Instant::now() + RUN;
        let wanted = build.wanted;
        // Cancelled by the watch below; every child is stopped through it.
        let stop = shutdown.child_token();
        let source_taken = async {
            loop {
                tokio::time::sleep(SOURCE_POLL).await;
                if !self
                    .deps
                    .store
                    .background_source_may_continue(owner.clone(), crate::clock::clock_ms())
                    .await
                    .unwrap_or(false)
                {
                    return;
                }
            }
        };
        let source_gone = std::sync::atomic::AtomicBool::new(false);
        let source_taken = async {
            source_taken.await;
            source_gone.store(true, std::sync::atomic::Ordering::Relaxed);
        };
        // Owns the lane, which is therefore free as soon as the work ends.
        let watch = async {
            self.wait_to_yield(&admission, wanted, source_taken, shutdown)
                .await;
            stop.cancel();
            tokio::time::sleep(KILL_GRACE).await;
            drop(admission);
            std::future::pending::<()>().await;
        };
        let work = async {
            while build.next_tile < build.stored.manifest.tile_count {
                if stop.is_cancelled() {
                    return Ended::Busy;
                }
                if Instant::now() >= until {
                    return Ended::Paused;
                }
                match self.one_tile(build, &stop).await {
                    Ok(()) => {}
                    Err(ended) => return ended,
                }
            }
            Ended::Finished
        };
        let ended = tokio::select! {
            ended = work => ended,
            () = watch => Ended::Busy,
        };
        if ended == Ended::Busy && source_gone.load(std::sync::atomic::Ordering::Relaxed) {
            return Ended::SourceTaken;
        }
        // A file replaced while it was read says nothing about the new one.
        if matches!(ended, Ended::Failed(_)) && !fence.unchanged().await {
            return Ended::Dropped("the file changed");
        }
        ended
    }

    /// Until someone else needs this node or the source, or it shuts down. The
    /// store is asked beside the local check, never in front of it.
    async fn wait_to_yield(
        &self,
        admission: &FragmentAdmission,
        wanted: bool,
        source_taken: impl std::future::Future<Output = ()>,
        shutdown: &CancellationToken,
    ) {
        let viewer = async {
            let mut local = tokio::time::interval(LOCAL_POLL);
            loop {
                local.tick().await;
                let transcode = &self.deps.transcode;
                if transcode.fragment_must_yield(admission)
                    || wanted && transcode.wanted_scrub_previews_must_wait()
                {
                    return;
                }
            }
        };
        tokio::select! {
            () = viewer => {}
            () = source_taken => {}
            () = shutdown.cancelled() => {}
        }
    }

    /// Decode the next tile, and write its sheet when it is the last on it.
    async fn one_tile(&self, build: &mut Build, stop: &CancellationToken) -> Result<(), Ended> {
        let frame = self.frame(build, stop).await?;
        let manifest = &mut build.stored.manifest;
        match frame {
            Some((width, height, pixels)) => {
                if manifest.tile_width == 0 {
                    (manifest.tile_width, manifest.tile_height) = (width, height);
                }
                if (manifest.tile_width, manifest.tile_height) == (width, height) {
                    build.last = pixels;
                } else {
                    build.failed += 1;
                }
            }
            None => build.failed += 1,
        }
        // The first frames may be undecodable; a file with none at all, or
        // with a tenth of its marks missing, does not get a set.
        let count = manifest.tile_count;
        let none_yet = manifest.ready_tiles == 0 && build.last.is_empty();
        if build.failed >= 5.max(count / 10) || (none_yet && build.failed >= 5) {
            return Err(Ended::Failed(format!(
                "{} of {} frames could not be decoded",
                build.failed,
                build.next_tile + 1
            )));
        }
        place(build);
        // The mark moves only once its sheet is written, so a run stopped
        // while writing takes this tile again and writes the sheet then.
        let made = build.next_tile + 1;
        if made.is_multiple_of(TILES_PER_SHEET) || made == count {
            self.finish_sheet(build, made, stop).await?;
        }
        build.next_tile = made;
        Ok(())
    }

    /// One frame as packed RGB, or `None` when the source has none there.
    async fn frame(
        &self,
        build: &mut Build,
        stop: &CancellationToken,
    ) -> Result<Option<(u32, u32, Vec<u8>)>, Ended> {
        let at = tile_mark_ms(
            &build.stored.manifest,
            build.next_tile,
            build.file.duration_ms.unwrap_or(0),
        );
        // Some streams mark no frame that decodes on its own, so the short way
        // finds nothing in them. Until one frame has come out, a miss is
        // tried again in full, and a file that needs that keeps to it.
        let ways: &[bool] = match (build.exact, build.last.is_empty()) {
            (true, _) => &[false],
            (false, true) => &[true, false],
            (false, false) => &[true],
        };
        for &keyframe in ways {
            let mut command = tile_command(
                &crate::ffmpeg::ffmpeg_bin(),
                &build.file.path,
                at,
                &build.filter,
                keyframe,
                &self.deps.runtime_cache,
            );
            let most = (TILE_BOX.0 * TILE_BOX.1 * 3 + 64) as usize;
            match run_child(&mut command, "scrub preview frame", most, stop).await {
                Child::Stopped | Child::Unstarted => return Err(Ended::Busy),
                Child::TimedOut => {
                    build.stalled += 1;
                    if build.stalled >= STALLS {
                        return Err(Ended::Dropped("the storage is not answering"));
                    }
                    return Ok(None);
                }
                Child::Output(bytes) => {
                    build.stalled = 0;
                    if let Some(frame) = parse_ppm(&bytes) {
                        build.exact = !keyframe;
                        return Ok(Some(frame));
                    }
                }
                Child::Failed(reason) => {
                    build.stalled = 0;
                    tracing::debug!(target: "plurxd::scrub_previews",
                        file_id = build.file.id, at, reason, "frame not decoded");
                }
            }
        }
        Ok(None)
    }

    async fn finish_sheet(
        &self,
        build: &mut Build,
        made: u32,
        stop: &CancellationToken,
    ) -> Result<(), Ended> {
        let index = (made - 1) / TILES_PER_SHEET;
        let size = (
            build.stored.manifest.tile_width * COLUMNS,
            build.stored.manifest.tile_height * ROWS,
        );
        let sheet = self.write_sheet(build, index, size, stop).await?;
        build.stored.bytes += sheet;
        build.stored.manifest.ready_tiles = made;
        build.stored.written_ms = crate::clock::clock_ms();
        write_manifest(&build.dir, &build.stored)
            .await
            .map_err(|_| Ended::Dropped("the cache cannot be written"))?;
        build.canvas.clear();
        self.set_building(Some(build));
        Ok(())
    }

    async fn write_sheet(
        &self,
        build: &Build,
        index: u32,
        size: (u32, u32),
        stop: &CancellationToken,
    ) -> Result<u64, Ended> {
        const UNWRITABLE: Ended = Ended::Dropped("the cache cannot be written");
        let raw = build.dir.join(".sheet.rgb");
        let room = build.canvas.len() as u64 + MAX_SHEET_BYTES as u64;
        let Ok(reservation) = crate::playback_cache::reserve(&build.dir, room).await else {
            return Err(Ended::Full);
        };
        tokio::fs::create_dir_all(&build.dir)
            .await
            .map_err(|_| UNWRITABLE)?;
        tokio::fs::write(&raw, &build.canvas)
            .await
            .map_err(|_| UNWRITABLE)?;
        let mut command = sheet_command(
            &crate::ffmpeg::ffmpeg_bin(),
            &raw,
            size,
            &self.deps.runtime_cache,
        );
        let child = run_child(&mut command, "scrub preview sheet", MAX_SHEET_BYTES, stop).await;
        let _ = tokio::fs::remove_file(&raw).await;
        let jpeg = match child {
            Child::Output(jpeg) if !jpeg.is_empty() && jpeg.len() < MAX_SHEET_BYTES => jpeg,
            Child::Stopped | Child::Unstarted => return Err(Ended::Busy),
            _ => return Err(Ended::Dropped("the sheet could not be encoded")),
        };
        let temporary = build.dir.join(".sheet.jpg");
        tokio::fs::write(&temporary, &jpeg)
            .await
            .map_err(|_| UNWRITABLE)?;
        tokio::fs::rename(&temporary, build.dir.join(format!("{index}.jpg")))
            .await
            .map_err(|_| UNWRITABLE)?;
        if let Some(reservation) = reservation {
            reservation.commit(jpeg.len() as u64);
        }
        Ok(jpeg.len() as u64)
    }
}

/// The turn on the background lane a run has not used yet.
type Turn = std::sync::Mutex<Option<tokio::sync::OwnedSemaphorePermit>>;

/// Says that the sweep has the lane, until dropped.
struct Running<'a>(&'a ScrubPreviews);

impl<'a> Running<'a> {
    fn start(previews: &'a ScrubPreviews) -> Self {
        previews
            .running
            .store(true, std::sync::atomic::Ordering::Relaxed);
        Self(previews)
    }
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        self.0
            .running
            .store(false, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Whether any node could make a set for this file now: it is long enough to
/// scrub through, has a picture, and is not still being written.
pub fn is_worth_making(file: &MediaFile) -> bool {
    file.duration_ms.unwrap_or(0) >= SHORTEST_MS
        && file.video_codec.is_some()
        && crate::clock::clock_ms() / 1000 - file.mtime >= SETTLED_SECS
}

/// Whether this node can: it has the renderer, did not fail before, and can
/// open the file. A node whose mount is missing or asleep says no.
pub async fn can_make_here(previews: &ScrubPreviews, file: &MediaFile) -> bool {
    let tools = crate::still_picture::tools().await;
    if tile_filter(file, tools).is_err() {
        return false;
    }
    let dir = previews.set_dir(file.id, &generation(file));
    if failed_recently(&failure_note(&dir, tools)).await {
        return false;
    }
    matches!(
        tokio::time::timeout(OPEN_WAIT, tokio::fs::File::open(&file.path)).await,
        Ok(Ok(_))
    )
}

fn same_revision(a: &MediaFile, b: &MediaFile) -> bool {
    a.size == b.size && a.mtime == b.mtime && a.path == b.path
}

/// Whether another node's set makes one here a duplicate. A finished set
/// always does. An unfinished one does while it is being worked on; when two
/// nodes started the same file, the one that got further finishes it, and of
/// two that got equally far the one with the lower id. For a
/// file a viewer `wanted`, a set nobody has added to lately does not count: its
/// node may be busy for hours, and this one was asked instead.
fn left_to_a_peer(
    peers: &[(String, HeldSet)],
    generation: &str,
    own_node: &str,
    ready_here: u32,
    wanted: bool,
) -> bool {
    peers.iter().any(|(node, set)| {
        set.manifest.generation == generation
            && (set.manifest.complete()
                || ((set.growing() || !wanted && set.idle_ms < ABANDONED_MS)
                    && (ready_here == 0
                        || set.manifest.ready_tiles > ready_here
                        || set.manifest.ready_tiles == ready_here && node.as_str() < own_node)))
    })
}

/// The least recently used entries to remove so `need` more bytes fit, or
/// `None` when that would take one used since this file's `claim`.
fn victims(
    mut held: Vec<super::SetUse>,
    dir: &Path,
    need: u64,
    allotment: u64,
    claim: SystemTime,
) -> Option<Vec<PathBuf>> {
    held.retain(|entry| entry.path != dir);
    held.sort_by_key(|entry| entry.last_used);
    let mut total = held
        .iter()
        .fold(need, |total, entry| total.saturating_add(entry.bytes));
    let mut victims = Vec::new();
    for entry in held {
        if total <= allotment {
            break;
        }
        if entry.last_used >= claim {
            return None;
        }
        total -= entry.bytes;
        victims.push(entry.path);
    }
    (total <= allotment).then_some(victims)
}

/// The middle of a tile's span, so the picture is at most half a step (and
/// the distance to a keyframe) from any position that shows it.
fn tile_mark_ms(manifest: &Manifest, tile: u32, duration_ms: i64) -> i64 {
    let start = i64::from(tile) * manifest.interval_ms;
    let end = (start + manifest.interval_ms).min(duration_ms).max(start);
    start + (end - start) / 2
}

/// Copy the current tile (the last good one, or black) onto the sheet.
fn place(build: &mut Build) {
    let manifest = &build.stored.manifest;
    if manifest.tile_width == 0 {
        // No frame yet, so no size: these cells stay black.
        return;
    }
    let (width, height) = (manifest.tile_width as usize, manifest.tile_height as usize);
    let across = width * COLUMNS as usize * 3;
    if build.canvas.is_empty() {
        build.canvas = vec![0; across * height * ROWS as usize];
    }
    if build.last.len() != width * height * 3 {
        return;
    }
    let cell = (build.next_tile % TILES_PER_SHEET) as usize;
    let left = cell % COLUMNS as usize * width * 3;
    let top = cell / COLUMNS as usize * height;
    for (row, line) in build.last.chunks_exact(width * 3).enumerate() {
        let start = (top + row) * across + left;
        build.canvas[start..start + line.len()].copy_from_slice(line);
    }
}

/// A binary PPM of one 8-bit RGB image: `P6`, width, height, 255, pixels.
fn parse_ppm(bytes: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    let mut rest = bytes;
    let mut field = || {
        let start = rest.iter().position(|byte| !byte.is_ascii_whitespace())?;
        let tail = &rest[start..];
        let end = tail.iter().position(u8::is_ascii_whitespace)?;
        rest = &tail[end..];
        std::str::from_utf8(&tail[..end]).ok()
    };
    if field()? != "P6" {
        return None;
    }
    let width: u32 = field()?.parse().ok()?;
    let height: u32 = field()?.parse().ok()?;
    if field()? != "255"
        || !(1..=TILE_BOX.0).contains(&width)
        || !(1..=TILE_BOX.0).contains(&height)
    {
        return None;
    }
    let pixels = rest.get(1..)?;
    (pixels.len() == width as usize * height as usize * 3).then(|| (width, height, pixels.to_vec()))
}

enum Child {
    Output(Vec<u8>),
    Failed(String),
    TimedOut,
    Stopped,
    /// ffmpeg is missing or being replaced, or the node is out of processes.
    /// That says nothing about the file.
    Unstarted,
}

/// Run one child to its end. Stopping or timing out kills it and waits for
/// it, so nothing is still reading when this returns.
async fn run_child(
    command: &mut tokio::process::Command,
    what: &'static str,
    most: usize,
    stop: &CancellationToken,
) -> Child {
    let child = match crate::ffmpeg::BoundedDiagnosticChild::spawn_piped_output(
        command,
        crate::process_control::ChildWork::background(what),
    ) {
        Ok(child) => child,
        Err(error) => {
            tracing::debug!(target: "plurxd::scrub_previews", %error, what, "child not started");
            return Child::Unstarted;
        }
    };
    let kill = stop.child_token();
    let output = child.output_bytes_cancellable(most + 1, &kill);
    tokio::pin!(output);
    let result = tokio::select! {
        result = &mut output => Some(result),
        () = tokio::time::sleep(FRAME_TIMEOUT) => None,
    };
    let Some(result) = result else {
        kill.cancel();
        let _ = output.await;
        return Child::TimedOut;
    };
    if stop.is_cancelled() {
        return Child::Stopped;
    }
    match result {
        Ok((status, bytes, _)) if status.success() && bytes.len() <= most => Child::Output(bytes),
        Ok((status, _, diagnostics)) => {
            Child::Failed(format!("ffmpeg exited {status}: {diagnostics}"))
        }
        Err(error) => Child::Failed(error.to_string()),
    }
}

/// The frame at a mark. `keyframe` takes the first frame after the seek, the
/// keyframe at or before the mark (in a transport stream, whose seek lands
/// between keyframes, the next one); otherwise everything up to the mark is
/// decoded.
///
/// The decoder is not told to skip other frames. That would halve the work on
/// 4K, but an HEVC decoder that sees only keyframes more than 128 frames apart
/// loses count of their order and shows the one after the next.
pub(super) fn tile_command(
    ffmpeg: &str,
    source: &Path,
    at_ms: i64,
    filter: &str,
    keyframe: bool,
    runtime_cache: &Path,
) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(ffmpeg);
    command.args(["-nostdin", "-hide_banner", "-loglevel", "error"]);
    if keyframe {
        command.arg("-noaccurate_seek");
    }
    command.args(["-ss", &format!("{}.{:03}", at_ms / 1000, at_ms % 1000)]);
    command.args(["-threads", "1", "-filter_threads", "1", "-i"]);
    command.arg(source);
    command.args([
        "-map",
        "0:V:0",
        "-an",
        "-sn",
        "-dn",
        "-frames:v",
        "1",
        "-vf",
    ]);
    command.arg(filter);
    // A keyframe before the mark has a time below zero, and an output of
    // constant frame rate drops those.
    command.args(["-fps_mode", "passthrough", "-threads", "1"]);
    command.args(["-f", "image2pipe", "-vcodec", "ppm", "pipe:1"]);
    command.stdin(std::process::Stdio::null());
    crate::producer_spawn::configure_ffmpeg_runtime(&mut command, runtime_cache);
    command
}

/// Encode a finished sheet of packed RGB.
pub(super) fn sheet_command(
    ffmpeg: &str,
    raw: &Path,
    (width, height): (u32, u32),
    runtime_cache: &Path,
) -> tokio::process::Command {
    let mut command = tokio::process::Command::new(ffmpeg);
    command.args(["-nostdin", "-hide_banner", "-loglevel", "error"]);
    command.args(["-threads", "1", "-filter_threads", "1"]);
    command.args(["-f", "rawvideo", "-pixel_format", "rgb24", "-video_size"]);
    command.args([&format!("{width}x{height}"), "-i"]);
    command.arg(raw);
    command.args(["-frames:v", "1", "-vf"]);
    command.arg("scale=out_color_matrix=bt601:out_range=pc,format=yuvj420p");
    command.args(["-threads", "1", "-q:v", SHEET_QUALITY]);
    command.args(["-f", "image2pipe", "-vcodec", "mjpeg", "pipe:1"]);
    command.stdin(std::process::Stdio::null());
    crate::producer_spawn::configure_ffmpeg_runtime(&mut command, runtime_cache);
    command
}

/// Beside the set, not in it, and named for the renderers this node had: a
/// new ffmpeg build gets another try.
fn failure_note(dir: &Path, tools: crate::still_picture::StillTools) -> PathBuf {
    let mut name = dir.file_name().unwrap_or_default().to_os_string();
    name.push(format!(
        ".failed-{}{}",
        u8::from(tools.zscale),
        u8::from(tools.dolby)
    ));
    dir.with_file_name(name)
}

async fn failed_recently(note: &Path) -> bool {
    tokio::fs::metadata(note)
        .await
        .ok()
        .and_then(|metadata| metadata.modified().ok())
        .is_some_and(|at| at.elapsed().is_ok_and(|age| age < FAILED_FOR))
}

async fn note_failure(note: &Path, reason: &str) {
    let reason = &reason.as_bytes()[..reason.len().min(1024)];
    let Ok(reservation) = crate::playback_cache::reserve(note, reason.len() as u64).await else {
        return;
    };
    if let Some(parent) = note.parent() {
        let _ = tokio::fs::create_dir_all(parent).await;
    }
    if tokio::fs::write(note, reason).await.is_ok() {
        if let Some(reservation) = reservation {
            reservation.commit(reason.len() as u64);
        }
    }
}

#[cfg(test)]
#[path = "sweep_tests.rs"]
mod tests;
