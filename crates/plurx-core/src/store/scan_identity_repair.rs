//! Deterministic catalogue-only planning for duplicate show identity repair.
//!
//! The database backends produce one bounded [`IdentityRepairSnapshot`]. This
//! module never reads storage or mutates rows: it validates the snapshot and
//! turns it into the complete set of moves, watch copies, retirements and
//! blockers that an administrator approves.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::StoreError;

pub const IDENTITY_REPAIR_SHOWS_MIN: usize = 2;
pub const IDENTITY_REPAIR_SHOWS_MAX: usize = 32;
pub const IDENTITY_REPAIR_SEASONS_MAX: usize = 512;
pub const IDENTITY_REPAIR_EPISODES_MAX: usize = 4_096;
pub const IDENTITY_REPAIR_FILES_MAX: usize = 8_192;
pub const IDENTITY_REPAIR_WATCHES_MAX: usize = 16_384;
pub const IDENTITY_REPAIR_PLAN_BYTES_MAX: usize = 2 * 1024 * 1024;

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct IdentityRepairItem {
    pub id: i64,
    pub library_id: i64,
    pub kind: String,
    pub parent_id: Option<i64>,
    pub imdb_id: Option<String>,
    pub year: Option<i64>,
    pub tmdb_id: Option<i64>,
    pub season_number: Option<i64>,
    pub episode_number: Option<i64>,
    pub added_at: i64,
    /// Canonical JSON array of every stored item column. It is part of the
    /// preimage even when the planner does not interpret the field.
    pub row: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct IdentityRepairFile {
    pub id: i64,
    pub item_id: i64,
    pub path: String,
    pub size: i64,
    pub mtime: i64,
    /// Canonical JSON array of every stored file column.
    pub row: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct IdentityRepairWatch {
    pub user_id: i64,
    pub item_id: i64,
    pub position_ms: i64,
    pub duration_ms: Option<i64>,
    pub watched: bool,
    pub updated_at: i64,
    pub signal_phase: i64,
    pub signal_watched: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct IdentityRepairBlocker {
    pub code: String,
    pub detail: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct IdentityRepairSnapshot {
    pub library_id: i64,
    pub library_kind: String,
    pub library_paths: String,
    pub library_anime: bool,
    pub input_show_ids: Vec<i64>,
    pub items: Vec<IdentityRepairItem>,
    pub files: Vec<IdentityRepairFile>,
    pub watches: Vec<IdentityRepairWatch>,
    /// Owners discovered from exact parser-derived directory evidence.
    pub directory_owner_ids: Vec<i64>,
    /// Exact path/owner evidence from the conservative range, checked atomically during apply.
    pub directory_guard_rows: Vec<String>,
    /// Canonical rows from every dependency class checked by the backend.
    /// Empty derived classification rows are intentionally omitted.
    pub dependency_rows: Vec<String>,
    pub blockers: Vec<IdentityRepairBlocker>,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct IdentityRepairItemMove {
    pub item_id: i64,
    pub expected_parent_id: i64,
    pub new_parent_id: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct IdentityRepairFileMove {
    pub file_id: i64,
    pub expected_item_id: i64,
    pub new_item_id: i64,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct IdentityRepairWatchCopy {
    pub user_id: i64,
    pub source_item_id: i64,
    pub destination_item_id: i64,
    pub state: IdentityRepairWatch,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct IdentityRepairWatchConflict {
    pub user_id: i64,
    pub source_item_id: i64,
    pub destination_item_id: i64,
    pub source: IdentityRepairWatch,
    pub destination: IdentityRepairWatch,
    pub resolution: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
pub struct IdentityRepairCounts {
    pub shows: usize,
    pub seasons: usize,
    pub episodes: usize,
    pub files: usize,
    pub watches: usize,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct IdentityRepairPlan {
    pub version: u32,
    pub library_id: i64,
    pub source_directory: Option<String>,
    pub survivor_show_id: Option<i64>,
    pub input_show_ids: Vec<i64>,
    pub item_moves: Vec<IdentityRepairItemMove>,
    pub file_moves: Vec<IdentityRepairFileMove>,
    pub retired_item_ids: Vec<i64>,
    pub watch_copies: Vec<IdentityRepairWatchCopy>,
    pub watch_conflicts: Vec<IdentityRepairWatchConflict>,
    pub reference_summary: BTreeMap<String, usize>,
    pub blockers: Vec<IdentityRepairBlocker>,
    pub before_counts: IdentityRepairCounts,
    pub expected_after_counts: IdentityRepairCounts,
    pub file_availability: String,
    pub fingerprint: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum IdentityRepairOutcome {
    Applied,
    AlreadyApplied,
    Stale,
}

impl IdentityRepairPlan {
    pub fn ready(&self) -> bool {
        self.blockers.is_empty()
    }
}

fn blocker(code: &str, detail: impl Into<String>) -> IdentityRepairBlocker {
    IdentityRepairBlocker {
        code: code.to_owned(),
        detail: detail.into(),
    }
}

fn watch_state_eq(left: &IdentityRepairWatch, right: &IdentityRepairWatch) -> bool {
    left.position_ms == right.position_ms
        && left.duration_ms == right.duration_ms
        && left.watched == right.watched
        && left.updated_at == right.updated_at
        && left.signal_phase == right.signal_phase
        && left.signal_watched == right.signal_watched
}

fn parent<'a>(items: &'a BTreeMap<i64, &'a IdentityRepairItem>, id: i64) -> Option<i64> {
    items.get(&id).and_then(|item| item.parent_id)
}

/// Retain the row carrying the complete provider identity at each level.
/// Contradictions, or complementary IDs that cannot survive on one existing
/// item, need an explicit match before the catalogue can retire anything.
fn retained_owner<'a>(
    group: &[&'a IdentityRepairItem],
    preferred_parent: Option<i64>,
    blockers: &mut Vec<IdentityRepairBlocker>,
) -> &'a IdentityRepairItem {
    let preferred = group
        .iter()
        .copied()
        .min_by_key(|item| (item.parent_id != preferred_parent, item.added_at, item.id))
        .expect("nonempty identity group");
    let tmdb = group.iter().find_map(|item| item.tmdb_id);
    let imdb = group
        .iter()
        .filter_map(|item| item.imdb_id.as_deref())
        .find(|id| !id.is_empty());
    let compatible = |item: &&IdentityRepairItem| {
        item.tmdb_id == tmdb && imdb.is_none_or(|id| item.imdb_id.as_deref() == Some(id))
    };
    if group.iter().any(|item| {
        item.tmdb_id.is_some() && item.tmdb_id != tmdb
            || item
                .imdb_id
                .as_deref()
                .is_some_and(|id| !id.is_empty() && Some(id) != imdb)
    }) {
        blockers.push(blocker(
            "conflicting_provider_ids",
            format!(
                "incompatible {} IDs near item {}",
                preferred.kind, preferred.id
            ),
        ));
    }
    group
        .iter()
        .copied()
        .filter(compatible)
        .min_by_key(|item| (item.parent_id != preferred_parent, item.added_at, item.id))
        .unwrap_or_else(|| {
            blockers.push(blocker(
                "split_provider_ids",
                format!("no {} carries the full provider identity", preferred.kind),
            ));
            preferred
        })
}

/// Validate and deterministically plan one bounded duplicate-show repair.
pub fn plan_identity_repair(
    mut snapshot: IdentityRepairSnapshot,
) -> Result<IdentityRepairPlan, StoreError> {
    snapshot.input_show_ids.sort_unstable();
    snapshot.items.sort_by_key(|item| item.id);
    snapshot.files.sort_by_key(|file| file.id);
    snapshot
        .watches
        .sort_by_key(|watch| (watch.item_id, watch.user_id));
    snapshot.directory_owner_ids.sort_unstable();
    snapshot.directory_owner_ids.dedup();
    snapshot.directory_guard_rows.sort_unstable();
    snapshot.directory_guard_rows.dedup();
    snapshot.dependency_rows.sort();
    snapshot
        .blockers
        .sort_by(|left, right| (&left.code, &left.detail).cmp(&(&right.code, &right.detail)));

    let mut blockers = snapshot.blockers.clone();
    if snapshot.library_kind != "shows" {
        blockers.push(blocker(
            "library_not_shows",
            "identity repair is limited to Shows libraries",
        ));
    }
    if !(IDENTITY_REPAIR_SHOWS_MIN..=IDENTITY_REPAIR_SHOWS_MAX)
        .contains(&snapshot.input_show_ids.len())
    {
        blockers.push(blocker(
            "invalid_show_count",
            format!("expected {IDENTITY_REPAIR_SHOWS_MIN}..={IDENTITY_REPAIR_SHOWS_MAX} show IDs"),
        ));
    }
    if snapshot
        .input_show_ids
        .windows(2)
        .any(|pair| pair[0] == pair[1])
    {
        blockers.push(blocker("duplicate_show_id", "show IDs must be unique"));
    }

    let items = snapshot
        .items
        .iter()
        .map(|item| (item.id, item))
        .collect::<BTreeMap<_, _>>();
    let shows = snapshot
        .input_show_ids
        .iter()
        .filter_map(|id| items.get(id).copied())
        .collect::<Vec<_>>();
    if shows.len() != snapshot.input_show_ids.len()
        || shows.iter().any(|show| {
            show.kind != "show"
                || show.library_id != snapshot.library_id
                || show.parent_id.is_some()
        })
    {
        blockers.push(blocker(
            "invalid_show_set",
            "every requested ID must be a top-level show in the requested library",
        ));
    }
    let known_tmdb = shows
        .iter()
        .filter_map(|show| show.tmdb_id)
        .collect::<BTreeSet<_>>();
    if known_tmdb.len() > 1 {
        blockers.push(blocker(
            "conflicting_show_tmdb_ids",
            "requested shows have different non-null TMDB IDs",
        ));
    }

    let known_years = shows
        .iter()
        .filter_map(|show| show.year)
        .collect::<BTreeSet<_>>();
    if known_years.len() > 1 {
        blockers.push(blocker(
            "conflicting_show_years",
            "shows disagree on their premiere year",
        ));
    }
    let shared_provider = shows.first().is_some_and(|first| {
        first
            .tmdb_id
            .is_some_and(|id| shows.iter().all(|show| show.tmdb_id == Some(id)))
            || first.imdb_id.as_deref().is_some_and(|id| {
                !id.is_empty() && shows.iter().all(|show| show.imdb_id.as_deref() == Some(id))
            })
    });
    let seasons = snapshot
        .items
        .iter()
        .filter(|item| item.kind == "season")
        .collect::<Vec<_>>();
    let episodes = snapshot
        .items
        .iter()
        .filter(|item| item.kind == "episode")
        .collect::<Vec<_>>();
    if seasons.len() > IDENTITY_REPAIR_SEASONS_MAX
        || episodes.len() > IDENTITY_REPAIR_EPISODES_MAX
        || snapshot.files.len() > IDENTITY_REPAIR_FILES_MAX
        || snapshot.watches.len() > IDENTITY_REPAIR_WATCHES_MAX
    {
        return Err(StoreError::Task("repair_too_large".to_owned()));
    }

    let requested = snapshot
        .input_show_ids
        .iter()
        .copied()
        .collect::<BTreeSet<_>>();
    let omitted = snapshot
        .directory_owner_ids
        .iter()
        .copied()
        .filter(|id| !requested.contains(id))
        .collect::<Vec<_>>();
    if !omitted.is_empty() {
        blockers.push(blocker(
            "incomplete_directory_owner_set",
            format!("include directory owners {omitted:?} in a new preview"),
        ));
    }

    let mut source_directories = BTreeSet::new();
    let mut release_years = known_years;
    let mut shows_with_source_evidence = BTreeSet::new();
    for file in &snapshot.files {
        let path = std::path::Path::new(&file.path);
        let parsed = if snapshot.library_anime {
            crate::scan::parse::parse_anime_episode(path)
        } else {
            crate::scan::parse::parse_episode(path)
        }
        .ok();
        if let Some(value) = &parsed {
            let episode = items.get(&file.item_id);
            let season = episode
                .and_then(|episode| episode.parent_id)
                .and_then(|id| items.get(&id));
            if episode.and_then(|item| item.episode_number) != Some(i64::from(value.episode))
                || season.and_then(|item| item.season_number) != Some(i64::from(value.season))
            {
                blockers.push(blocker(
                    "episode_number_mismatch",
                    format!(
                        "file {} and catalogue disagree on season or episode",
                        file.id
                    ),
                ));
            }
            for marker in crate::scan::parse::release_markers(path, snapshot.library_anime) {
                if !marker.covers(value.season, value.episode) {
                    blockers.push(blocker(
                        "release_number_mismatch",
                        format!("file {} and its release folder disagree", file.id),
                    ));
                }
                let (alias, _) = crate::scan::parse::series_name(&marker.prefix);
                if alias.is_empty() {
                    continue;
                }
                let folder = value
                    .source_directory
                    .as_deref()
                    .and_then(std::path::Path::file_name)
                    .and_then(|name| name.to_str())
                    .unwrap_or_default();
                let year = crate::scan::parse::release_year(&marker.prefix, folder);
                release_years.extend(year.map(i64::from));
                if release_years.len() > 1 {
                    blockers.push(blocker(
                        "conflicting_release_year",
                        format!("file {} has a different series year", file.id),
                    ));
                }
                if !shared_provider
                    && value.source_directory.as_ref().is_some_and(|folder| {
                        let family = super::directory_family_identity(&folder.to_string_lossy());
                        let name = std::path::Path::new(&family)
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or_default();
                        let (title, _) = crate::scan::parse::series_name(name);
                        !crate::scan::parse::same_title_words(&title, &alias)
                    })
                {
                    blockers.push(blocker("unverified_series_alias", format!(
                        "file {} names another series; confirm the same provider identity on every show first", file.id)));
                }
            }
        }
        let evidence = parsed.and_then(|value| {
            value.source_directory.or_else(|| {
                // Different aliases in an ordinary flat folder are not by
                // themselves evidence. This exception requires matching IDs on
                // *every* show and still runs the root and omitted-owner guards.
                shared_provider
                    .then(|| {
                        crate::scan::parse::flat_series_parent(path)
                            .map(std::path::Path::to_path_buf)
                    })
                    .flatten()
            })
        });
        match evidence {
            Some(directory) => {
                let roots = serde_json::from_str::<Vec<String>>(&snapshot.library_paths)
                    .unwrap_or_default();
                if roots
                    .iter()
                    .any(|root| directory == std::path::Path::new(root))
                {
                    blockers.push(blocker(
                        "invalid_source_directory",
                        "a physical show directory equals a library root",
                    ));
                }
                source_directories.insert(super::directory_family_identity(
                    &directory.to_string_lossy(),
                ));
                let show_id = items
                    .get(&file.item_id)
                    .and_then(|episode| episode.parent_id)
                    .and_then(|season_id| items.get(&season_id))
                    .and_then(|season| season.parent_id);
                if let Some(show_id) = show_id {
                    shows_with_source_evidence.insert(show_id);
                }
            }
            None => blockers.push(blocker(
                "missing_source_directory",
                format!("file {} has no recognized show directory", file.id),
            )),
        }
    }
    if source_directories.len() != 1 {
        blockers.push(blocker(
            "mixed_source_directories",
            "all selected shows and files must have one recognized source directory",
        ));
    }
    let source_directory = (source_directories.len() == 1)
        .then(|| source_directories.into_iter().next())
        .flatten();
    let missing_evidence = requested
        .difference(&shows_with_source_evidence)
        .copied()
        .collect::<Vec<_>>();
    if !missing_evidence.is_empty() {
        blockers.push(blocker(
            "missing_show_source_evidence",
            format!("requested shows {missing_evidence:?} have no exact-directory file evidence"),
        ));
    }
    let configured_roots =
        serde_json::from_str::<Vec<String>>(&snapshot.library_paths).unwrap_or_default();
    if let Some(directory) = source_directory.as_deref() {
        let directory = std::path::Path::new(directory);
        let strictly_below_root = configured_roots.iter().any(|root| {
            let root = std::path::Path::new(root);
            directory != root && directory.starts_with(root)
        });
        let equals_any_root = configured_roots
            .iter()
            .any(|root| directory == std::path::Path::new(root));
        if configured_roots.is_empty() || equals_any_root || !strictly_below_root {
            blockers.push(blocker(
                "invalid_source_directory",
                "the common source directory must be strictly below a configured library root",
            ));
        }
    }

    let before_counts = IdentityRepairCounts {
        shows: shows.len(),
        seasons: seasons.len(),
        episodes: episodes.len(),
        files: snapshot.files.len(),
        watches: snapshot.watches.len(),
    };

    let mut item_moves = Vec::new();
    let mut file_moves = Vec::new();
    let mut retired = BTreeSet::new();
    let mut episode_mapping = BTreeMap::<i64, i64>::new();
    let survivor = (!shows.is_empty()).then(|| retained_owner(&shows, None, &mut blockers));

    if let Some(survivor) = survivor {
        let mut seasons_by_number = BTreeMap::<i64, Vec<&IdentityRepairItem>>::new();
        for season in &seasons {
            let Some(number) = season.season_number else {
                blockers.push(blocker(
                    "missing_season_number",
                    format!("season {} has no season number", season.id),
                ));
                continue;
            };
            let Some(show_id) = season.parent_id else {
                blockers.push(blocker(
                    "broken_ancestry",
                    format!("season {} has no show parent", season.id),
                ));
                continue;
            };
            if !requested.contains(&show_id) || season.library_id != snapshot.library_id {
                blockers.push(blocker(
                    "broken_ancestry",
                    format!("season {} is outside the selected shows", season.id),
                ));
                continue;
            }
            seasons_by_number.entry(number).or_default().push(season);
        }

        for (number, mut group) in seasons_by_number {
            group.sort_by_key(|season| (season.added_at, season.id));
            let distinct_season_parents = group
                .iter()
                .filter_map(|season| season.parent_id)
                .collect::<BTreeSet<_>>();
            if distinct_season_parents.len() != group.len() {
                blockers.push(blocker(
                    "duplicate_season_number",
                    format!("season {number} is duplicated under one show"),
                ));
                continue;
            }
            let retained_season = retained_owner(&group, Some(survivor.id), &mut blockers);
            if retained_season.parent_id != Some(survivor.id) {
                item_moves.push(IdentityRepairItemMove {
                    item_id: retained_season.id,
                    expected_parent_id: retained_season.parent_id.unwrap_or_default(),
                    new_parent_id: survivor.id,
                });
            }

            let mut episodes_by_number = BTreeMap::<i64, Vec<&IdentityRepairItem>>::new();
            for season in &group {
                for episode in episodes
                    .iter()
                    .filter(|episode| episode.parent_id == Some(season.id))
                {
                    let Some(episode_number) = episode.episode_number else {
                        blockers.push(blocker(
                            "missing_episode_number",
                            format!("episode {} has no episode number", episode.id),
                        ));
                        continue;
                    };
                    episodes_by_number
                        .entry(episode_number)
                        .or_default()
                        .push(episode);
                }
            }
            for (episode_number, mut episode_group) in episodes_by_number {
                episode_group.sort_by_key(|episode| (episode.added_at, episode.id));
                let distinct_episode_parents = episode_group
                    .iter()
                    .filter_map(|episode| episode.parent_id)
                    .collect::<BTreeSet<_>>();
                if distinct_episode_parents.len() != episode_group.len() {
                    blockers.push(blocker(
                        "duplicate_episode_number",
                        format!("episode {episode_number} is duplicated under one season {number}"),
                    ));
                    continue;
                }
                let retained_episode =
                    retained_owner(&episode_group, Some(retained_season.id), &mut blockers);
                if retained_episode.parent_id != Some(retained_season.id) {
                    item_moves.push(IdentityRepairItemMove {
                        item_id: retained_episode.id,
                        expected_parent_id: retained_episode.parent_id.unwrap_or_default(),
                        new_parent_id: retained_season.id,
                    });
                }
                for episode in episode_group {
                    episode_mapping.insert(episode.id, retained_episode.id);
                    if episode.id != retained_episode.id {
                        for file in snapshot
                            .files
                            .iter()
                            .filter(|file| file.item_id == episode.id)
                        {
                            file_moves.push(IdentityRepairFileMove {
                                file_id: file.id,
                                expected_item_id: episode.id,
                                new_item_id: retained_episode.id,
                            });
                        }
                        retired.insert(episode.id);
                    }
                }
            }
            for season in group {
                if season.id != retained_season.id {
                    retired.insert(season.id);
                }
            }
        }
        for show in shows.iter().copied().filter(|show| show.id != survivor.id) {
            retired.insert(show.id);
        }
    }

    let mut watch_copies = Vec::new();
    let mut watch_conflicts = Vec::new();
    let mut mapping_groups = BTreeMap::<i64, Vec<i64>>::new();
    for (source, destination) in &episode_mapping {
        mapping_groups
            .entry(*destination)
            .or_default()
            .push(*source);
    }
    for (destination, mut sources) in mapping_groups {
        sources.sort_by_key(|source| {
            items
                .get(source)
                .map(|item| (item.added_at, item.id))
                .unwrap_or((i64::MAX, *source))
        });
        let users = snapshot
            .watches
            .iter()
            .filter(|watch| sources.contains(&watch.item_id))
            .map(|watch| watch.user_id)
            .collect::<BTreeSet<_>>();
        for user_id in users {
            let rows = sources
                .iter()
                .filter_map(|source| {
                    snapshot
                        .watches
                        .iter()
                        .find(|watch| watch.user_id == user_id && watch.item_id == *source)
                })
                .collect::<Vec<_>>();
            let Some(selected) = rows
                .iter()
                .find(|watch| watch.item_id == destination)
                .copied()
                .or_else(|| rows.first().copied())
            else {
                continue;
            };
            if selected.item_id != destination {
                watch_copies.push(IdentityRepairWatchCopy {
                    user_id,
                    source_item_id: selected.item_id,
                    destination_item_id: destination,
                    state: selected.clone(),
                });
            }
            for source in rows {
                if source.item_id != selected.item_id && !watch_state_eq(source, selected) {
                    watch_conflicts.push(IdentityRepairWatchConflict {
                        user_id,
                        source_item_id: source.item_id,
                        destination_item_id: destination,
                        source: source.clone(),
                        destination: selected.clone(),
                        resolution: "blocked".to_owned(),
                    });
                }
            }
        }
    }

    if !watch_conflicts.is_empty() {
        blockers.push(blocker("conflicting_watch_history",
            "a viewer has distinct progress on overlapping episodes; retain both entries until resolved"));
    }

    for episode in &episodes {
        if !seasons
            .iter()
            .any(|season| season.id == parent(&items, episode.id).unwrap_or_default())
        {
            blockers.push(blocker(
                "broken_ancestry",
                format!("episode {} has no selected season parent", episode.id),
            ));
        }
    }
    for show in &shows {
        if snapshot
            .watches
            .iter()
            .any(|watch| watch.item_id == show.id)
        {
            blockers.push(blocker(
                "show_or_season_watch_state",
                format!("show {} has unsupported watch state", show.id),
            ));
        }
    }
    for season in &seasons {
        if snapshot
            .watches
            .iter()
            .any(|watch| watch.item_id == season.id)
        {
            blockers.push(blocker(
                "show_or_season_watch_state",
                format!("season {} has unsupported watch state", season.id),
            ));
        }
    }

    item_moves.sort_by_key(|movement| movement.item_id);
    file_moves.sort_by_key(|movement| movement.file_id);
    watch_copies.sort_by_key(|copy| (copy.destination_item_id, copy.user_id));
    watch_conflicts.sort_by_key(|conflict| {
        (
            conflict.destination_item_id,
            conflict.user_id,
            conflict.source_item_id,
        )
    });
    blockers.sort_by(|left, right| (&left.code, &left.detail).cmp(&(&right.code, &right.detail)));
    blockers.dedup();
    let retired_item_ids = retired.into_iter().collect::<Vec<_>>();

    let mut reference_summary = BTreeMap::new();
    reference_summary.insert("dependency_rows".to_owned(), snapshot.dependency_rows.len());
    reference_summary.insert("watch_copies".to_owned(), watch_copies.len());
    reference_summary.insert("watch_conflicts".to_owned(), watch_conflicts.len());

    let retired_watch_rows = snapshot
        .watches
        .iter()
        .filter(|watch| retired_item_ids.contains(&watch.item_id))
        .count();
    let plan_copies = watch_copies.len();
    let expected_after_counts = IdentityRepairCounts {
        shows: usize::from(survivor.is_some()),
        seasons: seasons.len().saturating_sub(
            retired_item_ids
                .iter()
                .filter(|id| items.get(id).is_some_and(|item| item.kind == "season"))
                .count(),
        ),
        episodes: episodes.len().saturating_sub(
            retired_item_ids
                .iter()
                .filter(|id| items.get(id).is_some_and(|item| item.kind == "episode"))
                .count(),
        ),
        files: snapshot.files.len(),
        watches: snapshot
            .watches
            .len()
            .saturating_sub(retired_watch_rows)
            .saturating_add(plan_copies),
    };

    let mut plan = IdentityRepairPlan {
        version: 1,
        library_id: snapshot.library_id,
        source_directory,
        survivor_show_id: survivor.map(|show| show.id),
        input_show_ids: snapshot.input_show_ids.clone(),
        item_moves,
        file_moves,
        retired_item_ids,
        watch_copies,
        watch_conflicts,
        reference_summary,
        blockers,
        before_counts,
        expected_after_counts,
        file_availability: "not_checked".to_owned(),
        fingerprint: String::new(),
    };
    let canonical = serde_json::to_vec(&(&snapshot, &plan))
        .map_err(|error| StoreError::Task(format!("serialize identity repair plan: {error}")))?;
    if canonical.len() > IDENTITY_REPAIR_PLAN_BYTES_MAX {
        return Err(StoreError::Task("repair_too_large".to_owned()));
    }
    plan.fingerprint = format!("{:x}", Sha256::digest(&canonical));
    Ok(plan)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(
        id: i64,
        kind: &str,
        parent_id: Option<i64>,
        number: Option<i64>,
    ) -> IdentityRepairItem {
        IdentityRepairItem {
            id,
            library_id: 1,
            kind: kind.to_owned(),
            parent_id,
            imdb_id: None,
            year: None,
            tmdb_id: None,
            season_number: (kind == "season").then_some(number).flatten(),
            episode_number: (kind == "episode").then_some(number).flatten(),
            added_at: id,
            row: format!("[{id}]"),
        }
    }

    #[test]
    fn scan_identity_repair_planner_moves_versions_and_preserves_intact_ids() {
        let snapshot = IdentityRepairSnapshot {
            library_id: 1,
            library_kind: "shows".to_owned(),
            library_anime: false,
            library_paths: r#"["/media"]"#.to_owned(),
            input_show_ids: vec![10, 20],
            items: vec![
                item(10, "show", None, None),
                item(20, "show", None, None),
                item(11, "season", Some(10), Some(1)),
                item(21, "season", Some(20), Some(1)),
                item(12, "episode", Some(11), Some(1)),
                item(22, "episode", Some(21), Some(1)),
                item(23, "season", Some(20), Some(2)),
                item(24, "episode", Some(23), Some(1)),
            ],
            files: vec![
                IdentityRepairFile {
                    id: 100,
                    item_id: 12,
                    path: "/media/Synthetic Show/Season 1/S01E01.mkv".to_owned(),
                    size: 1,
                    mtime: 1,
                    row: "[100]".to_owned(),
                },
                IdentityRepairFile {
                    id: 200,
                    item_id: 22,
                    path: "/media/Synthetic Show/Season 1/S01E01.alt.mkv".to_owned(),
                    size: 2,
                    mtime: 2,
                    row: "[200]".to_owned(),
                },
                IdentityRepairFile {
                    id: 201,
                    item_id: 24,
                    path: "/media/Synthetic Show/Season 2/S02E01.mkv".to_owned(),
                    size: 3,
                    mtime: 3,
                    row: "[201]".to_owned(),
                },
            ],
            watches: Vec::new(),
            directory_owner_ids: vec![10, 20],
            directory_guard_rows: vec![],
            dependency_rows: Vec::new(),
            blockers: Vec::new(),
        };
        let preview = |fixture| plan_identity_repair(fixture).expect("preview");
        let mut wrapped = snapshot.clone();
        wrapped.files[1].path = "/media/Synthetic Show/S01/Unrelated.S01E01/S01E01.mkv".into();
        assert!(
            !preview(wrapped.clone()).ready(),
            "marker-only filenames cannot conceal an alias"
        );
        wrapped.files[1].path = "/media/Synthetic Show/S01/Synthetic.Show.S01E02/S01E01.mkv".into();
        assert!(!preview(wrapped).ready(), "wrapper episode disagreement");

        let mut absolute = snapshot.clone();
        absolute.library_anime = true;
        absolute.files[0].path = "/media/Synthetic Show/S01/Synthetic Show - 102.mkv".into();
        absolute.items[4].episode_number = Some(102);
        assert!(preview(absolute.clone()).ready());
        let mut other_anime = absolute.clone();
        other_anime.files[1].path = "/media/Synthetic Show/S01/Other - 102.mkv".into();
        other_anime.items[5].episode_number = Some(102);
        assert!(
            !preview(other_anime).ready(),
            "two absolute-numbered series cannot share an episode"
        );
        absolute.library_anime = false;
        assert!(!preview(absolute).ready());

        let mut releases = snapshot.clone();
        releases.files[0].path =
            "/media/Synthetic Show/S01/Synthetic.Show.S01E01.720p/hash.mkv".into();
        releases.files[1].path =
            "/media/Synthetic Show/Season 1/Synthetic.Show.S01E01.1080p.mkv".into();
        releases.files[2].path = "/media/Synthetic Show/Synthetic-Show.S02E01.mkv".into();
        assert!(preview(releases.clone()).ready());
        releases.files[1].path = "/media/Synthetic Show/Season 1/Unrelated.S01E01.mkv".into();
        assert!(
            !preview(releases.clone()).ready(),
            "the season wrapper alone does not authorize a repair"
        );
        releases.files[1].path = "/media/Synthetic Show/Unrelated.S01E01.mkv".into();
        assert!(
            !preview(releases.clone()).ready(),
            "a flat parent alone is insufficient"
        );
        for item in &mut releases.items {
            if item.kind == "show" {
                item.tmdb_id = Some(123);
            }
        }
        assert!(preview(releases.clone()).ready(), "verified flat aliases");
        releases.items[1].tmdb_id = Some(456);
        assert!(!preview(releases).ready(), "unrelated series");

        let mut evidence = snapshot.clone();
        evidence.items[1].tmdb_id = Some(135);
        assert_eq!(preview(evidence.clone()).survivor_show_id, Some(20));
        evidence.items[0].imdb_id = Some("tt1111111".into());
        assert!(
            !preview(evidence).ready(),
            "complementary IDs cannot be dropped"
        );
        for (left, right) in [(11, 21), (12, 22)] {
            let mut conflict = snapshot.clone();
            for row in &mut conflict.items {
                if [left, right].contains(&row.id) {
                    row.tmdb_id = Some(row.id);
                }
            }
            assert!(
                !preview(conflict).ready(),
                "conflicting provider IDs for {left} and {right}"
            );
        }
        let mut mismatch = snapshot.clone();
        mismatch.files[1].path = "/media/Synthetic Show/S01/Synthetic Show.S01E05.mkv".into();
        assert!(!preview(mismatch).ready());
        let plan = plan_identity_repair(snapshot).expect("plan");
        assert!(plan.ready(), "{:#?}", plan.blockers);
        assert_eq!(plan.survivor_show_id, Some(10));
        assert!(plan
            .item_moves
            .iter()
            .any(|movement| movement.item_id == 23 && movement.new_parent_id == 10));
        assert!(plan
            .file_moves
            .iter()
            .any(|movement| movement.file_id == 200 && movement.new_item_id == 12));
        assert!(!plan.retired_item_ids.contains(&24));
        assert!(!plan.fingerprint.is_empty());
    }
}
