//! Scrub previews: small pictures of a video at even steps, so a client can
//! show where a scrub will land before it seeks.
//!
//! One *set* belongs to one revision of one file. It is a directory of JPEG
//! *sheets*, each a grid of tiles, and a manifest that says how a position
//! maps to a tile. Sets are made only by the idle sweep ([`sweep`]); a request
//! never decodes anything. The routes read what is here and otherwise answer
//! that there is nothing, which clients show as the time alone.
//!
//! Sets live in the node-local playback cache. They may fill up to a tenth of
//! `cache.max_gb` ([`allotment`]) and within that they are the last thing the
//! shared budget evicts: a sweep that lost its sets to every large playback
//! would decode the same library again and again. Beyond it they are ordinary
//! least-recently-used entries.

use std::collections::VecDeque;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use plurx_core::domain::MediaFile;
use serde::{Deserialize, Serialize};

use crate::playback_cache::{CacheCandidate, CacheOwner, PlaybackCacheBudget};
use crate::still_picture::{Ending, StillTools};

pub mod sweep;

/// Tiles across and down one sheet.
pub const COLUMNS: u32 = 5;
pub const ROWS: u32 = 5;
pub const TILES_PER_SHEET: u32 = COLUMNS * ROWS;
/// The box a tile fits in. A sheet is then at most 1600x900.
const TILE_BOX: (u32, u32) = (320, 180);
/// One tile every ten seconds; closer together for something short, further
/// apart for something so long that the set would grow without bound.
const INTERVAL_MS: i64 = 10_000;
const MIN_INTERVAL_MS: i64 = 2_000;
const SHORT_FILE_TILES: i64 = 120;
const MAX_TILES: i64 = 3_000;
const SHEET_QUALITY: &str = "5";
const MANIFEST: &str = "set.json";
/// Files a viewer asked for that have no complete set, oldest first out.
const WANTED_MAX: usize = 64;
/// How often serving a set moves it up the eviction order.
const TOUCH_EVERY: Duration = Duration::from_secs(60);
/// A set that got a sheet this recently is being worked on. A run writes one
/// every few seconds and the longest pause between runs is 30 s.
const GROWING_MS: i64 = 90 * 1000;
/// How often one open video may look for a node to make its pictures.
const PLACE_EVERY: Duration = Duration::from_secs(10);
/// A sheet is about 200 KB; anything near this is not one of ours.
pub const MAX_SHEET_BYTES: usize = 4 * 1024 * 1024;

pub fn cache_root(runtime_cache: &Path) -> PathBuf {
    runtime_cache.join("scrub-previews")
}

/// The part of the playback cache sets may keep.
pub fn allotment(ceiling: u64) -> u64 {
    ceiling / 10
}

/// Milliseconds between tiles of a file this long.
fn interval_ms(duration_ms: i64) -> i64 {
    div_ceil(duration_ms, SHORT_FILE_TILES)
        .clamp(MIN_INTERVAL_MS, INTERVAL_MS)
        .max(div_ceil(duration_ms, MAX_TILES))
}

fn div_ceil(value: i64, by: i64) -> i64 {
    value / by + i64::from(value % by != 0)
}

/// How a client finds the tile of a position. `tile = position / interval_ms`,
/// `sheet = tile / (columns * rows)`; a tile at or past `ready_tiles` has not
/// been made yet.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// Names this revision's sheets. A sheet under one generation never
    /// changes once `ready_tiles` covers it.
    pub generation: String,
    pub interval_ms: i64,
    pub tile_width: u32,
    pub tile_height: u32,
    pub columns: u32,
    pub rows: u32,
    pub tile_count: u32,
    pub ready_tiles: u32,
}

impl Manifest {
    /// The empty answer for a file without a set, with the generation one
    /// would have.
    fn planned(generation: String, duration_ms: i64) -> Self {
        let interval_ms = interval_ms(duration_ms);
        Self {
            generation,
            interval_ms,
            tile_width: 0,
            tile_height: 0,
            columns: COLUMNS,
            rows: ROWS,
            tile_count: u32::try_from(div_ceil(duration_ms, interval_ms))
                .unwrap_or(0)
                .max(1),
            ready_tiles: 0,
        }
    }

