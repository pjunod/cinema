//! Finds shows that are probably one series split across several entries.
//!
//! Read-only and advisory. It decides which shows an administrator should look
//! at; [`super::plan_identity_repair`] alone decides whether they may merge.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use super::IdentityRepairBlocker;

/// One show row, before any file evidence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShowIdentity {
    pub id: i64,
    pub title: String,
    pub year: Option<i64>,
    pub tmdb_id: Option<i64>,
    pub imdb_id: Option<String>,
}

/// One episode file and the show that owns it today.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShowFile {
    pub show_id: i64,
    pub episode_id: i64,
    pub path: String,
}

/// Every show in one library with its episode files.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ShowIdentityEvidence {
    pub shows: Vec<ShowIdentity>,
    pub files: Vec<ShowFile>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum DuplicateShowReason {
    /// Their files sit in one series folder.
    Folder,
    /// They carry the same TMDB or IMDb ID.
    Provider,
}

impl DuplicateShowReason {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Folder => "folder",
            Self::Provider => "provider",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DuplicateShow {
    pub identity: ShowIdentity,
    pub folders: Vec<String>,
    /// Some files sit directly in a library root, which is nobody's folder.
    pub loose_in_root: bool,
    pub episodes: usize,
    pub files: usize,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DuplicateShowGroup {
    pub reason: DuplicateShowReason,
    /// At least two, in ascending show ID order.
    pub shows: Vec<DuplicateShow>,
}

impl DuplicateShowGroup {
    pub fn show_ids(&self) -> Vec<i64> {
        self.shows.iter().map(|show| show.identity.id).collect()
    }

    /// A reason the planner is certain to refuse this group, known from the
    /// listing alone. A repair snapshot of these groups costs a read of every
    /// file under each folder, or under the whole library for a root.
    pub fn certain_blocker(&self) -> Option<IdentityRepairBlocker> {
        let blocker = |code: &str, detail: &str| IdentityRepairBlocker {
            code: code.to_owned(),
            detail: detail.to_owned(),
        };
        if self.shows.iter().any(|show| show.loose_in_root) {
            return Some(blocker(
                "loose_in_library_root",
                "some files are directly in a library folder",
            ));
        }
        let folders = self
            .shows
            .iter()
            .flat_map(|show| &show.folders)
            .collect::<BTreeSet<_>>();
        (folders.len() > 1).then(|| {
            blocker(
                "mixed_source_directories",
                "the files are in more than one series folder",
            )
        })
    }
}

#[derive(Default)]
struct FolderOwners {
    /// A file's own name or layout ties it to the folder. Without one owner
    /// like that, a folder of loose files is only a place shows were put.
    named: bool,
    shows: BTreeSet<i64>,
}

fn root_of(parents: &BTreeMap<i64, i64>, mut id: i64) -> i64 {
    while let Some(&parent) = parents.get(&id) {
        if parent == id {
            break;
        }
        id = parent;
    }
    id
}

/// Group shows that share a series folder, then shows that share a provider ID
/// without already being one of those groups. Groups are ordered by show IDs,
/// so a page boundary survives another group being merged.
pub fn find_duplicate_shows(
    evidence: ShowIdentityEvidence,
    roots: &[PathBuf],
) -> Vec<DuplicateShowGroup> {
    let mut shows = evidence
        .shows
        .into_iter()
        .map(|identity| {
            (
                identity.id,
                DuplicateShow {
                    identity,
                    folders: Vec::new(),
                    loose_in_root: false,
                    episodes: 0,
                    files: 0,
                },
            )
        })
        .collect::<BTreeMap<_, _>>();
    let roots = roots
        .iter()
        .map(|root| super::directory_family_identity(&root.to_string_lossy()))
        .collect::<BTreeSet<_>>();

    let mut folders = BTreeMap::<String, FolderOwners>::new();
    let mut episodes = BTreeMap::<i64, BTreeSet<i64>>::new();
    for file in evidence.files {
        let Some(show) = shows.get_mut(&file.show_id) else {
            continue;
        };
        show.files += 1;
        episodes
            .entry(file.show_id)
            .or_default()
            .insert(file.episode_id);
        let Some((folder, named)) = super::show_directory_evidence(&file.path) else {
            continue;
        };
        if roots.contains(&folder) {
            show.loose_in_root = true;
            continue;
        }
        let owners = folders.entry(folder).or_default();
        owners.named |= named;
        owners.shows.insert(file.show_id);
    }
    for (id, ids) in episodes {
        if let Some(show) = shows.get_mut(&id) {
            show.episodes = ids.len();
        }
    }

    // A show in two folders joins both sets, so every show is in at most one
    // folder group.
    let mut parents = BTreeMap::<i64, i64>::new();
    for (folder, owners) in &folders {
        for id in &owners.shows {
            if let Some(show) = shows.get_mut(id) {
                show.folders.push(folder.clone());
            }
        }
        if !owners.named || owners.shows.len() < 2 {
            continue;
        }
        let first = root_of(&parents, *owners.shows.first().expect("two owners"));
        parents.insert(first, first);
        for id in &owners.shows {
            let other = root_of(&parents, *id);
            parents.insert(other, first);
        }
    }
    let mut folder_sets = BTreeMap::<i64, BTreeSet<i64>>::new();
    for id in parents.keys() {
        folder_sets
            .entry(root_of(&parents, *id))
            .or_default()
            .insert(*id);
    }
    let folder_sets = folder_sets.into_values().collect::<Vec<_>>();

    let mut by_tmdb = BTreeMap::<i64, BTreeSet<i64>>::new();
    let mut by_imdb = BTreeMap::<&str, BTreeSet<i64>>::new();
    for show in shows.values() {
        let identity = &show.identity;
        if let Some(tmdb) = identity.tmdb_id {
            by_tmdb.entry(tmdb).or_default().insert(identity.id);
        }
        if let Some(imdb) = identity.imdb_id.as_deref().filter(|id| !id.is_empty()) {
            by_imdb.entry(imdb).or_default().insert(identity.id);
        }
    }
    let provider_sets = by_tmdb
        .into_values()
        .chain(by_imdb.into_values())
        .filter(|set| set.len() > 1 && !folder_sets.iter().any(|folder| set.is_subset(folder)))
        .collect::<BTreeSet<_>>();

    let group = |reason, ids: &BTreeSet<i64>| DuplicateShowGroup {
        reason,
        shows: ids.iter().filter_map(|id| shows.get(id).cloned()).collect(),
    };
    let mut groups = folder_sets
        .iter()
        .map(|ids| group(DuplicateShowReason::Folder, ids))
        .chain(
            provider_sets
                .iter()
                .map(|ids| group(DuplicateShowReason::Provider, ids)),
        )
        .collect::<Vec<_>>();
    groups.sort_by_cached_key(|group| (group.show_ids(), group.reason));
    groups
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(id: i64, title: &str, tmdb_id: Option<i64>, imdb_id: Option<&str>) -> ShowIdentity {
        ShowIdentity {
            id,
            title: title.into(),
            year: None,
            tmdb_id,
            imdb_id: imdb_id.map(str::to_owned),
        }
    }

    fn find(shows: Vec<ShowIdentity>, files: &[(i64, i64, &str)]) -> Vec<DuplicateShowGroup> {
        find_duplicate_shows(
            ShowIdentityEvidence {
                shows,
                files: files
                    .iter()
                    .map(|(show_id, episode_id, path)| ShowFile {
                        show_id: *show_id,
                        episode_id: *episode_id,
                        path: (*path).into(),
                    })
                    .collect(),
            },
            &[PathBuf::from("/tv")],
        )
    }

    fn summary(groups: &[DuplicateShowGroup]) -> Vec<(DuplicateShowReason, Vec<i64>)> {
        groups
            .iter()
            .map(|group| (group.reason, group.show_ids()))
            .collect()
    }

    #[test]
    fn duplicate_shows_share_a_series_folder_whatever_their_files_are_called() {
        let groups = find(
            vec![
                show(1, "The Show", Some(7), None),
                show(2, "Show Alias", None, None),
                show(3, "Elsewhere", None, None),
            ],
            &[
                (1, 11, "/tv/The Show/Season 1/The.Show.S01E01.mkv"),
                (1, 11, "/tv/The Show/Season 1/The.Show.S01E01.2160p.mkv"),
                (2, 21, "/tv/The Show/Season 2/Alias.S02E01.mkv"),
                (3, 31, "/tv/Elsewhere/Season 1/Elsewhere.S01E01.mkv"),
            ],
        );
        assert_eq!(
            summary(&groups),
            [(DuplicateShowReason::Folder, vec![1, 2])]
        );
        let first = &groups[0].shows[0];
        assert_eq!((first.episodes, first.files), (1, 2));
        assert_eq!(first.folders, ["/tv/The Show"]);
        assert_eq!(groups[0].certain_blocker(), None);
    }

    #[test]
    fn duplicate_shows_are_not_guessed_from_a_root_or_a_folder_of_loose_files() {
        let groups = find(
            vec![
                show(1, "One", None, None),
                show(2, "Two", None, None),
                show(3, "Three", None, None),
            ],
            &[
                (1, 11, "/tv/One.S01E01.mkv"),
                (2, 21, "/tv/Two.S01E01.mkv"),
                (1, 12, "/tv/Downloads/One.S01E02.mkv"),
                (3, 31, "/tv/Downloads/Three.S01E01.mkv"),
            ],
        );
        assert!(groups.is_empty(), "{groups:?}");
    }

    #[test]
    fn duplicate_shows_with_one_provider_id_are_listed_across_folders() {
        let groups = find(
            vec![
                show(1, "Here", Some(7), None),
                show(2, "There", Some(7), None),
                show(3, "Imdb", None, Some("tt1")),
                show(4, "Imdb copy", None, Some("tt1")),
                show(5, "Blank", None, Some("")),
                show(6, "Blank too", None, Some("")),
            ],
            &[
                (1, 11, "/tv/Here/Season 1/Here.S01E01.mkv"),
                (2, 21, "/tv/There/Season 1/There.S01E01.mkv"),
                (3, 31, "/tv/Imdb.S01E01.mkv"),
                (4, 41, "/tv/Imdb/Season 1/Imdb.S01E02.mkv"),
            ],
        );
        let codes = groups
            .iter()
            .map(|group| group.certain_blocker().map(|blocker| blocker.code))
            .collect::<Vec<_>>();
        assert_eq!(
            codes,
            [
                Some("mixed_source_directories".to_owned()),
                Some("loose_in_library_root".to_owned()),
            ]
        );
        assert_eq!(
            summary(&groups),
            [
                (DuplicateShowReason::Provider, vec![1, 2]),
                (DuplicateShowReason::Provider, vec![3, 4]),
            ]
        );
    }

    #[test]
    fn duplicate_shows_keep_a_mergeable_folder_apart_from_a_wider_provider_match() {
        let groups = find(
            vec![
                show(1, "The Show", Some(7), None),
                show(2, "The Show", Some(7), None),
                show(3, "The Show", Some(7), None),
            ],
            &[
                (1, 11, "/tv/The Show/Season 1/The.Show.S01E01.mkv"),
                (2, 21, "/tv/The Show/Season 1/The.Show.S01E02.mkv"),
                (3, 31, "/tv/Other copy/Season 1/The.Show.S01E03.mkv"),
            ],
        );
        assert_eq!(
            summary(&groups),
            [
                (DuplicateShowReason::Folder, vec![1, 2]),
                (DuplicateShowReason::Provider, vec![1, 2, 3]),
            ]
        );
    }

    #[test]
    fn duplicate_shows_joined_through_several_folders_form_one_group() {
        let groups = find(
            (1..=4).map(|id| show(id, "Show", None, None)).collect(),
            &[
                (3, 31, "/tv/A/Season 1/A.S01E01.mkv"),
                (4, 41, "/tv/A/Season 1/A.S01E02.mkv"),
                (1, 11, "/tv/B/Season 1/B.S01E01.mkv"),
                (2, 21, "/tv/B/Season 1/B.S01E02.mkv"),
                (2, 22, "/tv/C/Season 1/C.S01E01.mkv"),
                (4, 42, "/tv/C/Season 1/C.S01E02.mkv"),
            ],
        );
        assert_eq!(
            summary(&groups),
            [(DuplicateShowReason::Folder, vec![1, 2, 3, 4])]
        );
    }
}
