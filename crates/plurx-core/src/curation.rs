//! Custom tags, saved rows and the Home layout — the person-curated side of a
//! library (docs/features/CUSTOM-TAGS-PLAN.md).
//!
//! Nothing here is catalogue metadata. Provider genres, NFO `items.tags` and the
//! classifier's labels belong to the catalogue and are rewritten on their own
//! clocks; a tag someone put on a title must survive every one of those
//! rewrites, so it lives in its own tables keyed by item id and is only ever
//! written by a person (or by a person accepting a suggestion).
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::sharing::SourceId;

/// A right an admin can grant a non-admin. Admins hold every grant implicitly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Grant {
    /// Create and edit household tags, apply them to titles, review
    /// suggestions, and publish household rows.
    ManageTags,
}

impl Grant {
    pub const ALL: [Grant; 1] = [Grant::ManageTags];
    pub fn as_str(self) -> &'static str {
        match self {
            Grant::ManageTags => "manage_tags",
        }
    }
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|grant| grant.as_str() == value)
    }
}

/// Who sees a tag or a row: the whole household, or only its owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Scope {
    Household,
    Private,
}

/// How a membership came to exist. Kept so "recently tagged" and a future
/// audit can tell a person's click from an accepted suggestion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TagSource {
    Manual,
    Suggestion,
}

impl TagSource {
    pub fn as_str(self) -> &'static str {
        match self {
            TagSource::Manual => "manual",
            TagSource::Suggestion => "suggestion",
        }
    }
}

/// The fixed tag palette. A closed set so every client can render it and no
/// client has to sanitise a colour string it was handed.
pub const TAG_COLORS: [&str; 10] = [
    "violet", "blue", "teal", "green", "lime", "amber", "orange", "red", "pink", "slate",
];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tag {
    pub id: i64,
    pub name: String,
    /// `None` = household; `Some(user)` = private to that user.
    pub owner_user_id: Option<i64>,
    pub color: String,
    /// Classifier terms (TMDB keywords, classifier labels) whose matches are
    /// offered for review. Never applied without a person accepting them.
    pub suggest_terms: Vec<String>,
    pub archived_at_ms: Option<i64>,
    pub created_by: i64,
    pub created_at_ms: i64,
    /// Titles carrying the tag.
    pub item_count: i64,
}

impl Tag {
    pub fn scope(&self) -> Scope {
        if self.owner_user_id.is_some() {
            Scope::Private
        } else {
            Scope::Household
        }
    }
    pub fn visible_to(&self, user_id: i64) -> bool {
        self.owner_user_id.is_none_or(|owner| owner == user_id)
    }
}

#[derive(Debug, Clone)]
pub struct NewTag {
    pub name: String,
    pub owner_user_id: Option<i64>,
    pub color: String,
    pub created_by: i64,
}

#[derive(Debug, Clone, Default)]
pub struct TagEdit {
    pub name: Option<String>,
    pub color: Option<String>,
    pub suggest_terms: Option<Vec<String>>,
    /// `Some(Some(t))` archives at `t`, `Some(None)` unarchives.
    pub archived_at_ms: Option<Option<i64>>,
}

pub const MAX_TAG_NAME: usize = 64;
pub const MAX_SUGGEST_TERMS: usize = 32;
pub const MAX_BULK_ITEMS: usize = 5000;

/// The comparison key that makes "Gay-Themed", " gay‑themed " and
/// "gay-themed" one tag: Unicode lowercase, trimmed, internal whitespace
/// collapsed to one space. The display name keeps what was typed.
pub fn tag_key(name: &str) -> String {
    name.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

/// A display name as stored: trimmed, whitespace collapsed, bounded, no
/// control characters.
pub fn clean_tag_name(name: &str) -> Result<String, String> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() {
        return Err("A tag needs a name.".into());
    }
    if name.chars().count() > MAX_TAG_NAME {
        return Err(format!("Tag names are at most {MAX_TAG_NAME} characters."));
    }
    if name.chars().any(char::is_control) {
        return Err("Tag names cannot contain control characters.".into());
    }
    Ok(name)
}