    pub fn complete(&self) -> bool {
        self.ready_tiles > 0 && self.ready_tiles >= self.tile_count
    }

    /// Whether this can be served as it is: a peer's answer is checked too.
    pub fn plausible(&self) -> bool {
        valid_generation(&self.generation)
            && self.interval_ms > 0
            && (1..=4096).contains(&self.tile_width)
            && (1..=4096).contains(&self.tile_height)
            && (1..=16).contains(&self.columns)
            && (1..=16).contains(&self.rows)
            && self.ready_tiles > 0
            && self.ready_tiles <= self.tile_count
            && i64::from(self.tile_count) <= MAX_TILES
    }

    /// Whether every tile of sheet `index` that will ever exist is there.
    pub fn has_sheet(&self, index: u32) -> bool {
        index
            .checked_mul(self.columns * self.rows)
            .is_some_and(|first| first < self.ready_tiles)
    }
}

/// What is on disk beside the sheets.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Stored {
    #[serde(flatten)]
    manifest: Manifest,
    /// Bytes of the finished sheets.
    bytes: u64,
    /// When the sweep last added a sheet, so another node can tell a set
    /// being made from one that was left behind.
    written_ms: i64,
}

/// A set as another node reports it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HeldSet {
    #[serde(flatten)]
    pub manifest: Manifest,
    /// Milliseconds since the last sheet was added.
    pub idle_ms: i64,
}

impl HeldSet {
    /// Unfinished, and somebody is adding to it.
    pub fn growing(&self) -> bool {
        !self.manifest.complete() && self.idle_ms < GROWING_MS
    }
}

pub fn valid_generation(value: &str) -> bool {
    value.len() == 16
        && value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Everything that decides what a tile looks like: the commands with every
/// tone-map branch, and the grid. A change makes every older set stale.
fn recipe() -> &'static [u8] {
    static RECIPE: OnceLock<Vec<u8>> = OnceLock::new();
    RECIPE.get_or_init(|| {
        let mut recipe = Vec::new();
        for (hdr, compat) in [
            (None, None),
            (Some("hdr10"), None),
            (Some("hlg"), None),
            (Some("dolby_vision"), None),
        ] {
            if let Ok(filter) = tile_filter_for(hdr, compat) {
                recipe.extend_from_slice(filter.as_bytes());
                recipe.push(0);
            }
        }
        let place = Path::new("p");
        for command in [
            sweep::tile_command("ffmpeg", place, 0, "f", true, place),
            sweep::sheet_command("ffmpeg", place, (1, 1), place),
        ] {
            for arg in command.as_std().get_args() {
                recipe.extend_from_slice(arg.as_encoded_bytes());
                recipe.push(0);
            }
        }
        recipe.extend_from_slice(
            format!(
                "{COLUMNS}x{ROWS}/{INTERVAL_MS}/{MIN_INTERVAL_MS}/{SHORT_FILE_TILES}/{MAX_TILES}"
            )
            .as_bytes(),
        );
        recipe
    })
}

fn tile_filter_for(
    hdr: Option<&str>,
    compat: Option<i64>,
) -> Result<String, crate::still_picture::NoRenderer> {
    crate::still_picture::filter_for(
        &crate::still_picture::Picture {
            hdr,
            compat,
            peak_nits: 1000,
            high_definition: true,
        },
        &tile_scale(),
        Ending::Rgb,
        StillTools {
            zscale: true,
            dolby: true,
        },
    )
}

/// The filter that turns one frame of `file` into a tile.
fn tile_filter(
    file: &MediaFile,
    tools: StillTools,
) -> Result<String, crate::still_picture::NoRenderer> {
    crate::still_picture::filter(file, &tile_scale(), Ending::Rgb, tools)
}

/// Fit the picture, in its display shape, inside the tile box.
fn tile_scale() -> String {
    let (width, height) = TILE_BOX;
    format!(
        "'if(gte(dar,{width}/{height}),{width},2*trunc({height}*dar/2))':\
         'if(gte(dar,{width}/{height}),2*trunc({width}/dar/2),{height})'"
    )
}

