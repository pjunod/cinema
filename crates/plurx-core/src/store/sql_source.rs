//! Small, typed SQL sources shared by both durable-store dialects.
//!
//! The parameter declaration order is the binding order. Rendering assigns
//! that same index to every occurrence, so SQLite's numeric `?N` and
//! hiqlite's first-appearance-sensitive `$N` cannot drift apart.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Param {
    UserId,
    Limit,
    LibraryId,
    WindowOffset,
    Kind,
    TmdbId,
    ImdbId,
}

impl Param {
    const fn token(self) -> &'static str {
        match self {
            Self::UserId => "@user_id@",
            Self::Limit => "@limit@",
            Self::LibraryId => "@library_id@",
            Self::WindowOffset => "@window_offset@",
            Self::Kind => "@kind@",
            Self::TmdbId => "@tmdb_id@",
            Self::ImdbId => "@imdb_id@",
        }
    }
}

#[derive(Debug)]
pub(super) struct Stmt {
    template: String,
    params: Vec<Param>,
}

impl Stmt {
    fn new(template: String, params: &[Param]) -> Self {
        debug_assert!(
            params.iter().all(|param| template.contains(param.token())),
            "every declared parameter occurs in the SQL source"
        );
        debug_assert!(
            params
                .iter()
                .enumerate()
                .all(|(index, param)| !params[..index].contains(param)),
            "a parameter is declared once and reused by token"
        );
        Self {
            template,
            params: params.to_vec(),
        }
    }

    fn render(&self, sigil: char) -> String {
        let mut sql = self.template.clone();
        for (index, param) in self.params.iter().enumerate() {
            sql = sql.replace(param.token(), &format!("{sigil}{}", index + 1));
        }
        debug_assert!(!sql.contains('@'), "no parameter token remains unresolved");
        sql
    }

    pub(super) fn sqlite(&self) -> String {
        self.render('?')
    }

    #[cfg(feature = "hiqlite-store")]
    pub(super) fn hiqlite(&self) -> String {
        self.render('$')
    }
}

/// K-05 M5: the catalogue read indexes the M0 query plans justified, created
/// by SQLite schema v70 and replicated schema v48 on an existing database and
/// by the schema of a fresh one. The measured before/after plans and timings
/// for both backends are in `benchmarks/evidence/query-plans-*.md`.
///
/// - `idx_items_tmdb` and `idx_items_imdb` are the two arms of
///   [`item_by_external_id`], which otherwise scans every item once per
///   lookup. They are partial because most rows (seasons, episodes, home
///   videos) carry neither id. The IMDb index is `COLLATE NOCASE` because the
///   lookup compares with that collation; a `BINARY` index cannot serve it.
/// - `idx_items_top_level_title` is a library's top-level items in title
///   order: the Title page reads it in order instead of sorting the whole
///   library, and every sort's count reads only top-level entries instead of
///   every season and episode. SQLite uses a partial index only for a query
///   whose `WHERE` contains the index's `WHERE` term as written, so the
///   predicate here is `TOP_LEVEL_ITEM_PREDICATE` character for character;
///   `top_level_title_index_is_the_top_level_predicate` fails if the two
///   drift, because a changed predicate needs a new index and a new
///   migration, never an edit of this shipped one.
///
/// `IF NOT EXISTS` makes every statement idempotent, which the replicated
/// step relies on when two voters race the same migration and when an older
/// marker is replayed under a shape that already has them.
pub(super) const ITEM_READ_INDEXES: &str = "\
CREATE INDEX IF NOT EXISTS idx_items_tmdb ON items(tmdb_id) WHERE tmdb_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_items_imdb ON items(imdb_id COLLATE NOCASE) WHERE imdb_id IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_items_top_level_title ON items(library_id, sort_title) WHERE (kind IN ('movie','show','book','audiobook') OR (kind IN ('folder','video','photo') AND parent_id IS NULL));
";

/// [`ITEM_READ_INDEXES`] one statement at a time, for a replicated
/// transaction.
#[cfg(feature = "hiqlite-store")]
pub(super) fn item_read_index_statements() -> impl Iterator<Item = &'static str> {
    ITEM_READ_INDEXES
        .split(';')
        .map(str::trim)
        .filter(|statement| !statement.is_empty())
}