pub fn clean_color(color: Option<&str>) -> Result<String, String> {
    match color.map(str::trim).filter(|c| !c.is_empty()) {
        None => Ok(TAG_COLORS[0].to_owned()),
        Some(c) if TAG_COLORS.contains(&c) => Ok(c.to_owned()),
        Some(_) => Err(format!("Colour must be one of {}.", TAG_COLORS.join(", "))),
    }
}

/// Suggestion terms are matched against the classifier's stored terms, which
/// are provider keywords as TMDB spells them plus `dimension:value` labels;
/// both compare case-insensitively, so they are stored lowercase.
pub fn clean_suggest_terms(terms: &[String]) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    for term in terms {
        let term = tag_key(term);
        if term.is_empty() {
            continue;
        }
        if term.chars().count() > 100 || term.chars().any(char::is_control) {
            return Err("Suggestion terms are at most 100 characters.".into());
        }
        if !out.contains(&term) {
            out.push(term);
        }
    }
    if out.len() > MAX_SUGGEST_TERMS {
        return Err(format!("At most {MAX_SUGGEST_TERMS} suggestion terms."));
    }
    Ok(out)
}

/// One suggested title: why it matched, so a person can judge a broad keyword
/// such as `lgbt` before accepting it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Suggestion {
    pub item_id: i64,
    pub matched: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SuggestionPage {
    pub suggestions: Vec<Suggestion>,
    pub total: i64,
}

/// A page of item ids and the total the same predicate matches.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct IdPage {
    pub item_ids: Vec<i64>,
    pub total: i64,
}

// ---------------------------------------------------------------------------
// Rules: what a saved row, a filtered grid and a `tag:` search all evaluate.
// ---------------------------------------------------------------------------

