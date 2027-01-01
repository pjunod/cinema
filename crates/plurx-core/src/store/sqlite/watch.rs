//! Per-user watch state and the continue-watching row.

use async_trait::async_trait;
use rusqlite::{params, OptionalExtension};

use super::{item_cols, item_from_row, SqliteStore, ITEM_COL_COUNT};
use crate::domain::{InProgressItem, RecentItem, WatchRollup, WatchState};
use crate::error::StoreError;
use crate::store::{ProgressRails, WatchStore, WatchSummary};

/// Fraction of runtime past which an item is considered watched.
const WATCHED_THRESHOLD: f64 = 0.95;

/// Kinds that carry watch state. Photos are excluded deliberately: a home
/// library full of stills would otherwise make every folder permanently
/// unwatched, since nothing ever marks a picture seen.
const PLAYABLE_KINDS: &str = "'movie','episode','video','audiobook'";

fn watch_from_row(row: &rusqlite::Row<'_>, base: usize) -> rusqlite::Result<WatchState> {
    Ok(WatchState {
        position_ms: row.get(base)?,
        duration_ms: row.get(base + 1)?,
        watched: row.get::<_, i64>(base + 2)? != 0,
        updated_at: row.get(base + 3)?,
    })
}

/// rarray would need a feature; a temp-free IN via json_each keeps the query
/// parameter-count bounded regardless of list length. CROSS JOIN fixes the
/// loop order: one `(user_id, item_id)` key lookup per requested id. Left to
/// the planner, the join walked every watch row the user has through
/// `idx_watch_updated` and scanned the id list for each (K-05 M0: 15.6 ms
/// warm for a 50-id page of a user with 7,000 rows).
const WATCH_MAP_SQL: &str =
    "SELECT w.item_id, w.position_ms, w.duration_ms, w.watched, w.updated_at
     FROM json_each(?2) j
     CROSS JOIN watch_state w ON w.user_id = ?1 AND w.item_id = j.value";