/// The item of kind `@kind@` whose TMDB id is `@tmdb_id@`, else the one
/// whose IMDb id is `@imdb_id@` (case-insensitively): TMDB matches first,
/// then the lowest id. A null id matches nothing, so an id the caller does
/// not have can never pair with a row whose id is also NULL.
///
/// The rows are exactly those of `kind = @kind@ AND ((tmdb arm) OR (imdb
/// arm))`, the statement this replaced, and the `ORDER BY` is that
/// statement's verbatim, so the one row returned is the same. It is spelled
/// `id IN (tmdb arm UNION ALL imdb arm)` because the planner (bundled SQLite
/// 3.53) did not drive the `OR` from the two indexes in
/// `idx_items_tmdb` and `idx_items_imdb` ([`ITEM_READ_INDEXES`]): with them present it still scanned
/// `idx_items_library_kind` across every item, once per lookup. Each arm is
/// now one partial-index search and the outer query reads its rows by id.
pub(super) fn item_by_external_id(item_columns: &str) -> Stmt {
    Stmt::new(
        format!(
            "SELECT {item_columns} FROM items \
             WHERE kind = @kind@ AND id IN ( \
                 SELECT id FROM items \
                  WHERE @tmdb_id@ IS NOT NULL AND tmdb_id = @tmdb_id@ \
                 UNION ALL \
                 SELECT id FROM items \
                  WHERE @imdb_id@ IS NOT NULL AND imdb_id = @imdb_id@ COLLATE NOCASE) \
             ORDER BY (@tmdb_id@ IS NOT NULL AND tmdb_id = @tmdb_id@) DESC, id \
             LIMIT 1"
        ),
        &[Param::Kind, Param::TmdbId, Param::ImdbId],
    )
}

/// The first window `recently_added` reads, in rows per requested card.
pub(super) const RECENTLY_ADDED_FIRST_WINDOW: i64 = 8;

/// The zero-based offset of the row whose `added_at` bounds the window of
/// `window_rows` newest rows, or `i64::MAX` (no bound: the whole candidate
/// set) for a negative limit, which SQLite reads as "no limit".
pub(super) fn recently_added_first_window_offset(limit: i64) -> i64 {
    if limit < 0 {
        return i64::MAX;
    }
    limit
        .max(1)
        .saturating_mul(RECENTLY_ADDED_FIRST_WINDOW)
        .saturating_sub(1)
}

/// The next window after one that was cut and yielded too few cards.
pub(super) fn recently_added_wider_window_offset(offset: i64) -> i64 {
    offset.saturating_mul(2).saturating_add(1)
}

/// One card per movie, per show (its newest episode represents it) and per
/// home video or folder, newest first, read from a window of the newest rows
/// instead of the whole catalogue (K-05 section 3.5).
///
/// `cut` is the `added_at` of the window's last row (`@window_offset@` rows
/// down the `idx_items_added` order, under the same predicates as the
/// ranking); the ranking then reads every row at or after it. Cutting on
/// `added_at` alone, not on `(added_at, id)`, keeps every row that ties with
/// the boundary inside the window, so for every group with a row in the
/// window, all of the group's rows at its newest `added_at` are in the
/// window too, and its representative (newest by `added_at`, then season,
/// episode and id) is the one the whole-catalogue ranking picks. A group
/// with no row in the window is older than every group in it. So the first
/// `limit` cards are exact whenever the window holds at least `limit`
/// groups, and when `cut` is empty the window is the whole candidate set.
/// `rail_window_cut` tells the caller which case it is in: a cut window that
/// yielded fewer than `limit` cards must be widened and read again.
///
/// The catalogue-wide rail (`@library_id@` null) leaves out Recordings
/// libraries on every backend and read path; a Recordings library's own
/// rail still lists its recordings.
pub(super) fn recently_added(item_columns: &str, ranked_columns: &str) -> Stmt {
    let filter = "i.kind IN ('movie','episode','video','folder','book','audiobook') \
         AND i.offloaded_at IS NULL \
         AND (@library_id@ IS NULL OR i.library_id = @library_id@) \
         AND (@library_id@ IS NOT NULL OR NOT EXISTS (SELECT 1 FROM libraries l \
             WHERE l.id = i.library_id AND l.kind = 'recordings'))";
    Stmt::new(
        format!(
            "WITH cut AS ( \
                 SELECT i.added_at FROM items i WHERE {filter} \
                 ORDER BY i.added_at DESC LIMIT 1 OFFSET @window_offset@ \
             ), ranked AS ( \
                 SELECT {item_columns}, show.title AS rail_show_title, \
                        season.poster_path AS rail_season_poster, \
                        show.backdrop_path AS rail_show_backdrop, \
                        ROW_NUMBER() OVER (PARTITION BY CASE \
                            WHEN i.kind = 'episode' AND show.id IS NOT NULL \
                            THEN 'show:' || show.id ELSE 'item:' || i.id END \
                            ORDER BY i.added_at DESC, COALESCE(season.season_number, -1) DESC, \
                            COALESCE(i.episode_number, -1) DESC, i.id DESC) AS rail_rank \
                 FROM items i \
                 LEFT JOIN items season ON season.id = i.parent_id AND i.kind = 'episode' \
                 LEFT JOIN items show ON show.id = season.parent_id \
                 WHERE {filter} \
                   AND i.added_at >= COALESCE((SELECT added_at FROM cut), -9223372036854775808) \
             ) \
             SELECT {ranked_columns}, r.rail_show_title, r.rail_season_poster, \
                    r.rail_show_backdrop, \
                    EXISTS (SELECT 1 FROM cut) AS rail_window_cut \
             FROM ranked r WHERE r.rail_rank = 1 \
             ORDER BY r.added_at DESC, r.id DESC LIMIT @limit@"
        ),
        &[Param::LibraryId, Param::WindowOffset, Param::Limit],
    )
}

