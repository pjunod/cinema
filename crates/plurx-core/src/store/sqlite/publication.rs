//! SQLite lease-fenced job publications.

use async_trait::async_trait;
use rusqlite::{params, Connection, OptionalExtension};

use super::SqliteStore;
use crate::cluster::coordination::Lease;
use crate::domain::{
    sort_title_for, ArtworkAttempt, BookMetadataPatch, Item, ItemKind, MetadataPatch, NewItem,
    ProbeResult,
};
use crate::error::StoreError;
use crate::store::dv_conversion::{
    held_reason, validate_recovery_guard_identity, DV_ORIGINAL_KEPT_ANYWAY,
};
use crate::store::{
    ArtworkRepairFence, DvRecoveryGuardState, FencedPublicationStore, IdentityRepairOutcome,
    IdentityRepairPlan, IdentityRepairSnapshot, ReconcileOutcome, RootFingerprintStatus,
    RootRemovalOutcome, SeriesHintOutcome,
};

#[async_trait]
impl FencedPublicationStore for SqliteStore {
    async fn add_downloaded_subtitle_fenced(
        &self,
        file_id: i64,
        track: &crate::domain::DownloadedSubtitle,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError> {
        let raw = crate::store::downloaded_subtitles::encode(track)?;
        let track = track.clone();
        self.with_fenced_conn(lease, replacement, move |conn| {
            Ok(conn.execute(
                crate::store::downloaded_subtitles::ADD_DOWNLOADED_SUBTITLE,
                params![
                    file_id,
                    track.source_size,
                    track.source_mtime,
                    raw,
                    track.provider_file_id
                ],
            )? == 1)
        })
        .await
    }
    async fn apply_identity_repair_fenced(
        &self,
        snapshot: &IdentityRepairSnapshot,
        plan: &IdentityRepairPlan,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<IdentityRepairOutcome, StoreError> {
        let snapshot = snapshot.clone();
        let plan = plan.clone();
        self.with_fenced_conn(lease, replacement, move |conn| {
            apply_identity_repair(conn, &snapshot, &plan)
        })
        .await
    }

    async fn put_setting_fenced(
        &self,
        key: &str,
        value: &str,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<(), StoreError> {
        let key = key.to_owned();
        let value = value.to_owned();
        self.with_fenced_conn(lease, replacement, move |conn| {
            put_setting(conn, &key, &value)
        })
        .await
    }

    async fn put_setting_if_absent_fenced(
        &self,
        key: &str,
        value: &str,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError> {
        let key = key.to_owned();
        let value = value.to_owned();
        self.with_fenced_conn(lease, replacement, move |conn| {
            Ok(conn.execute(
                "INSERT INTO settings (key, value, updated_at)
                 VALUES (?1, ?2, unixepoch()) ON CONFLICT(key) DO NOTHING",
                params![key, value],
            )? == 1)
        })
        .await
    }

    async fn put_setting_if_absent_if_artwork_repair_current_fenced(
        &self,
        key: &str,
        value: &str,
        expected_item_id: i64,
        repair_fence: &ArtworkRepairFence,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError> {
        let key = key.to_owned();
        let value = value.to_owned();
        let repair_fence = repair_fence.clone();
        self.with_fenced_conn(lease, replacement, move |conn| {
            Ok(conn.execute(
                "INSERT INTO settings (key, value, updated_at)
                 SELECT ?1, ?2, unixepoch() WHERE ?3 = ?4 AND EXISTS (
                   SELECT 1 FROM cluster_artwork_repairs
                   WHERE item_id = ?4 AND owner_node_id = ?5 AND leader_term = ?6
                     AND generation = ?7)
                 ON CONFLICT(key) DO NOTHING",
                params![
                    key,
                    value,
                    expected_item_id,
                    repair_fence.item_id,
                    repair_fence.owner_node_id,
                    repair_fence.leader_term,
                    repair_fence.generation,
                ],
            )? == 1)
        })
        .await
    }

    async fn mark_library_scanned_fenced(
        &self,
        id: i64,
        refreshed: bool,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<(), StoreError> {
        self.with_fenced_conn(lease, replacement, move |conn| {
            conn.execute(
                "UPDATE libraries
                 SET last_scan_at = unixepoch(),
                     last_refresh_at = CASE WHEN ?2 THEN unixepoch() ELSE last_refresh_at END
                 WHERE id = ?1",
                params![id, refreshed],
            )?;
            Ok(())
        })
        .await
    }

    async fn insert_item_fenced(
        &self,
        item: &NewItem,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<i64, StoreError> {
        let item = item.clone();
        self.with_fenced_conn(lease, replacement, move |conn| {
            let sort_title = if item.kind == ItemKind::Folder {
                item.title.to_lowercase()
            } else {
                sort_title_for(&item.title)
            };
            let changed = conn.execute(
                if conn.query_row("SELECT count(*) FROM sqlite_master WHERE type='table' AND name='item_identity_watermark'", [], |r| r.get::<_,i64>(0))? == 1 {
                    "INSERT INTO items(id,library_id,kind,parent_id,title,sort_title,year,season_number,episode_number) SELECT high_water+1,?1,?2,?3,?4,?5,?6,?7,?8 FROM item_identity_watermark WHERE singleton=1 AND importing=0 AND high_water<9223372036854775807"
                } else {
                    "INSERT INTO items(library_id,kind,parent_id,title,sort_title,year,season_number,episode_number) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)"
                },
                params![
                    item.library_id,
                    item.kind.as_str(),
                    item.parent_id,
                    item.title,
                    sort_title,
                    item.year,
                    item.season_number,
                    item.episode_number,
                ],
            )?;
            if changed != 1 { return Err(StoreError::Database("item identity allocation unavailable".into())); }
            Ok(conn.last_insert_rowid())
        })
        .await
    }

    async fn apply_metadata_fenced(
        &self,
        item_id: i64,
        patch: &MetadataPatch,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<(), StoreError> {
        let patch = patch.clone();
        self.with_fenced_conn(lease, replacement, move |conn| {
            apply_metadata(conn, item_id, &patch)
        })
        .await
    }

    async fn replace_tmdb_match_fenced(
        &self,
        change: &crate::store::TmdbMatchChange,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError> {
        use crate::store::tmdb_match::{MATCHED_RATING_ROWS, REPLACE_MATCH, REPLACE_MATCH_UPDATE};

        let change = change.clone();
        self.with_fenced_conn(lease, replacement, move |conn| {
            let selection = change.selection;
            for table in [
                "library_annotations_ratings",
                "library_annotations_rating_fetches",
            ] {
                conn.execute(
                    &format!("{REPLACE_MATCH}) DELETE FROM {table} {MATCHED_RATING_ROWS}"),
                    params![
                        change.item_id,
                        change.library_id,
                        change.kind.as_str(),
                        change.expected_tmdb_id
                    ],
                )?;
            }
            let genres = serde_json::to_string(&selection.genres)
                .map_err(|error| StoreError::Database(error.to_string()))?;
            let now = conn.query_row("SELECT unixepoch()", [], |row| row.get::<_, i64>(0))?;
            Ok(conn.execute(
                &format!("{REPLACE_MATCH}{REPLACE_MATCH_UPDATE}"),
                params![
                    change.item_id,
                    change.library_id,
                    change.kind.as_str(),
                    change.expected_tmdb_id,
                    selection.title,
                    sort_title_for(&selection.title),
                    selection.tmdb_id,
                    selection.year,
                    selection.overview,
                    selection.imdb_id,
                    selection.air_date,
                    selection.runtime_ms,
                    genres,
                    now,
                ],
            )? > 0)
        })
        .await
    }

    async fn apply_series_tmdb_hint_fenced(
        &self,
        library_id: i64,
        show_id: i64,
        tmdb_id: i64,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<SeriesHintOutcome, StoreError> {
        self.with_fenced_conn(lease, replacement, move |conn| {
            super::media::apply_series_tmdb_hint(conn, library_id, show_id, tmdb_id)
        })
        .await
    }

    async fn apply_metadata_if_artwork_repair_current_fenced(
        &self,
        item_id: i64,
        patch: &MetadataPatch,
        repair_fence: &ArtworkRepairFence,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError> {
        let patch = patch.clone();
        let repair_fence = repair_fence.clone();
        self.with_fenced_conn(lease, replacement, move |conn| {
            apply_metadata_if_artwork_current(conn, item_id, &patch, &repair_fence)
        })
        .await
    }

    async fn apply_book_metadata_fenced(
        &self,
        item_id: i64,
        patch: &BookMetadataPatch,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<(), StoreError> {
        let patch = patch.clone();
        self.with_fenced_conn(lease, replacement, move |conn| {
            apply_book_metadata(conn, item_id, &patch)
        })
        .await
    }

    async fn apply_book_metadata_if_current_fenced(
        &self,
        expected: &Item,
        patch: &BookMetadataPatch,
        repair_fence: Option<&ArtworkRepairFence>,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError> {
        let expected = expected.clone();
        let patch = patch.clone();
        let repair_fence = repair_fence.cloned();
        self.with_fenced_conn(lease, replacement, move |conn| {
            apply_book_metadata_if_current(conn, &expected, &patch, repair_fence.as_ref())
        })
        .await
    }

    async fn set_nfo_seeded_fenced(
        &self,
        item_id: i64,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<(), StoreError> {
        self.with_fenced_conn(lease, replacement, move |conn| {
            conn.execute(
                "UPDATE items SET nfo_seeded_at = unixepoch() WHERE id = ?1",
                params![item_id],
            )?;
            Ok(())
        })
        .await
    }

    async fn upsert_file_fenced(
        &self,
        item_id: i64,
        path: &str,
        size: i64,
        mtime: i64,
        probe: &ProbeResult,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<i64, StoreError> {
        let path = path.to_owned();
        let probe = probe.clone();
        self.with_fenced_conn(lease, replacement, move |conn| {
            upsert_file(conn, item_id, &path, size, mtime, &probe)
        })
        .await
    }

    async fn ensure_library_root_fingerprint_fenced(
        &self,
        library_id: i64,
        configured_paths: &[std::path::PathBuf],
        fingerprint: &str,
        allow_establish: bool,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<RootFingerprintStatus, StoreError> {
        let configured_paths = crate::store::library_paths_json(configured_paths)?;
        let fingerprint = fingerprint.to_owned();
        self.with_fenced_conn(lease, replacement, move |conn| {
            ensure_library_root_fingerprint(
                conn,
                library_id,
                &configured_paths,
                &fingerprint,
                allow_establish,
            )
        })
        .await
    }

    async fn remove_files_outside_library_roots_fenced(
        &self,
        library_id: i64,
        configured_paths: &[std::path::PathBuf],
        file_ids: &[i64],
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<RootRemovalOutcome, StoreError> {
        crate::store::root_removal_payload(file_ids)?;
        let configured_paths = crate::store::library_paths_json(configured_paths)?;
        let ids = file_ids.to_vec();
        self.with_fenced_conn(lease, replacement, move |conn| {
            remove_library_files(conn, library_id, &configured_paths, &ids)
        })
        .await
    }

    async fn reconcile_library_fenced(
        &self,
        library_id: i64,
        root_fingerprint: &str,
        gone_file_ids: &[i64],
        prune_limit: u64,
        offload_keep: &[i64],
        offloaded_at: i64,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<ReconcileOutcome, StoreError> {
        if let Some(refusal) = crate::store::reconcile_payload_refusal(gone_file_ids, prune_limit) {
            return Ok(refusal);
        }
        let root_fingerprint = root_fingerprint.to_owned();
        let ids = gone_file_ids.to_vec();
        let keep = offload_keep.to_vec();
        self.with_fenced_conn(lease, replacement, move |conn| {
            reconcile_library(
                conn,
                library_id,
                &root_fingerprint,
                &ids,
                prune_limit,
                &keep,
                offloaded_at,
            )
        })
        .await
    }

    async fn claim_cache_entry_fenced(
        &self,
        recipe_hash: &str,
        file_id: i64,
        recipe_version: i64,
        node_id: &str,
        relative_dir: &str,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError> {
        let hash = recipe_hash.to_owned();
        let node = node_id.to_owned();
        let relative_dir = relative_dir.to_owned();
        self.with_fenced_conn(lease, replacement, move |conn| {
            conn.execute(
                "INSERT INTO transcode_cache_recipes (recipe_hash, file_id, recipe_version)
                 VALUES (?1, ?2, ?3) ON CONFLICT(recipe_hash) DO NOTHING",
                params![hash, file_id, recipe_version],
            )?;
            let claimed = conn.execute(
                "INSERT INTO transcode_cache_locations
                   (recipe_hash, node_id, storage_class, relative_dir, complete)
                 VALUES (?1, ?2, 'local', ?3, 0)
                 ON CONFLICT(recipe_hash, node_id, storage_class) DO UPDATE SET
                   relative_dir = excluded.relative_dir,
                   last_seen_at = unixepoch()
                 WHERE transcode_cache_locations.complete = 0",
                params![hash, node, relative_dir],
            )?;
            Ok(claimed > 0)
        })
        .await
    }

    async fn touch_cache_claim_fenced(
        &self,
        recipe_hash: &str,
        node_id: &str,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<(), StoreError> {
        let hash = recipe_hash.to_owned();
        let node = node_id.to_owned();
        self.with_fenced_conn(lease, replacement, move |conn| {
            conn.execute(
                "UPDATE transcode_cache_locations SET last_seen_at = unixepoch()
                 WHERE recipe_hash = ?1 AND node_id = ?2 AND complete = 0",
                params![hash, node],
            )?;
            Ok(())
        })
        .await
    }

    async fn complete_cache_entry_fenced(
        &self,
        recipe_hash: &str,
        node_id: &str,
        relative_dir: &str,
        bytes: i64,
        manifest_digest: Option<&str>,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<(), StoreError> {
        let hash = recipe_hash.to_owned();
        let node = node_id.to_owned();
        let relative_dir = relative_dir.to_owned();
        let digest = manifest_digest.map(str::to_owned);
        self.with_fenced_conn(lease, replacement, move |conn| {
            // `COALESCE` for the same reason as the unfenced twin: `None` says
            // this publication carries no digest, never that an existing one
            // should be cleared.
            conn.execute(
                "UPDATE transcode_cache_locations
                 SET relative_dir = ?3, complete = 1, bytes = ?4,
                     manifest_digest = COALESCE(?5, manifest_digest),
                     publication_generation = publication_generation + 1,
                     last_used_at = unixepoch(), last_seen_at = unixepoch()
                 WHERE recipe_hash = ?1 AND node_id = ?2 AND storage_class = 'local'",
                params![hash, node, relative_dir, bytes, digest],
            )?;
            Ok(())
        })
        .await
    }

    async fn forget_cache_entry_fenced(
        &self,
        recipe_hash: &str,
        node_id: &str,
        storage_class: &str,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<(), StoreError> {
        let hash = recipe_hash.to_owned();
        let node = node_id.to_owned();
        let storage_class = storage_class.to_owned();
        self.with_fenced_conn(lease, replacement, move |conn| {
            conn.execute(
                "DELETE FROM transcode_cache_locations
                 WHERE recipe_hash = ?1 AND node_id = ?2 AND storage_class = ?3",
                params![hash, node, storage_class],
            )?;
            conn.execute(
                "DELETE FROM transcode_cache_recipes WHERE recipe_hash = ?1
                 AND NOT EXISTS (SELECT 1 FROM transcode_cache_locations
                                 WHERE recipe_hash = ?1)",
                params![hash],
            )?;
            Ok(())
        })
        .await
    }

    async fn mark_dv_conversion_running_fenced(
        &self,
        file_id: i64,
        bytes_before: i64,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError> {
        self.with_fenced_conn(lease, replacement, move |conn| {
            Ok(conn.execute(
                "UPDATE dv_conversions
                    SET state = 'running', bytes_before = ?2, bytes_after = NULL,
                        error = NULL, finished_at_ms = NULL
                  WHERE file_id = ?1 AND state IN ('queued', 'running')",
                params![file_id, bytes_before],
            )? == 1)
        })
        .await
    }

    async fn mark_dv_conversion_verified_fenced(
        &self,
        file_id: i64,
        el_type: Option<&str>,
        bytes_after: i64,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError> {
        if !matches!(el_type, None | Some("mel" | "fel")) {
            return Err(StoreError::Task(
                "Dolby Vision enhancement-layer type must be mel, fel, or unknown".to_owned(),
            ));
        }
        let el_type = el_type.map(str::to_owned);
        self.with_fenced_conn(lease, replacement, move |conn| {
            Ok(conn.execute(
                "UPDATE dv_conversions
                    SET state = 'verified', el_type = ?2, bytes_after = ?3, error = NULL
                  WHERE file_id = ?1 AND state = 'running'",
                params![file_id, el_type, bytes_after],
            )? == 1)
        })
        .await
    }

    async fn begin_dv_recovery_guard_fenced(
        &self,
        file_id: i64,
        guard_id: &str,
        recovery_path: &str,
        now_ms: i64,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError> {
        validate_recovery_guard_identity(guard_id, recovery_path)?;
        let guard_id = guard_id.to_owned();
        let recovery_path = recovery_path.to_owned();
        self.with_fenced_conn(lease, replacement, move |conn| {
            conn.execute(
                "INSERT INTO dv_recovery_guards
                   (guard_id, file_id, library_id, source_path, recovery_path,
                    state, created_at_ms, updated_at_ms)
                 SELECT ?2, d.file_id, i.library_id, f.path, ?3,
                        'intent', ?4, ?4
                   FROM dv_conversions d
                   JOIN files f ON f.id = d.file_id
                   JOIN items i ON i.id = f.item_id
                  WHERE d.file_id = ?1 AND d.state = 'verified'
                    AND (d.recovery_guard_id IS NULL OR d.recovery_guard_id = ?2)
                 ON CONFLICT(guard_id) DO NOTHING",
                params![file_id, guard_id, recovery_path, now_ms],
            )?;
            Ok(conn.execute(
                "UPDATE dv_conversions AS d SET recovery_guard_id = ?2
                  WHERE d.file_id = ?1 AND d.state = 'verified'
                    AND (d.recovery_guard_id IS NULL OR d.recovery_guard_id = ?2)
                    AND EXISTS (
                      SELECT 1 FROM dv_recovery_guards g
                      JOIN files f ON f.id = d.file_id
                      JOIN items i ON i.id = f.item_id
                      WHERE g.guard_id = ?2 AND g.file_id = d.file_id
                        AND g.library_id = i.library_id
                        AND g.source_path = f.path AND g.recovery_path = ?3
                        AND g.state = 'intent')",
                params![file_id, guard_id, recovery_path],
            )? == 1)
        })
        .await
    }

    async fn mark_dv_conversion_committed_fenced(
        &self,
        file_id: i64,
        original_path: Option<&str>,
        bytes_after: i64,
        finished_at_ms: i64,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError> {
        let Some(original_path) = original_path.map(str::to_owned) else {
            return Err(StoreError::Task(
                "a guardless committed Dolby Vision conversion requires a retained original path"
                    .to_owned(),
            ));
        };
        self.with_fenced_conn(lease, replacement, move |conn| {
            Ok(conn.execute(
                "UPDATE dv_conversions
                    SET state = 'committed', original_path = ?2, bytes_after = ?3,
                        error = CASE WHEN error = ?5 THEN error END, finished_at_ms = ?4
                  WHERE file_id = ?1 AND state = 'verified'
                    AND recovery_guard_id IS NULL",
                params![
                    file_id,
                    original_path,
                    bytes_after,
                    finished_at_ms,
                    DV_ORIGINAL_KEPT_ANYWAY
                ],
            )? == 1)
        })
        .await
    }

    async fn mark_dv_conversion_committed_with_guard_fenced(
        &self,
        file_id: i64,
        guard_id: &str,
        bytes_after: i64,
        finished_at_ms: i64,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError> {
        let guard_id = guard_id.to_owned();
        self.with_fenced_conn(lease, replacement, move |conn| {
            let committed = conn.execute(
                "UPDATE dv_conversions
                    SET state = 'committed', original_path = NULL, bytes_after = ?3,
                        error = NULL, finished_at_ms = ?4
                  WHERE file_id = ?1 AND recovery_guard_id = ?2
                    AND ((state = 'verified' AND EXISTS (
                           SELECT 1
                             FROM dv_recovery_guards g
                             JOIN files f ON f.id = ?1
                             JOIN items i ON i.id = f.item_id
                            WHERE g.guard_id = ?2 AND g.file_id = ?1
                              AND g.library_id = i.library_id
                              AND g.source_path = f.path
                              AND g.state = 'intent'))
                      OR (state = 'committed' AND original_path IS NULL
                          AND bytes_after = ?3 AND finished_at_ms = ?4
                          AND EXISTS (
                            SELECT 1
                              FROM dv_recovery_guards g
                              JOIN files f ON f.id = ?1
                              JOIN items i ON i.id = f.item_id
                             WHERE g.guard_id = ?2 AND g.file_id = ?1
                               AND g.library_id = i.library_id
                               AND g.source_path = f.path
                               AND g.state = 'active'))) ",
                params![file_id, guard_id, bytes_after, finished_at_ms],
            )?;
            if committed != 1 {
                return Ok(false);
            }
            let activated = conn.execute(
                "UPDATE dv_recovery_guards AS g
                    SET state = 'active', updated_at_ms = ?3
                  WHERE g.guard_id = ?2 AND g.file_id = ?1
                    AND g.state IN ('intent', 'active')
                    AND EXISTS (
                      SELECT 1
                        FROM dv_conversions d
                        JOIN files f ON f.id = d.file_id
                        JOIN items i ON i.id = f.item_id
                       WHERE d.file_id = ?1 AND d.recovery_guard_id = ?2
                         AND d.state = 'committed' AND d.original_path IS NULL
                         AND d.bytes_after = ?4 AND d.finished_at_ms = ?3
                         AND g.library_id = i.library_id
                         AND g.source_path = f.path)",
                params![file_id, guard_id, finished_at_ms, bytes_after],
            )?;
            if activated != 1 {
                return Err(StoreError::Database(
                    "Dolby Vision recovery guard activation lost its intent row".to_owned(),
                ));
            }
            Ok(true)
        })
        .await
    }

    async fn advance_dv_recovery_guard_fenced(
        &self,
        guard_id: &str,
        expected: DvRecoveryGuardState,
        next: DvRecoveryGuardState,
        updated_at_ms: i64,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError> {
        if !expected.permits_cleanup_transition(next) {
            return Err(StoreError::Task(format!(
                "invalid Dolby Vision recovery guard transition {} -> {}",
                expected.as_str(),
                next.as_str()
            )));
        }
        let guard_id = guard_id.to_owned();
        self.with_fenced_conn(lease, replacement, move |conn| {
            Ok(conn.execute(
                "UPDATE dv_recovery_guards SET state = ?3, updated_at_ms = ?4
                  WHERE guard_id = ?1 AND state IN (?2, ?3)
                    AND NOT EXISTS (SELECT 1 FROM dv_conversions d
                                    WHERE d.recovery_guard_id = ?1)",
                params![guard_id, expected.as_str(), next.as_str(), updated_at_ms],
            )? == 1)
        })
        .await
    }

    async fn delete_dv_recovery_guard_fenced(
        &self,
        guard_id: &str,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError> {
        let guard_id = guard_id.to_owned();
        self.with_fenced_conn(lease, replacement, move |conn| {
            Ok(conn.execute(
                "DELETE FROM dv_recovery_guards
                  WHERE guard_id = ?1 AND state = 'scratch_removed'
                    AND NOT EXISTS (SELECT 1 FROM dv_conversions d
                                    WHERE d.recovery_guard_id = ?1)",
                [guard_id],
            )? == 1)
        })
        .await
    }

    async fn settle_dv_lost_conversion_fenced(
        &self,
        file_id: i64,
        source_path: &str,
        problem: Option<&str>,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError> {
        let path = source_path.to_owned();
        let problem = crate::store::dv_conversion::held_reason(problem);
        self.with_fenced_conn(lease, replacement, move |conn| {
            super::dv_conversion::settle_lost(conn, file_id, &path, problem.as_deref())
        })
        .await
    }

    async fn retire_dv_recovery_guard_intent_fenced(
        &self,
        file_id: i64,
        guard_id: &str,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError> {
        let guard_id = guard_id.to_owned();
        self.with_fenced_conn(lease, replacement, move |conn| {
            super::dv_conversion::retire_guard_intent(conn, file_id, &guard_id)
        })
        .await
    }

    async fn note_dv_conversion_held_fenced(
        &self,
        file_id: i64,
        reason: Option<&str>,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError> {
        let reason = held_reason(reason);
        self.with_fenced_conn(lease, replacement, move |conn| {
            super::dv_conversion::note_held(conn, file_id, reason.as_deref())
        })
        .await
    }

    async fn mark_dv_conversion_failed_fenced(
        &self,
        file_id: i64,
        error: &str,
        finished_at_ms: i64,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError> {
        let error = error.chars().take(4096).collect::<String>();
        self.with_fenced_conn(lease, replacement, move |conn| {
            Ok(conn.execute(
                "UPDATE dv_conversions
                    SET state = 'failed', error = ?2, finished_at_ms = ?3,
                        recovery_guard_id = NULL
                  WHERE file_id = ?1 AND state != 'committed'",
                params![file_id, error, finished_at_ms],
            )? == 1)
        })
        .await
    }
}

fn identity_repair_already_applied(
    conn: &Connection,
    plan: &IdentityRepairPlan,
) -> Result<bool, StoreError> {
    let Some(survivor) = plan.survivor_show_id else {
        return Ok(false);
    };
    let survivor_exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM items WHERE id = ?1 AND library_id = ?2 AND kind = 'show')",
        params![survivor, plan.library_id],
        |row| row.get(0),
    )?;
    if !survivor_exists {
        return Ok(false);
    }
    for item_id in &plan.retired_item_ids {
        let exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM items WHERE id = ?1)",
            params![item_id],
            |row| row.get(0),
        )?;
        if exists {
            return Ok(false);
        }
    }
    for movement in &plan.item_moves {
        let current = conn
            .query_row(
                "SELECT parent_id FROM items WHERE id = ?1",
                params![movement.item_id],
                |row| row.get::<_, Option<i64>>(0),
            )
            .optional()?;
        if current != Some(Some(movement.new_parent_id)) {
            return Ok(false);
        }
    }
    for movement in &plan.file_moves {
        let current = conn
            .query_row(
                "SELECT item_id FROM files WHERE id = ?1",
                params![movement.file_id],
                |row| row.get::<_, i64>(0),
            )
            .optional()?;
        if current != Some(movement.new_item_id) {
            return Ok(false);
        }
    }
    for copy in &plan.watch_copies {
        let exists: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM watch_state WHERE user_id=?1 AND item_id=?2)",
            params![copy.user_id, copy.destination_item_id],
            |row| row.get(0),
        )?;
        if !exists {
            return Ok(false);
        }
    }
    let invalid_numbering: bool = conn.query_row(
        "SELECT EXISTS(
           SELECT 1 FROM items s WHERE s.parent_id=?1 AND s.kind='season'
            GROUP BY s.season_number HAVING s.season_number IS NULL OR COUNT(*)>1
           UNION ALL
           SELECT 1 FROM items e JOIN items s ON s.id=e.parent_id
            WHERE s.parent_id=?1 AND s.kind='season' AND e.kind='episode'
            GROUP BY e.parent_id,e.episode_number
            HAVING e.episode_number IS NULL OR COUNT(*)>1)",
        params![survivor],
        |row| row.get(0),
    )?;
    if invalid_numbering {
        return Ok(false);
    }
    let actual_counts = conn.query_row(
        "SELECT
           (SELECT COUNT(*) FROM items WHERE parent_id=?1 AND kind='season'),
           (SELECT COUNT(*) FROM items e JOIN items s ON s.id=e.parent_id
             WHERE s.parent_id=?1 AND s.kind='season' AND e.kind='episode'),
           (SELECT COUNT(*) FROM files f JOIN items e ON e.id=f.item_id
             JOIN items s ON s.id=e.parent_id WHERE s.parent_id=?1),
           (SELECT COUNT(*) FROM watch_state w JOIN items e ON e.id=w.item_id
             JOIN items s ON s.id=e.parent_id WHERE s.parent_id=?1)",
        params![survivor],
        |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
            ))
        },
    )?;
    if actual_counts
        != (
            plan.expected_after_counts.seasons as i64,
            plan.expected_after_counts.episodes as i64,
            plan.expected_after_counts.files as i64,
            plan.expected_after_counts.watches as i64,
        )
    {
        return Ok(false);
    }
    let retired_json = serde_json::to_string(&plan.retired_item_ids)
        .map_err(|error| StoreError::Task(format!("encode retired item IDs: {error}")))?;
    let dangling_json_reference: bool = conn.query_row(
        "SELECT EXISTS(
           SELECT 1 FROM library_channels c WHERE EXISTS (SELECT 1 FROM json_each(?1) ids WHERE
             EXISTS (SELECT 1 FROM json_each(c.recipe_json,'$.include_item_ids') WHERE value=ids.value) OR
             EXISTS (SELECT 1 FROM json_each(c.recipe_json,'$.exclude_item_ids') WHERE value=ids.value) OR
             EXISTS (SELECT 1 FROM json_each(c.recipe_json,'$.include_show_ids') WHERE value=ids.value) OR
             EXISTS (SELECT 1 FROM json_each(c.recipe_json,'$.exclude_show_ids') WHERE value=ids.value))
           UNION ALL SELECT 1 FROM media_sessions s WHERE EXISTS (SELECT 1 FROM json_tree(s.recipe_json) j JOIN json_each(?1) ids ON j.type='integer' AND j.value=ids.value WHERE j.key IN ('item_id','show_id'))
           UNION ALL SELECT 1 FROM library_channel_session_recipes r WHERE EXISTS (SELECT 1 FROM json_tree(r.recipe_json) j JOIN json_each(?1) ids ON j.type='integer' AND j.value=ids.value WHERE j.key IN ('item_id','show_id'))
           UNION ALL SELECT 1 FROM watched_outbox o WHERE EXISTS (SELECT 1 FROM json_tree(o.payload) j JOIN json_each(?1) ids ON j.type='integer' AND j.value=ids.value WHERE j.key IN ('item_id','show_id')))",
        params![retired_json],
        |row| row.get(0),
    )?;
    if dangling_json_reference {
        return Ok(false);
    }
    Ok(true)
}

fn apply_identity_repair(
    conn: &Connection,
    snapshot: &IdentityRepairSnapshot,
    plan: &IdentityRepairPlan,
) -> Result<IdentityRepairOutcome, StoreError> {
    if !plan.ready() {
        return Err(StoreError::Task("repair_blocked".to_owned()));
    }
    let current =
        super::media::identity_repair_snapshot(conn, snapshot.library_id, &snapshot.input_show_ids);
    match current {
        Ok(current) if current == *snapshot => {}
        _ if identity_repair_already_applied(conn, plan)? => {
            return Ok(IdentityRepairOutcome::AlreadyApplied)
        }
        _ => return Ok(IdentityRepairOutcome::Stale),
    }

    for movement in &plan.item_moves {
        if conn.execute(
            "UPDATE items SET parent_id = ?1
              WHERE id = ?2 AND parent_id = ?3 AND library_id = ?4",
            params![
                movement.new_parent_id,
                movement.item_id,
                movement.expected_parent_id,
                plan.library_id
            ],
        )? != 1
        {
            return Err(StoreError::Task("repair_stale".to_owned()));
        }
    }
    for movement in &plan.file_moves {
        if conn.execute(
            "UPDATE files SET item_id = ?1 WHERE id = ?2 AND item_id = ?3",
            params![
                movement.new_item_id,
                movement.file_id,
                movement.expected_item_id
            ],
        )? != 1
        {
            return Err(StoreError::Task("repair_stale".to_owned()));
        }
    }
    for copy in &plan.watch_copies {
        if conn.execute(
            "INSERT INTO watch_state
                    (user_id, item_id, position_ms, duration_ms, watched, updated_at,
                     signal_phase, signal_watched)
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, source.signal_phase, source.signal_watched
               FROM watch_state source WHERE source.user_id = ?1 AND source.item_id = ?7
                AND NOT EXISTS (SELECT 1 FROM watch_state WHERE user_id = ?1 AND item_id = ?2)
                AND EXISTS (SELECT 1 FROM watch_state
                             WHERE user_id = ?1 AND item_id = ?7
                               AND position_ms = ?3 AND duration_ms IS ?4
                               AND watched = ?5 AND updated_at = ?6)",
            params![
                copy.user_id,
                copy.destination_item_id,
                copy.state.position_ms,
                copy.state.duration_ms,
                copy.state.watched,
                copy.state.updated_at,
                copy.source_item_id,
            ],
        )? != 1
        {
            return Err(StoreError::Task("repair_stale".to_owned()));
        }
    }

    // A person's watchlist and favorites follow a retired duplicate show
    // onto its survivor (the later add time wins), before the retired
    // rows' cascade would drop them.
    if let Some(survivor) = plan.survivor_show_id {
        let retired = serde_json::to_string(&plan.retired_item_ids)
            .map_err(|error| StoreError::Task(format!("encode retired item IDs: {error}")))?;
        conn.execute(
            "INSERT INTO library_annotations_lists(user_id, list, item_id, added_at_ms)
             SELECT user_id, list, ?1, MAX(added_at_ms) FROM library_annotations_lists
              WHERE item_id IN (SELECT value FROM json_each(?2)) AND item_id <> ?1
              GROUP BY user_id, list
             ON CONFLICT(user_id, list, item_id)
             DO UPDATE SET added_at_ms = max(added_at_ms, excluded.added_at_ms)",
            params![survivor, retired],
        )?;
        // Tags and rejected suggestions follow the same way: a person's
        // curation must not be lost to a duplicate's cascade.
        conn.execute(
            "INSERT INTO library_curation_item_tags(tag_id, item_id, added_by, added_at_ms, source)
             SELECT tag_id, ?1, MIN(added_by), MIN(added_at_ms), MIN(source) FROM library_curation_item_tags
              WHERE item_id IN (SELECT value FROM json_each(?2)) AND item_id <> ?1
              GROUP BY tag_id
             ON CONFLICT(tag_id, item_id) DO NOTHING",
            params![survivor, retired],
        )?;
        conn.execute(
            "INSERT INTO library_curation_rejections(tag_id, item_id, rejected_by, rejected_at_ms)
             SELECT tag_id, ?1, MIN(rejected_by), MIN(rejected_at_ms) FROM library_curation_rejections
              WHERE item_id IN (SELECT value FROM json_each(?2)) AND item_id <> ?1
              GROUP BY tag_id
             ON CONFLICT(tag_id, item_id) DO NOTHING",
            params![survivor, retired],
        )?;
    }
    for kind in ["episode", "season", "show"] {
        for item_id in &plan.retired_item_ids {
            if snapshot
                .items
                .iter()
                .any(|item| item.id == *item_id && item.kind == kind)
                // offload-exempt: identity repair retires one named duplicate
                // after moving its files to the survivor; not a leaf prune.
                && conn.execute(
                    "DELETE FROM items
                      WHERE id = ?1 AND library_id = ?2 AND kind = ?3
                        AND NOT EXISTS (SELECT 1 FROM files WHERE item_id = ?1)
                        AND NOT EXISTS (SELECT 1 FROM items WHERE parent_id = ?1)",
                    params![item_id, plan.library_id, kind],
                )? != 1
            {
                return Err(StoreError::Task("repair_stale".to_owned()));
            }
        }
    }
    if !identity_repair_already_applied(conn, plan)? {
        return Err(StoreError::Task(
            "identity repair postcondition failed".to_owned(),
        ));
    }
    Ok(IdentityRepairOutcome::Applied)
}

fn put_setting(conn: &Connection, key: &str, value: &str) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO settings (key, value, updated_at)
         VALUES (?1, ?2, unixepoch())
         ON CONFLICT(key) DO UPDATE
            SET value = excluded.value, updated_at = unixepoch()",
        params![key, value],
    )?;
    Ok(())
}

fn apply_metadata_if_artwork_current(
    conn: &Connection,
    item_id: i64,
    patch: &MetadataPatch,
    fence: &ArtworkRepairFence,
) -> Result<bool, StoreError> {
    let sort_title = patch.title.as_deref().map(sort_title_for);
    let tags = patch
        .tags
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|error| StoreError::Database(error.to_string()))?;
    let genres = patch
        .genres
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|error| StoreError::Database(error.to_string()))?;
    Ok(conn.execute(
        "UPDATE items SET
             title = COALESCE(?2, title), sort_title = COALESCE(?3, sort_title),
             year = COALESCE(?4, year), overview = COALESCE(?5, overview),
             tmdb_id = COALESCE(?6, tmdb_id), imdb_id = COALESCE(?7, imdb_id),
             air_date = COALESCE(?8, air_date), runtime_ms = COALESCE(?9, runtime_ms),
             poster_path = COALESCE(?10, poster_path),
             backdrop_path = COALESCE(?11, backdrop_path),
             recorded_at = COALESCE(?12, recorded_at), tags = COALESCE(?13, tags),
             metadata_at = CASE WHEN ?14 = 1 THEN unixepoch() ELSE metadata_at END,
             artwork_attempted_at =
                 CASE WHEN ?15 = 1 THEN unixepoch() ELSE artwork_attempted_at END,
             artwork_error = CASE WHEN ?15 = 1 THEN ?16 ELSE artwork_error END,
             genres = COALESCE(?17, genres), updated_at = unixepoch()
         WHERE id = ?1 AND ?18 = ?1 AND EXISTS (
           SELECT 1 FROM cluster_artwork_repairs
           WHERE item_id = ?18 AND owner_node_id = ?19 AND leader_term = ?20
             AND generation = ?21)",
        params![
            item_id,
            patch.title,
            sort_title,
            patch.year,
            patch.overview,
            patch.tmdb_id,
            patch.imdb_id,
            patch.air_date,
            patch.runtime_ms,
            patch.poster_path,
            patch.backdrop_path,
            patch.recorded_at,
            tags,
            patch.enriched as i64,
            patch.artwork.is_some() as i64,
            match &patch.artwork {
                Some(ArtworkAttempt::Failed(why)) => Some(why.as_str()),
                _ => None,
            },
            genres,
            fence.item_id,
            fence.owner_node_id,
            fence.leader_term,
            fence.generation,
        ],
    )? == 1)
}

fn apply_book_metadata_if_current(
    conn: &Connection,
    expected: &Item,
    patch: &BookMetadataPatch,
    repair_fence: Option<&ArtworkRepairFence>,
) -> Result<bool, StoreError> {
    let sort_title = patch.title.as_deref().map(sort_title_for);
    let source = patch.source.as_str();
    let base_sql = "UPDATE items SET
             title = COALESCE(?2, title), sort_title = COALESCE(?3, sort_title),
             author = COALESCE(?4, author), book_work_id = COALESCE(?5, book_work_id),
             book_edition_id = COALESCE(?6, book_edition_id),
             poster_path = COALESCE(?7, poster_path), book_metadata_source = ?8,
             updated_at = unixepoch()
         WHERE id = ?1 AND kind IN ('book', 'audiobook')
           AND title = ?9 AND author IS ?10 AND book_work_id IS ?11
           AND book_metadata_source IS ?12 AND book_edition_id IS ?13
           AND poster_path IS ?14
           AND (?15 IS NULL OR EXISTS (
             SELECT 1 FROM settings WHERE key = ?15 AND value = ?16))";
    let (origin_key, origin_value) = patch
        .required_origin
        .as_ref()
        .map_or((None, None), |(key, value)| {
            (Some(key.as_str()), Some(value.as_str()))
        });
    let changed = if let Some(fence) = repair_fence {
        conn.execute(
            &format!(
                "{base_sql} AND ?17 = ?1 AND EXISTS (
                   SELECT 1 FROM cluster_artwork_repairs
                   WHERE item_id = ?17 AND owner_node_id = ?18 AND leader_term = ?19
                     AND generation = ?20)"
            ),
            params![
                expected.id,
                patch.title,
                sort_title,
                patch.author,
                patch.work_id,
                patch.edition_id,
                patch.poster_path,
                source,
                expected.title,
                expected.author,
                expected.book_work_id,
                expected.book_metadata_source,
                expected.book_edition_id,
                expected.poster_path,
                origin_key,
                origin_value,
                fence.item_id,
                fence.owner_node_id,
                fence.leader_term,
                fence.generation,
            ],
        )?
    } else {
        conn.execute(
            base_sql,
            params![
                expected.id,
                patch.title,
                sort_title,
                patch.author,
                patch.work_id,
                patch.edition_id,
                patch.poster_path,
                source,
                expected.title,
                expected.author,
                expected.book_work_id,
                expected.book_metadata_source,
                expected.book_edition_id,
                expected.poster_path,
                origin_key,
                origin_value,
            ],
        )?
    };
    Ok(changed == 1)
}

fn apply_metadata(
    conn: &Connection,
    item_id: i64,
    patch: &MetadataPatch,
) -> Result<(), StoreError> {
    let sort_title = patch.title.as_deref().map(sort_title_for);
    let tags = patch
        .tags
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|error| StoreError::Database(error.to_string()))?;
    let genres = patch
        .genres
        .as_ref()
        .map(serde_json::to_string)
        .transpose()
        .map_err(|error| StoreError::Database(error.to_string()))?;
    conn.execute(
        "UPDATE items SET
             title = COALESCE(?2, title), sort_title = COALESCE(?3, sort_title),
             year = COALESCE(?4, year), overview = COALESCE(?5, overview),
             tmdb_id = COALESCE(?6, tmdb_id), imdb_id = COALESCE(?7, imdb_id),
             air_date = COALESCE(?8, air_date), runtime_ms = COALESCE(?9, runtime_ms),
             poster_path = COALESCE(?10, poster_path),
             backdrop_path = COALESCE(?11, backdrop_path),
             recorded_at = COALESCE(?12, recorded_at), tags = COALESCE(?13, tags),
             metadata_at = CASE WHEN ?14 = 1 THEN unixepoch() ELSE metadata_at END,
             artwork_attempted_at =
                 CASE WHEN ?15 = 1 THEN unixepoch() ELSE artwork_attempted_at END,
             artwork_error = CASE WHEN ?15 = 1 THEN ?16 ELSE artwork_error END,
             genres = COALESCE(?17, genres), updated_at = unixepoch()
         WHERE id = ?1",
        params![
            item_id,
            patch.title,
            sort_title,
            patch.year,
            patch.overview,
            patch.tmdb_id,
            patch.imdb_id,
            patch.air_date,
            patch.runtime_ms,
            patch.poster_path,
            patch.backdrop_path,
            patch.recorded_at,
            tags,
            patch.enriched as i64,
            patch.artwork.is_some() as i64,
            match &patch.artwork {
                Some(ArtworkAttempt::Failed(why)) => Some(why.as_str()),
                _ => None,
            },
            genres,
        ],
    )?;
    Ok(())
}

fn apply_book_metadata(
    conn: &Connection,
    item_id: i64,
    patch: &BookMetadataPatch,
) -> Result<(), StoreError> {
    let sort_title = patch.title.as_deref().map(sort_title_for);
    let source = patch.source.as_str();
    conn.execute(
        "UPDATE items SET
             title = CASE WHEN (?8 = 'curator' OR book_metadata_source IS NULL
                                      OR book_metadata_source = 'epub')
                               THEN COALESCE(?2, title) ELSE title END,
             sort_title = CASE WHEN (?8 = 'curator' OR book_metadata_source IS NULL
                                           OR book_metadata_source = 'epub')
                                    THEN COALESCE(?3, sort_title) ELSE sort_title END,
             author = CASE WHEN (?8 = 'curator' OR book_metadata_source IS NULL
                                       OR book_metadata_source = 'epub')
                                THEN COALESCE(?4, author) ELSE author END,
             book_work_id = CASE WHEN (?8 = 'curator' OR book_metadata_source IS NULL
                                             OR book_metadata_source = 'epub')
                                      THEN COALESCE(?5, book_work_id) ELSE book_work_id END,
             book_edition_id = CASE WHEN (?8 = 'curator' OR book_metadata_source IS NULL
                                                OR book_metadata_source = 'epub')
                                         THEN COALESCE(?6, book_edition_id)
                                         ELSE book_edition_id END,
             poster_path = CASE WHEN (?8 = 'curator' OR book_metadata_source IS NULL
                                            OR book_metadata_source = 'epub')
                                     THEN COALESCE(?7, poster_path) ELSE poster_path END,
             book_metadata_source = CASE
                 WHEN (?8 = 'curator' OR book_metadata_source IS NULL
                                       OR book_metadata_source = 'epub') THEN ?8
                 ELSE book_metadata_source END,
             updated_at = CASE
                 WHEN (?8 = 'curator' OR book_metadata_source IS NULL
                                       OR book_metadata_source = 'epub') THEN unixepoch()
                 ELSE updated_at END
         WHERE id = ?1 AND kind IN ('book', 'audiobook')",
        params![
            item_id,
            patch.title,
            sort_title,
            patch.author,
            patch.work_id,
            patch.edition_id,
            patch.poster_path,
            source,
        ],
    )?;
    Ok(())
}

fn upsert_file(
    conn: &Connection,
    item_id: i64,
    path: &str,
    size: i64,
    mtime: i64,
    probe: &ProbeResult,
) -> Result<i64, StoreError> {
    let audio = serde_json::to_string(&probe.audio_streams)
        .map_err(|error| StoreError::Database(error.to_string()))?;
    let subtitles = serde_json::to_string(&probe.subtitle_streams)
        .map_err(|error| StoreError::Database(error.to_string()))?;
    Ok(conn.query_row(
        "INSERT INTO files
           (item_id, path, size, mtime, duration_ms, container, video_codec,
            video_profile, width, height, bit_depth, hdr, bitrate,
            audio_streams, subtitle_streams, probe_json, hdr_format, scanned_at,
            dv_profile, dv_level, dv_bl_compat_id, dv_el_present, dv_rpu_present,
            video_codec_tag, field_order)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13,
                 ?14, ?15, ?16, ?17, unixepoch(), ?18, ?19, ?20, ?21, ?22, ?23, ?24)
         ON CONFLICT(path) DO UPDATE SET
             item_id = excluded.item_id, size = excluded.size, mtime = excluded.mtime,
             duration_ms = excluded.duration_ms, container = excluded.container,
             video_codec = excluded.video_codec, video_profile = excluded.video_profile,
             width = excluded.width, height = excluded.height, bit_depth = excluded.bit_depth,
             hdr = excluded.hdr, bitrate = excluded.bitrate,
             audio_streams = excluded.audio_streams,
             subtitle_streams = excluded.subtitle_streams,
             probe_json = excluded.probe_json, hdr_format = excluded.hdr_format,
             dv_profile = excluded.dv_profile, dv_level = excluded.dv_level,
             dv_bl_compat_id = excluded.dv_bl_compat_id,
             dv_el_present = excluded.dv_el_present,
             dv_rpu_present = excluded.dv_rpu_present,
             video_codec_tag = excluded.video_codec_tag,
             field_order = excluded.field_order,
             scanned_at = unixepoch()
         RETURNING id",
        params![
            item_id,
            path,
            size,
            mtime,
            probe.duration_ms,
            probe.container,
            probe.video_codec,
            probe.video_profile,
            probe.width,
            probe.height,
            probe.bit_depth,
            probe.hdr,
            probe.bitrate,
            audio,
            subtitles,
            probe.raw_json,
            probe.hdr_format,
            probe.dolby_vision.profile,
            probe.dolby_vision.level,
            probe.dolby_vision.bl_compat_id,
            probe.dolby_vision.el_present.map(i64::from),
            probe.dolby_vision.rpu_present.map(i64::from),
            probe.video_codec_tag,
            probe.stored_field_order(),
        ],
        |row| row.get(0),
    )?)
}

/// Shared by the fenced and unfenced SQLite paths, inside the caller's
/// transaction. `configured_paths` is the JSON of the path set judged.
pub(super) fn remove_library_files(
    conn: &Connection,
    library_id: i64,
    configured_paths: &str,
    file_ids: &[i64],
) -> Result<RootRemovalOutcome, StoreError> {
    let current: bool = conn.query_row(
        &format!("SELECT {}", crate::store::library_paths_are_sql("?1", "?2")),
        params![library_id, configured_paths],
        |row| row.get(0),
    )?;
    if !current {
        return Ok(RootRemovalOutcome::ConfigurationChanged);
    }
    let mut deleted_files = 0_u64;
    {
        let mut delete = conn.prepare_cached(
            "DELETE FROM files WHERE id = ?1 AND item_id IN \
             (SELECT id FROM items WHERE library_id = ?2) \
             AND NOT EXISTS (SELECT 1 FROM dv_conversions d \
                             WHERE d.file_id = files.id \
                               AND d.state IN ('running', 'verified'))",
        )?;
        for id in file_ids {
            deleted_files += delete.execute(params![id, library_id])? as u64;
        }
    }
    let pruned_items = super::media::prune_empty_items_in(conn, library_id)?;
    Ok(RootRemovalOutcome::Applied {
        deleted_files,
        pruned_items,
    })
}

/// Shared by the fenced and unfenced SQLite paths. `configured_paths` is the
/// JSON of the path set the scan walked.
pub(super) fn ensure_library_root_fingerprint(
    conn: &Connection,
    library_id: i64,
    configured_paths: &str,
    fingerprint: &str,
    allow_establish: bool,
) -> Result<RootFingerprintStatus, StoreError> {
    let current: bool = conn.query_row(
        &format!("SELECT {}", crate::store::library_paths_are_sql("?1", "?2")),
        params![library_id, configured_paths],
        |row| row.get(0),
    )?;
    if !current {
        return Ok(RootFingerprintStatus::ConfigurationChanged);
    }
    let inserted = conn.execute(
        "INSERT INTO library_roots (library_id, fingerprint) SELECT ?1, ?2 WHERE ?3
         ON CONFLICT(library_id) DO NOTHING",
        params![library_id, fingerprint, allow_establish],
    )?;
    if inserted == 1 {
        return Ok(RootFingerprintStatus::Established);
    }
    let expected: Option<String> = conn
        .query_row(
            "SELECT fingerprint FROM library_roots WHERE library_id = ?1",
            params![library_id],
            |row| row.get(0),
        )
        .optional()?;
    let Some(expected) = expected else {
        return Ok(RootFingerprintStatus::Unestablished);
    };
    if expected == fingerprint {
        Ok(RootFingerprintStatus::Matched)
    } else {
        Ok(RootFingerprintStatus::Mismatch { expected })
    }
}

fn reconcile_library(
    conn: &Connection,
    library_id: i64,
    root_fingerprint: &str,
    ids: &[i64],
    prune_limit: u64,
    keep: &[i64],
    offloaded_at: i64,
) -> Result<ReconcileOutcome, StoreError> {
    let expected: Option<String> = conn
        .query_row(
            "SELECT fingerprint FROM library_roots WHERE library_id = ?1",
            params![library_id],
            |row| row.get(0),
        )
        .optional()?;
    if expected.as_deref() != Some(root_fingerprint) {
        return Ok(ReconcileOutcome::RefusedRoot {
            expected: expected.unwrap_or_else(|| "<unregistered>".to_owned()),
        });
    }
    let requested = ids.len() as u64;
    if requested > prune_limit {
        return Ok(ReconcileOutcome::RefusedPrune {
            requested,
            limit: prune_limit,
        });
    }

    let mut deleted_files = 0_u64;
    {
        let mut delete = conn.prepare_cached(
            "DELETE FROM files WHERE id = ?1 AND item_id IN
             (SELECT id FROM items WHERE library_id = ?2)
             AND NOT EXISTS (SELECT 1 FROM dv_conversions d
                             WHERE d.file_id = files.id
                               AND d.state IN ('running', 'verified'))",
        )?;
        for id in ids {
            deleted_files += delete.execute(params![id, library_id])? as u64;
        }
    }
    crate::store::offload::mark_kept_fileless(conn, library_id, keep, offloaded_at)?;
    let mut pruned_items = 0_u64;
    pruned_items += conn.execute(
        concat!(
            "DELETE FROM items WHERE library_id = ?1 AND ",
            crate::store::offload::fileless_prunable_leaf!()
        ),
        params![library_id],
    )? as u64;
    pruned_items += conn.execute(
        "DELETE FROM items WHERE library_id = ?1 AND kind = 'season'
         AND NOT EXISTS (SELECT 1 FROM items child
                        WHERE child.parent_id = items.id AND child.kind = 'episode')",
        params![library_id],
    )? as u64;
    pruned_items += conn.execute(
        "DELETE FROM items WHERE library_id = ?1 AND kind = 'show'
         AND NOT EXISTS (SELECT 1 FROM items child
                        WHERE child.parent_id = items.id AND child.kind = 'season')",
        params![library_id],
    )? as u64;
    let empty_folders: i64 = conn.query_row(
        "WITH RECURSIVE descendants(root_id, id, kind) AS (
             SELECT root.id, child.id, child.kind FROM items root
             LEFT JOIN items child ON child.parent_id = root.id
             WHERE root.library_id = ?1 AND root.kind = 'folder'
             UNION
             SELECT descendants.root_id, child.id, child.kind
             FROM descendants JOIN items child ON child.parent_id = descendants.id
         )
         SELECT COUNT(*) FROM items WHERE library_id = ?1 AND kind = 'folder'
           AND NOT EXISTS (SELECT 1 FROM descendants
                           WHERE root_id = items.id AND kind != 'folder')",
        params![library_id],
        |row| row.get(0),
    )?;
    conn.execute(
        "WITH RECURSIVE descendants(root_id, id, kind) AS (
             SELECT root.id, child.id, child.kind FROM items root
             LEFT JOIN items child ON child.parent_id = root.id
             WHERE root.library_id = ?1 AND root.kind = 'folder'
             UNION
             SELECT descendants.root_id, child.id, child.kind
             FROM descendants JOIN items child ON child.parent_id = descendants.id
         )
         DELETE FROM items WHERE library_id = ?1 AND kind = 'folder'
           AND NOT EXISTS (SELECT 1 FROM descendants
                           WHERE root_id = items.id AND kind != 'folder')",
        params![library_id],
    )?;
    pruned_items += empty_folders.max(0) as u64;
    Ok(ReconcileOutcome::Applied {
        deleted_files,
        pruned_items,
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::cluster::coordination::LeaseClaim;
    use crate::domain::{LibraryKind, NewLibrary};
    use crate::store::{CoordinationStore, LibraryStore, MediaStore};

    #[tokio::test]
    async fn fix_match_replaces_show_metadata_in_place_and_refuses_stale_confirmation() {
        use crate::metadata::tmdb::Match;
        use crate::store::TmdbMatchChange;

        let store = SqliteStore::open_in_memory().expect("store");
        let library = store
            .create_library(&NewLibrary {
                name: "Series".to_owned(),
                kind: LibraryKind::Shows,
                paths: vec![PathBuf::from("/media/series")],
                anime: false,
            })
            .await
            .expect("library");
        let insert = |kind, parent_id, title: &str, season_number, episode_number| NewItem {
            library_id: library.id,
            kind,
            parent_id,
            title: title.to_owned(),
            year: None,
            season_number,
            episode_number,
        };
        let show = store
            .insert_item(&insert(ItemKind::Show, None, "Wrong show", None, None))
            .await
            .expect("show");
        let season = store
            .insert_item(&insert(
                ItemKind::Season,
                Some(show),
                "Season 1",
                Some(1),
                None,
            ))
            .await
            .expect("season");
        let episode = store
            .insert_item(&insert(
                ItemKind::Episode,
                Some(season),
                "Wrong episode",
                Some(1),
                Some(2),
            ))
            .await
            .expect("episode");
        let other = store
            .insert_item(&insert(ItemKind::Show, None, "Other show", None, None))
            .await
            .expect("other show");
        for id in [show, season, episode, other] {
            store
                .apply_metadata(
                    id,
                    &MetadataPatch {
                        tmdb_id: Some(12),
                        overview: Some("Wrong overview".to_owned()),
                        poster_path: Some("poster.jpg".to_owned()),
                        enriched: true,
                        ..Default::default()
                    },
                )
                .await
                .expect("seed past metadata");
        }
        let resource = format!("scan:library:{}", library.id);
        let now = crate::cluster::coordination::unix_ms().expect("current time");
        let LeaseClaim::Acquired(lease) = store
            .acquire_lease(&resource, "node-a", now, now + 120_000)
            .await
            .expect("job lease")
        else {
            panic!("could not acquire job lease")
        };
        let change = TmdbMatchChange {
            item_id: show,
            library_id: library.id,
            kind: ItemKind::Show,
            expected_tmdb_id: Some(12),
            selection: Match {
                tmdb_id: 34,
                title: "Correct show".to_owned(),
                year: Some(2022),
                ..Default::default()
            },
        };
        let successor = lease.publication_successor().expect("lease successor");
        assert!(store
            .replace_tmdb_match_fenced(&change, &lease, &successor)
            .await
            .expect("replace match"));
        let replaced = store
            .get_item(show)
            .await
            .expect("read show")
            .expect("show remains");
        assert_eq!(replaced.title, "Correct show");
        assert_eq!(replaced.tmdb_id, Some(34));
        assert_eq!(replaced.year, Some(2022));
        assert!(replaced.overview.is_none() && replaced.poster_path.is_none());

        let child = store
            .get_item(episode)
            .await
            .expect("read episode")
            .expect("episode remains");
        assert_eq!(child.parent_id, Some(season));
        assert_eq!(child.episode_number, Some(2));
        assert_eq!(child.title, "Episode 2");
        assert!(child.overview.is_none() && child.poster_path.is_none());
        let untouched = store
            .get_item(other)
            .await
            .expect("read other show")
            .expect("other show remains");
        assert_eq!(untouched.tmdb_id, Some(12));
        assert_eq!(untouched.poster_path.as_deref(), Some("poster.jpg"));

        let mut stale = change;
        stale.selection.tmdb_id = 56;
        let next = successor.publication_successor().expect("next lease");
        assert!(!store
            .replace_tmdb_match_fenced(&stale, &successor, &next)
            .await
            .expect("refuse stale confirmation"));
        assert_eq!(
            store
                .get_item(show)
                .await
                .expect("read show")
                .expect("show")
                .tmdb_id,
            Some(34)
        );
    }

    #[tokio::test]
    async fn conditional_book_publication_composes_both_fences_and_snapshot_cas() {
        let store = SqliteStore::open_in_memory().expect("store");
        store
            .with_conn(|conn| {
                conn.execute_batch(
                    "CREATE TABLE cluster_artwork_repairs (
                       item_id INTEGER PRIMARY KEY,
                       owner_node_id TEXT NOT NULL,
                       leader_term INTEGER NOT NULL,
                       generation INTEGER NOT NULL
                     ) STRICT;",
                )?;
                Ok(())
            })
            .await
            .expect("artwork fence fixture table");
        let library = store
            .create_library(&NewLibrary {
                name: "Dual Fence Books".to_owned(),
                kind: LibraryKind::Books,
                paths: vec![PathBuf::from("/dual-fence")],
                anime: false,
            })
            .await
            .expect("library");
        let item_id = store
            .insert_item(&NewItem {
                library_id: library.id,
                kind: ItemKind::Book,
                parent_id: None,
                title: "Original".to_owned(),
                year: None,
                season_number: None,
                episode_number: None,
            })
            .await
            .expect("book");
        store
            .with_conn(move |conn| {
                conn.execute(
                    "INSERT INTO cluster_artwork_repairs
                       (item_id, owner_node_id, leader_term, generation)
                     VALUES (?1, 'node-a', 7, 1)",
                    params![item_id],
                )?;
                Ok(())
            })
            .await
            .expect("artwork fence fixture");
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("current time")
            .as_millis() as i64;
        let first = match store
            .acquire_lease("provider:artwork", "node-a", now_ms, now_ms + 120_000)
            .await
            .expect("job lease")
        {
            LeaseClaim::Acquired(lease) => lease,
            held => panic!("job lease was unexpectedly held: {held:?}"),
        };
        let mut current_lease = first.clone();
        let repair = ArtworkRepairFence {
            item_id,
            owner_node_id: "node-a".to_owned(),
            leader_term: 7,
            generation: 1,
        };
        let original = store
            .get_item(item_id)
            .await
            .expect("read original")
            .expect("book exists");
        let replacement = current_lease.publication_successor().expect("successor");
        assert!(store
            .apply_book_metadata_if_current_fenced(
                &original,
                &BookMetadataPatch {
                    title: Some("Current".to_owned()),
                    author: Some("Current Author".to_owned()),
                    work_id: Some("current-work".to_owned()),
                    edition_id: Some("current-edition".to_owned()),
                    poster_path: Some("current.jpg".to_owned()),
                    source: crate::domain::BookMetadataSource::Curator,
                    required_origin: None,
                },
                Some(&repair),
                &current_lease,
                &replacement,
            )
            .await
            .expect("current dual-fenced publication"));
        current_lease = replacement;
        let replacement = current_lease.publication_successor().expect("successor");
        assert!(
            !store
                .apply_book_metadata_if_current_fenced(
                    &original,
                    &BookMetadataPatch {
                        title: Some("Stale Snapshot".to_owned()),
                        author: None,
                        work_id: None,
                        edition_id: None,
                        poster_path: None,
                        source: crate::domain::BookMetadataSource::Curator,
                        required_origin: None,
                    },
                    Some(&repair),
                    &current_lease,
                    &replacement,
                )
                .await
                .expect("stale snapshot result"),
            "a stale full-field snapshot must lose"
        );
        current_lease = replacement;
        let current = store
            .get_item(item_id)
            .await
            .expect("read current")
            .expect("book exists");
        store
            .with_conn(move |conn| {
                conn.execute(
                    "UPDATE cluster_artwork_repairs SET generation = 2 WHERE item_id = ?1",
                    params![item_id],
                )?;
                Ok(())
            })
            .await
            .expect("advance artwork generation");
        let replacement = current_lease.publication_successor().expect("successor");
        assert!(
            !store
                .apply_book_metadata_if_current_fenced(
                    &current,
                    &BookMetadataPatch {
                        title: None,
                        author: Some("Stale Artwork Owner".to_owned()),
                        work_id: None,
                        edition_id: None,
                        poster_path: None,
                        source: crate::domain::BookMetadataSource::Curator,
                        required_origin: None,
                    },
                    Some(&repair),
                    &current_lease,
                    &replacement,
                )
                .await
                .expect("stale artwork result"),
            "an obsolete artwork generation must lose"
        );
        current_lease = replacement;
        let stale_job_lease = current_lease.clone();
        let renewed = store
            .renew_lease(&current_lease, now_ms + 160, now_ms + 180_000)
            .await
            .expect("renew result")
            .expect("renewed lease");
        let current_repair = ArtworkRepairFence {
            generation: 2,
            ..repair
        };
        let stale_replacement = stale_job_lease
            .publication_successor()
            .expect("stale successor");
        assert!(matches!(
            store
                .apply_book_metadata_if_current_fenced(
                    &current,
                    &BookMetadataPatch {
                        title: None,
                        author: Some("Stale Job Owner".to_owned()),
                        work_id: None,
                        edition_id: None,
                        poster_path: None,
                        source: crate::domain::BookMetadataSource::Curator,
                        required_origin: None,
                    },
                    Some(&current_repair),
                    &stale_job_lease,
                    &stale_replacement,
                )
                .await,
            Err(StoreError::FenceRejected { .. })
        ));
        let replacement = renewed.publication_successor().expect("successor");
        assert!(store
            .apply_book_metadata_if_current_fenced(
                &current,
                &BookMetadataPatch {
                    title: None,
                    author: Some("Successor Author".to_owned()),
                    work_id: None,
                    edition_id: None,
                    poster_path: None,
                    source: crate::domain::BookMetadataSource::Curator,
                    required_origin: None,
                },
                Some(&current_repair),
                &renewed,
                &replacement,
            )
            .await
            .expect("successor dual-fenced publication"));
    }
}