fn watch_map_on(
    conn: &rusqlite::Connection,
    user_id: i64,
    item_ids: &[i64],
) -> Result<Vec<(i64, WatchState)>, StoreError> {
    if item_ids.is_empty() {
        return Ok(Vec::new());
    }
    let ids_json =
        serde_json::to_string(item_ids).map_err(|e| StoreError::Database(e.to_string()))?;
    super::trace_statement("watch_map", WATCH_MAP_SQL);
    let mut stmt = conn.prepare(WATCH_MAP_SQL)?;
    let rows = stmt
        .query_map(params![user_id, ids_json], |row| {
            Ok((row.get::<_, i64>(0)?, watch_from_row(row, 1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// The watch-rollup statements' plan is pinned so `sqlite_stat1` cannot
/// change it (K-05). The plan without statistics drives from the requested
/// trees: each root and its descendants by rowid and `idx_items_parent`, then
/// each tree row's item by rowid. With statistics (the Hiqlite voters always
/// have them: the vendored state machine runs `PRAGMA optimize`) the planner
/// instead skip-scanned every item through `idx_items_library_kind` for the
/// playable kinds and probed the tree through an automatic index, 2.6 → 7.9 ms
/// on the K-05 fixture. So: `NOT INDEXED` on the seed and on the leaf join
/// leaves them only the rowid, `INDEXED BY idx_items_parent` names the one
/// index the recursion uses, and `CROSS JOIN` keeps the tree as the outer
/// loop. `watch_rollup_plans_do_not_depend_on_statistics` pins the plan on
/// both backends' statements. The Hiqlite statements in `hiqlite_media.rs`
/// carry the same three pins.
///
/// One walk for the whole page: the recursion carries the root it started
/// from alongside each descendant, so a single pass can group the leaf counts
/// back onto the containers that asked. UNION (not UNION ALL) still dedupes,
/// so a parent cycle terminates — and a (root, id) pair is unique per root, so
/// two containers on the same page never contaminate each other's count.
fn watch_rollups_sql(list: &str) -> String {
    format!(
        "WITH RECURSIVE tree(root, id) AS (
                 SELECT id, id FROM items NOT INDEXED WHERE id IN ({list})
                 UNION
                 SELECT t.root, i.id FROM items i INDEXED BY idx_items_parent
                 JOIN tree t ON i.parent_id = t.id
             )
             SELECT t.root, COUNT(*), COALESCE(SUM(w.watched), 0)
             FROM tree t
             CROSS JOIN items i NOT INDEXED ON i.id = t.id
             LEFT JOIN watch_state w ON w.item_id = i.id AND w.user_id = ?1
             WHERE i.kind IN ({PLAYABLE_KINDS})
             GROUP BY t.root"
    )
}

/// [`watch_rollups_sql`] for one container, with the same pins.
fn watch_rollup_sql() -> String {
    format!(
        "WITH RECURSIVE tree(id) AS (
             SELECT id FROM items NOT INDEXED WHERE id = ?2
             UNION
             SELECT i.id FROM items i INDEXED BY idx_items_parent
             JOIN tree t ON i.parent_id = t.id
         )
         SELECT COUNT(*),
                COALESCE(SUM(w.watched), 0)
         FROM tree t
         CROSS JOIN items i NOT INDEXED ON i.id = t.id
         LEFT JOIN watch_state w ON w.item_id = i.id AND w.user_id = ?1
         WHERE i.kind IN ({PLAYABLE_KINDS})"
    )
}

fn watch_rollups_on(
    conn: &rusqlite::Connection,
    user_id: i64,
    ids: &[i64],
) -> Result<std::collections::HashMap<i64, WatchRollup>, StoreError> {
    if ids.is_empty() {
        return Ok(std::collections::HashMap::new());
    }
    // ids are our own row ids (trusted i64s), so an inline IN-list is
    // safe — same reasoning `child_counts` runs on.
    let list = ids.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
    let sql = watch_rollups_sql(&list);
    super::trace_statement("watch_rollups", &sql);
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt
        .query_map(params![user_id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                WatchRollup {
                    leaves: row.get(1)?,
                    watched: row.get(2)?,
                },
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    // A container with nothing playable under it produces no group,
    // and the single-item version answers 0/0 for exactly that case.
    // Seed the map so both agree.
    let mut out: std::collections::HashMap<i64, WatchRollup> = ids
        .iter()
        .copied()
        .map(|id| (id, WatchRollup::default()))
        .collect();
    out.extend(rows);
    Ok(out)
}

impl SqliteStore {
    /// One watch-state read: one connection checkout, counted into the
    /// current HTTP request's watch reads (K-04 M3).
    async fn watch_read<T, F>(&self, read: F) -> Result<T, StoreError>
    where
        F: FnOnce(&rusqlite::Connection) -> Result<T, StoreError> + Send + 'static,
        T: Send + 'static,
    {
        crate::store::record_http_watch_read();
        self.with_conn(read).await
    }

    /// [`Self::watch_read`] on a read connection (K-05 M1 moved these reads
    /// off the writer), counted the same way.
    async fn watch_read_pooled<T, F>(&self, read: F) -> Result<T, StoreError>
    where
        F: FnOnce(&rusqlite::Connection) -> Result<T, StoreError> + Send + 'static,
        T: Send + 'static,
    {
        crate::store::record_http_watch_read();
        self.with_read(read).await
    }

    /// [`Self::watch_read_pooled`] inside one read transaction, for a closure
    /// whose statements must describe the same watch state.
    async fn watch_read_snapshot<T, F>(&self, read: F) -> Result<T, StoreError>
    where
        F: FnOnce(&rusqlite::Connection) -> Result<T, StoreError> + Send + 'static,
        T: Send + 'static,
    {
        crate::store::record_http_watch_read();
        self.with_read_txn(read).await
    }
}

#[async_trait]
impl WatchStore for SqliteStore {
    async fn watch_state(
        &self,
        user_id: i64,
        item_id: i64,
    ) -> Result<Option<WatchState>, StoreError> {
        self.watch_read(move |conn| {
            Ok(conn
                .query_row(
                    "SELECT position_ms, duration_ms, watched, updated_at
                     FROM watch_state WHERE user_id = ?1 AND item_id = ?2",
                    params![user_id, item_id],
                    |row| watch_from_row(row, 0),
                )
                .optional()?)
        })
        .await
    }

    async fn watch_map(
        &self,
        user_id: i64,
        item_ids: &[i64],
    ) -> Result<Vec<(i64, WatchState)>, StoreError> {
        if item_ids.is_empty() {
            return Ok(Vec::new());
        }
        let item_ids = item_ids.to_vec();
        self.watch_read_pooled(move |conn| watch_map_on(conn, user_id, &item_ids))
            .await
    }

    async fn watch_summary(
        &self,
        user_id: i64,
        item_ids: &[i64],
        container_ids: &[i64],
    ) -> Result<WatchSummary, StoreError> {
        let item_ids = item_ids.to_vec();
        let container_ids = container_ids.to_vec();
        // One closure in one read transaction: both statements read the same
        // WAL snapshot, so both halves describe the same watch state.
        self.watch_read_snapshot(move |conn| {
            Ok(WatchSummary {
                watch: watch_map_on(conn, user_id, &item_ids)?,
                rollups: watch_rollups_on(conn, user_id, &container_ids)?,
            })
        })
        .await
    }

    async fn progress_rails(&self, user_id: i64, limit: i64) -> Result<ProgressRails, StoreError> {
        self.watch_read_pooled(move |conn| {
            let sql =
                super::super::sql_source::progress_rails(&item_cols("i"), &item_cols("e")).sqlite();
            let mut stmt = conn.prepare(&sql)?;
            let mut rails = ProgressRails::default();
            let mut rows = stmt.query(params![user_id, limit])?;
            // Columns: rail, rail_key_int, rail_key_text, items…, show title,
            // season poster, show backdrop, four watch columns, ord.
            const ITEM_BASE: usize = 3;
            while let Some(row) = rows.next()? {
                let item = item_from_row(row, ITEM_BASE)?;
                let show_title = row.get(ITEM_BASE + ITEM_COL_COUNT)?;
                let season_poster = row.get(ITEM_BASE + ITEM_COL_COUNT + 1)?;
                let show_backdrop = row.get(ITEM_BASE + ITEM_COL_COUNT + 2)?;
                if row.get::<_, i64>(0)? == 0 {
                    rails.continue_watching.push(InProgressItem {
                        item,
                        show_title,
                        state: watch_from_row(row, ITEM_BASE + ITEM_COL_COUNT + 3)?,
                        season_poster,
                        show_backdrop,
                    });
                } else {
                    rails.next_up.push(RecentItem {
                        item,
                        show_title,
                        season_poster,
                        show_backdrop,
                    });
                }
            }
            Ok(rails)
        })
        .await
    }

    async fn put_progress_at(
        &self,
        user_id: i64,
        item_id: i64,
        position_ms: i64,
        duration_ms: Option<i64>,
        recorded_at: Option<i64>,
    ) -> Result<WatchState, StoreError> {
        self.with_conn(move |conn| {
            // The client's idea of duration is untrustworthy: progressive
            // remux and growing HLS playlists report a duration that climbs
            // as data arrives, so position/duration would cross the watched
            // threshold after five minutes of a two-hour film. The probe
            // duration recorded at scan time is authoritative; the client's
            // number is only a fallback for files ffprobe couldn't time.
            let known: Option<i64> = conn
                .query_row(
                    "SELECT CASE WHEN i.kind = 'audiobook'
                                 THEN SUM(f.duration_ms)
                                 ELSE MAX(f.duration_ms) END
                     FROM items i
                     JOIN files f ON f.item_id = i.id
                     WHERE i.id = ?1 AND f.duration_ms IS NOT NULL AND f.duration_ms > 0
                     GROUP BY i.kind",
                    params![item_id],
                    |row| row.get(0),
                )
                .optional()?;
            let effective = known.or(duration_ms).filter(|d| *d > 0);

            // A position past the end is either a client bug or a stream whose
            // own duration outgrew the probe. Storing it verbatim would leave a
            // resume point beyond the last frame, so clamp to the runtime; the
            // item still counts as finished, it just no longer claims to be
            // finished somewhere that doesn't exist.
            let position_ms = match effective {
                Some(d) => position_ms.clamp(0, d),
                None => position_ms.max(0),
            };

            // Auto-mark watched past the threshold; never un-watch here.
            let watched = match effective {
                Some(d) => (position_ms as f64 / d as f64) >= WATCHED_THRESHOLD,
                None => false,
            };
            let now = conn.query_row("SELECT unixepoch()", [], |row| row.get::<_, i64>(0))?;
            let at = recorded_at.unwrap_or(now).clamp(0, now);
            let state = conn.query_row(
                "INSERT INTO watch_state
                     (user_id, item_id, position_ms, duration_ms, watched, updated_at, signal_source)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'playback')
                 ON CONFLICT(user_id, item_id) DO UPDATE SET
                     position_ms = excluded.position_ms,
                     duration_ms = COALESCE(excluded.duration_ms, watch_state.duration_ms),
                     watched = watch_state.watched OR excluded.watched,
                     updated_at = excluded.updated_at,
                     signal_source = 'playback'
                 -- A dated replay must not rewind a newer device. An ordinary
                 -- online heartbeat is authoritative now even if an imported
                 -- clock previously left a future timestamp in this row.
                 WHERE ?7 = 1 OR excluded.updated_at >= watch_state.updated_at
                 RETURNING position_ms, duration_ms, watched, updated_at",
                params![
                    user_id,
                    item_id,
                    position_ms,
                    effective,
                    watched as i64,
                    at,
                    recorded_at.is_none() as i64
                ],
                |row| watch_from_row(row, 0),
            ).or_else(|error| {
                if matches!(error, rusqlite::Error::QueryReturnedNoRows) {
                    conn.query_row(
                        "SELECT position_ms, duration_ms, watched, updated_at
                         FROM watch_state WHERE user_id = ?1 AND item_id = ?2",
                        params![user_id, item_id],
                        |row| watch_from_row(row, 0),
                    )
                } else {
                    Err(error)
                }
            })?;
            Ok(state)
        })
        .await
    }

    async fn put_progress_if_current(
        &self,
        user_id: i64,
        item_id: i64,
        expected: &WatchState,
        position_ms: i64,
        duration_ms: Option<i64>,
    ) -> Result<Option<WatchState>, StoreError> {
        let expected = *expected;
        self.with_conn(move |conn| {
            let known: Option<i64> = conn
                .query_row(
                    "SELECT CASE WHEN i.kind = 'audiobook'
                                 THEN SUM(f.duration_ms)
                                 ELSE MAX(f.duration_ms) END
                     FROM items i
                     JOIN files f ON f.item_id = i.id
                     WHERE i.id = ?1 AND f.duration_ms IS NOT NULL AND f.duration_ms > 0
                     GROUP BY i.kind",
                    params![item_id],
                    |row| row.get(0),
                )
                .optional()?;
            let effective = known.or(duration_ms).filter(|duration| *duration > 0);
            let position_ms = effective
                .map(|duration| position_ms.clamp(0, duration))
                .unwrap_or_else(|| position_ms.max(0));
            let watched = effective.is_some_and(|duration| {
                (position_ms as f64 / duration as f64) >= WATCHED_THRESHOLD
            });
            Ok(conn
                .query_row(
                    "UPDATE watch_state SET
                         position_ms = ?3,
                         duration_ms = COALESCE(?4, duration_ms),
                         watched = watched OR ?5,
                         updated_at = unixepoch(),
                         signal_source = 'playback'
                     WHERE user_id = ?1 AND item_id = ?2
                       AND position_ms = ?6 AND duration_ms IS ?7
                       AND watched = ?8 AND updated_at = ?9
                     RETURNING position_ms, duration_ms, watched, updated_at",
                    params![
                        user_id,
                        item_id,
                        position_ms,
                        effective,
                        watched as i64,
                        expected.position_ms,
                        expected.duration_ms,
                        expected.watched as i64,
                        expected.updated_at,
                    ],
                    |row| watch_from_row(row, 0),
                )
                .optional()?)
        })
        .await
    }

    async fn apply_remote_watch(
        &self,
        user_id: i64,
        item_id: i64,
        watched: bool,
        position_ms: i64,
        duration_ms: Option<i64>,
        updated_at: i64,
    ) -> Result<(), StoreError> {
        self.with_conn(move |conn| {
            // The remote timestamp lands verbatim (never in the future of the
            // local clock, so a remote clock skew can't freeze later edits).
            let now = conn.query_row("SELECT unixepoch()", [], |r| r.get::<_, i64>(0))?;
            let at = updated_at.clamp(0, now);
            conn.execute(
                "INSERT INTO watch_state
                   (user_id, item_id, position_ms, duration_ms, watched, updated_at, signal_source)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'absorb')
                 ON CONFLICT(user_id, item_id) DO UPDATE SET
                     position_ms = excluded.position_ms,
                     duration_ms = COALESCE(excluded.duration_ms, watch_state.duration_ms),
                     watched = excluded.watched,
                     updated_at = excluded.updated_at,
                     signal_source = 'absorb'",
                params![
                    user_id,
                    item_id,
                    position_ms,
                    duration_ms,
                    watched as i64,
                    at
                ],
            )?;
            Ok(())
        })
        .await
    }

    async fn jellyfin_progress_is_current(
        &self,
        write: &crate::store::JellyfinProgressWrite,
    ) -> Result<bool, StoreError> {
        crate::store::jellyfin_play::validate_key(
            &write.provenance.play_id,
            &write.provenance.scope,
        )?;
        let item_id = write.item_id;
        let p = write.provenance.clone();
        self.with_conn(move |conn| {
            let now: i64 = conn.query_row("SELECT unixepoch()", [], |row| row.get(0))?;
            Ok(conn.query_row(
                crate::store::jellyfin_watch::CURRENT,
                params![
                    p.play_id,
                    p.scope.user_id,
                    p.scope.token_digest,
                    p.scope.device_digest,
                    p.scope.client_family.as_str(),
                    p.manual_revision,
                    item_id,
                    now
                ],
                |row| row.get(0),
            )?)
        })
        .await
    }
    async fn put_jellyfin_progress(
        &self,
        write: crate::store::JellyfinProgressWrite,
        expected: Option<&WatchState>,
    ) -> Result<Option<WatchState>, StoreError> {
        let expected = expected.copied();
        self.with_conn(move |conn| {
            let now: i64 = conn.query_row("SELECT unixepoch()", [], |row| row.get(0))?;
            let (expected, context) =
                crate::store::jellyfin_watch::progress_context(&write, now, expected.as_ref())?;
            let p = &write.provenance;
            Ok(conn
                .query_row(
                    crate::store::jellyfin_watch::PROGRESS,
                    params![
                        write.item_id,
                        write.duration_ms,
                        write.position_ms,
                        p.scope.user_id,
                        now,
                        p.play_id,
                        p.scope.token_digest,
                        p.scope.device_digest,
                        p.scope.client_family.as_str(),
                        p.manual_revision,
                        expected,
                        context
                    ],
                    |row| watch_from_row(row, 0),
                )
                .optional()?)
        })
        .await
    }
    async fn set_watched(
        &self,
        user_id: i64,
        item_id: i64,
        watched: bool,
    ) -> Result<(), StoreError> {
        let sql = crate::store::jellyfin_watch::manual_sql(false, watched);
        self.with_conn(move |conn| {
            let now: i64 = conn.query_row("SELECT unixepoch()", [], |row| row.get(0))?;
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(
                params![item_id, user_id, now, Option::<String>::None],
                |row| row.get::<_, i64>(0),
            )?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(())
        })
        .await
    }
    async fn set_watched_tree(
        &self,
        user_id: i64,
        item_id: i64,
        watched: bool,
    ) -> Result<Vec<i64>, StoreError> {
        self.set_watched_tree_with_origin(user_id, item_id, watched, None)
            .await
    }
    async fn set_watched_tree_with_origin(
        &self,
        user_id: i64,
        item_id: i64,
        watched: bool,
        origin: Option<&crate::store::JellyfinPlayScope>,
    ) -> Result<Vec<i64>, StoreError> {
        let origin = origin.cloned();
        let sql = crate::store::jellyfin_watch::manual_sql(true, watched);
        self.with_conn(move |conn| {
            let now: i64 = conn.query_row("SELECT unixepoch()", [], |row| row.get(0))?;
            let origin = crate::store::jellyfin_watch::origin_json(user_id, origin.as_ref(), now)?;
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params![item_id, user_id, now, origin], |row| {
                Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
            })?;
            let mut changed = rows
                .collect::<rusqlite::Result<Vec<_>>>()?
                .into_iter()
                .filter_map(|(id, changed)| (changed != 0).then_some(id))
                .collect::<Vec<_>>();
            changed.sort_unstable();
            Ok(changed)
        })
        .await
    }

    async fn watch_rollup(&self, user_id: i64, item_id: i64) -> Result<WatchRollup, StoreError> {
        self.watch_read_pooled(move |conn| {
            let (leaves, watched) =
                conn.query_row(&watch_rollup_sql(), params![user_id, item_id], |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
                })?;
            Ok(WatchRollup { leaves, watched })
        })
        .await
    }

    async fn watch_rollups(
        &self,
        user_id: i64,
        ids: &[i64],
    ) -> Result<std::collections::HashMap<i64, WatchRollup>, StoreError> {
        let ids = ids.to_vec();
        self.watch_read_pooled(move |conn| watch_rollups_on(conn, user_id, &ids))
            .await
    }

    async fn continue_watching(
        &self,
        user_id: i64,
        limit: i64,
    ) -> Result<Vec<InProgressItem>, StoreError> {
        self.watch_read_pooled(move |conn| {
            // In-progress = has a position, not finished. Episodes carry their
            // show's title so a card can read "Severance · S1E3".
            let sql = format!(
                "SELECT {i}, show.title,
                        w.position_ms, w.duration_ms, w.watched, w.updated_at,
                        season.poster_path, show.backdrop_path
                 FROM watch_state w
                 JOIN items i ON i.id = w.item_id
                 LEFT JOIN items season
                        ON season.id = i.parent_id AND i.kind = 'episode'
                 LEFT JOIN items show ON show.id = season.parent_id
                 WHERE w.user_id = ?1 AND w.watched = 0 AND w.position_ms > 0
                   AND i.kind IN ('movie','episode','video','audiobook')
                   AND i.offloaded_at IS NULL
                 ORDER BY w.updated_at DESC LIMIT ?2",
                i = item_cols("i")
            );
            super::trace_statement("continue_watching", &sql);
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt
                .query_map(params![user_id, limit], |row| {
                    Ok(InProgressItem {
                        item: item_from_row(row, 0)?,
                        show_title: row.get(ITEM_COL_COUNT)?,
                        state: watch_from_row(row, ITEM_COL_COUNT + 1)?,
                        season_poster: row.get(ITEM_COL_COUNT + 5)?,
                        show_backdrop: row.get(ITEM_COL_COUNT + 6)?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
        .await
    }

    async fn next_up(&self, user_id: i64, limit: i64) -> Result<Vec<RecentItem>, StoreError> {
        self.watch_read_pooled(move |conn| {
            // Episode ordering key = season*100000 + episode. Next-up per show
            // is the smallest-ordering episode that is unwatched and not in
            // progress, strictly after the last watched episode of that show.
            // One row per show (bare columns alongside MIN() pick that row).
            let sql = super::super::sql_source::next_up(&item_cols("e")).sqlite();
            super::trace_statement("next_up", &sql);
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt
                .query_map(params![user_id, limit], |row| {
                    Ok(RecentItem {
                        item: item_from_row(row, 0)?,
                        show_title: row.get(ITEM_COL_COUNT)?,
                        season_poster: row.get(ITEM_COL_COUNT + 1)?,
                        show_backdrop: row.get(ITEM_COL_COUNT + 2)?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            Ok(rows)
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use crate::domain::{ItemKind, LibraryKind, NewItem, NewLibrary, WatchRollup};
    use crate::store::{LibraryStore, MediaStore, SqliteStore, UserStore, WatchStore};

    /// K-05: the page's watch map is one `(user_id, item_id)` key lookup per
    /// requested id, driven from the id list, never a walk of every watch
    /// row the user has.
    #[tokio::test]
    async fn watch_map_looks_up_each_requested_id() {
        let store = SqliteStore::open_in_memory().expect("open");
        let plan = store
            .with_conn(|conn| {
                let mut stmt =
                    conn.prepare(&format!("EXPLAIN QUERY PLAN {}", super::WATCH_MAP_SQL))?;
                let details = stmt
                    .query_map(rusqlite::params![1, "[1,2,3]"], |row| {
                        row.get::<_, String>(3)
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(details)
            })
            .await
            .expect("plan");
        assert_eq!(plan.len(), 2, "{plan:?}");
        assert!(plan[0].starts_with("SCAN j VIRTUAL TABLE"), "{plan:?}");
        assert_eq!(
            plan[1],
            "SEARCH w USING INDEX sqlite_autoindex_watch_state_1 (user_id=? AND item_id=?)",
            "{plan:?}"
        );
    }

    /// `EXPLAIN QUERY PLAN` detail lines for every statement in `statements`
    /// on `store`'s writer connection, user 1 and item 1 bound positionally.
    async fn plans_of(
        store: &SqliteStore,
        statements: Vec<(&'static str, String)>,
    ) -> Vec<(&'static str, Vec<String>)> {
        store
            .with_conn(move |conn| {
                let mut plans = Vec::new();
                for (name, sql) in statements {
                    let mut stmt = conn.prepare(&format!("EXPLAIN QUERY PLAN {sql}"))?;
                    let arity = stmt.parameter_count();
                    let params = (0..arity).map(|_| 1_i64).collect::<Vec<_>>();
                    let details = stmt
                        .query_map(rusqlite::params_from_iter(params), |row| {
                            row.get::<_, String>(3)
                        })?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    plans.push((name, details));
                }
                Ok(plans)
            })
            .await
            .expect("plans")
    }

    /// K-05: the watch-rollup plan is the same with and without
    /// `sqlite_stat1`, and it drives from the requested trees. The statistics
    /// are the K-05 fixture's (`analysis_limit = 400; ANALYZE`, recorded in
    /// `benchmarks/evidence/query-plans-012d8a3a.md`); the Hiqlite voters
    /// carry the same shape because the vendored state machine runs
    /// `PRAGMA optimize`. The statement as it was before the pins is the
    /// control: with these statistics it skip-scans every item through
    /// `idx_items_library_kind`, which is what made it 3x slower, so this test
    /// fails if the statistics stop provoking the regression as well as if a
    /// pin is removed. The replicated statements are planned twice: on the
    /// standalone schema, and on a bare connection loaded with the replicated
    /// `CATALOG_SCHEMA` itself, so an `idx_items_parent` renamed or dropped
    /// there (the pins name it with `INDEXED BY`) fails here rather than on a
    /// voter.
    #[tokio::test]
    async fn watch_rollup_plans_do_not_depend_on_statistics() {
        let store = SqliteStore::open_in_memory().expect("open");
        let unpinned = format!(
            "WITH RECURSIVE tree(root, id) AS (
                 SELECT id, id FROM items WHERE id IN (1,2,3)
                 UNION
                 SELECT t.root, i.id FROM items i JOIN tree t ON i.parent_id = t.id
             )
             SELECT t.root, COUNT(*), COALESCE(SUM(w.watched), 0)
             FROM tree t
             JOIN items i ON i.id = t.id
             LEFT JOIN watch_state w ON w.item_id = i.id AND w.user_id = ?1
             WHERE i.kind IN ({})
             GROUP BY t.root",
            super::PLAYABLE_KINDS
        );
        #[cfg_attr(not(feature = "hiqlite-store"), allow(unused_mut))]
        let mut statements = vec![
            ("sqlite watch_rollups", super::watch_rollups_sql("1,2,3")),
            ("sqlite watch_rollup", super::watch_rollup_sql()),
        ];
        #[cfg(feature = "hiqlite-store")]
        statements.extend([
            (
                "hiqlite watch_rollups",
                crate::store::hiqlite_media::watch_rollups_sql(),
            ),
            (
                "hiqlite watch_rollup",
                crate::store::hiqlite_media::watch_rollup_sql(),
            ),
            (
                "hiqlite watch_summary",
                crate::store::hiqlite_media::watch_summary_sql(),
            ),
        ]);
        let without = plans_of(&store, statements.clone()).await;

        store
            .with_conn(|conn| {
                conn.execute_batch(WATCH_ROLLUP_FIXTURE_STATISTICS)?;
                Ok(())
            })
            .await
            .expect("load the fixture's statistics");
        let control = plans_of(&store, vec![("unpinned", unpinned)]).await;
        assert!(
            control[0]
                .1
                .iter()
                .any(|line| line == "SCAN i USING COVERING INDEX idx_items_library_kind"),
            "the statistics no longer provoke the K-05 regression, so this test proves \
             nothing about the pins: {control:?}"
        );
        let with = plans_of(&store, statements).await;

        assert_eq!(without, with, "a watch-rollup plan changed with statistics");
        assert_watch_rollup_plans_pinned(&with);

        #[cfg(feature = "hiqlite-store")]
        {
            let replicated = [
                (
                    "replicated-schema watch_rollups",
                    crate::store::hiqlite_media::watch_rollups_sql(),
                ),
                (
                    "replicated-schema watch_rollup",
                    crate::store::hiqlite_media::watch_rollup_sql(),
                ),
                (
                    "replicated-schema watch_summary",
                    crate::store::hiqlite_media::watch_summary_sql(),
                ),
            ];
            let conn = rusqlite::Connection::open_in_memory().expect("open");
            conn.execute_batch(crate::store::hiqlite_catalog::CATALOG_SCHEMA)
                .expect("install the replicated catalogue schema");
            let without = conn_plans_of(&conn, &replicated);
            conn.execute_batch(WATCH_ROLLUP_FIXTURE_STATISTICS)
                .expect("load the fixture's statistics");
            let with = conn_plans_of(&conn, &replicated);
            assert_eq!(
                without, with,
                "a replicated watch-rollup plan changed with statistics"
            );
            assert_watch_rollup_plans_pinned(&with);
        }
    }

    /// The K-05 fixture's `sqlite_stat1` (see
    /// `benchmarks/evidence/query-plans-012d8a3a.md`).
    const WATCH_ROLLUP_FIXTURE_STATISTICS: &str = "ANALYZE;
         DELETE FROM sqlite_stat1;
         INSERT INTO sqlite_stat1(tbl, idx, stat) VALUES
             ('items', 'idx_items_book_work', '0 0'),
             ('items', 'idx_items_missing_artwork', '75600 401'),
             ('items', 'idx_items_added', '75600 1'),
             ('items', 'idx_items_parent', '75600 23'),
             ('items', 'idx_items_library_kind', '75600 401 401'),
             ('files', 'idx_files_item', '100000 2'),
             ('files', 'sqlite_autoindex_files_1', '100000 1'),
             ('watch_state', 'idx_watch_updated', '35000 401 1'),
             ('watch_state', 'sqlite_autoindex_watch_state_1', '35000 401 1');
         ANALYZE sqlite_schema;";

    /// [`plans_of`] on a bare connection. Preparing fails, and so does the
    /// test, when an `INDEXED BY` pin names an index the schema lacks.
    #[cfg(feature = "hiqlite-store")]
    fn conn_plans_of(
        conn: &rusqlite::Connection,
        statements: &[(&'static str, String)],
    ) -> Vec<(&'static str, Vec<String>)> {
        statements
            .iter()
            .map(|(name, sql)| {
                let mut stmt = conn
                    .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                    .unwrap_or_else(|error| panic!("{name} does not plan: {error}"));
                let params = (0..stmt.parameter_count())
                    .map(|_| 1_i64)
                    .collect::<Vec<_>>();
                let details = stmt
                    .query_map(rusqlite::params_from_iter(params), |row| {
                        row.get::<_, String>(3)
                    })
                    .and_then(|rows| rows.collect::<rusqlite::Result<Vec<_>>>())
                    .unwrap_or_else(|error| panic!("{name} plan: {error}"));
                (*name, details)
            })
            .collect()
    }

    /// Every pinned rollup drives from the requested trees through
    /// `idx_items_parent` and the `items` primary key, never through
    /// `idx_items_library_kind` or an automatic index.
    fn assert_watch_rollup_plans_pinned(plans: &[(&'static str, Vec<String>)]) {
        for (name, plan) in plans {
            assert!(
                plan.iter()
                    .any(|line| line
                        == "SEARCH i USING COVERING INDEX idx_items_parent (parent_id=?)"),
                "{name}: {plan:?}"
            );
            assert!(
                plan.iter()
                    .any(|line| line == "SEARCH i USING INTEGER PRIMARY KEY (rowid=?)"),
                "{name}: {plan:?}"
            );
            assert!(
                !plan
                    .iter()
                    .any(|line| line.contains("idx_items_library_kind")
                        || line.contains("AUTOMATIC")),
                "{name}: {plan:?}"
            );
        }
    }

    #[tokio::test]
    async fn progress_marks_watched_and_drives_continue_row() {
        let store = SqliteStore::open_in_memory().expect("open");
        let user = store.create_user("u", "h", true).await.expect("user");
        let lib = store
            .create_library(&NewLibrary {
                name: "M".into(),
                kind: LibraryKind::Movies,
                paths: vec![],
                anime: false,
            })
            .await
            .expect("lib");
        let movie = store
            .insert_item(&NewItem {
                library_id: lib.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: "Dune".into(),
                year: Some(2021),
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("movie");

        // Halfway through → shows up in continue-watching, not watched.
        let state = store
            .put_progress(user.id, movie, 30_000, Some(120_000))
            .await
            .expect("progress");
        assert!(!state.watched);
        let cw = store.continue_watching(user.id, 10).await.expect("cw");
        assert_eq!(cw.len(), 1);
        assert_eq!(cw[0].item.id, movie);
        assert_eq!(cw[0].state.position_ms, 30_000);

        // Batch watch-map returns the same state.
        let map = store.watch_map(user.id, &[movie]).await.expect("map");
        assert_eq!(map.len(), 1);
        assert_eq!(map[0].0, movie);

        // Past 95% → auto-watched, leaves continue-watching.
        let state = store
            .put_progress(user.id, movie, 119_000, Some(120_000))
            .await
            .expect("progress");
        assert!(state.watched);
        assert!(store
            .continue_watching(user.id, 10)
            .await
            .expect("cw")
            .is_empty());

        // Manual un-watch clears it entirely.
        store
            .set_watched(user.id, movie, false)
            .await
            .expect("unwatch");
        let ws = store
            .watch_state(user.id, movie)
            .await
            .expect("ws")
            .expect("present");
        assert!(!ws.watched);
        assert_eq!(ws.position_ms, 0);
    }

    #[tokio::test]
    async fn probe_duration_beats_client_duration() {
        let store = SqliteStore::open_in_memory().expect("open");
        let user = store.create_user("u", "h", true).await.expect("user");
        let lib = store
            .create_library(&NewLibrary {
                name: "M".into(),
                kind: LibraryKind::Movies,
                paths: vec![],
                anime: false,
            })
            .await
            .expect("lib");
        let movie = store
            .insert_item(&NewItem {
                library_id: lib.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: "Heat".into(),
                year: Some(1995),
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("movie");
        // The scan recorded the real runtime: 100 minutes.
        let probe = crate::domain::ProbeResult {
            duration_ms: Some(6_000_000),
            ..Default::default()
        };
        store
            .upsert_file(movie, "/m/Heat (1995).mkv", 1, 1, &probe)
            .await
            .expect("file");

        // A progressive remux reports a *growing* duration: five minutes in,
        // the client says duration ≈ position. Trusting it would mark the
        // film watched at 5/100 minutes. The probe duration must win.
        let state = store
            .put_progress(user.id, movie, 300_000, Some(301_000))
            .await
            .expect("progress");
        assert!(!state.watched, "5 of 100 minutes is not watched");
        assert_eq!(state.duration_ms, Some(6_000_000), "server duration wins");

        // Real completion still auto-marks watched, client duration or not.
        let state = store
            .put_progress(user.id, movie, 5_800_000, None)
            .await
            .expect("progress");
        assert!(state.watched);
    }

    #[tokio::test]
    async fn position_is_clamped_to_the_runtime() {
        let store = SqliteStore::open_in_memory().expect("open");
        let user = store.create_user("u", "h", true).await.expect("user");
        let lib = store
            .create_library(&NewLibrary {
                name: "M".into(),
                kind: LibraryKind::Movies,
                paths: vec![],
                anime: false,
            })
            .await
            .expect("lib");
        let movie = store
            .insert_item(&NewItem {
                library_id: lib.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: "Ronin".into(),
                year: Some(1998),
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("movie");
        let probe = crate::domain::ProbeResult {
            duration_ms: Some(7_320_000),
            ..Default::default()
        };
        store
            .upsert_file(movie, "/m/Ronin (1998).mkv", 1, 1, &probe)
            .await
            .expect("file");

        // A stream whose container padding runs past the probed runtime would
        // otherwise leave a resume point beyond the last frame.
        let state = store
            .put_progress(user.id, movie, 9_000_000, None)
            .await
            .expect("progress");
        assert_eq!(state.position_ms, 7_320_000, "clamped to the runtime");
        assert!(state.watched, "still counts as finished");

        // And a negative position never reaches the database.
        let state = store
            .put_progress(user.id, movie, -5_000, None)
            .await
            .expect("progress");
        assert_eq!(state.position_ms, 0);
    }

    #[tokio::test]
    async fn timestamped_progress_refuses_stale_offline_replays() {
        let store = SqliteStore::open_in_memory().expect("open");
        let user = store.create_user("u", "h", true).await.expect("user");
        let lib = store
            .create_library(&NewLibrary {
                name: "M".into(),
                kind: LibraryKind::Movies,
                paths: vec![],
                anime: false,
            })
            .await
            .expect("lib");
        let movie = store
            .insert_item(&NewItem {
                library_id: lib.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: "Arrival".into(),
                year: Some(2016),
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("movie");

        let first = store
            .put_progress_at(user.id, movie, 70_000, Some(100_000), Some(200))
            .await
            .expect("newer progress");
        assert_eq!(first.position_ms, 70_000);

        let stale = store
            .put_progress_at(user.id, movie, 20_000, Some(100_000), Some(100))
            .await
            .expect("stale progress returns current state");
        assert_eq!(stale.position_ms, 70_000, "late replay must not rewind");
        assert_eq!(stale.updated_at, 200);

        let finished = store
            .put_progress_at(user.id, movie, 98_000, Some(100_000), Some(300))
            .await
            .expect("newest progress");
        assert!(finished.watched);

        let stale_unfinished = store
            .put_progress_at(user.id, movie, 30_000, Some(100_000), Some(250))
            .await
            .expect("stale unfinished progress");
        assert!(
            stale_unfinished.watched,
            "progress never implicitly un-watches"
        );
        assert_eq!(stale_unfinished.position_ms, 98_000);
    }

    #[tokio::test]
    async fn online_progress_bypasses_a_future_imported_clock() {
        let store = SqliteStore::open_in_memory().expect("open");
        let user = store.create_user("u", "h", true).await.expect("user");
        let lib = store
            .create_library(&NewLibrary {
                name: "M".into(),
                kind: LibraryKind::Movies,
                paths: vec![],
                anime: false,
            })
            .await
            .expect("lib");
        let movie = store
            .insert_item(&NewItem {
                library_id: lib.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: "Arrival".into(),
                year: Some(2016),
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("movie");
        store
            .put_progress(user.id, movie, 10_000, Some(100_000))
            .await
            .expect("initial");
        let future = 4_000_000_000_i64;
        store
            .with_conn(move |conn| {
                conn.execute(
                    "UPDATE watch_state SET updated_at = ?3 WHERE user_id = ?1 AND item_id = ?2",
                    rusqlite::params![user.id, movie, future],
                )?;
                Ok(())
            })
            .await
            .expect("inject skew");

        let current = store
            .put_progress(user.id, movie, 40_000, Some(100_000))
            .await
            .expect("online heartbeat");
        assert_eq!(current.position_ms, 40_000);
        assert!(current.updated_at < future);
    }

    #[tokio::test]
    async fn next_up_surfaces_the_following_episode() {
        let store = SqliteStore::open_in_memory().expect("open");
        let user = store.create_user("u", "h", true).await.expect("user");
        let lib = store
            .create_library(&NewLibrary {
                name: "TV".into(),
                kind: LibraryKind::Shows,
                paths: vec![],
                anime: false,
            })
            .await
            .expect("lib");
        let show = store
            .insert_item(&NewItem {
                library_id: lib.id,
                kind: ItemKind::Show,
                parent_id: None,
                title: "Severance".into(),
                year: Some(2022),
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("show");
        let season = store
            .insert_item(&NewItem {
                library_id: lib.id,
                kind: ItemKind::Season,
                parent_id: Some(show),
                title: "Season 1".into(),
                year: None,
                season_number: Some(1),
                episode_number: None,
            })
            .await
            .expect("season");
        let mut eps = Vec::new();
        for n in 1..=3 {
            eps.push(
                store
                    .insert_item(&NewItem {
                        library_id: lib.id,
                        kind: ItemKind::Episode,
                        parent_id: Some(season),
                        title: format!("Episode {n}"),
                        year: None,
                        season_number: Some(1),
                        episode_number: Some(n),
                    })
                    .await
                    .expect("ep"),
            );
        }

        // Nothing watched yet → no next-up.
        assert!(store.next_up(user.id, 10).await.expect("nu").is_empty());

        // Watch E1 → next-up is E2.
        store.set_watched(user.id, eps[0], true).await.expect("w");
        let nu = store.next_up(user.id, 10).await.expect("nu");
        assert_eq!(nu.len(), 1);
        assert_eq!(nu[0].item.id, eps[1]);
        assert_eq!(nu[0].show_title.as_deref(), Some("Severance"));

        // Start E2 (in progress) → it moves to continue-watching, not next-up.
        store
            .put_progress(user.id, eps[1], 5_000, Some(60_000))
            .await
            .expect("prog");
        assert!(store.next_up(user.id, 10).await.expect("nu").is_empty());

        // Finish E2 → next-up becomes E3.
        store.set_watched(user.id, eps[1], true).await.expect("w");
        let nu = store.next_up(user.id, 10).await.expect("nu");
        assert_eq!(nu.len(), 1);
        assert_eq!(nu[0].item.id, eps[2]);
    }

    #[tokio::test]
    async fn marking_a_show_reaches_every_episode_under_it() {
        let store = SqliteStore::open_in_memory().expect("open");
        let user = store.create_user("u", "h", true).await.expect("user");
        let lib = store
            .create_library(&NewLibrary {
                name: "TV".into(),
                kind: LibraryKind::Shows,
                paths: vec![],
                anime: false,
            })
            .await
            .expect("lib");
        let show = store
            .insert_item(&NewItem {
                library_id: lib.id,
                kind: ItemKind::Show,
                parent_id: None,
                title: "Severance".into(),
                year: Some(2022),
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("show");
        // Two seasons, so the walk has to go show → season → episode rather
        // than picking up direct children only.
        let mut seasons = Vec::new();
        let mut eps = Vec::new();
        for s in 1..=2 {
            let season = store
                .insert_item(&NewItem {
                    library_id: lib.id,
                    kind: ItemKind::Season,
                    parent_id: Some(show),
                    title: format!("Season {s}"),
                    year: None,
                    season_number: Some(s),
                    episode_number: None,
                })
                .await
                .expect("season");
            seasons.push(season);
            for n in 1..=2 {
                eps.push(
                    store
                        .insert_item(&NewItem {
                            library_id: lib.id,
                            kind: ItemKind::Episode,
                            parent_id: Some(season),
                            title: format!("S{s}E{n}"),
                            year: None,
                            season_number: Some(s),
                            episode_number: Some(n),
                        })
                        .await
                        .expect("ep"),
                );
            }
        }

        // Nothing seen yet.
        let r = store.watch_rollup(user.id, show).await.expect("rollup");
        assert_eq!((r.leaves, r.watched), (4, 0));
        assert!(!r.complete());

        // Mark the series watched: all four episodes, and only the episodes —
        // the show and season rows are containers, not things you watch.
        let changed = store
            .set_watched_tree(user.id, show, true)
            .await
            .expect("mark");
        assert_eq!(changed.len(), 4);
        assert_eq!(changed, eps);
        for ep in &eps {
            let w = store.watch_state(user.id, *ep).await.expect("w");
            assert!(w.expect("row").watched, "episode {ep} should be watched");
        }
        assert!(store
            .watch_state(user.id, show)
            .await
            .expect("show")
            .is_none());
        assert!(store
            .watch_rollup(user.id, show)
            .await
            .expect("r")
            .complete());

        // Next Up is the reason this cascades: marking only the show row would
        // leave the badge saying watched while the rail offered episode one.
        assert!(store.next_up(user.id, 10).await.expect("nu").is_empty());

        // Doing it again changes nothing, so nothing is reported — that is what
        // keeps a second click from re-announcing all four episodes.
        assert!(store
            .set_watched_tree(user.id, show, true)
            .await
            .expect("again")
            .is_empty());

        // One season un-watches its own episodes and leaves the other alone.
        let changed = store
            .set_watched_tree(user.id, seasons[0], false)
            .await
            .expect("unmark");
        assert_eq!(changed, eps[..2].to_vec());
        let r = store.watch_rollup(user.id, show).await.expect("rollup");
        assert_eq!((r.leaves, r.watched), (4, 2));
        let r = store.watch_rollup(user.id, seasons[1]).await.expect("s2");
        assert!(r.complete(), "season two is untouched");
    }

    #[tokio::test]
    async fn un_watching_clears_a_half_finished_episode() {
        let store = SqliteStore::open_in_memory().expect("open");
        let user = store.create_user("u", "h", true).await.expect("user");
        let lib = store
            .create_library(&NewLibrary {
                name: "M".into(),
                kind: LibraryKind::Movies,
                paths: vec![],
                anime: false,
            })
            .await
            .expect("lib");
        let movie = store
            .insert_item(&NewItem {
                library_id: lib.id,
                kind: ItemKind::Movie,
                parent_id: None,
                title: "Heat".into(),
                year: Some(1995),
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("movie");

        // A movie is its own tree of one, and a rollup answers 0/1 for it.
        let r = store.watch_rollup(user.id, movie).await.expect("rollup");
        assert_eq!((r.leaves, r.watched), (1, 0));

        store
            .put_progress(user.id, movie, 40_000, Some(170_000))
            .await
            .expect("prog");
        assert_eq!(
            store
                .continue_watching(user.id, 10)
                .await
                .expect("cw")
                .len(),
            1
        );

        // The flag was already 0, but the position wasn't — so this is a real
        // change, and it has to be reported as one or the film would sit in
        // continue-watching with the UI insisting nothing happened.
        let changed = store
            .set_watched_tree(user.id, movie, false)
            .await
            .expect("unmark");
        assert_eq!(changed, vec![movie]);
        assert!(store
            .continue_watching(user.id, 10)
            .await
            .expect("cw")
            .is_empty());
    }

    /// The library grid's "Watched"/"In progress" filters ask a question
    /// about containers, and a container has no watch row — so the grid gets
    /// rollups or it gets nothing. Batched, because a page of a show library
    /// is tens of containers and a rollup is a recursive walk.
    #[tokio::test]
    async fn a_page_of_containers_rolls_up_in_one_pass_and_agrees_with_the_single_walk() {
        let store = SqliteStore::open_in_memory().expect("open");
        let user = store.create_user("u", "h", true).await.expect("user");
        let lib = store
            .create_library(&NewLibrary {
                name: "TV".into(),
                kind: LibraryKind::Shows,
                paths: vec![],
                anime: false,
            })
            .await
            .expect("lib");
        let show = |title: &str| {
            let title = title.to_owned();
            async {
                store
                    .insert_item(&NewItem {
                        library_id: lib.id,
                        kind: ItemKind::Show,
                        parent_id: None,
                        title,
                        year: Some(2022),
                        season_number: None,
                        episode_number: None,
                    })
                    .await
                    .expect("show")
            }
        };
        let finished = show("Finished").await;
        let half = show("Half").await;
        let untouched = show("Untouched").await;
        let empty = show("Announced").await;

        let mut episodes = std::collections::HashMap::new();
        for parent in [finished, half, untouched] {
            let season = store
                .insert_item(&NewItem {
                    library_id: lib.id,
                    kind: ItemKind::Season,
                    parent_id: Some(parent),
                    title: "Season 1".into(),
                    year: None,
                    season_number: Some(1),
                    episode_number: None,
                })
                .await
                .expect("season");
            let mut eps = Vec::new();
            for n in 1..=2 {
                eps.push(
                    store
                        .insert_item(&NewItem {
                            library_id: lib.id,
                            kind: ItemKind::Episode,
                            parent_id: Some(season),
                            title: format!("E{n}"),
                            year: None,
                            season_number: Some(1),
                            episode_number: Some(n),
                        })
                        .await
                        .expect("ep"),
                );
            }
            episodes.insert(parent, (season, eps));
        }

        store
            .set_watched_tree(user.id, finished, true)
            .await
            .expect("mark");
        store
            .set_watched(user.id, episodes[&half].1[0], true)
            .await
            .expect("mark");

        let containers = [finished, half, untouched, empty];
        let rollups = store
            .watch_rollups(user.id, &containers)
            .await
            .expect("rollups");
        assert_eq!(rollups.len(), 4, "every id asked about gets an answer");
        assert_eq!(
            rollups[&finished],
            WatchRollup {
                leaves: 2,
                watched: 2
            }
        );
        assert_eq!(
            rollups[&half],
            WatchRollup {
                leaves: 2,
                watched: 1
            }
        );
        assert_eq!(
            rollups[&untouched],
            WatchRollup {
                leaves: 2,
                watched: 0
            }
        );
        assert_eq!(
            rollups[&empty],
            WatchRollup::default(),
            "a show with nothing in it yet is 0/0, not absent"
        );
        assert!(rollups[&finished].complete());
        assert!(!rollups[&empty].complete());

        // The batched walk and the per-item walk are the same question asked
        // two ways; if they can disagree, a grid card and its detail page can
        // disagree. Seasons too, since the grid paints those as cards as well.
        for id in containers
            .iter()
            .copied()
            .chain(episodes.values().map(|(season, _)| *season))
        {
            let one = store.watch_rollup(user.id, id).await.expect("single");
            let batched = store.watch_rollups(user.id, &[id]).await.expect("batched")[&id];
            assert_eq!(one, batched, "rollups disagree for item {id}");
        }

        // Two containers on the same page must not contaminate each other:
        // one of them being fully watched cannot lift the other's count.
        let together = store
            .watch_rollups(user.id, &[finished, untouched])
            .await
            .expect("pair");
        assert_eq!(together[&untouched].watched, 0);

        assert!(store
            .watch_rollups(user.id, &[])
            .await
            .expect("none")
            .is_empty());
    }
}
