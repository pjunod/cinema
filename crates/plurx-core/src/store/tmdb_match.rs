//! An explicit provider selection replaces provider-derived facts while
//! preserving catalogue IDs, file ownership, and user data.

use crate::domain::ItemKind;
use crate::metadata::tmdb::Match;

#[derive(Clone, Debug)]
pub struct TmdbMatchChange {
    pub item_id: i64,
    pub library_id: i64,
    pub kind: ItemKind,
    pub expected_tmdb_id: Option<i64>,
    pub selection: Match,
}

// The target set is materialized before any row is updated. A show's own
// update changes the ID used in the precondition for all of its descendants.
pub(super) const REPLACE_MATCH: &str = "WITH target AS MATERIALIZED (
    SELECT item.id, item.kind FROM items item
    JOIN libraries library ON library.id = item.library_id
    WHERE item.id = ?1 AND item.library_id = ?2 AND item.kind = ?3
      AND item.tmdb_id IS ?4 AND library.anime = 0
      AND ((item.kind = 'movie' AND library.kind = 'movies')
        OR (item.kind = 'show' AND library.kind = 'shows'))";

pub(super) const REPLACE_MATCH_UPDATE: &str = ")
    UPDATE items SET
      title = CASE WHEN id = ?1 THEN ?5
                   WHEN kind = 'episode' AND episode_number IS NOT NULL
                      THEN 'Episode ' || episode_number ELSE title END,
      sort_title = CASE WHEN id = ?1 THEN ?6
                        WHEN kind = 'episode' AND episode_number IS NOT NULL
                           THEN 'episode ' || episode_number ELSE sort_title END,
      tmdb_id = CASE WHEN id = ?1 THEN ?7 END,
      year = CASE WHEN id = ?1 THEN ?8 END,
      overview = CASE WHEN id = ?1 THEN ?9 END,
      imdb_id = CASE WHEN id = ?1 THEN ?10 END,
      air_date = CASE WHEN id = ?1 THEN ?11 END,
      runtime_ms = CASE WHEN id = ?1 THEN ?12 END,
      genres = CASE WHEN id = ?1 THEN ?13 ELSE '[]' END,
      poster_path = NULL, backdrop_path = NULL, metadata_at = NULL,
      artwork_attempted_at = NULL, artwork_error = NULL, updated_at = ?14
    WHERE library_id = ?2 AND (
      id IN (SELECT id FROM target)
      OR (kind = 'season' AND parent_id IN (SELECT id FROM target WHERE kind = 'show'))
      OR (kind = 'episode' AND parent_id IN (
        SELECT season.id FROM items season JOIN target ON season.parent_id = target.id
        WHERE season.library_id = ?2 AND season.kind = 'season' AND target.kind = 'show')))";

pub(super) fn clear_match_ratings(table: &str, fence: &str) -> String {
    format!("{REPLACE_MATCH}{fence}) DELETE FROM {table} WHERE item_id IN (SELECT id FROM target)")
}