/// One condition on a title.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Term {
    /// Carries this tag (only tags visible to the viewer ever match).
    Tag(i64),
    /// Has this provider genre (case-insensitive).
    Genre(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RowSort {
    #[default]
    RecentlyTagged,
    Added,
    Released,
    Title,
    ShuffleDaily,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Unwatched {
    #[default]
    Any,
    First,
    Only,
}

pub const MAX_TERMS_PER_GROUP: usize = 16;
pub const MAX_ROW_LIMIT: i64 = 50;
pub const DEFAULT_ROW_LIMIT: i64 = 20;

/// A saved row's definition, and equally the shape of a filtered grid.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default, deny_unknown_fields)]
pub struct RowSpec {
    pub all_of: Vec<Term>,
    pub any_of: Vec<Term>,
    pub none_of: Vec<Term>,
    /// Empty = every library.
    pub libraries: Vec<i64>,
    /// Empty = every top-level kind; otherwise item kinds such as `movie`, `show`.
    pub kinds: Vec<String>,
    pub sort: RowSort,
    pub unwatched: Unwatched,
    pub limit: Option<i64>,
}

impl RowSpec {
    pub fn validate(&mut self) -> Result<(), String> {
        for group in [&self.all_of, &self.any_of, &self.none_of] {
            if group.len() > MAX_TERMS_PER_GROUP {
                return Err(format!(
                    "At most {MAX_TERMS_PER_GROUP} conditions per group."
                ));
            }
        }
        for term in self
            .all_of
            .iter_mut()
            .chain(&mut self.any_of)
            .chain(&mut self.none_of)
        {
            if let Term::Genre(genre) = term {
                *genre = genre.trim().to_owned();
                if genre.is_empty() || genre.len() > 100 {
                    return Err("Genre conditions need a genre name.".into());
                }
            }
        }
        for kind in &self.kinds {
            if ![
                "movie",
                "show",
                "book",
                "audiobook",
                "folder",
                "video",
                "photo",
            ]
            .contains(&kind.as_str())
            {
                return Err(format!("Unknown kind {kind}."));
            }
        }
        if self.libraries.len() > 64 || self.kinds.len() > 8 {
            return Err("Too many libraries or kinds.".into());
        }
        if let Some(limit) = self.limit {
            if !(1..=MAX_ROW_LIMIT).contains(&limit) {
                return Err(format!("Rows show 1 to {MAX_ROW_LIMIT} titles."));
            }
        }
        if self.all_of.is_empty()
            && self.any_of.is_empty()
            && self.libraries.is_empty()
            && self.kinds.is_empty()
        {
            return Err("A row needs at least one condition.".into());
        }
        Ok(())
    }
    pub fn limit(&self) -> i64 {
        self.limit
            .unwrap_or(DEFAULT_ROW_LIMIT)
            .clamp(1, MAX_ROW_LIMIT)
    }
    /// Every tag the rule names, in any group.
    pub fn tag_ids(&self) -> Vec<i64> {
        let mut ids: Vec<i64> = self
            .all_of
            .iter()
            .chain(&self.any_of)
            .chain(&self.none_of)
            .filter_map(|t| match t {
                Term::Tag(id) => Some(*id),
                Term::Genre(_) => None,
            })
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }
    /// The tags whose membership time "recently tagged" orders by: the ones a
    /// title must or may carry, not the ones it must not.
    pub fn positive_tag_ids(&self) -> Vec<i64> {
        let mut ids: Vec<i64> = self
            .all_of
            .iter()
            .chain(&self.any_of)
            .filter_map(|t| match t {
                Term::Tag(id) => Some(*id),
                Term::Genre(_) => None,
            })
            .collect();
        ids.sort_unstable();
        ids.dedup();
        ids
    }
}

/// A rule evaluated for one person on one day.
#[derive(Debug, Clone)]
pub struct RuleQuery<'a> {
    pub viewer: i64,
    pub spec: &'a RowSpec,
    /// Restrict to these ids (a `tag:` search narrows a text search's hits).
    pub only_items: Option<&'a [i64]>,
    /// A library grid stays at its root when it applies tag filters.
    pub top_level_only: bool,
    /// Seed for `ShuffleDaily`: the same order all day, a new one tomorrow.
    pub day: i64,
    /// Offload presence, as a library grid has it: Home rows and search show
    /// what plays now; tag management sees everything.
    pub presence: crate::domain::ItemPresence,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SavedRow {
    pub id: i64,
    pub title: String,
    pub owner_user_id: Option<i64>,
    pub spec: RowSpec,
    pub created_by: i64,
    pub created_at_ms: i64,
    pub updated_at_ms: i64,
}

/// What a tag merge does to one row that named the merged tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowRewrite {
    pub id: i64,
    pub title: String,
    /// The rule with the tag swapped; `None` deletes the row.
    pub spec: Option<RowSpec>,
}

impl SavedRow {
    pub fn visible_to(&self, user_id: i64) -> bool {
        self.owner_user_id.is_none_or(|owner| owner == user_id)
    }
}

pub const MAX_ROW_TITLE: usize = 80;

pub fn clean_row_title(title: &str) -> Result<String, String> {
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if title.is_empty()
        || title.chars().count() > MAX_ROW_TITLE
        || title.chars().any(char::is_control)
    {
        return Err(format!("Row titles are 1 to {MAX_ROW_TITLE} characters."));
    }
    Ok(title)
}

// ---------------------------------------------------------------------------
// Home layout (docs/features/HOME-LIBRARY-PLACEMENT.md)
// ---------------------------------------------------------------------------

/// The Shortcuts row: one row of tiles, drawn only while it holds something.
pub const SHORTCUTS: &str = "shortcuts";

/// The entry that once stood for every library at once. Still accepted from a
/// client that predates per-library placement, and expanded by
/// [`HomeLayout::resolve`]; a resolved layout never carries it.
pub const LEGACY_LIBRARIES: &str = "libraries";

/// The built-in Home rows, in the standard order. Libraries follow them (see
/// [`HomeLayout::resolve`]). `binging` is the binge plans rail
/// (`GET /api/v1/binge`); a client draws nothing for it while the person has
/// no plan or invitation.
pub const BUILTIN_HOME: [&str; 8] = [
    SHORTCUTS,
    "continue_watching",
    "next_up",
    "binging",
    "watchlist",
    "favorites",
    "recently_added",
    "coming_soon",
];

/// Places of the app a shortcut may open besides a library or a row.
pub const DESTINATIONS: [&str; 3] = ["dest:live_tv", "dest:recordings", "dest:channels"];

/// Bounds on what one save may carry. A layout names every library, share
/// and row its owner has, and all of them may be shortcuts, so these sit far
/// above any real household; keys must also be distinct and in scope.
pub const MAX_HOME_ENTRIES: usize = 2000;
pub const MAX_SHORTCUTS: usize = 2000;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HomeEntry {
    /// A built-in name from [`BUILTIN_HOME`], `row:<id>`, or a library key
    /// ([`LibraryRef::key`]).
    pub key: String,
    #[serde(default)]
    pub hidden: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct HomeLayout {
    pub entries: Vec<HomeEntry>,
    /// The Shortcuts row's tiles, in order: library keys, `row:<id>` and
    /// [`DESTINATIONS`]. Absent in a layout stored before shortcuts existed.
    #[serde(default)]
    pub shortcuts: Vec<String>,
}

pub fn row_key(id: i64) -> String {
    format!("row:{id}")
}

pub fn parse_row_key(key: &str) -> Option<i64> {
    key.strip_prefix("row:")?.parse().ok()
}

/// A library a viewer can place on Home: one of this server's, or one shared
/// with them (the import's id and the Source's own library id).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum LibraryRef {
    Local(i64),
    Shared { import: Uuid, library: SourceId },
}

impl LibraryRef {
    pub fn key(&self) -> String {
        match self {
            Self::Local(id) => format!("library:{id}"),
            Self::Shared { import, library } => format!("shared:{import}:{}", library.as_str()),
        }
    }

    /// The canonical spelling only, so one library has one key.
    pub fn parse(key: &str) -> Option<Self> {
        let parsed = if let Some(id) = key.strip_prefix("library:") {
            Self::Local(id.parse().ok()?)
        } else {
            let (import, library) = key.strip_prefix("shared:")?.split_once(':')?;
            Self::Shared {
                import: import.parse().ok()?,
                library: SourceId::parse(library).ok()?,
            }
        };
        (parsed.key() == key).then_some(parsed)
    }
}

/// Where a library stands on someone's Home.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    /// Reached from Libraries only.
    Off,
    /// A tile in the Shortcuts row.
    Shortcut,
    /// Its own poster row.
    Row,
}