pub(super) fn next_up(item_columns: &str) -> Stmt {
    Stmt::new(
        format!(
            "SELECT {item_columns}, show.title AS rail_show_title, \
                    season.poster_path AS rail_season_poster, \
                    show.backdrop_path AS rail_show_backdrop, \
                    MIN(season.season_number*100000 + e.episode_number) AS ord \
             {NEXT_UP_FROM}"
        ),
        &[Param::UserId, Param::Limit],
    )
}

/// Everything after `next_up`'s select list: shared verbatim by
/// [`progress_rails`] so the two can never pick different episodes. The grouped watch
/// query computes the furthest watched ordinal once per show rather than once
/// per candidate episode.
const NEXT_UP_FROM: &str = "FROM items e JOIN items season ON season.id = e.parent_id \
             JOIN items show ON show.id = season.parent_id \
             JOIN ( \
                 SELECT se.parent_id AS show_id, \
                        MAX(se.season_number*100000 + ep.episode_number) AS watched_ordinal \
                 FROM watch_state w JOIN items ep ON ep.id = w.item_id AND ep.kind = 'episode' \
                 JOIN items se ON se.id = ep.parent_id \
                 WHERE w.user_id = @user_id@ AND w.watched = 1 \
                 GROUP BY se.parent_id \
             ) progress ON progress.show_id = show.id \
             WHERE e.kind = 'episode' \
               AND e.id NOT IN (SELECT item_id FROM watch_state \
                                WHERE user_id = @user_id@ AND (watched = 1 OR position_ms > 0)) \
               AND (season.season_number*100000 + e.episode_number) \
                   > COALESCE(progress.watched_ordinal, -1) \
               AND show.id NOT IN (SELECT sh.id FROM watch_state w \
                   JOIN items ep ON ep.id = w.item_id AND ep.kind = 'episode' \
                   JOIN items se ON se.id = ep.parent_id JOIN items sh ON sh.id = se.parent_id \
                   WHERE w.user_id = @user_id@ AND w.watched = 0 AND w.position_ms > 0) \
             GROUP BY show.id ORDER BY show.sort_title LIMIT @limit@";

/// The facade projects IDs with its own coherent catalog snapshot. Reuse
/// the native next-episode predicate before any caller paging or series filter.
pub(super) fn jellyfin_next_up_ids() -> String {
    let predicate = NEXT_UP_FROM
        .split_once(" ORDER BY show.sort_title LIMIT @limit@")
        .expect("native next-up suffix")
        .0;
    format!(
        "SELECT e.id, MIN(season.season_number*100000 + e.episode_number) AS ord {}",
        predicate.replace("@user_id@", "(SELECT user_id FROM scope)")
    )
}