/// Names one revision of a file under the current recipe.
pub fn generation(file: &MediaFile) -> String {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    digest.update(recipe());
    digest.update(file.size.to_be_bytes());
    digest.update(file.mtime.to_be_bytes());
    digest.update(file.duration_ms.unwrap_or(0).to_be_bytes());
    // A later probe may learn that the same bytes are Dolby Vision. What this
    // node's tools can do is left out: every node must name a set alike.
    for dolby in [true, false] {
        let tools = StillTools {
            zscale: true,
            dolby,
        };
        digest.update(tile_filter(file, tools).unwrap_or_default());
        digest.update([0]);
    }
    hex::encode(&digest.finalize()[..8])
}

/// What the Playback settings card reports.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Snapshot {
    pub sets_built: u64,
    pub sets_failed: u64,
    pub sheets_served: u64,
    /// The file being made now, with its tiles ready and total.
    pub building: Option<(i64, u32, u32)>,
    /// Why the last run made nothing more, until one does.
    pub waiting: Option<Waiting>,
}

/// What the sweep is waiting for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Waiting {
    /// A viewer or another job has this node.
    Node,
    /// The media root has no room for another reader, or playback needs it.
    Source,
}

/// This node's sets, shared by the routes and the sweep.
pub struct ScrubPreviews {
    root: PathBuf,
    wanted: Mutex<VecDeque<i64>>,
    wake: tokio::sync::Notify,
    sets_built: AtomicU64,
    sets_failed: AtomicU64,
    sheets_served: AtomicU64,
    building: Mutex<Option<(i64, u32, u32)>>,
    waiting: Mutex<Option<Waiting>>,
    /// The files being made for viewers, between their runs too.
    engaged: Mutex<Vec<i64>>,
    /// The sweep holds this node's background lane now.
    running: AtomicBool,
    /// Videos a node was looked for lately, and when.
    placed: Mutex<VecDeque<(i64, Instant)>>,
}

fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl ScrubPreviews {
    pub fn new(runtime_cache: &Path) -> Arc<Self> {
        Arc::new(Self {
            root: cache_root(runtime_cache),
            wanted: Mutex::default(),
            wake: tokio::sync::Notify::new(),
            sets_built: AtomicU64::new(0),
            sets_failed: AtomicU64::new(0),
            sheets_served: AtomicU64::new(0),
            building: Mutex::new(None),
            waiting: Mutex::new(None),
            engaged: Mutex::default(),
            running: AtomicBool::new(false),
            placed: Mutex::default(),
        })
    }

    /// Include the sets in shared playback eviction.
    pub fn register_playback_cache(self: &Arc<Self>, budget: &Arc<PlaybackCacheBudget>) {
        budget.register(Arc::new(SetCache {
            root: self.root.clone(),
            budget: Arc::downgrade(budget),
        }));
    }

    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            sets_built: self.sets_built.load(Ordering::Relaxed),
            sets_failed: self.sets_failed.load(Ordering::Relaxed),
            sheets_served: self.sheets_served.load(Ordering::Relaxed),
            building: *locked(&self.building),
            waiting: *locked(&self.waiting),
        }
    }

    /// Finished sets, unfinished sets and bytes on this node.
    pub async fn footprint(&self) -> (u64, u64, u64) {
        let sets = sets(&self.root).await.unwrap_or_default();
        let complete = sets.iter().filter(|set| set.complete).count() as u64;
        (
            complete,
            sets.len() as u64 - complete,
            sets.iter().map(|set| set.bytes).sum(),
        )
    }

    /// Make this file next: a viewer opened it and it has no complete set.
    pub fn want(&self, file_id: i64) {
        let mut wanted = locked(&self.wanted);
        if wanted.contains(&file_id) {
            return;
        }
        if wanted.len() == WANTED_MAX {
            wanted.pop_front();
        }
        wanted.push_back(file_id);
        drop(wanted);
        self.wake.notify_one();
    }

    /// Whether to look for a node to make this file's pictures now. A player
    /// asks again while a set is unfinished, and each look asks other nodes.
    pub fn may_place(&self, file_id: i64) -> bool {
        let mut placed = locked(&self.placed);
        placed.retain(|(_, at)| at.elapsed() < PLACE_EVERY);
        if placed.len() >= WANTED_MAX || placed.iter().any(|(id, _)| *id == file_id) {
            return false;
        }
        placed.push_back((file_id, Instant::now()));
        true
    }

    /// Whether this node could start on a video now without running beside a
    /// viewer or behind another job. What the sweep does for nobody in
    /// particular makes way, so it does not count.
    pub fn is_free_for(&self, transcode: &crate::transcode::TranscodeManager, file: i64) -> bool {
        let engaged = locked(&self.engaged).clone();
        if !engaged.is_empty() {
            return engaged.contains(&file);
        }
        if locked(&self.wanted).iter().any(|id| *id != file) {
            return false;
        }
        self.running.load(Ordering::Relaxed) || transcode.fragment_worker_may_start()
    }

    fn next_wanted(&self) -> Option<i64> {
        locked(&self.wanted).pop_front()
    }

    fn set_dir(&self, file_id: i64, generation: &str) -> PathBuf {
        self.root.join(format!("{file_id}-{generation}"))
    }

    /// The answer when no node has a set.
    pub fn nothing(file: &MediaFile) -> Manifest {
        Manifest::planned(generation(file), file.duration_ms.unwrap_or(0).max(0))
    }

    /// This node's set for the current revision of `file`, if it has one with
    /// at least one sheet.
    pub async fn held(&self, file: &MediaFile) -> Option<HeldSet> {
        let dir = self.set_dir(file.id, &generation(file));
        let stored = read_manifest(&dir).await?;
        if !stored.manifest.plausible() {
            return None;
        }
        touch(&dir).await;
        Some(HeldSet {
            idle_ms: crate::clock::clock_ms()
                .saturating_sub(stored.written_ms)
                .max(0),
            manifest: stored.manifest,
        })
    }

    /// One sheet, and the pin that keeps the set while its body is sent.
    pub async fn sheet(
        &self,
        file: &MediaFile,
        generation: &str,
        index: u32,
    ) -> io::Result<Option<(Vec<u8>, Option<crate::playback_cache::CachePin>)>> {
        if generation != self::generation(file) {
            return Ok(None);
        }
        let dir = self.set_dir(file.id, generation);
        let path = dir.join(format!("{index}.jpg"));
        let pin = crate::playback_cache::pin(&path)?;
        match tokio::fs::read(&path).await {
            Ok(bytes) => {
                self.sheets_served.fetch_add(1, Ordering::Relaxed);
                touch(&dir).await;
                Ok(Some((bytes, pin)))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }
}

async fn read_manifest(dir: &Path) -> Option<Stored> {
    let bytes = tokio::fs::read(dir.join(MANIFEST)).await.ok()?;
    serde_json::from_slice(&bytes).ok()
}

/// Publish a manifest by rename, so a reader never sees half of one.
async fn write_manifest(dir: &Path, stored: &Stored) -> io::Result<()> {
    let bytes = serde_json::to_vec(stored).map_err(io::Error::other)?;
    let temporary = dir.join(format!(".{MANIFEST}"));
    tokio::fs::write(&temporary, bytes).await?;
    tokio::fs::rename(&temporary, dir.join(MANIFEST)).await
}

/// The manifest's modification time is the set's last use.
async fn touch(dir: &Path) {
    let path = dir.join(MANIFEST);
    let _ = tokio::task::spawn_blocking(move || -> io::Result<()> {
        let used = std::fs::metadata(&path)?.modified()?;
        if used.elapsed().is_ok_and(|age| age >= TOUCH_EVERY) {
            std::fs::File::options()
                .write(true)
                .open(&path)?
                .set_modified(SystemTime::now())?;
        }
        Ok(())
    })
    .await;
}

/// One entry under the root: a set, or the note that a file cannot have one.
#[derive(Clone, Debug)]
struct SetUse {
    path: PathBuf,
    file_id: i64,
    bytes: u64,
    last_used: SystemTime,
    complete: bool,
    is_set: bool,
}

/// Every entry under `root`. Bounded by the allotment: a set is megabytes.
async fn entries(root: &Path) -> io::Result<Vec<SetUse>> {
    let mut listing = match tokio::fs::read_dir(root).await {
        Ok(listing) => listing,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut found = Vec::new();
    while let Some(entry) = listing.next_entry().await? {
        let path = entry.path();
        let Ok(metadata) = tokio::fs::symlink_metadata(&path).await else {
            continue;
        };
        let name = entry.file_name();
        let Some(file_id) = name
            .to_str()
            .and_then(|name| name.split_once('-'))
            .and_then(|(id, _)| id.parse::<i64>().ok())
        else {
            continue;
        };
        if metadata.is_file() {
            found.push(SetUse {
                path,
                file_id,
                bytes: metadata.len(),
                last_used: metadata.modified()?,
                complete: false,
                is_set: false,
            });
        } else if metadata.is_dir() {
            let stored = read_manifest(&path).await;
            let used = tokio::fs::metadata(path.join(MANIFEST))
                .await
                .and_then(|manifest| manifest.modified())
                .or_else(|_| metadata.modified())?;
            found.push(SetUse {
                path,
                file_id,
                bytes: stored.as_ref().map_or(0, |stored| stored.bytes),
                last_used: used,
                complete: stored.is_some_and(|stored| stored.manifest.complete()),
                is_set: true,
            });
        }
    }
    Ok(found)
}

async fn sets(root: &Path) -> io::Result<Vec<SetUse>> {
    let mut entries = entries(root).await?;
    entries.retain(|entry| entry.is_set);
    Ok(entries)
}

/// Remove one entry unless something is reading it.
async fn remove(entry: &Path) -> io::Result<()> {
    let _fence = crate::playback_cache::begin_eviction(entry)?;
    remove_entry(entry).await.map(|_| ())
}

async fn remove_entry(entry: &Path) -> io::Result<bool> {
    let removed = match tokio::fs::symlink_metadata(entry).await {
        Ok(metadata) if metadata.is_dir() => {
            // First, so an interrupted removal never leaves a manifest that
            // counts sheets which are gone.
            match tokio::fs::remove_file(entry.join(MANIFEST)).await {
                Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
                _ => tokio::fs::remove_dir_all(entry).await,
            }
        }
        Ok(_) => tokio::fs::remove_file(entry).await,
        Err(error) => Err(error),
    };
    match removed {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

struct SetCache {
    root: PathBuf,
    budget: std::sync::Weak<PlaybackCacheBudget>,
}

/// The eviction order the shared budget sees: sets beyond `allotment` at their
/// real last use, the most recently used ones that fit within it last of all.
fn eviction_order(
    mut entries: Vec<SetUse>,
    allotment: u64,
    now: SystemTime,
) -> Vec<CacheCandidate> {
    entries.sort_by_key(|entry| std::cmp::Reverse(entry.last_used));
    let mut kept = 0u64;
    entries
        .into_iter()
        .map(|entry| {
            kept = kept.saturating_add(entry.bytes);
            CacheCandidate {
                path: entry.path,
                last_used: if kept <= allotment {
                    now
                } else {
                    entry.last_used
                },
            }
        })
        .collect()
}

#[async_trait::async_trait]
impl CacheOwner for SetCache {
    async fn candidates(&self) -> io::Result<Vec<CacheCandidate>> {
        let ceiling = self
            .budget
            .upgrade()
            .map_or(0, |budget| budget.last_known_ceiling());
        Ok(eviction_order(
            entries(&self.root).await?,
            allotment(ceiling),
            SystemTime::now(),
        ))
    }

    async fn evict(&self, candidate: &CacheCandidate) -> io::Result<bool> {
        if candidate.path.parent() != Some(self.root.as_path()) {
            return Ok(false);
        }
        remove_entry(&candidate.path).await
    }
}