/// What a viewer has that a layout may name. Order is the order unmentioned
/// things are appended in.
#[derive(Debug, Clone, Copy)]
pub struct HomeScope<'a> {
    pub rows: &'a [i64],
    pub local: &'a [i64],
    pub shared: &'a [LibraryRef],
}

impl HomeScope<'_> {
    fn has_library(&self, library: &LibraryRef) -> bool {
        match library {
            LibraryRef::Local(id) => self.local.contains(id),
            shared => self.shared.contains(shared),
        }
    }

    fn has_row_or_library(&self, key: &str) -> bool {
        parse_row_key(key).is_some_and(|id| self.rows.contains(&id))
            || LibraryRef::parse(key).is_some_and(|l| self.has_library(&l))
    }

    /// Whether `key` may stand in `entries` for this viewer.
    pub fn has_entry(&self, key: &str) -> bool {
        BUILTIN_HOME.contains(&key) || self.has_row_or_library(key)
    }

    /// Whether `key` may be a shortcut for this viewer.
    pub fn has_shortcut(&self, key: &str) -> bool {
        DESTINATIONS.contains(&key) || self.has_row_or_library(key)
    }
}

impl HomeLayout {
    /// Structural validation of a layout someone is saving: known keys only,
    /// each once, bounded, and no library in two places. Whether the caller
    /// has the rows and libraries it names is the caller's to check.
    pub fn validate(&self) -> Result<(), String> {
        if self.entries.len() > MAX_HOME_ENTRIES {
            return Err("Too many Home entries.".into());
        }
        if self.shortcuts.len() > MAX_SHORTCUTS {
            return Err("Too many shortcuts.".into());
        }
        let mut seen = std::collections::BTreeSet::new();
        for entry in &self.entries {
            let key = entry.key.as_str();
            let known = BUILTIN_HOME.contains(&key)
                || key == LEGACY_LIBRARIES
                || parse_row_key(key).is_some()
                || LibraryRef::parse(key).is_some();
            if !known {
                return Err(format!("Unknown Home entry {key}."));
            }
            if !seen.insert(key) {
                return Err(format!("{key} appears twice."));
            }
        }
        let mut tiles = std::collections::BTreeSet::new();
        for key in self.shortcuts.iter().map(String::as_str) {
            let library = LibraryRef::parse(key).is_some();
            if !(library || DESTINATIONS.contains(&key) || parse_row_key(key).is_some()) {
                return Err(format!("{key} cannot be a shortcut."));
            }
            if !tiles.insert(key) {
                return Err(format!("{key} is a shortcut twice."));
            }
            if library && self.entries.iter().any(|e| e.key == key && !e.hidden) {
                return Err(format!("{key} is both a row and a shortcut."));
            }
        }
        Ok(())
    }