/// Continue-watching and next-up as one statement (K-04 M3).
///
/// Each rail keeps its own filter, order and limit inside its own
/// subquery, and the outer order restores each rail's order from the key it
/// was ranked by: `rail_key_int` (most recent progress first) for
/// continue-watching, `rail_key_text` (show sort title) for next-up. Rows
/// that tie on a rail's key were in no defined order before this statement
/// and are in none now. Columns: `rail`, `rail_key_int`, `rail_key_text`,
/// then the item columns, `rail_show_title`, `rail_season_poster`,
/// `rail_show_backdrop`, the four `watch_*` columns (NULL on next-up rows) and
/// `ord` (NULL on continue-watching rows).
pub(super) fn progress_rails(in_progress_columns: &str, next_up_columns: &str) -> Stmt {
    Stmt::new(
        format!(
            "SELECT * FROM ( \
                 SELECT 0 AS rail, w.updated_at AS rail_key_int, NULL AS rail_key_text, \
                        {in_progress_columns}, show.title AS rail_show_title, \
                        season.poster_path AS rail_season_poster, \
                        show.backdrop_path AS rail_show_backdrop, \
                        w.position_ms AS watch_position_ms, \
                        w.duration_ms AS watch_duration_ms, \
                        w.watched AS watch_watched, w.updated_at AS watch_updated_at, \
                        NULL AS ord \
                 FROM watch_state w JOIN items i ON i.id = w.item_id \
                 LEFT JOIN items season ON season.id = i.parent_id AND i.kind = 'episode' \
                 LEFT JOIN items show ON show.id = season.parent_id \
                 WHERE w.user_id = @user_id@ AND w.watched = 0 AND w.position_ms > 0 \
                   AND i.kind IN ('movie','episode','video','audiobook') \
                   AND i.offloaded_at IS NULL \
                 ORDER BY w.updated_at DESC LIMIT @limit@ \
             ) \
             UNION ALL \
             SELECT * FROM ( \
                 SELECT 1 AS rail, NULL AS rail_key_int, show.sort_title AS rail_key_text, \
                        {next_up_columns}, show.title AS rail_show_title, \
                        season.poster_path AS rail_season_poster, \
                        show.backdrop_path AS rail_show_backdrop, \
                        NULL AS watch_position_ms, NULL AS watch_duration_ms, \
                        NULL AS watch_watched, NULL AS watch_updated_at, \
                        MIN(season.season_number*100000 + e.episode_number) AS ord \
                 {NEXT_UP_FROM} \
             ) \
             ORDER BY rail, rail_key_int DESC, rail_key_text"
        ),
        &[Param::UserId, Param::Limit],
    )
}

#[cfg(all(test, feature = "hiqlite-store"))]
mod tests {
    use super::*;

    #[test]
    fn next_up_renders_equivalent_valid_dialects_from_one_parameter_order() {
        let statement = next_up("e.id, e.title");
        assert_eq!(statement.params, [Param::UserId, Param::Limit]);
        let sqlite = statement.sqlite();
        let hiqlite = statement.hiqlite();
        assert_eq!(sqlite.replace('?', "$"), hiqlite);
        super::super::placeholder_census::validate_sqlite_placeholders(&sqlite)
            .expect("the SQLite dialect has contiguous numeric placeholders");
        super::super::hiqlite::validate_sql(&hiqlite)
            .expect("the replicated dialect introduces placeholders in binding order");
    }

