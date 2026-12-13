//! Native catalog list, Home hub and search query codecs.

use serde::Deserialize;

const DEFAULT_LIMIT: i64 = 60;
const MAX_LIMIT: i64 = 200;

#[derive(Deserialize)]
pub struct ListQuery {
    pub sort: Option<String>,
    pub offset: Option<i64>,
    pub limit: Option<i64>,
    /// `1` adds the aggregated `media` block to each playable item. Opt-in
    /// because it costs one more (still page-wide) query and a few hundred
    /// bytes a row: the clients that want spec columns ask for them, and
    /// everyone else keeps the response they already parse, byte for byte.
    pub facts: Option<u8>,
    /// Narrow the grid to one genre. Absent (the default) is the whole
    /// library, byte for byte what this endpoint returned before the
    /// parameter existed. Matched case-insensitively against the item's
    /// stored genres; an unknown genre is an empty page and a `total` of 0,
    /// not an error — the client asked a well-formed question and the answer
    /// is "nothing".
    pub genre: Option<String>,
    /// `disk` (default: what plays now), `offloaded`, or `everything`.
    /// Offloaded titles keep their item and watch history but have no files;
    /// a show with some seasons offloaded is listed under both `disk` and
    /// `offloaded`. Search ignores this and always includes them.
    pub presence: Option<String>,
    /// Comma-separated tag ids the grid must carry (custom tags). Absent is
    /// the unchanged grid; only tags visible to the caller ever match.
    pub tags: Option<String>,
    /// `any` (default) or `all` of `tags`.
    pub tag_mode: Option<String>,
    /// Comma-separated tag ids the grid must not carry.
    pub not_tags: Option<String>,
}

/// Page bounds and normalized filters for a library grid.
pub struct ListOptions<'a> {
    pub offset: i64,
    pub limit: i64,
    pub genre: Option<&'a str>,
    pub presence: Option<&'a str>,
    pub include_facts: bool,
}

impl ListQuery {
    pub fn options(&self) -> ListOptions<'_> {
        // Empty and whitespace-only filters are equivalent to omitted filters.
        ListOptions {
            offset: self.offset.unwrap_or(0).max(0),
            limit: clamp_limit(self.limit),
            genre: self
                .genre
                .as_deref()
                .map(str::trim)
                .filter(|g| !g.is_empty()),
            presence: self
                .presence
                .as_deref()
                .map(str::trim)
                .filter(|p| !p.is_empty()),
            include_facts: self.facts == Some(1),
        }
    }
}

#[derive(Deserialize)]
pub struct HubsQuery {
    pub library_id: Option<i64>,
}

#[derive(Deserialize)]
pub struct SearchQuery {
    pub q: Option<String>,
    pub limit: Option<i64>,
}

pub fn clamp_limit(limit: Option<i64>) -> i64 {
    limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn list_options_keep_wire_defaults_and_bounds() {
        let omitted: ListQuery = serde_json::from_value(json!({})).expect("default query");
        let defaults = omitted.options();
        assert_eq!((defaults.offset, defaults.limit), (0, 60));
        assert_eq!(defaults.genre, None);
        assert_eq!(defaults.presence, None);
        assert!(!defaults.include_facts);

        let explicit: ListQuery = serde_json::from_value(json!({
            "offset": -9,
            "limit": 999,
            "genre": "  Science Fiction ",
            "presence": "  ",
            "facts": 1
        }))
        .expect("explicit query");
        let options = explicit.options();
        assert_eq!((options.offset, options.limit), (0, 200));
        assert_eq!(options.genre, Some("Science Fiction"));
        assert_eq!(options.presence, None);
        assert!(options.include_facts);
        assert_eq!(clamp_limit(Some(0)), 1);
    }
}