    /// What a person actually has: the stored order with what no longer
    /// exists dropped and what the layout never mentioned added, so a
    /// resolved layout names every built-in, every visible row and every
    /// library in `scope` exactly once.
    ///
    /// - The legacy `libraries` entry becomes one entry per local library
    ///   where it stood, hidden exactly when it was. A layout nobody stored
    ///   has it after the built-ins, as the standard Home always did.
    /// - A missing Shortcuts row goes first; it draws nothing while empty.
    /// - A missing built-in, local library or row is appended visible: a
    ///   library or household row added after someone arranged their Home
    ///   still reaches them.
    /// - A missing shared library is appended hidden. Nobody's Home showed
    ///   one before they chose to.
    /// - A library that is a shortcut is hidden as a row.
    pub fn resolve(&self, scope: HomeScope<'_>) -> HomeLayout {
        let mut tiles = std::collections::BTreeSet::new();
        let shortcuts: Vec<String> = self
            .shortcuts
            .iter()
            .filter(|key| scope.has_shortcut(key) && tiles.insert(key.as_str()))
            .cloned()
            .collect();
        let named = |key: &str| self.entries.iter().any(|e| e.key == key);
        let local_keys = || scope.local.iter().map(|id| LibraryRef::Local(*id).key());

        let mut out: Vec<HomeEntry> = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        let mut push = |key: String, hidden: bool| {
            if seen.insert(key.clone()) {
                let tile = LibraryRef::parse(&key).is_some() && tiles.contains(key.as_str());
                let hidden = hidden || tile;
                out.push(HomeEntry { key, hidden });
            }
        };
        if !named(SHORTCUTS) {
            push(SHORTCUTS.to_owned(), false);
        }
        for entry in &self.entries {
            if entry.key == LEGACY_LIBRARIES {
                for key in local_keys().filter(|key| !named(key)) {
                    push(key, entry.hidden);
                }
            } else if scope.has_entry(&entry.key) {
                push(entry.key.clone(), entry.hidden);
            }
        }
        for key in BUILTIN_HOME {
            push(key.to_owned(), false);
        }
        for key in local_keys() {
            push(key, false);
        }
        for id in scope.rows {
            push(row_key(*id), false);
        }
        for library in scope.shared {
            push(library.key(), true);
        }
        HomeLayout {
            entries: out,
            shortcuts,
        }
    }