    #[test]
    fn next_up_groups_watched_ordinals_once_and_preserves_user_isolation_and_nulls() {
        let db = rusqlite::Connection::open_in_memory().expect("next up fixture");
        db.execute_batch(
            "CREATE TABLE items(id INTEGER PRIMARY KEY, kind TEXT, parent_id INTEGER,
                                season_number INTEGER, episode_number INTEGER, title TEXT,
                                sort_title TEXT, poster_path TEXT, backdrop_path TEXT);
             CREATE TABLE watch_state(user_id INTEGER, item_id INTEGER, watched INTEGER,
                                      position_ms INTEGER, PRIMARY KEY(user_id, item_id));
             INSERT INTO items(id, kind, parent_id, season_number, episode_number, sort_title) VALUES
              (1, 'show', NULL, NULL, NULL, 'A'),
              (2, 'show', NULL, NULL, NULL, 'B'),
              (3, 'show', NULL, NULL, NULL, 'C'),
              (10, 'season', 1, 1, NULL, ''),
              (20, 'season', 2, 2, NULL, ''),
              (30, 'season', 3, 3, NULL, ''),
              (100, 'episode', 10, NULL, 1, ''),
              (101, 'episode', 10, NULL, 2, ''),
              (102, 'episode', 10, NULL, 2, ''),
              (103, 'episode', 10, NULL, 3, ''),
              (104, 'episode', 10, NULL, NULL, ''),
              (200, 'episode', 20, NULL, NULL, ''),
              (201, 'episode', 20, NULL, 1, ''),
              (300, 'episode', 30, NULL, 1, ''),
              (301, 'episode', 30, NULL, 2, '');
             INSERT INTO watch_state VALUES
              (1,100,1,0), (1,200,1,0), (2,300,1,0), (2,103,1,0);",
        )
        .expect("watched null, tied next and independent users");
        let sql = next_up("e.id, e.title").sqlite();
        let mut explain = db
            .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
            .expect("next up plan");
        let detail = explain
            .query_map([1_i64, 20], |row| row.get::<_, String>(3))
            .expect("plan rows")
            .collect::<Result<Vec<_>, _>>()
            .expect("plan details")
            .join("\n");
        assert!(
            (detail.contains("MATERIALIZE progress") || detail.contains("CO-ROUTINE progress"))
                && !detail.contains("CORRELATED SCALAR SUBQUERY"),
            "{detail}"
        );
        let mut statement = db.prepare(&sql).expect("next up statement");
        let mut next = |user| {
            statement
                .query_map([user, 20], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(5)?))
                })
                .expect("next up rows")
                .collect::<Result<Vec<_>, _>>()
                .expect("next up results")
        };
        let first = next(1);
        assert_eq!(first.len(), 2);
        assert!([101, 102].contains(&first[0].0));
        assert_eq!(first[0].1, 100_002);
        assert_eq!(first[1], (201, 200_001));
        assert_eq!(next(2), [(301, 300_002)]);
    }

    #[test]
    fn progress_rails_renders_equivalent_valid_dialects_and_embeds_next_up_verbatim() {
        let statement = progress_rails("i.id, i.title", "e.id, e.title");
        assert_eq!(statement.params, [Param::UserId, Param::Limit]);
        let sqlite = statement.sqlite();
        let hiqlite = statement.hiqlite();
        assert_eq!(sqlite.replace('?', "$"), hiqlite);
        super::super::placeholder_census::validate_sqlite_placeholders(&sqlite)
            .expect("the SQLite dialect has contiguous numeric placeholders");
        super::super::hiqlite::validate_sql(&hiqlite)
            .expect("the replicated dialect introduces placeholders in binding order");
        let next_up_tail = next_up("e.id, e.title").hiqlite();
        let tail = &next_up_tail[next_up_tail.find("FROM items e").expect("next-up FROM")..];
        assert!(
            hiqlite.contains(tail),
            "next-up rail must run next_up's exact FROM"
        );
    }

    #[test]
    fn recently_added_renders_equivalent_valid_dialects_from_one_parameter_order() {
        let statement = recently_added("i.id, i.added_at", "r.id, r.added_at");
        assert_eq!(
            statement.params,
            [Param::LibraryId, Param::WindowOffset, Param::Limit]
        );
        let sqlite = statement.sqlite();
        let hiqlite = statement.hiqlite();
        assert_eq!(sqlite.replace('?', "$"), hiqlite);
        super::super::placeholder_census::validate_sqlite_placeholders(&sqlite)
            .expect("the SQLite dialect has contiguous numeric placeholders");
        super::super::hiqlite::validate_sql(&hiqlite)
            .expect("the replicated dialect introduces placeholders in binding order");
    }

    #[test]
    fn recently_added_windows_start_at_eight_rows_a_card_and_double() {
        assert_eq!(recently_added_first_window_offset(24), 191);
        assert_eq!(recently_added_first_window_offset(0), 7);
        assert_eq!(recently_added_first_window_offset(-1), i64::MAX);
        assert_eq!(recently_added_wider_window_offset(191), 383);
        assert_eq!(recently_added_wider_window_offset(i64::MAX), i64::MAX);
    }

    #[test]
    fn item_by_external_id_renders_equivalent_valid_dialects_from_one_parameter_order() {
        let statement = item_by_external_id("id, kind");
        assert_eq!(
            statement.params,
            [Param::Kind, Param::TmdbId, Param::ImdbId]
        );
        let sqlite = statement.sqlite();
        let hiqlite = statement.hiqlite();
        assert_eq!(sqlite.replace('?', "$"), hiqlite);
        super::super::placeholder_census::validate_sqlite_placeholders(&sqlite)
            .expect("the SQLite dialect has contiguous numeric placeholders");
        super::super::hiqlite::validate_sql(&hiqlite)
            .expect("the replicated dialect introduces placeholders in binding order");
    }

    /// A partial index serves only a query whose `WHERE` contains the
    /// index's own `WHERE` term, so `idx_items_top_level_title` is useful
    /// exactly while its predicate is the one the library pages carry.
    #[test]
    fn top_level_title_index_is_the_top_level_predicate() {
        let predicate = super::super::TOP_LEVEL_ITEM_PREDICATE;
        assert!(
            ITEM_READ_INDEXES.contains(&format!(
                "idx_items_top_level_title ON items(library_id, sort_title) WHERE {predicate};"
            )),
            "TOP_LEVEL_ITEM_PREDICATE changed: the shipped v70/v48 index no longer \
             serves the library pages. Add a new index with the new predicate in a new \
             migration on both backends (and drop the old one there); never edit this one."
        );
        assert_eq!(item_read_index_statements().count(), 3);
    }
}