    /// Where a library stands in a resolved layout.
    pub fn place(&self, library: &LibraryRef) -> Place {
        let key = library.key();
        if self.shortcuts.contains(&key) {
            Place::Shortcut
        } else if self.entries.iter().any(|e| e.key == key && !e.hidden) {
            Place::Row
        } else {
            Place::Off
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tag_key_folds_case_and_whitespace_but_keeps_words() {
        assert_eq!(tag_key("  Gay-Themed \t Films "), "gay-themed films");
        assert_eq!(tag_key("ÉTÉ"), "été");
        assert_ne!(tag_key("gay themed"), tag_key("gay-themed"));
    }

    fn entry(key: &str, hidden: bool) -> HomeEntry {
        HomeEntry {
            key: key.into(),
            hidden,
        }
    }

    fn shared(library: &str) -> LibraryRef {
        LibraryRef::Shared {
            import: Uuid::from_u128(7),
            library: SourceId::parse(library).expect("id"),
        }
    }

    fn keys(layout: &HomeLayout) -> Vec<&str> {
        layout.entries.iter().map(|e| e.key.as_str()).collect()
    }

    #[test]
    fn an_unstored_layout_is_the_standard_home_with_a_row_per_local_library() {
        let lakehouse = [shared("9")];
        let scope = HomeScope {
            rows: &[7],
            local: &[1, 4],
            shared: &lakehouse,
        };
        let layout = HomeLayout::default().resolve(scope);
        let mut expected: Vec<String> = BUILTIN_HOME.iter().map(|k| (*k).to_owned()).collect();
        expected.extend(["library:1".into(), "library:4".into(), "row:7".into()]);
        expected.push(lakehouse[0].key());
        assert_eq!(keys(&layout), expected);
        assert_eq!(layout.place(&LibraryRef::Local(1)), Place::Row);
        assert_eq!(
            layout.place(&lakehouse[0]),
            Place::Off,
            "a shared library is on nobody's Home until they put it there"
        );
        assert!(layout.shortcuts.is_empty());
    }

    #[test]
    fn resolve_keeps_order_drops_dead_rows_and_appends_missing_builtins() {
        let stored = HomeLayout {
            entries: vec![
                entry("row:3", false),
                entry("recently_added", true),
                entry("row:9", false),
            ],
            shortcuts: Vec::new(),
        };
        let resolved = stored.resolve(HomeScope {
            rows: &[3, 4],
            local: &[],
            shared: &[],
        });
        let keys = keys(&resolved);
        assert_eq!(
            &keys[..3],
            ["shortcuts", "row:3", "recently_added"],
            "a layout stored before shortcuts gets the row first"
        );
        assert!(resolved.entries[2].hidden);
        assert!(
            !keys.contains(&"row:9"),
            "a row the viewer cannot see is dropped"
        );
        assert!(keys.contains(&"row:4"), "a newly visible row is appended");
        assert!(keys.contains(&"continue_watching"));
    }

    #[test]
    fn a_stored_libraries_entry_becomes_each_local_library_where_it_stood() {
        let scope = HomeScope {
            rows: &[],
            local: &[1, 4],
            shared: &[],
        };
        let shown = HomeLayout {
            entries: vec![entry("libraries", false), entry("continue_watching", false)],
            shortcuts: Vec::new(),
        }
        .resolve(scope);
        assert_eq!(
            &keys(&shown)[..4],
            ["shortcuts", "library:1", "library:4", "continue_watching"]
        );
        assert_eq!(shown.place(&LibraryRef::Local(4)), Place::Row);
        assert!(!keys(&shown).contains(&"libraries"));

        let hidden = HomeLayout {
            entries: vec![entry("libraries", true)],
            shortcuts: Vec::new(),
        }
        .resolve(scope);
        assert_eq!(
            hidden.place(&LibraryRef::Local(1)),
            Place::Off,
            "someone who hid Library previews keeps a Home without libraries"
        );

        // A library the layout already placed keeps that place.
        let mixed = HomeLayout {
            entries: vec![entry("library:4", true), entry("libraries", false)],
            shortcuts: Vec::new(),
        }
        .resolve(scope);
        assert_eq!(mixed.place(&LibraryRef::Local(4)), Place::Off);
        assert_eq!(mixed.place(&LibraryRef::Local(1)), Place::Row);
    }

    #[test]
    fn a_library_added_later_is_a_row_and_a_share_added_later_is_off() {
        let lakehouse = [shared("9")];
        let resolved = HomeLayout {
            entries: vec![entry("library:1", true)],
            shortcuts: Vec::new(),
        }
        .resolve(HomeScope {
            rows: &[],
            local: &[1, 2],
            shared: &lakehouse,
        });
        assert_eq!(resolved.place(&LibraryRef::Local(1)), Place::Off);
        assert_eq!(resolved.place(&LibraryRef::Local(2)), Place::Row);
        assert_eq!(resolved.place(&lakehouse[0]), Place::Off);
        assert!(keys(&resolved).contains(&lakehouse[0].key().as_str()));
    }

    #[test]
    fn shortcuts_keep_order_drop_what_is_gone_and_hide_the_library_row() {
        let lakehouse = [shared("9")];
        let gone = shared("10").key();
        let resolved = HomeLayout {
            entries: vec![entry("library:4", false)],
            shortcuts: vec![
                lakehouse[0].key(),
                "dest:live_tv".into(),
                "library:4".into(),
                gone,
                "row:5".into(),
                "row:6".into(),
            ],
        }
        .resolve(HomeScope {
            rows: &[5],
            local: &[4],
            shared: &lakehouse,
        });
        assert_eq!(
            resolved.shortcuts,
            [
                lakehouse[0].key(),
                "dest:live_tv".into(),
                "library:4".into(),
                "row:5".into()
            ]
        );
        assert_eq!(resolved.place(&LibraryRef::Local(4)), Place::Shortcut);
        assert_eq!(resolved.place(&lakehouse[0]), Place::Shortcut);
        assert!(
            resolved
                .entries
                .iter()
                .any(|e| e.key == "library:4" && e.hidden),
            "a library that is a shortcut is not also a row"
        );
        assert!(
            resolved
                .entries
                .iter()
                .any(|e| e.key == "row:5" && !e.hidden),
            "a row may be on Home and a shortcut at once"
        );
    }

    #[test]
    fn validate_refuses_what_no_editor_sends() {
        let layout = |entries: Vec<HomeEntry>, shortcuts: &[&str]| HomeLayout {
            entries,
            shortcuts: shortcuts.iter().map(|k| (*k).to_owned()).collect(),
        };
        let share = shared("9").key();
        assert!(layout(
            vec![
                entry("libraries", false),
                entry("library:1", true),
                entry(&share, false)
            ],
            &["library:1", "dest:recordings", "row:2"]
        )
        .validate()
        .is_ok());
        for (entries, shortcuts) in [
            (vec![entry("dest:live_tv", false)], vec![]),
            (vec![entry("library:01", false)], vec![]),
            (vec![entry("shared:nope:9", false)], vec![]),
            (
                vec![entry("library:1", false), entry("library:1", true)],
                vec![],
            ),
            (vec![], vec!["shortcuts"]),
            (vec![], vec!["continue_watching"]),
            (vec![], vec!["dest:search"]),
            (vec![], vec!["row:2", "row:2"]),
            (vec![entry("library:1", false)], vec!["library:1"]),
        ] {
            assert!(
                layout(entries.clone(), &shortcuts).validate().is_err(),
                "{entries:?} {shortcuts:?}"
            );
        }
        let many: Vec<String> = (0..=MAX_SHORTCUTS).map(|i| row_key(i as i64)).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        assert!(layout(vec![], &many).validate().is_err());
    }

    #[test]
    fn a_layout_stored_before_shortcuts_still_reads() {
        let stored: HomeLayout =
            serde_json::from_str(r#"{"entries":[{"key":"libraries","hidden":true}]}"#)
                .expect("parse");
        assert!(stored.shortcuts.is_empty());
        assert!(stored.validate().is_ok());
    }

    #[test]
    fn a_row_needs_a_condition_and_bounded_groups() {
        let mut empty = RowSpec::default();
        assert!(empty.validate().is_err());
        let mut ok = RowSpec {
            all_of: vec![Term::Tag(1)],
            ..Default::default()
        };
        assert!(ok.validate().is_ok());
        let mut big = RowSpec {
            any_of: (0..17).map(Term::Tag).collect(),
            ..Default::default()
        };
        assert!(big.validate().is_err());
    }

    #[test]
    fn spec_json_shape_is_stable() {
        let spec: RowSpec = serde_json::from_str(
            r#"{"all_of":[{"tag":4}],"none_of":[{"genre":"Horror"}],"sort":"shuffle_daily","unwatched":"first"}"#,
        )
        .expect("parse");
        assert_eq!(spec.all_of, vec![Term::Tag(4)]);
        assert_eq!(spec.none_of, vec![Term::Genre("Horror".into())]);
        assert_eq!(spec.sort, RowSort::ShuffleDaily);
        assert!(serde_json::from_str::<RowSpec>(r#"{"bogus":1}"#).is_err());
    }
}
