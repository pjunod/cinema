//! Replicated lease-fenced job publications.
//!
//! Every one-statement mutation carries the exact lease predicate in that
//! statement. Reconciliation prepends the same predicate to its existing Raft
//! transaction guard, so a stale owner cannot publish even after finishing
//! expensive work.

use async_trait::async_trait;
use hiqlite::macros::params;
use hiqlite::{Param, Row};

use super::hiqlite::{database_error, HiqliteAuthStore};
use super::hiqlite_media::{IDENTITY_REPAIR_FILE_COLS, IDENTITY_REPAIR_ITEM_COLS};
use super::offload::MARK_KEPT_PREDICATE;
use crate::cluster::coordination::{unix_ms, Lease};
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

const ATOMIC_PUBLICATION_TTL_MS: i64 = 90_000;

pub(super) fn atomic_renewal_statement(
    lease: &Lease,
    replacement: &Lease,
    execution_time_ms: i64,
) -> Result<(String, hiqlite::Params), StoreError> {
    if replacement.resource != lease.resource
        || replacement.owner_node_id != lease.owner_node_id
        || replacement.fence != lease.fence
        || replacement.revision != lease.revision.saturating_add(1)
        || replacement.expires_at_unix_ms <= lease.expires_at_unix_ms
    {
        return Err(StoreError::Task(
            "invalid atomic publication lease replacement".to_owned(),
        ));
    }
    Ok((
        "UPDATE job_leases
            SET revision = $1, expires_at_ms = $2, updated_at_ms = $3
          WHERE resource = $4 AND owner_node_id = $5
            AND fence = $6 AND revision = $7 AND expires_at_ms = $8
            AND expires_at_ms > $9
            AND NOT EXISTS (SELECT 1 FROM background_job_domain_leases binding
                WHERE binding.resource = job_leases.resource AND binding.domain_fence = job_leases.fence
                AND NOT EXISTS (SELECT 1 FROM background_jobs job WHERE job.id = binding.job_id
                    AND job.fence = binding.job_fence AND job.owner_node_id = binding.node_id
                    AND job.owner_boot_id = binding.boot_id AND job.claim_id = binding.claim_id
                    AND job.state = 'running' AND job.lease_expires_ms > $9
            AND NOT EXISTS (SELECT 1 FROM background_job_required_resources required
                WHERE required.job_id = job.id AND NOT EXISTS (
                    SELECT 1 FROM background_job_reservations held
                    WHERE held.job_id = job.id AND held.fence = job.fence
                        AND held.resource_key = required.resource_key
                        AND held.expires_at_ms >= job.lease_expires_ms))
                    AND NOT EXISTS (SELECT 1 FROM settings WHERE key =
                        'internal.cluster_job_owner_removed.' || job.owner_node_id)))
          RETURNING resource, owner_node_id, fence, revision, expires_at_ms"
            .to_owned(),
        params!(
            lease_i64("replacement revision", replacement.revision)?,
            replacement.expires_at_unix_ms,
            replacement
                .expires_at_unix_ms
                .saturating_sub(ATOMIC_PUBLICATION_TTL_MS),
            lease.resource.as_str(),
            lease.owner_node_id.as_str(),
            lease_i64("fence", lease.fence)?,
            lease_i64("revision", lease.revision)?,
            lease.expires_at_unix_ms,
            execution_time_ms
        ),
    ))
}

fn bind_atomic_authority(params: &mut hiqlite::Params, lease: &Lease) -> Result<(), StoreError> {
    let expected = params!(
        lease.resource.as_str(),
        lease.owner_node_id.as_str(),
        lease_i64("fence", lease.fence)?,
        lease_i64("revision", lease.revision)?,
        lease.expires_at_unix_ms
    );
    let mut matches = 0_usize;
    let mut index = 0_usize;
    while index + expected.len() <= params.len() {
        if params[index..index + expected.len()] == expected {
            for (offset, column) in [
                "resource",
                "owner_node_id",
                "fence",
                "revision",
                "expires_at_ms",
            ]
            .into_iter()
            .enumerate()
            {
                params[index + offset] = Param::StmtOutputNamed(0, column.into());
            }
            matches += 1;
            index += expected.len();
        } else {
            index += 1;
        }
    }
    if matches == 0 {
        return Err(StoreError::Task(
            "atomic publication statement has no exact lease authority predicate".to_owned(),
        ));
    }
    Ok(())
}

fn publication_row_id() -> i64 {
    let bytes = uuid::Uuid::new_v4().into_bytes();
    let mut prefix = [0_u8; 8];
    prefix.copy_from_slice(&bytes[..8]);
    (u64::from_be_bytes(prefix) & i64::MAX as u64).max(1) as i64
}

/// Deterministic observation points for the formal-verification pilot's
/// backend conformance bridge (`tests/store_contract/formal_publication.rs`).
///
/// The bridge must show, against a real three-voter backend, that a committed
/// `insert_item_fenced` survives a lost acknowledgement and that the
/// allocator-conflict retry guard resubmits with the same predecessor and
/// successor. Neither trace is reachable deterministically from outside the
/// store: the ordering between candidate selection and submission, and the
/// moment between a real commit and its reply, are internal to this method.
/// This seam exposes exactly those two boundaries and nothing else.
///
/// - Compiled only with `hiqlite-contract-tests`, which the daemon never
///   enables; production code carries no toggle, no counter and no branch.
/// - A seam can only observe a submission or lose a real `Ok` reply as the
///   replicated timeout. It cannot fabricate success, skip the backend, alter
///   statements or choose an error, so it cannot verify a different
///   implementation than the one shipped.
/// - A seam belongs to one store handle. The slot is a field of
///   `HiqliteAuthStore`, shared by clones of that handle (they share the one
///   client whose submissions the seam observes) and invisible to any other
///   store opened on the same cluster. Installation is scoped by an RAII
///   guard that clears only the slot it filled.
#[cfg(feature = "hiqlite-contract-tests")]
pub mod conformance {
    use std::sync::{Arc, Mutex};

    use super::HiqliteAuthStore;
    use crate::cluster::coordination::Lease;
    use crate::error::StoreError;

    /// A submission attempt of the chosen insertion, numbered from zero.
    #[derive(Clone, Debug, PartialEq, Eq)]
    pub struct InsertionAttempt {
        pub attempt: usize,
        pub candidate_id: i64,
        pub predecessor: Lease,
        pub successor: Lease,
    }

    #[async_trait::async_trait]
    pub trait InsertionSeam: Send + Sync {
        /// Runs after the candidate identity is selected and before this
        /// attempt's transaction is submitted. The seam may perform real
        /// backend writes here to make an allocator conflict certain.
        async fn before_submission(&self, attempt: &InsertionAttempt);

        /// Runs only after the backend returned a real successful
        /// transaction result and decides whether that acknowledgement
        /// reaches the caller. The commit itself has already happened and is
        /// not undone. A seam may also act on local state here (for example
        /// revoke a `PublicationFence`) and still deliver.
        fn acknowledgement(&self, attempt: &InsertionAttempt) -> Acknowledgement;
    }

    /// What a seam does with a real successful transaction result. `Lose`
    /// surfaces the one replicated transport timeout error production
    /// reports for an unanswered request; no other error is expressible, so
    /// a seam cannot steer the caller into the identity-conflict retry
    /// branch or any other classification.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Acknowledgement {
        Deliver,
        Lose,
    }

    impl Acknowledgement {
        pub(super) fn apply<T>(self, delivered: T) -> Result<T, StoreError> {
            match self {
                Self::Deliver => Ok(delivered),
                Self::Lose => Err(StoreError::Database(
                    super::super::hiqlite::REPLICATED_STORE_TIMEOUT.to_owned(),
                )),
            }
        }
    }

    /// The per-store seam slot. Clones of a store share the slot; a store
    /// opened separately gets its own empty one.
    #[derive(Clone, Default)]
    pub(crate) struct InsertionSeamSlot(Arc<Mutex<Option<Arc<dyn InsertionSeam>>>>);

    impl InsertionSeamSlot {
        fn lock(&self) -> std::sync::MutexGuard<'_, Option<Arc<dyn InsertionSeam>>> {
            self.0
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
        }

        pub(super) fn installed(&self) -> Option<Arc<dyn InsertionSeam>> {
            self.lock().clone()
        }
    }

    /// Keeps a seam installed in one store's slot until dropped.
    pub struct InstalledSeam(InsertionSeamSlot);

    impl Drop for InstalledSeam {
        fn drop(&mut self) {
            *self.0.lock() = None;
        }
    }

    /// Install `seam` on `store` for the chosen insertion. Panics if that
    /// store already has one: overlapping seams on one handle would make the
    /// observed trace ambiguous, which is a test bug rather than a race to
    /// tolerate.
    pub fn install(store: &HiqliteAuthStore, seam: Arc<dyn InsertionSeam>) -> InstalledSeam {
        let slot = store.insertion_seam.clone();
        {
            let mut installed = slot.lock();
            assert!(
                installed.is_none(),
                "an insertion conformance seam is already installed on this store"
            );
            *installed = Some(seam);
        }
        InstalledSeam(slot)
    }
}

struct ItemIdentityValue {
    value: i64,
}
impl From<&mut Row<'_>> for ItemIdentityValue {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            value: row.get("value"),
        }
    }
}

struct FingerprintRow {
    fingerprint: String,
}

struct IdRow {
    id: i64,
}

impl From<&mut Row<'_>> for IdRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self { id: row.get("id") }
    }
}

struct CountRow {
    count: i64,
}

impl From<&mut Row<'_>> for CountRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            count: row.get("count"),
        }
    }
}

impl From<&mut Row<'_>> for FingerprintRow {
    fn from(row: &mut Row<'_>) -> Self {
        Self {
            fingerprint: row.get("fingerprint"),
        }
    }
}

impl HiqliteAuthStore {
    pub(super) async fn atomic_publication(
        &self,
        method: &'static str,
        lease: &Lease,
        replacement: &Lease,
        mut statements: Vec<(String, hiqlite::Params)>,
    ) -> Result<Vec<usize>, StoreError> {
        if statements.is_empty() {
            return Err(StoreError::Task(
                "atomic publication requires at least one mutation".to_owned(),
            ));
        }
        // Lease expiries use Unix milliseconds. HiqliteAuthStore's injectable
        // clock deliberately uses Unix seconds for ordinary record metadata,
        // so it must not be reused for this authority boundary.
        let renewal = atomic_renewal_statement(lease, replacement, unix_ms()?)?;
        for (_, params) in &mut statements {
            // Renewal is statement zero. Each mutation gets its authority
            // values from that statement's returned row, not caller input.
            // If the exact predecessor is stale or expired, renewal returns
            // no row and Hiqlite rolls the transaction back when this output
            // cannot be bound.
            bind_atomic_authority(params, lease)?;
        }
        statements.insert(0, renewal);
        let transaction = self.client().txn(method, statements).await;
        let results = match transaction {
            Ok(results) => results,
            Err(error)
                if error
                    .to_string()
                    .contains("StmtIndex(0) does not have observable row output") =>
            {
                return Err(fence_rejected(lease));
            }
            Err(error) => return Err(error),
        }
        .into_iter()
        .collect::<Result<Vec<_>, _>>()
        .map_err(database_error)?;
        debug_assert_eq!(results.first().copied(), Some(1));
        Ok(results.into_iter().skip(1).collect())
    }

    async fn identity_repair_mapping_applied(
        &self,
        method: &'static str,
        plan: &IdentityRepairPlan,
    ) -> Result<bool, StoreError> {
        let Some(survivor) = plan.survivor_show_id else {
            return Ok(false);
        };
        let retired = serde_json::to_string(&plan.retired_item_ids).map_err(database_error)?;
        let item_moves = serde_json::to_string(
            &plan
                .item_moves
                .iter()
                .map(|movement| (movement.item_id, movement.new_parent_id))
                .collect::<Vec<_>>(),
        )
        .map_err(database_error)?;
        let file_moves = serde_json::to_string(
            &plan
                .file_moves
                .iter()
                .map(|movement| (movement.file_id, movement.new_item_id))
                .collect::<Vec<_>>(),
        )
        .map_err(database_error)?;
        let watch_destinations = serde_json::to_string(
            &plan
                .watch_copies
                .iter()
                .map(|copy| (copy.user_id, copy.destination_item_id))
                .collect::<Vec<_>>(),
        )
        .map_err(database_error)?;
        let count = self
            .client()
            .query_consistent_map::<CountRow, _>(method,
                "SELECT COUNT(*) AS count FROM items survivor \
                  WHERE survivor.id=$1 AND survivor.library_id=$2 AND survivor.kind='show' \
                    AND NOT EXISTS (SELECT 1 FROM json_each($3) r JOIN items i ON i.id=r.value) \
                    AND NOT EXISTS (SELECT 1 FROM json_each($4) m LEFT JOIN items i \
                          ON i.id=json_extract(m.value,'$[0]') \
                         WHERE i.parent_id IS NOT json_extract(m.value,'$[1]')) \
                    AND NOT EXISTS (SELECT 1 FROM json_each($5) m LEFT JOIN files f \
                          ON f.id=json_extract(m.value,'$[0]') \
                         WHERE f.item_id IS NOT json_extract(m.value,'$[1]')) \
                    AND NOT EXISTS (SELECT 1 FROM json_each($6) c LEFT JOIN watch_state w \
                          ON w.user_id=json_extract(c.value,'$[0]') AND w.item_id=json_extract(c.value,'$[1]') \
                         WHERE w.user_id IS NULL) \
                    AND NOT EXISTS (SELECT 1 FROM items s WHERE s.parent_id=$1 AND s.kind='season' \
                         GROUP BY s.season_number HAVING s.season_number IS NULL OR COUNT(*)>1) \
                    AND NOT EXISTS (SELECT 1 FROM items e JOIN items s ON s.id=e.parent_id \
                         WHERE s.parent_id=$1 AND s.kind='season' AND e.kind='episode' \
                         GROUP BY e.parent_id,e.episode_number HAVING e.episode_number IS NULL OR COUNT(*)>1) \
                    AND (SELECT COUNT(*) FROM items WHERE parent_id=$1 AND kind='season')=$7 \
                    AND (SELECT COUNT(*) FROM items e JOIN items s ON s.id=e.parent_id \
                         WHERE s.parent_id=$1 AND s.kind='season' AND e.kind='episode')=$8 \
                    AND (SELECT COUNT(*) FROM files f JOIN items e ON e.id=f.item_id \
                         JOIN items s ON s.id=e.parent_id WHERE s.parent_id=$1)=$9 \
                    AND (SELECT COUNT(*) FROM watch_state w JOIN items e ON e.id=w.item_id \
                         JOIN items s ON s.id=e.parent_id WHERE s.parent_id=$1)=$10 \
                    AND NOT EXISTS (SELECT 1 FROM library_channels c WHERE EXISTS (SELECT 1 FROM json_each($3) ids WHERE \
                         EXISTS (SELECT 1 FROM json_each(c.recipe_json,'$.include_item_ids') WHERE value=ids.value) OR \
                         EXISTS (SELECT 1 FROM json_each(c.recipe_json,'$.exclude_item_ids') WHERE value=ids.value) OR \
                         EXISTS (SELECT 1 FROM json_each(c.recipe_json,'$.include_show_ids') WHERE value=ids.value) OR \
                         EXISTS (SELECT 1 FROM json_each(c.recipe_json,'$.exclude_show_ids') WHERE value=ids.value))) \
                    AND NOT EXISTS (SELECT 1 FROM library_channel_session_recipes r WHERE EXISTS (SELECT 1 FROM json_tree(r.recipe_json) j JOIN json_each($3) ids ON j.type='integer' AND j.value=ids.value WHERE j.key IN ('item_id','show_id'))) \
                    AND NOT EXISTS (SELECT 1 FROM watched_outbox o WHERE EXISTS (SELECT 1 FROM json_tree(o.payload) j JOIN json_each($3) ids ON j.type='integer' AND j.value=ids.value WHERE j.key IN ('item_id','show_id')))",
                params!(
                    survivor,
                    plan.library_id,
                    retired.as_str(),
                    item_moves.as_str(),
                    file_moves.as_str(),
                    watch_destinations.as_str(),
                    plan.expected_after_counts.seasons as i64,
                    plan.expected_after_counts.episodes as i64,
                    plan.expected_after_counts.files as i64,
                    plan.expected_after_counts.watches as i64
                ),
            )
            .await
            .map_err(database_error)?
            .first()
            .map(|row| row.count)
            .unwrap_or_default();
        Ok(count == 1)
    }
}

#[async_trait]
impl FencedPublicationStore for HiqliteAuthStore {
    async fn add_downloaded_subtitle_fenced(
        &self,
        file_id: i64,
        track: &crate::domain::DownloadedSubtitle,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError> {
        let raw = super::downloaded_subtitles::encode(track)?;
        use super::downloaded_subtitles::ADD_DOWNLOADED_SUBTITLE;
        let sql = format!("{ADD_DOWNLOADED_SUBTITLE} AND EXISTS (SELECT 1 FROM job_leases WHERE resource=$6 AND owner_node_id=$7 AND fence=$8 AND revision=$9 AND expires_at_ms=$10)");
        let counts = self
            .atomic_publication(
                "add_downloaded_subtitle_fenced",
                lease,
                replacement,
                vec![(
                    sql,
                    params!(
                        file_id,
                        track.source_size,
                        track.source_mtime,
                        raw,
                        track.provider_file_id,
                        lease.resource.as_str(),
                        lease.owner_node_id.as_str(),
                        lease_i64("fence", lease.fence)?,
                        lease_i64("revision", lease.revision)?,
                        lease.expires_at_unix_ms
                    ),
                )],
            )
            .await?;
        Ok(counts.first().copied() == Some(1))
    }
    async fn apply_identity_repair_fenced(
        &self,
        snapshot: &IdentityRepairSnapshot,
        plan: &IdentityRepairPlan,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<IdentityRepairOutcome, StoreError> {
        if !plan.ready() {
            return Err(StoreError::Task("repair_blocked".to_owned()));
        }
        if self
            .identity_repair_mapping_applied("apply_identity_repair_fenced", plan)
            .await?
        {
            let Some(survivor) = plan.survivor_show_id else {
                return Err(StoreError::Task("repair_blocked".to_owned()));
            };
            let counts = self
                .atomic_publication(
                    "apply_identity_repair_fenced",
                    lease,
                    replacement,
                    vec![(
                        "UPDATE items SET id=id WHERE id=$1 AND EXISTS (SELECT 1 FROM job_leases \
                         WHERE resource=$2 AND owner_node_id=$3 AND fence=$4 AND revision=$5 \
                           AND expires_at_ms=$6)"
                            .to_owned(),
                        params!(
                            survivor,
                            lease.resource.as_str(),
                            lease.owner_node_id.as_str(),
                            lease_i64("fence", lease.fence)?,
                            lease_i64("revision", lease.revision)?,
                            lease.expires_at_unix_ms
                        ),
                    )],
                )
                .await?;
            return if counts == [1] {
                Ok(IdentityRepairOutcome::AlreadyApplied)
            } else {
                Ok(IdentityRepairOutcome::Stale)
            };
        }
        let Some(survivor) = plan.survivor_show_id else {
            return Err(StoreError::Task("repair_blocked".to_owned()));
        };
        let show_ids_json =
            serde_json::to_string(&snapshot.input_show_ids).map_err(database_error)?;
        let retired_json = serde_json::to_string(&plan.retired_item_ids).map_err(database_error)?;
        let expected_items = serde_json::to_string(
            &snapshot
                .items
                .iter()
                .map(|item| item.row.clone())
                .collect::<Vec<_>>(),
        )
        .map_err(database_error)?;
        let expected_files = serde_json::to_string(
            &snapshot
                .files
                .iter()
                .map(|file| file.row.clone())
                .collect::<Vec<_>>(),
        )
        .map_err(database_error)?;
        let watch_rows = snapshot
            .watches
            .iter()
            .map(|watch| {
                serde_json::to_string(&(
                    watch.user_id,
                    watch.item_id,
                    watch.position_ms,
                    watch.duration_ms,
                    i64::from(watch.watched),
                    watch.updated_at,
                    watch.signal_phase,
                    watch.signal_watched,
                ))
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(database_error)?;
        let expected_watches = serde_json::to_string(&watch_rows).map_err(database_error)?;
        let expected_owners =
            serde_json::to_string(&snapshot.directory_guard_rows).map_err(database_error)?;
        let source_directory = plan
            .source_directory
            .as_deref()
            .ok_or_else(|| StoreError::Task("repair_blocked".to_owned()))?;
        let (lower, upper) = super::directory_family_path_bounds(source_directory)?;

        let artwork_guard = if snapshot
            .dependency_rows
            .iter()
            .any(|row| row == "artwork_table_present")
        {
            "AND NOT EXISTS (SELECT 1 FROM cluster_artwork_repairs WHERE item_id IN (SELECT value FROM json_each($12)))"
        } else {
            ""
        };
        let guard_sql = format!(
            "UPDATE items SET id = id WHERE id = $1 AND library_id = $2 AND kind = 'show' \
             AND COALESCE((WITH requested(id) AS (SELECT value FROM json_each($3)), selected(id) AS ( \
                   SELECT id FROM requested UNION SELECT i.id FROM items i JOIN requested r ON i.parent_id=r.id \
                   UNION SELECT e.id FROM items e JOIN items s ON s.id=e.parent_id JOIN requested r ON s.parent_id=r.id) \
                   SELECT json_group_array(row_json) FROM (SELECT json_array({IDENTITY_REPAIR_ITEM_COLS}) AS row_json \
                   FROM items WHERE id IN (SELECT id FROM selected) ORDER BY id)), '[]') = $4 \
             AND COALESCE((WITH requested(id) AS (SELECT value FROM json_each($3)), selected(id) AS ( \
                   SELECT id FROM requested UNION SELECT i.id FROM items i JOIN requested r ON i.parent_id=r.id \
                   UNION SELECT e.id FROM items e JOIN items s ON s.id=e.parent_id JOIN requested r ON s.parent_id=r.id) \
                   SELECT json_group_array(row_json) FROM (SELECT json_array({IDENTITY_REPAIR_FILE_COLS}) AS row_json \
                   FROM files WHERE item_id IN (SELECT id FROM selected) ORDER BY id)), '[]') = $5 \
             AND COALESCE((WITH requested(id) AS (SELECT value FROM json_each($3)), selected(id) AS ( \
                   SELECT id FROM requested UNION SELECT i.id FROM items i JOIN requested r ON i.parent_id=r.id \
                   UNION SELECT e.id FROM items e JOIN items s ON s.id=e.parent_id JOIN requested r ON s.parent_id=r.id) \
                   SELECT json_group_array(row_json) FROM (SELECT json_array(user_id,item_id,position_ms,duration_ms,watched,updated_at,signal_phase,signal_watched) AS row_json \
                   FROM watch_state WHERE item_id IN (SELECT id FROM selected) ORDER BY item_id,user_id)), '[]') = $6 \
             AND COALESCE((SELECT json_group_array(row_json) FROM ( \
                   SELECT DISTINCT json_array(f.path,show.id) AS row_json FROM files f INDEXED BY sqlite_autoindex_files_1 \
                   JOIN items episode ON episode.id=f.item_id AND episode.kind='episode' \
                   JOIN items season ON season.id=episode.parent_id AND season.kind='season' \
                   JOIN items show ON show.id=season.parent_id AND show.kind='show' \
                  WHERE f.path >= $7 AND f.path < $8 AND show.library_id=$2 \
                    AND season.library_id=$2 AND episode.library_id=$2 \
                  ORDER BY row_json COLLATE BINARY)), '[]') = $9 \
             AND EXISTS (SELECT 1 FROM libraries WHERE id=$2 AND kind=$10 AND paths=$11) \
             AND NOT EXISTS (SELECT 1 FROM reading_state WHERE item_id IN (SELECT value FROM json_each($12))) \
             AND NOT EXISTS (SELECT 1 FROM scan_reconcile_items WHERE item_id IN (SELECT value FROM json_each($12))) \
             AND NOT EXISTS (SELECT 1 FROM media_classifications WHERE item_id IN (SELECT value FROM json_each($12)) \
                  AND (json_array_length(overrides,'$.include')>0 OR json_array_length(overrides,'$.exclude')>0)) \
             AND NOT EXISTS (SELECT 1 FROM library_channel_entries WHERE item_id IN (SELECT value FROM json_each($12)) OR show_id IN (SELECT value FROM json_each($12))) \
             AND NOT EXISTS (SELECT 1 FROM library_channels c WHERE EXISTS (SELECT 1 FROM json_each($12) ids WHERE \
                  EXISTS (SELECT 1 FROM json_each(c.recipe_json,'$.include_item_ids') WHERE value=ids.value) OR \
                  EXISTS (SELECT 1 FROM json_each(c.recipe_json,'$.exclude_item_ids') WHERE value=ids.value) OR \
                  EXISTS (SELECT 1 FROM json_each(c.recipe_json,'$.include_show_ids') WHERE value=ids.value) OR \
                  EXISTS (SELECT 1 FROM json_each(c.recipe_json,'$.exclude_show_ids') WHERE value=ids.value))) \
             AND NOT EXISTS (SELECT 1 FROM media_sessions s WHERE s.state IN ('starting','active') AND ( \
                  EXISTS (SELECT 1 FROM json_tree(s.recipe_json) j JOIN json_each($12) ids ON j.type='integer' AND j.value=ids.value WHERE j.key IN ('item_id','show_id')) OR \
                  EXISTS (SELECT 1 FROM json_tree(s.response_json) j JOIN json_each($12) ids ON j.type='integer' AND j.value=ids.value WHERE j.key IN ('item_id','show_id')))) \
             AND NOT EXISTS (SELECT 1 FROM library_channel_session_recipes r WHERE EXISTS (SELECT 1 FROM json_tree(r.recipe_json) j JOIN json_each($12) ids ON j.type='integer' AND j.value=ids.value WHERE j.key IN ('item_id','show_id'))) \
             AND NOT EXISTS (SELECT 1 FROM watched_outbox o WHERE EXISTS (SELECT 1 FROM json_tree(o.payload) j JOIN json_each($12) ids ON j.type='integer' AND j.value=ids.value WHERE j.key IN ('item_id','show_id'))) \
             AND NOT EXISTS (SELECT 1 FROM dvr_recordings WHERE item_id IN (SELECT value FROM json_each($12))) \
             {artwork_guard} \
             AND EXISTS (SELECT 1 FROM job_leases WHERE resource=$13 AND owner_node_id=$14 \
                  AND fence=$15 AND revision=$16 AND expires_at_ms=$17) \
             AND EXISTS (SELECT 1 FROM libraries WHERE id=$2 AND anime=$18) RETURNING id"
        );
        let mut statements = vec![(
            guard_sql,
            params!(
                survivor,
                plan.library_id,
                show_ids_json.as_str(),
                expected_items.as_str(),
                expected_files.as_str(),
                expected_watches.as_str(),
                lower,
                upper,
                expected_owners.as_str(),
                snapshot.library_kind.as_str(),
                snapshot.library_paths.as_str(),
                retired_json.as_str(),
                lease.resource.as_str(),
                lease.owner_node_id.as_str(),
                lease_i64("fence", lease.fence)?,
                lease_i64("revision", lease.revision)?,
                lease.expires_at_unix_ms,
                i64::from(snapshot.library_anime)
            ),
        )];

        for movement in &plan.item_moves {
            let mut statement_params = params!(
                movement.new_parent_id,
                movement.item_id,
                movement.expected_parent_id,
                plan.library_id,
                survivor,
                survivor,
                lease.resource.as_str(),
                lease.owner_node_id.as_str(),
                lease_i64("fence", lease.fence)?,
                lease_i64("revision", lease.revision)?,
                lease.expires_at_unix_ms
            );
            statement_params[4] = Param::StmtOutputNamed(1, "id".into());
            statements.push((
                "UPDATE items SET parent_id=$1 WHERE id=$2 AND parent_id=$3 AND library_id=$4 \
                 AND $5=$6 AND EXISTS (SELECT 1 FROM job_leases WHERE resource=$7 \
                 AND owner_node_id=$8 AND fence=$9 AND revision=$10 AND expires_at_ms=$11)"
                    .to_owned(),
                statement_params,
            ));
        }
        for movement in &plan.file_moves {
            let mut statement_params = params!(
                movement.new_item_id,
                movement.file_id,
                movement.expected_item_id,
                survivor,
                survivor,
                lease.resource.as_str(),
                lease.owner_node_id.as_str(),
                lease_i64("fence", lease.fence)?,
                lease_i64("revision", lease.revision)?,
                lease.expires_at_unix_ms
            );
            statement_params[3] = Param::StmtOutputNamed(1, "id".into());
            statements.push((
                "UPDATE files SET item_id=$1 WHERE id=$2 AND item_id=$3 AND $4=$5 \
                 AND EXISTS (SELECT 1 FROM job_leases WHERE resource=$6 AND owner_node_id=$7 \
                 AND fence=$8 AND revision=$9 AND expires_at_ms=$10)"
                    .to_owned(),
                statement_params,
            ));
        }
        for copy in &plan.watch_copies {
            let mut statement_params = params!(
                copy.user_id,
                copy.destination_item_id,
                copy.state.position_ms,
                copy.state.duration_ms,
                copy.state.watched,
                copy.state.updated_at,
                copy.source_item_id,
                survivor,
                survivor,
                lease.resource.as_str(),
                lease.owner_node_id.as_str(),
                lease_i64("fence", lease.fence)?,
                lease_i64("revision", lease.revision)?,
                lease.expires_at_unix_ms
            );
            statement_params[7] = Param::StmtOutputNamed(1, "id".into());
            statements.push((
                "INSERT INTO watch_state(user_id,item_id,position_ms,duration_ms,watched,updated_at,signal_phase,signal_watched) \
                 SELECT $1,$2,$3,$4,$5,$6,source.signal_phase,source.signal_watched \
                 FROM watch_state source WHERE source.user_id=$1 AND source.item_id=$7 AND NOT EXISTS (SELECT 1 FROM watch_state WHERE user_id=$1 AND item_id=$2) \
                 AND EXISTS (SELECT 1 FROM watch_state WHERE user_id=$1 AND item_id=$7 AND position_ms=$3 \
                   AND duration_ms IS $4 AND watched=$5 AND updated_at=$6) AND $8=$9 \
                 AND EXISTS (SELECT 1 FROM job_leases WHERE resource=$10 AND owner_node_id=$11 \
                   AND fence=$12 AND revision=$13 AND expires_at_ms=$14)"
                    .to_owned(),
                statement_params,
            ));
        }
        // This set-copy can affect zero, one or many user/list pairs. The
        // remaining mutations, guards and final acknowledgement are single-row.
        let annotation_copy_index = statements.len();
        {
            // A person's watchlist and favorites follow a retired duplicate show
            // onto its survivor (the later add time wins), before the retired
            // rows' cascade would drop them.
            let mut statement_params = params!(
                survivor,
                retired_json.as_str(),
                survivor,
                survivor,
                lease.resource.as_str(),
                lease.owner_node_id.as_str(),
                lease_i64("fence", lease.fence)?,
                lease_i64("revision", lease.revision)?,
                lease.expires_at_unix_ms
            );
            statement_params[2] = Param::StmtOutputNamed(1, "id".into());
            statements.push((
                "INSERT INTO library_annotations_lists(user_id,list,item_id,added_at_ms) \
                 SELECT user_id,list,$1,MAX(added_at_ms) FROM library_annotations_lists \
                 WHERE item_id IN (SELECT value FROM json_each($2)) AND item_id<>$1 AND $3=$4 \
                 AND EXISTS (SELECT 1 FROM job_leases WHERE resource=$5 AND owner_node_id=$6 \
                   AND fence=$7 AND revision=$8 AND expires_at_ms=$9) \
                 GROUP BY user_id,list \
                 ON CONFLICT(user_id,list,item_id) DO UPDATE SET added_at_ms=max(added_at_ms,excluded.added_at_ms)"
                    .to_owned(),
                statement_params,
            ));
        }
        // Tags and rejected suggestions follow the survivor the same way;
        // like the list copy, each may affect any number of rows.
        let curation_copy_index = statements.len();
        for sql in [
            "INSERT INTO library_curation_item_tags(tag_id,item_id,added_by,added_at_ms,source) \
             SELECT tag_id,$1,MIN(added_by),MIN(added_at_ms),MIN(source) FROM library_curation_item_tags \
             WHERE item_id IN (SELECT value FROM json_each($2)) AND item_id<>$1 AND $3=$4 \
             AND EXISTS (SELECT 1 FROM job_leases WHERE resource=$5 AND owner_node_id=$6 \
               AND fence=$7 AND revision=$8 AND expires_at_ms=$9) \
             GROUP BY tag_id ON CONFLICT(tag_id,item_id) DO NOTHING",
            "INSERT INTO library_curation_rejections(tag_id,item_id,rejected_by,rejected_at_ms) \
             SELECT tag_id,$1,MIN(rejected_by),MIN(rejected_at_ms) FROM library_curation_rejections \
             WHERE item_id IN (SELECT value FROM json_each($2)) AND item_id<>$1 AND $3=$4 \
             AND EXISTS (SELECT 1 FROM job_leases WHERE resource=$5 AND owner_node_id=$6 \
               AND fence=$7 AND revision=$8 AND expires_at_ms=$9) \
             GROUP BY tag_id ON CONFLICT(tag_id,item_id) DO NOTHING",
        ] {
            let mut statement_params = params!(
                survivor,
                retired_json.as_str(),
                survivor,
                survivor,
                lease.resource.as_str(),
                lease.owner_node_id.as_str(),
                lease_i64("fence", lease.fence)?,
                lease_i64("revision", lease.revision)?,
                lease.expires_at_unix_ms
            );
            statement_params[2] = Param::StmtOutputNamed(1, "id".into());
            statements.push((sql.to_owned(), statement_params));
        }
        for kind in ["episode", "season", "show"] {
            for item_id in &plan.retired_item_ids {
                if snapshot
                    .items
                    .iter()
                    .any(|item| item.id == *item_id && item.kind == kind)
                {
                    let mut statement_params = params!(
                        *item_id,
                        plan.library_id,
                        kind,
                        survivor,
                        survivor,
                        lease.resource.as_str(),
                        lease.owner_node_id.as_str(),
                        lease_i64("fence", lease.fence)?,
                        lease_i64("revision", lease.revision)?,
                        lease.expires_at_unix_ms
                    );
                    statement_params[3] = Param::StmtOutputNamed(1, "id".into());
                    // offload-exempt: identity repair retires one named duplicate
                    // after moving its files to the survivor; not a leaf prune.
                    statements.push((
                        "DELETE FROM items WHERE id=$1 AND library_id=$2 AND kind=$3 AND $4=$5 \
                         AND NOT EXISTS (SELECT 1 FROM files WHERE item_id=$1) \
                         AND NOT EXISTS (SELECT 1 FROM items WHERE parent_id=$1) \
                         AND EXISTS (SELECT 1 FROM job_leases WHERE resource=$6 AND owner_node_id=$7 \
                           AND fence=$8 AND revision=$9 AND expires_at_ms=$10)"
                            .to_owned(),
                        statement_params,
                    ));
                }
            }
        }
        let item_moves_json = serde_json::to_string(
            &plan
                .item_moves
                .iter()
                .map(|movement| (movement.item_id, movement.new_parent_id))
                .collect::<Vec<_>>(),
        )
        .map_err(database_error)?;
        let file_moves_json = serde_json::to_string(
            &plan
                .file_moves
                .iter()
                .map(|movement| (movement.file_id, movement.new_item_id))
                .collect::<Vec<_>>(),
        )
        .map_err(database_error)?;
        let watch_destinations_json = serde_json::to_string(
            &plan
                .watch_copies
                .iter()
                .map(|copy| (copy.user_id, copy.destination_item_id))
                .collect::<Vec<_>>(),
        )
        .map_err(database_error)?;
        let mut post_params = params!(
            survivor,
            plan.library_id,
            retired_json.as_str(),
            item_moves_json.as_str(),
            file_moves_json.as_str(),
            survivor,
            survivor,
            lease.resource.as_str(),
            lease.owner_node_id.as_str(),
            lease_i64("fence", lease.fence)?,
            lease_i64("revision", lease.revision)?,
            lease.expires_at_unix_ms,
            watch_destinations_json.as_str(),
            plan.expected_after_counts.seasons as i64,
            plan.expected_after_counts.episodes as i64,
            plan.expected_after_counts.files as i64,
            plan.expected_after_counts.watches as i64
        );
        post_params[5] = Param::StmtOutputNamed(1, "id".into());
        statements.push((
            "UPDATE items SET id=id WHERE id=$1 AND library_id=$2 AND kind='show' \
             AND NOT EXISTS (SELECT 1 FROM json_each($3) r JOIN items i ON i.id=r.value) \
             AND NOT EXISTS (SELECT 1 FROM json_each($4) m LEFT JOIN items i ON i.id=json_extract(m.value,'$[0]') \
                              WHERE i.parent_id IS NOT json_extract(m.value,'$[1]')) \
             AND NOT EXISTS (SELECT 1 FROM json_each($5) m LEFT JOIN files f ON f.id=json_extract(m.value,'$[0]') \
                              WHERE f.item_id IS NOT json_extract(m.value,'$[1]')) \
             AND $6=$7 AND EXISTS (SELECT 1 FROM job_leases WHERE resource=$8 AND owner_node_id=$9 \
                 AND fence=$10 AND revision=$11 AND expires_at_ms=$12) \
             AND NOT EXISTS (SELECT 1 FROM json_each($13) c LEFT JOIN watch_state w \
                  ON w.user_id=json_extract(c.value,'$[0]') AND w.item_id=json_extract(c.value,'$[1]') \
                  WHERE w.user_id IS NULL) \
             AND NOT EXISTS (SELECT 1 FROM items s WHERE s.parent_id=$1 AND s.kind='season' \
                  GROUP BY s.season_number HAVING s.season_number IS NULL OR COUNT(*)>1) \
             AND NOT EXISTS (SELECT 1 FROM items e JOIN items s ON s.id=e.parent_id \
                  WHERE s.parent_id=$1 AND s.kind='season' AND e.kind='episode' \
                  GROUP BY e.parent_id,e.episode_number HAVING e.episode_number IS NULL OR COUNT(*)>1) \
             AND (SELECT COUNT(*) FROM items WHERE parent_id=$1 AND kind='season')=$14 \
             AND (SELECT COUNT(*) FROM items e JOIN items s ON s.id=e.parent_id \
                  WHERE s.parent_id=$1 AND s.kind='season' AND e.kind='episode')=$15 \
             AND (SELECT COUNT(*) FROM files f JOIN items e ON e.id=f.item_id JOIN items s ON s.id=e.parent_id WHERE s.parent_id=$1)=$16 \
             AND (SELECT COUNT(*) FROM watch_state w JOIN items e ON e.id=w.item_id JOIN items s ON s.id=e.parent_id WHERE s.parent_id=$1)=$17 \
             AND NOT EXISTS (SELECT 1 FROM library_channels c WHERE EXISTS (SELECT 1 FROM json_each($3) ids WHERE \
                  EXISTS (SELECT 1 FROM json_each(c.recipe_json,'$.include_item_ids') WHERE value=ids.value) OR \
                  EXISTS (SELECT 1 FROM json_each(c.recipe_json,'$.exclude_item_ids') WHERE value=ids.value) OR \
                  EXISTS (SELECT 1 FROM json_each(c.recipe_json,'$.include_show_ids') WHERE value=ids.value) OR \
                  EXISTS (SELECT 1 FROM json_each(c.recipe_json,'$.exclude_show_ids') WHERE value=ids.value))) \
             AND NOT EXISTS (SELECT 1 FROM library_channel_session_recipes r WHERE EXISTS (SELECT 1 FROM json_tree(r.recipe_json) j JOIN json_each($3) ids ON j.type='integer' AND j.value=ids.value WHERE j.key IN ('item_id','show_id'))) \
             AND NOT EXISTS (SELECT 1 FROM watched_outbox o WHERE EXISTS (SELECT 1 FROM json_tree(o.payload) j JOIN json_each($3) ids ON j.type='integer' AND j.value=ids.value WHERE j.key IN ('item_id','show_id'))) \
             RETURNING id"
                .to_owned(),
            post_params,
        ));
        // The postcondition was just pushed at zero-based mutation index
        // `len - 1`; renewal is later prepended at index 0, so its transaction
        // index is the mutation vector's current length.
        let post_transaction_index = statements.len();
        let mut ack_params = params!(
            survivor,
            survivor,
            lease.resource.as_str(),
            lease.owner_node_id.as_str(),
            lease_i64("fence", lease.fence)?,
            lease_i64("revision", lease.revision)?,
            lease.expires_at_unix_ms
        );
        ack_params[0] = Param::StmtOutputNamed(post_transaction_index, "id".into());
        statements.push((
            "UPDATE items SET id=id WHERE id=$1 AND id=$2 AND EXISTS (SELECT 1 FROM job_leases \
             WHERE resource=$3 AND owner_node_id=$4 AND fence=$5 AND revision=$6 AND expires_at_ms=$7)"
                .to_owned(),
            ack_params,
        ));

        let mutation_count = statements.len();
        let result = self
            .atomic_publication(
                "apply_identity_repair_fenced",
                lease,
                replacement,
                statements,
            )
            .await;
        match result {
            Ok(counts)
                if counts.len() == mutation_count
                    && counts.iter().enumerate().all(|(index, count)| {
                        index == annotation_copy_index
                            || index == curation_copy_index
                            || index == curation_copy_index + 1
                            || *count == 1
                    }) =>
            {
                Ok(IdentityRepairOutcome::Applied)
            }
            Ok(_)
                if self
                    .identity_repair_mapping_applied("apply_identity_repair_fenced", plan)
                    .await? =>
            {
                Ok(IdentityRepairOutcome::AlreadyApplied)
            }
            Ok(_) => Ok(IdentityRepairOutcome::Stale),
            Err(_error)
                if self
                    .identity_repair_mapping_applied("apply_identity_repair_fenced", plan)
                    .await? =>
            {
                Ok(IdentityRepairOutcome::AlreadyApplied)
            }
            Err(error) if error.to_string().contains("StmtIndex(1)") => {
                Ok(IdentityRepairOutcome::Stale)
            }
            Err(error) => Err(error),
        }
    }

    async fn put_setting_fenced(
        &self,
        key: &str,
        value: &str,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<(), StoreError> {
        let now = self.now()?;
        self.atomic_publication(
            "put_setting_fenced",
            lease,
            replacement,
            vec![(
                "INSERT INTO settings (key, value, updated_at)
                 SELECT $1, $2, $3 WHERE EXISTS (
                   SELECT 1 FROM job_leases WHERE resource = $4 AND owner_node_id = $5
                     AND fence = $6 AND revision = $7 AND expires_at_ms = $8)
                 ON CONFLICT(key) DO UPDATE SET
                   value = excluded.value, updated_at = excluded.updated_at"
                    .to_owned(),
                params!(
                    key,
                    value,
                    now,
                    lease.resource.as_str(),
                    lease.owner_node_id.as_str(),
                    lease_i64("fence", lease.fence)?,
                    lease_i64("revision", lease.revision)?,
                    lease.expires_at_unix_ms
                ),
            )],
        )
        .await?;
        Ok(())
    }

    async fn put_setting_if_absent_fenced(
        &self,
        key: &str,
        value: &str,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError> {
        let now = self.now()?;
        let results = self
            .atomic_publication(
                "put_setting_if_absent_fenced",
                lease,
                replacement,
                vec![(
                    "INSERT INTO settings (key, value, updated_at)
                 SELECT $1, $2, $3 WHERE EXISTS (
                   SELECT 1 FROM job_leases WHERE resource = $4 AND owner_node_id = $5
                     AND fence = $6 AND revision = $7 AND expires_at_ms = $8)
                 ON CONFLICT(key) DO NOTHING"
                        .to_owned(),
                    params!(
                        key,
                        value,
                        now,
                        lease.resource.as_str(),
                        lease.owner_node_id.as_str(),
                        lease_i64("fence", lease.fence)?,
                        lease_i64("revision", lease.revision)?,
                        lease.expires_at_unix_ms
                    ),
                )],
            )
            .await?;
        Ok(results.first().copied() == Some(1))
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
        let now = self.now()?;
        let results = self
            .atomic_publication(
                "put_setting_if_absent_if_artwork_repair_current_fenced",
                lease,
                replacement,
                vec![(
                    "INSERT INTO settings (key, value, updated_at)
                 SELECT $1, $2, $3 WHERE $4 = $5 AND EXISTS (
                   SELECT 1 FROM cluster_artwork_repairs
                   WHERE item_id = $5 AND owner_node_id = $6 AND leader_term = $7
                     AND generation = $8) AND EXISTS (
                   SELECT 1 FROM job_leases WHERE resource = $9 AND owner_node_id = $10
                     AND fence = $11 AND revision = $12 AND expires_at_ms = $13)
                 ON CONFLICT(key) DO NOTHING"
                        .to_owned(),
                    params!(
                        key,
                        value,
                        now,
                        expected_item_id,
                        repair_fence.item_id,
                        repair_fence.owner_node_id.as_str(),
                        repair_fence.leader_term,
                        repair_fence.generation,
                        lease.resource.as_str(),
                        lease.owner_node_id.as_str(),
                        lease_i64("fence", lease.fence)?,
                        lease_i64("revision", lease.revision)?,
                        lease.expires_at_unix_ms
                    ),
                )],
            )
            .await?;
        Ok(results.first().copied() == Some(1))
    }

    async fn mark_library_scanned_fenced(
        &self,
        id: i64,
        refreshed: bool,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<(), StoreError> {
        let now = self.now()?;
        self.atomic_publication(
            "mark_library_scanned_fenced",
            lease,
            replacement,
            vec![(
                "UPDATE libraries SET last_scan_at = $1,
                   last_refresh_at = CASE WHEN $2 THEN $1 ELSE last_refresh_at END
                 WHERE id = $3 AND EXISTS (
                   SELECT 1 FROM job_leases WHERE resource = $4 AND owner_node_id = $5
                     AND fence = $6 AND revision = $7 AND expires_at_ms = $8)"
                    .to_owned(),
                params!(
                    now,
                    refreshed,
                    id,
                    lease.resource.as_str(),
                    lease.owner_node_id.as_str(),
                    lease_i64("fence", lease.fence)?,
                    lease_i64("revision", lease.revision)?,
                    lease.expires_at_unix_ms
                ),
            )],
        )
        .await?;
        Ok(())
    }

    async fn insert_item_fenced(
        &self,
        item: &NewItem,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<i64, StoreError> {
        let sort_title = if item.kind == ItemKind::Folder {
            item.title.to_lowercase()
        } else {
            sort_title_for(&item.title)
        };
        let now = self.now()?;
        // authority: current allocator installation selects the identity-fenced write path.
        let allocated = self.client().query_consistent_map::<ItemIdentityValue,_>("insert_item_fenced", "SELECT count(*) AS value FROM sqlite_master WHERE type='table' AND name='item_identity_watermark'",params!()).await.map_err(database_error)?.first().is_some_and(|r|r.value==1);
        #[cfg(feature = "hiqlite-contract-tests")]
        let seam = self.insertion_seam.installed();
        for attempt in 0..4 {
            let id = if allocated {
                // authority: select the next candidate against the committed monotonic watermark.
                self.client().query_consistent_map::<ItemIdentityValue,_>("insert_item_fenced", "SELECT high_water+1 AS value FROM item_identity_watermark WHERE singleton=1 AND importing=0 AND high_water<9223372036854775807",params!()).await.map_err(database_error)?.first().map(|r|r.value).ok_or_else(||StoreError::Database("item identity allocation unavailable".into()))?
            } else {
                publication_row_id()
            };
            #[cfg(feature = "hiqlite-contract-tests")]
            let observed = conformance::InsertionAttempt {
                attempt,
                candidate_id: id,
                predecessor: lease.clone(),
                successor: replacement.clone(),
            };
            #[cfg(feature = "hiqlite-contract-tests")]
            if let Some(seam) = &seam {
                seam.before_submission(&observed).await;
            }
            #[cfg(not(feature = "hiqlite-contract-tests"))]
            let _ = attempt;
            let submission = self
                .atomic_publication(
                    "insert_item_fenced",
                    lease,
                    replacement,
                    vec![(
                        "INSERT INTO items
                   (id, library_id, kind, parent_id, title, sort_title, year,
                    season_number, episode_number, added_at, updated_at)
                 SELECT $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $10
                 WHERE EXISTS (
                   SELECT 1 FROM job_leases WHERE resource = $11 AND owner_node_id = $12
                     AND fence = $13 AND revision = $14 AND expires_at_ms = $15)"
                            .to_owned(),
                        params!(
                            id,
                            item.library_id,
                            item.kind.as_str(),
                            item.parent_id,
                            item.title.as_str(),
                            sort_title.as_str(),
                            item.year,
                            item.season_number,
                            item.episode_number,
                            now,
                            lease.resource.as_str(),
                            lease.owner_node_id.as_str(),
                            lease_i64("fence", lease.fence)?,
                            lease_i64("revision", lease.revision)?,
                            lease.expires_at_unix_ms
                        ),
                    )],
                )
                .await;
            // A lost reply is a transport outcome after a real result. The
            // seam may only deliver or lose a genuine `Ok`; losing it yields
            // the replicated timeout error, which the identity-conflict retry
            // branch below never matches.
            #[cfg(feature = "hiqlite-contract-tests")]
            let submission = match (submission, &seam) {
                (Ok(results), Some(seam)) => seam.acknowledgement(&observed).apply(results),
                (submission, _) => submission,
            };
            let results = match submission {
                Ok(results) => results,
                Err(error)
                    if allocated
                        && (error.to_string().contains("item_identity_reuse")
                            || error
                                .to_string()
                                .contains("UNIQUE constraint failed: items.id")) =>
                {
                    continue
                }
                Err(error) => return Err(error),
            };
            return if results.first().copied() == Some(1) {
                Ok(id)
            } else {
                Err(StoreError::Database(
                    "atomic fenced item insert changed no row".to_owned(),
                ))
            };
        }
        Err(StoreError::Database(
            "item identity allocation contention".into(),
        ))
    }

    async fn apply_metadata_fenced(
        &self,
        item_id: i64,
        patch: &MetadataPatch,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<(), StoreError> {
        let sort_title = patch.title.as_deref().map(sort_title_for);
        let tags = patch
            .tags
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(database_error)?;
        let genres = patch
            .genres
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(database_error)?;
        let artwork_error = match &patch.artwork {
            Some(ArtworkAttempt::Failed(reason)) => Some(reason.as_str()),
            _ => None,
        };
        let now = self.now()?;
        self.atomic_publication(
            "apply_metadata_fenced",
            lease,
            replacement,
            vec![(
                "UPDATE items SET
                   title = COALESCE($1, title), sort_title = COALESCE($2, sort_title),
                   year = COALESCE($3, year), overview = COALESCE($4, overview),
                   tmdb_id = COALESCE($5, tmdb_id), imdb_id = COALESCE($6, imdb_id),
                   air_date = COALESCE($7, air_date), runtime_ms = COALESCE($8, runtime_ms),
                   poster_path = COALESCE($9, poster_path),
                   backdrop_path = COALESCE($10, backdrop_path),
                   recorded_at = COALESCE($11, recorded_at), tags = COALESCE($12, tags),
                   genres = COALESCE($13, genres),
                   artwork_error = CASE WHEN $14 = 1 THEN $15 ELSE artwork_error END,
                   metadata_at = CASE WHEN $16 = 1 THEN $17 ELSE metadata_at END,
                   artwork_attempted_at = CASE WHEN $14 = 1 THEN $17 ELSE artwork_attempted_at END,
                   updated_at = $17
                 WHERE id = $18 AND EXISTS (
                   SELECT 1 FROM job_leases WHERE resource = $19 AND owner_node_id = $20
                     AND fence = $21 AND revision = $22 AND expires_at_ms = $23)"
                    .to_owned(),
                params!(
                    patch.title.as_deref(),
                    sort_title,
                    patch.year,
                    patch.overview.as_deref(),
                    patch.tmdb_id,
                    patch.imdb_id.as_deref(),
                    patch.air_date.as_deref(),
                    patch.runtime_ms,
                    patch.poster_path.as_deref(),
                    patch.backdrop_path.as_deref(),
                    patch.recorded_at.as_deref(),
                    tags,
                    genres,
                    patch.artwork.is_some(),
                    artwork_error,
                    patch.enriched,
                    now,
                    item_id,
                    lease.resource.as_str(),
                    lease.owner_node_id.as_str(),
                    lease_i64("fence", lease.fence)?,
                    lease_i64("revision", lease.revision)?,
                    lease.expires_at_unix_ms
                ),
            )],
        )
        .await?;
        Ok(())
    }

    async fn replace_tmdb_match_fenced(
        &self,
        change: &crate::store::TmdbMatchChange,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError> {
        use crate::store::tmdb_match::{MATCHED_RATING_ROWS, REPLACE_MATCH, REPLACE_MATCH_UPDATE};

        let mut statements = Vec::new();
        for sql in [
            format!(
                "{REPLACE_MATCH} AND EXISTS (SELECT 1 FROM job_leases
                WHERE resource = $5 AND owner_node_id = $6 AND fence = $7
                  AND revision = $8 AND expires_at_ms = $9))
                DELETE FROM library_annotations_ratings {MATCHED_RATING_ROWS}"
            ),
            format!(
                "{REPLACE_MATCH} AND EXISTS (SELECT 1 FROM job_leases
                WHERE resource = $5 AND owner_node_id = $6 AND fence = $7
                  AND revision = $8 AND expires_at_ms = $9))
                DELETE FROM library_annotations_rating_fetches {MATCHED_RATING_ROWS}"
            ),
        ] {
            statements.push((
                sql,
                params![
                    change.item_id,
                    change.library_id,
                    change.kind.as_str(),
                    change.expected_tmdb_id,
                    lease.resource.as_str(),
                    lease.owner_node_id.as_str(),
                    lease_i64("fence", lease.fence)?,
                    lease_i64("revision", lease.revision)?,
                    lease.expires_at_unix_ms,
                ],
            ));
        }
        // Append the UPDATE fence after the shared bindings so Hiqlite sees
        // every parameter for the first time in binding order.
        let selection = &change.selection;
        let genres = serde_json::to_string(&selection.genres).map_err(database_error)?;
        statements.push((
            format!(
                "{REPLACE_MATCH}{REPLACE_MATCH_UPDATE}
                AND EXISTS (SELECT 1 FROM job_leases
                WHERE resource = $15 AND owner_node_id = $16 AND fence = $17
                  AND revision = $18 AND expires_at_ms = $19)"
            ),
            params![
                change.item_id,
                change.library_id,
                change.kind.as_str(),
                change.expected_tmdb_id,
                selection.title.as_str(),
                sort_title_for(&selection.title),
                selection.tmdb_id,
                selection.year,
                selection.overview.as_deref(),
                selection.imdb_id.as_deref(),
                selection.air_date.as_deref(),
                selection.runtime_ms,
                genres,
                self.now()?,
                lease.resource.as_str(),
                lease.owner_node_id.as_str(),
                lease_i64("fence", lease.fence)?,
                lease_i64("revision", lease.revision)?,
                lease.expires_at_unix_ms,
            ],
        ));
        let updated = self
            .atomic_publication("replace_tmdb_match_fenced", lease, replacement, statements)
            .await?;
        Ok(updated.last().copied().unwrap_or_default() > 0)
    }

    async fn apply_series_tmdb_hint_fenced(
        &self,
        library_id: i64,
        show_id: i64,
        tmdb_id: i64,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<SeriesHintOutcome, StoreError> {
        if tmdb_id <= 0 {
            return Err(StoreError::Task(
                "series TMDB hint must be a positive integer".to_owned(),
            ));
        }
        let now = self.now()?;
        let results = self
            .atomic_publication(
                "apply_series_tmdb_hint_fenced",
                lease,
                replacement,
                vec![(
                    "UPDATE items SET tmdb_id = $1, updated_at = $2
                     WHERE id = $3 AND library_id = $4 AND kind = 'show'
                       AND tmdb_id IS NULL AND EXISTS (
                         SELECT 1 FROM job_leases
                         WHERE resource = $5 AND owner_node_id = $6
                           AND fence = $7 AND revision = $8 AND expires_at_ms = $9)"
                        .to_owned(),
                    params!(
                        tmdb_id,
                        now,
                        show_id,
                        library_id,
                        lease.resource.as_str(),
                        lease.owner_node_id.as_str(),
                        lease_i64("fence", lease.fence)?,
                        lease_i64("revision", lease.revision)?,
                        lease.expires_at_unix_ms
                    ),
                )],
            )
            .await?;
        if results.first().copied() == Some(1) {
            return Ok(SeriesHintOutcome::Applied);
        }
        self.current_series_hint_outcome(
            "apply_series_tmdb_hint_fenced",
            library_id,
            show_id,
            tmdb_id,
        )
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
        let sort_title = patch.title.as_deref().map(sort_title_for);
        let tags = patch
            .tags
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(database_error)?;
        let genres = patch
            .genres
            .as_ref()
            .map(serde_json::to_string)
            .transpose()
            .map_err(database_error)?;
        let artwork_error = match &patch.artwork {
            Some(ArtworkAttempt::Failed(reason)) => Some(reason.as_str()),
            _ => None,
        };
        let now = self.now()?;
        let results = self
            .atomic_publication(
                "apply_metadata_if_artwork_repair_current_fenced",
                lease,
                replacement,
                vec![(
                    "UPDATE items SET
                   title = COALESCE($1, title), sort_title = COALESCE($2, sort_title),
                   year = COALESCE($3, year), overview = COALESCE($4, overview),
                   tmdb_id = COALESCE($5, tmdb_id), imdb_id = COALESCE($6, imdb_id),
                   air_date = COALESCE($7, air_date), runtime_ms = COALESCE($8, runtime_ms),
                   poster_path = COALESCE($9, poster_path),
                   backdrop_path = COALESCE($10, backdrop_path),
                   recorded_at = COALESCE($11, recorded_at), tags = COALESCE($12, tags),
                   genres = COALESCE($13, genres),
                   artwork_error = CASE WHEN $14 = 1 THEN $15 ELSE artwork_error END,
                   metadata_at = CASE WHEN $16 = 1 THEN $17 ELSE metadata_at END,
                   artwork_attempted_at = CASE WHEN $14 = 1 THEN $17 ELSE artwork_attempted_at END,
                   updated_at = $17
                 WHERE id = $18 AND $19 = $18 AND EXISTS (
                   SELECT 1 FROM cluster_artwork_repairs
                   WHERE item_id = $19 AND owner_node_id = $20 AND leader_term = $21
                     AND generation = $22) AND EXISTS (
                   SELECT 1 FROM job_leases WHERE resource = $23 AND owner_node_id = $24
                     AND fence = $25 AND revision = $26 AND expires_at_ms = $27)"
                        .to_owned(),
                    params!(
                        patch.title.as_deref(),
                        sort_title,
                        patch.year,
                        patch.overview.as_deref(),
                        patch.tmdb_id,
                        patch.imdb_id.as_deref(),
                        patch.air_date.as_deref(),
                        patch.runtime_ms,
                        patch.poster_path.as_deref(),
                        patch.backdrop_path.as_deref(),
                        patch.recorded_at.as_deref(),
                        tags,
                        genres,
                        patch.artwork.is_some(),
                        artwork_error,
                        patch.enriched,
                        now,
                        item_id,
                        repair_fence.item_id,
                        repair_fence.owner_node_id.as_str(),
                        repair_fence.leader_term,
                        repair_fence.generation,
                        lease.resource.as_str(),
                        lease.owner_node_id.as_str(),
                        lease_i64("fence", lease.fence)?,
                        lease_i64("revision", lease.revision)?,
                        lease.expires_at_unix_ms
                    ),
                )],
            )
            .await?;
        Ok(results.first().copied() == Some(1))
    }

    async fn apply_book_metadata_fenced(
        &self,
        item_id: i64,
        patch: &BookMetadataPatch,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<(), StoreError> {
        let sort_title = patch.title.as_deref().map(sort_title_for);
        let source = patch.source.as_str();
        let now = self.now()?;
        self.atomic_publication(
            "apply_book_metadata_fenced",
            lease,
            replacement,
            vec![(
                "UPDATE items SET
                   title = CASE WHEN ($1 = 'curator' OR book_metadata_source IS NULL
                                            OR book_metadata_source = 'epub')
                                  THEN COALESCE($2, title) ELSE title END,
                   sort_title = CASE WHEN ($1 = 'curator' OR book_metadata_source IS NULL
                                                 OR book_metadata_source = 'epub')
                                       THEN COALESCE($3, sort_title) ELSE sort_title END,
                   author = CASE WHEN ($1 = 'curator' OR book_metadata_source IS NULL
                                             OR book_metadata_source = 'epub')
                                  THEN COALESCE($4, author) ELSE author END,
                   book_work_id = CASE WHEN ($1 = 'curator' OR book_metadata_source IS NULL
                                                   OR book_metadata_source = 'epub')
                                      THEN COALESCE($5, book_work_id) ELSE book_work_id END,
                   book_edition_id = CASE WHEN ($1 = 'curator' OR book_metadata_source IS NULL
                                                      OR book_metadata_source = 'epub')
                                         THEN COALESCE($6, book_edition_id)
                                         ELSE book_edition_id END,
                   poster_path = CASE WHEN ($1 = 'curator' OR book_metadata_source IS NULL
                                                  OR book_metadata_source = 'epub')
                                      THEN COALESCE($7, poster_path) ELSE poster_path END,
                   book_metadata_source = CASE
                     WHEN ($1 = 'curator' OR book_metadata_source IS NULL
                                           OR book_metadata_source = 'epub') THEN $1
                     ELSE book_metadata_source END,
                   updated_at = CASE
                     WHEN ($1 = 'curator' OR book_metadata_source IS NULL
                                           OR book_metadata_source = 'epub') THEN $8
                     ELSE updated_at END
                 WHERE id = $9 AND kind IN ('book','audiobook') AND EXISTS (
                   SELECT 1 FROM job_leases WHERE resource = $10 AND owner_node_id = $11
                     AND fence = $12 AND revision = $13 AND expires_at_ms = $14)"
                    .to_owned(),
                params!(
                    source,
                    patch.title.as_deref(),
                    sort_title,
                    patch.author.as_deref(),
                    patch.work_id.as_deref(),
                    patch.edition_id.as_deref(),
                    patch.poster_path.as_deref(),
                    now,
                    item_id,
                    lease.resource.as_str(),
                    lease.owner_node_id.as_str(),
                    lease_i64("fence", lease.fence)?,
                    lease_i64("revision", lease.revision)?,
                    lease.expires_at_unix_ms
                ),
            )],
        )
        .await?;
        Ok(())
    }

    async fn apply_book_metadata_if_current_fenced(
        &self,
        expected: &Item,
        patch: &BookMetadataPatch,
        repair_fence: Option<&ArtworkRepairFence>,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError> {
        let sort_title = patch.title.as_deref().map(sort_title_for);
        let source = patch.source.as_str();
        let now = self.now()?;
        let (origin_key, origin_value) = patch
            .required_origin
            .as_ref()
            .map_or((None, None), |(key, value)| {
                (Some(key.as_str()), Some(value.as_str()))
            });
        let statement = if let Some(repair_fence) = repair_fence {
            (
                "UPDATE items SET
                   title = COALESCE($1, title), sort_title = COALESCE($2, sort_title),
                   author = COALESCE($3, author), book_work_id = COALESCE($4, book_work_id),
                   book_edition_id = COALESCE($5, book_edition_id),
                   poster_path = COALESCE($6, poster_path), book_metadata_source = $7,
                   updated_at = $8
                 WHERE id = $9 AND kind IN ('book', 'audiobook')
                   AND title = $10 AND author IS $11 AND book_work_id IS $12
                   AND book_metadata_source IS $13 AND book_edition_id IS $14
                   AND poster_path IS $15 AND ($16 IS NULL OR EXISTS (
                     SELECT 1 FROM settings WHERE key = $16 AND value = $17))
                   AND $18 = $9 AND EXISTS (
                     SELECT 1 FROM cluster_artwork_repairs
                     WHERE item_id = $18 AND owner_node_id = $19 AND leader_term = $20
                       AND generation = $21) AND EXISTS (
                     SELECT 1 FROM job_leases WHERE resource = $22 AND owner_node_id = $23
                       AND fence = $24 AND revision = $25 AND expires_at_ms = $26)"
                    .to_owned(),
                params!(
                    patch.title.as_deref(),
                    sort_title,
                    patch.author.as_deref(),
                    patch.work_id.as_deref(),
                    patch.edition_id.as_deref(),
                    patch.poster_path.as_deref(),
                    source,
                    now,
                    expected.id,
                    expected.title.as_str(),
                    expected.author.as_deref(),
                    expected.book_work_id.as_deref(),
                    expected.book_metadata_source.as_deref(),
                    expected.book_edition_id.as_deref(),
                    expected.poster_path.as_deref(),
                    origin_key,
                    origin_value,
                    repair_fence.item_id,
                    repair_fence.owner_node_id.as_str(),
                    repair_fence.leader_term,
                    repair_fence.generation,
                    lease.resource.as_str(),
                    lease.owner_node_id.as_str(),
                    lease_i64("fence", lease.fence)?,
                    lease_i64("revision", lease.revision)?,
                    lease.expires_at_unix_ms
                ),
            )
        } else {
            (
                "UPDATE items SET
                   title = COALESCE($1, title), sort_title = COALESCE($2, sort_title),
                   author = COALESCE($3, author), book_work_id = COALESCE($4, book_work_id),
                   book_edition_id = COALESCE($5, book_edition_id),
                   poster_path = COALESCE($6, poster_path), book_metadata_source = $7,
                   updated_at = $8
                 WHERE id = $9 AND kind IN ('book', 'audiobook')
                   AND title = $10 AND author IS $11 AND book_work_id IS $12
                   AND book_metadata_source IS $13 AND book_edition_id IS $14
                   AND poster_path IS $15 AND ($16 IS NULL OR EXISTS (
                     SELECT 1 FROM settings WHERE key = $16 AND value = $17))
                   AND EXISTS (
                     SELECT 1 FROM job_leases WHERE resource = $18 AND owner_node_id = $19
                       AND fence = $20 AND revision = $21 AND expires_at_ms = $22)"
                    .to_owned(),
                params!(
                    patch.title.as_deref(),
                    sort_title,
                    patch.author.as_deref(),
                    patch.work_id.as_deref(),
                    patch.edition_id.as_deref(),
                    patch.poster_path.as_deref(),
                    source,
                    now,
                    expected.id,
                    expected.title.as_str(),
                    expected.author.as_deref(),
                    expected.book_work_id.as_deref(),
                    expected.book_metadata_source.as_deref(),
                    expected.book_edition_id.as_deref(),
                    expected.poster_path.as_deref(),
                    origin_key,
                    origin_value,
                    lease.resource.as_str(),
                    lease.owner_node_id.as_str(),
                    lease_i64("fence", lease.fence)?,
                    lease_i64("revision", lease.revision)?,
                    lease.expires_at_unix_ms
                ),
            )
        };
        let results = self
            .atomic_publication(
                "apply_book_metadata_if_current_fenced",
                lease,
                replacement,
                vec![statement],
            )
            .await?;
        Ok(results.first().copied() == Some(1))
    }

    async fn set_nfo_seeded_fenced(
        &self,
        item_id: i64,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<(), StoreError> {
        let now = self.now()?;
        self.atomic_publication(
            "set_nfo_seeded_fenced",
            lease,
            replacement,
            vec![(
                "UPDATE items SET nfo_seeded_at = $1 WHERE id = $2 AND EXISTS (
                   SELECT 1 FROM job_leases WHERE resource = $3 AND owner_node_id = $4
                     AND fence = $5 AND revision = $6 AND expires_at_ms = $7)"
                    .to_owned(),
                params!(
                    now,
                    item_id,
                    lease.resource.as_str(),
                    lease.owner_node_id.as_str(),
                    lease_i64("fence", lease.fence)?,
                    lease_i64("revision", lease.revision)?,
                    lease.expires_at_unix_ms
                ),
            )],
        )
        .await?;
        Ok(())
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
        let audio = serde_json::to_string(&probe.audio_streams).map_err(database_error)?;
        let subtitles = serde_json::to_string(&probe.subtitle_streams).map_err(database_error)?;
        let now = self.now()?;
        self.atomic_publication(
            "upsert_file_fenced",
            lease,
            replacement,
            vec![(
                "INSERT INTO files
                   (item_id, path, size, mtime, duration_ms, container, video_codec,
                    video_profile, width, height, bit_depth, hdr, bitrate,
                    audio_streams, subtitle_streams, probe_json, hdr_format, scanned_at,
                    dv_profile, dv_level, dv_bl_compat_id, dv_el_present, dv_rpu_present,
                    video_codec_tag, field_order, max_cll, max_fall,
                    mastering_max_luminance, luminance_source)
                   SELECT $1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13,
                        $14, $15, $16, $17, $18, $19, $20, $21, $22, $23, $24,
                        $25, $26, $27, $28, $29 WHERE EXISTS (
                   SELECT 1 FROM job_leases WHERE resource = $30 AND owner_node_id = $31
                     AND fence = $32 AND revision = $33 AND expires_at_ms = $34)
                 ON CONFLICT(path) DO UPDATE SET
                   item_id = excluded.item_id, size = excluded.size, mtime = excluded.mtime,
                   duration_ms = excluded.duration_ms, container = excluded.container,
                   video_codec = excluded.video_codec, video_profile = excluded.video_profile,
                   width = excluded.width, height = excluded.height,
                   bit_depth = excluded.bit_depth, hdr = excluded.hdr,
                   bitrate = excluded.bitrate, audio_streams = excluded.audio_streams,
                   subtitle_streams = excluded.subtitle_streams,
                   probe_json = excluded.probe_json, hdr_format = excluded.hdr_format,
                   dv_profile = excluded.dv_profile, dv_level = excluded.dv_level,
                   dv_bl_compat_id = excluded.dv_bl_compat_id,
                   dv_el_present = excluded.dv_el_present,
                   dv_rpu_present = excluded.dv_rpu_present,
                   video_codec_tag = excluded.video_codec_tag,
                   field_order = excluded.field_order,
                   max_cll = excluded.max_cll, max_fall = excluded.max_fall,
                   mastering_max_luminance = excluded.mastering_max_luminance,
                   luminance_source = excluded.luminance_source,
                   scanned_at = excluded.scanned_at"
                    .to_owned(),
                params!(
                    item_id,
                    path,
                    size,
                    mtime,
                    probe.duration_ms,
                    probe.container.as_deref(),
                    probe.video_codec.as_deref(),
                    probe.video_profile.as_deref(),
                    probe.width,
                    probe.height,
                    probe.bit_depth,
                    probe.hdr.as_deref(),
                    probe.bitrate,
                    audio,
                    subtitles,
                    probe.raw_json.as_deref(),
                    probe.hdr_format.as_deref(),
                    now,
                    probe.dolby_vision.profile,
                    probe.dolby_vision.level,
                    probe.dolby_vision.bl_compat_id,
                    probe.dolby_vision.el_present.map(i64::from),
                    probe.dolby_vision.rpu_present.map(i64::from),
                    probe.video_codec_tag.as_deref(),
                    probe.stored_field_order(),
                    probe.max_cll,
                    probe.max_fall,
                    probe.mastering_max_luminance,
                    probe.luminance_source.as_deref(),
                    lease.resource.as_str(),
                    lease.owner_node_id.as_str(),
                    lease_i64("fence", lease.fence)?,
                    lease_i64("revision", lease.revision)?,
                    lease.expires_at_unix_ms
                ),
            )],
        )
        .await?;
        self.client()
            .query_consistent_map::<IdRow, _>(
                "upsert_file_fenced",
                "SELECT id FROM files WHERE path = $1",
                params!(path),
            )
            .await?
            .into_iter()
            .next()
            .map(|row| row.id)
            .ok_or_else(|| {
                StoreError::Database("atomic fenced file upsert changed no row".to_owned())
            })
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
        let results = self
            .atomic_publication(
                "ensure_library_root_fingerprint_fenced",
                lease,
                replacement,
                vec![
                    (
                        format!(
                            "INSERT INTO library_roots (library_id, fingerprint)
                 SELECT $1, $2 WHERE $3 AND {} AND EXISTS (
                   SELECT 1 FROM job_leases WHERE resource = $5 AND owner_node_id = $6
                     AND fence = $7 AND revision = $8 AND expires_at_ms = $9)
                 ON CONFLICT(library_id) DO NOTHING",
                            crate::store::library_paths_are_sql("$1", "$4")
                        ),
                        params!(
                            library_id,
                            fingerprint,
                            allow_establish,
                            configured_paths.as_str(),
                            lease.resource.as_str(),
                            lease.owner_node_id.as_str(),
                            lease_i64("fence", lease.fence)?,
                            lease_i64("revision", lease.revision)?,
                            lease.expires_at_unix_ms
                        ),
                    ),
                    (
                        "UPDATE library_roots SET fingerprint = fingerprint
                 WHERE library_id = $1 AND EXISTS (
                   SELECT 1 FROM job_leases WHERE resource = $2 AND owner_node_id = $3
                     AND fence = $4 AND revision = $5 AND expires_at_ms = $6)"
                            .to_owned(),
                        params!(
                            library_id,
                            lease.resource.as_str(),
                            lease.owner_node_id.as_str(),
                            lease_i64("fence", lease.fence)?,
                            lease_i64("revision", lease.revision)?,
                            lease.expires_at_unix_ms
                        ),
                    ),
                ],
            )
            .await?;
        if results.first().copied() == Some(1) {
            return Ok(RootFingerprintStatus::Established);
        }
        if !super::hiqlite_media::library_paths_are(
            "ensure_library_root_fingerprint_fenced",
            self.client(),
            library_id,
            &configured_paths,
        )
        .await?
        {
            return Ok(RootFingerprintStatus::ConfigurationChanged);
        }
        let expected = self
            .client()
            .query_consistent_map::<FingerprintRow, _>(
                "ensure_library_root_fingerprint_fenced",
                "SELECT fingerprint FROM library_roots WHERE library_id = $1",
                params!(library_id),
            )
            .await?
            .into_iter()
            .next()
            .map(|row| row.fingerprint);
        let Some(expected) = expected else {
            return Ok(RootFingerprintStatus::Unestablished);
        };
        if expected == fingerprint {
            Ok(RootFingerprintStatus::Matched)
        } else {
            Ok(RootFingerprintStatus::Mismatch { expected })
        }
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
        let ids = serde_json::to_string(file_ids).map_err(database_error)?;
        let authority = params!(
            lease.resource.as_str(),
            lease.owner_node_id.as_str(),
            lease_i64("fence", lease.fence)?,
            lease_i64("revision", lease.revision)?,
            lease.expires_at_unix_ms
        );
        let statements = super::hiqlite_media::root_removal_statements(
            library_id,
            &configured_paths,
            &ids,
            Some(&authority),
        )?;
        let results = self
            .atomic_publication(
                "remove_files_outside_library_roots_fenced",
                lease,
                replacement,
                statements,
            )
            .await?;
        super::hiqlite_media::root_removal_outcome(
            "remove_files_outside_library_roots_fenced",
            self.client(),
            library_id,
            &configured_paths,
            &results,
        )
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
        if let Some(refusal) = super::reconcile_payload_refusal(gone_file_ids, prune_limit) {
            return Ok(refusal);
        }
        let ids = serde_json::to_string(gone_file_ids).map_err(database_error)?;
        let keep_json = serde_json::to_string(offload_keep).map_err(database_error)?;
        let limit = i64::try_from(prune_limit).unwrap_or(i64::MAX);
        let statements = vec![
            (
                "INSERT INTO scan_reconcile_guards (library_id)
                 SELECT $1 WHERE EXISTS (SELECT 1 FROM library_roots
                   WHERE library_id = $1 AND fingerprint = $2)
                 AND (SELECT COUNT(*) FROM files f JOIN items i ON i.id = f.item_id
                   WHERE i.library_id = $1
                     AND f.id IN (SELECT value FROM json_each($3))) <= $4
                AND EXISTS (SELECT 1 FROM job_leases
                   WHERE resource = $5 AND owner_node_id = $6
                     AND fence = $7 AND revision = $8 AND expires_at_ms = $9)
                 ON CONFLICT(library_id) DO NOTHING"
                    .to_owned(),
                params!(
                    library_id,
                    root_fingerprint,
                    ids.as_str(),
                    limit,
                    lease.resource.as_str(),
                    lease.owner_node_id.as_str(),
                    lease_i64("fence", lease.fence)?,
                    lease_i64("revision", lease.revision)?,
                    lease.expires_at_unix_ms
                ),
            ),
            (
                "DELETE FROM files WHERE item_id IN
                   (SELECT id FROM items WHERE library_id = $1)
                 AND id IN (SELECT value FROM json_each($2))
                 AND EXISTS (SELECT 1 FROM scan_reconcile_guards WHERE library_id = $1)
                 AND NOT EXISTS (SELECT 1 FROM dv_conversions d
                                 WHERE d.file_id = files.id
                                   AND d.state IN ('running', 'verified'))
                 AND EXISTS (SELECT 1 FROM job_leases WHERE resource = $3
                   AND owner_node_id = $4 AND fence = $5 AND revision = $6
                   AND expires_at_ms = $7)"
                    .to_owned(),
                params!(
                    library_id,
                    ids.as_str(),
                    lease.resource.as_str(),
                    lease.owner_node_id.as_str(),
                    lease_i64("fence", lease.fence)?,
                    lease_i64("revision", lease.revision)?,
                    lease.expires_at_unix_ms
                ),
            ),
            (
                // Same transaction as the delete above and the prune below.
                // hiqlite wants placeholders to first appear in order, so the
                // mark ($1) and the keep list ($2, in the shared predicate)
                // come before the library.
                format!(
                    "UPDATE items SET offloaded_at = COALESCE(offloaded_at, $1)
                     WHERE {MARK_KEPT_PREDICATE}
                       AND library_id = $3
                       AND EXISTS (SELECT 1 FROM scan_reconcile_guards WHERE library_id = $3)
                       AND EXISTS (SELECT 1 FROM job_leases WHERE resource = $4
                         AND owner_node_id = $5 AND fence = $6 AND revision = $7
                         AND expires_at_ms = $8)"
                ),
                params!(
                    offloaded_at,
                    keep_json.as_str(),
                    library_id,
                    lease.resource.as_str(),
                    lease.owner_node_id.as_str(),
                    lease_i64("fence", lease.fence)?,
                    lease_i64("revision", lease.revision)?,
                    lease.expires_at_unix_ms
                ),
            ),
            (
                // The lease fence precedes the shared predicate so that the
                // statement is one literal the placeholder census judges
                // whole; the conjuncts are order-independent.
                concat!(
                    "DELETE FROM items WHERE library_id = $1
                 AND EXISTS (SELECT 1 FROM scan_reconcile_guards WHERE library_id = $1)
                 AND EXISTS (SELECT 1 FROM job_leases WHERE resource = $2
                   AND owner_node_id = $3 AND fence = $4 AND revision = $5
                   AND expires_at_ms = $6)
                 AND ",
                    crate::store::offload::fileless_prunable_leaf!()
                )
                .to_owned(),
                reconcile_lease_params(library_id, lease)?,
            ),
            (
                "DELETE FROM items WHERE library_id = $1
                 AND EXISTS (SELECT 1 FROM scan_reconcile_guards WHERE library_id = $1)
                 AND kind = 'season' AND NOT EXISTS (SELECT 1 FROM items child
                   WHERE child.parent_id = items.id AND child.kind = 'episode')
                 AND EXISTS (SELECT 1 FROM job_leases WHERE resource = $2
                   AND owner_node_id = $3 AND fence = $4 AND revision = $5
                   AND expires_at_ms = $6)"
                    .to_owned(),
                reconcile_lease_params(library_id, lease)?,
            ),
            (
                "DELETE FROM items WHERE library_id = $1
                 AND EXISTS (SELECT 1 FROM scan_reconcile_guards WHERE library_id = $1)
                 AND kind = 'show' AND NOT EXISTS (SELECT 1 FROM items child
                   WHERE child.parent_id = items.id AND child.kind = 'season')
                 AND EXISTS (SELECT 1 FROM job_leases WHERE resource = $2
                   AND owner_node_id = $3 AND fence = $4 AND revision = $5
                   AND expires_at_ms = $6)"
                    .to_owned(),
                reconcile_lease_params(library_id, lease)?,
            ),
            (
                "WITH RECURSIVE descendants(root_id, id, kind) AS (
                   SELECT root.id, child.id, child.kind FROM items root
                   LEFT JOIN items child ON child.parent_id = root.id
                   WHERE root.library_id = $1 AND root.kind = 'folder'
                   UNION SELECT descendants.root_id, child.id, child.kind
                   FROM descendants JOIN items child ON child.parent_id = descendants.id
                 ) INSERT INTO scan_reconcile_items (library_id, item_id)
                   SELECT $1, items.id FROM items
                   WHERE items.library_id = $1 AND items.kind = 'folder'
                     AND EXISTS (SELECT 1 FROM scan_reconcile_guards WHERE library_id = $1)
                     AND NOT EXISTS (SELECT 1 FROM descendants
                       WHERE root_id = items.id AND kind != 'folder')
                     AND EXISTS (SELECT 1 FROM job_leases WHERE resource = $2
                       AND owner_node_id = $3 AND fence = $4 AND revision = $5
                       AND expires_at_ms = $6)
                   ON CONFLICT(library_id, item_id) DO NOTHING"
                    .to_owned(),
                reconcile_lease_params(library_id, lease)?,
            ),
            (
                "DELETE FROM items WHERE library_id = $1 AND id IN
                   (SELECT item_id FROM scan_reconcile_items WHERE library_id = $1)
                 AND EXISTS (SELECT 1 FROM job_leases WHERE resource = $2
                   AND owner_node_id = $3 AND fence = $4 AND revision = $5
                   AND expires_at_ms = $6)"
                    .to_owned(),
                reconcile_lease_params(library_id, lease)?,
            ),
            (
                "DELETE FROM scan_reconcile_items WHERE library_id = $1
                 AND EXISTS (SELECT 1 FROM job_leases WHERE resource = $2
                   AND owner_node_id = $3 AND fence = $4 AND revision = $5
                   AND expires_at_ms = $6)"
                    .to_owned(),
                reconcile_lease_params(library_id, lease)?,
            ),
            (
                "DELETE FROM scan_reconcile_guards WHERE library_id = $1
                 AND EXISTS (SELECT 1 FROM job_leases WHERE resource = $2
                   AND owner_node_id = $3 AND fence = $4 AND revision = $5
                   AND expires_at_ms = $6)"
                    .to_owned(),
                reconcile_lease_params(library_id, lease)?,
            ),
        ];
        let results = self
            .atomic_publication("reconcile_library_fenced", lease, replacement, statements)
            .await?;
        if results.first().copied() != Some(1) {
            let expected = self
                .client()
                .query_consistent_map::<FingerprintRow, _>(
                    "reconcile_library_fenced",
                    "SELECT fingerprint FROM library_roots WHERE library_id = $1",
                    params!(library_id),
                )
                .await?
                .into_iter()
                .next()
                .map(|row| row.fingerprint);
            if expected.as_deref() != Some(root_fingerprint) {
                return Ok(ReconcileOutcome::RefusedRoot {
                    expected: expected.unwrap_or_else(|| "<unregistered>".to_owned()),
                });
            }
            let requested = self
                .client()
                .query_consistent_map::<CountRow, _>(
                    "reconcile_library_fenced",
                    "SELECT COUNT(*) AS count FROM files f JOIN items i ON i.id = f.item_id
                     WHERE i.library_id = $1
                       AND f.id IN (SELECT value FROM json_each($2))",
                    params!(library_id, ids.as_str()),
                )
                .await?
                .into_iter()
                .next()
                .map_or(0, |row| row.count.max(0) as u64);
            if requested > prune_limit {
                return Ok(ReconcileOutcome::RefusedPrune {
                    requested,
                    limit: prune_limit,
                });
            }
            return Err(StoreError::Database(
                "scan reconciliation guard was already held by another operation".to_owned(),
            ));
        }
        Ok(ReconcileOutcome::Applied {
            deleted_files: results[1] as u64,
            pruned_items: [results[2], results[3], results[4], results[6]]
                .into_iter()
                .map(|rows| rows as u64)
                .sum(),
        })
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
        let now = self.now()?;
        let fence = lease_i64("fence", lease.fence)?;
        let revision = lease_i64("revision", lease.revision)?;
        let results = self
            .atomic_publication(
                "claim_cache_entry_fenced",
                lease,
                replacement,
                vec![
                    (
                        "INSERT INTO transcode_cache_recipes
                   (recipe_hash, file_id, recipe_version, created_at)
                 SELECT $1, $2, $3, $4 WHERE EXISTS (
                   SELECT 1 FROM job_leases WHERE resource = $5 AND owner_node_id = $6
                     AND fence = $7 AND revision = $8 AND expires_at_ms = $9)
                 ON CONFLICT(recipe_hash) DO NOTHING"
                            .to_owned(),
                        params!(
                            recipe_hash,
                            file_id,
                            recipe_version,
                            now,
                            lease.resource.as_str(),
                            lease.owner_node_id.as_str(),
                            fence,
                            revision,
                            lease.expires_at_unix_ms
                        ),
                    ),
                    (
                        "INSERT INTO transcode_cache_locations
                   (recipe_hash, node_id, storage_class, relative_dir, bytes, complete,
                    last_used_at, last_seen_at)
                 SELECT $1, $2, 'local', $3, 0, 0, $4, $4 WHERE EXISTS (
                   SELECT 1 FROM job_leases WHERE resource = $5 AND owner_node_id = $6
                     AND fence = $7 AND revision = $8 AND expires_at_ms = $9)
                 ON CONFLICT(recipe_hash, node_id, storage_class) DO UPDATE SET
                   relative_dir = excluded.relative_dir,
                   last_seen_at = MAX(transcode_cache_locations.last_seen_at,
                                      excluded.last_seen_at)
                 WHERE transcode_cache_locations.complete = 0"
                            .to_owned(),
                        params!(
                            recipe_hash,
                            node_id,
                            relative_dir,
                            now,
                            lease.resource.as_str(),
                            lease.owner_node_id.as_str(),
                            fence,
                            revision,
                            lease.expires_at_unix_ms
                        ),
                    ),
                ],
            )
            .await?;
        let claimed = results.get(1).copied().unwrap_or_default();
        Ok(claimed > 0)
    }

    async fn touch_cache_claim_fenced(
        &self,
        recipe_hash: &str,
        node_id: &str,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<(), StoreError> {
        self.atomic_publication(
            "touch_cache_claim_fenced",
            lease,
            replacement,
            vec![(
                "UPDATE transcode_cache_locations SET last_seen_at = MAX(last_seen_at, $1)
                 WHERE recipe_hash = $2 AND node_id = $3 AND complete = 0 AND EXISTS (
                   SELECT 1 FROM job_leases WHERE resource = $4 AND owner_node_id = $5
                     AND fence = $6 AND revision = $7 AND expires_at_ms = $8)"
                    .to_owned(),
                params!(
                    self.now()?,
                    recipe_hash,
                    node_id,
                    lease.resource.as_str(),
                    lease.owner_node_id.as_str(),
                    lease_i64("fence", lease.fence)?,
                    lease_i64("revision", lease.revision)?,
                    lease.expires_at_unix_ms
                ),
            )],
        )
        .await?;
        Ok(())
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
        let now = self.now()?;
        self.atomic_publication(
            "complete_cache_entry_fenced",
            lease,
            replacement,
            vec![(
                // `COALESCE` for the same reason as the unfenced twin: `None`
                // says this publication carries no digest, never that an
                // existing one should be cleared.
                "UPDATE transcode_cache_locations
                 SET relative_dir = $1, complete = 1, bytes = $2,
                     manifest_digest = COALESCE($3, manifest_digest),
                     publication_generation = publication_generation + 1,
                     last_used_at = MAX(last_used_at, $4),
                     last_seen_at = MAX(last_seen_at, $4)
                 WHERE recipe_hash = $5 AND node_id = $6 AND storage_class = 'local'
                   AND EXISTS (SELECT 1 FROM job_leases
                     WHERE resource = $7 AND owner_node_id = $8
                       AND fence = $9 AND revision = $10 AND expires_at_ms = $11)"
                    .to_owned(),
                params!(
                    relative_dir,
                    bytes,
                    manifest_digest.map(str::to_owned),
                    now,
                    recipe_hash,
                    node_id,
                    lease.resource.as_str(),
                    lease.owner_node_id.as_str(),
                    lease_i64("fence", lease.fence)?,
                    lease_i64("revision", lease.revision)?,
                    lease.expires_at_unix_ms
                ),
            )],
        )
        .await?;
        Ok(())
    }

    async fn forget_cache_entry_fenced(
        &self,
        recipe_hash: &str,
        node_id: &str,
        storage_class: &str,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<(), StoreError> {
        let fence = lease_i64("fence", lease.fence)?;
        let revision = lease_i64("revision", lease.revision)?;
        let results = self
            .atomic_publication(
                "forget_cache_entry_fenced",
                lease,
                replacement,
                vec![
                    (
                        "DELETE FROM transcode_cache_locations
                 WHERE recipe_hash = $1 AND node_id = $2 AND storage_class = $3
                   AND EXISTS (SELECT 1 FROM job_leases
                     WHERE resource = $4 AND owner_node_id = $5
                       AND fence = $6 AND revision = $7 AND expires_at_ms = $8)"
                            .to_owned(),
                        params!(
                            recipe_hash,
                            node_id,
                            storage_class,
                            lease.resource.as_str(),
                            lease.owner_node_id.as_str(),
                            fence,
                            revision,
                            lease.expires_at_unix_ms
                        ),
                    ),
                    (
                        "DELETE FROM transcode_cache_recipes WHERE recipe_hash = $1
                     AND NOT EXISTS (SELECT 1 FROM transcode_cache_locations
                                     WHERE recipe_hash = $1)
                     AND EXISTS (SELECT 1 FROM job_leases
                       WHERE resource = $2 AND owner_node_id = $3
                         AND fence = $4 AND revision = $5 AND expires_at_ms = $6)"
                            .to_owned(),
                        params!(
                            recipe_hash,
                            lease.resource.as_str(),
                            lease.owner_node_id.as_str(),
                            fence,
                            revision,
                            lease.expires_at_unix_ms
                        ),
                    ),
                ],
            )
            .await?;
        let _forgotten = results.first().copied().unwrap_or_default();
        Ok(())
    }

    async fn mark_dv_conversion_running_fenced(
        &self,
        file_id: i64,
        bytes_before: i64,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError> {
        let results = self
            .atomic_publication(
                "mark_dv_conversion_running_fenced",
                lease,
                replacement,
                vec![(
                    "UPDATE dv_conversions
                        SET state = 'running', bytes_before = $1, bytes_after = NULL,
                            error = NULL, finished_at_ms = NULL
                      WHERE file_id = $2 AND state IN ('queued', 'running')
                        AND EXISTS (SELECT 1 FROM job_leases
                          WHERE resource = $3 AND owner_node_id = $4
                            AND fence = $5 AND revision = $6 AND expires_at_ms = $7)"
                        .to_owned(),
                    params!(
                        bytes_before,
                        file_id,
                        lease.resource.as_str(),
                        lease.owner_node_id.as_str(),
                        lease_i64("fence", lease.fence)?,
                        lease_i64("revision", lease.revision)?,
                        lease.expires_at_unix_ms
                    ),
                )],
            )
            .await?;
        Ok(results.first().copied() == Some(1))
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
        let results = self
            .atomic_publication(
                "mark_dv_conversion_verified_fenced",
                lease,
                replacement,
                vec![(
                    "UPDATE dv_conversions
                        SET state = 'verified', el_type = $1, bytes_after = $2, error = NULL
                      WHERE file_id = $3 AND state = 'running'
                        AND EXISTS (SELECT 1 FROM job_leases
                          WHERE resource = $4 AND owner_node_id = $5
                            AND fence = $6 AND revision = $7 AND expires_at_ms = $8)"
                        .to_owned(),
                    params!(
                        el_type,
                        bytes_after,
                        file_id,
                        lease.resource.as_str(),
                        lease.owner_node_id.as_str(),
                        lease_i64("fence", lease.fence)?,
                        lease_i64("revision", lease.revision)?,
                        lease.expires_at_unix_ms
                    ),
                )],
            )
            .await?;
        Ok(results.first().copied() == Some(1))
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
        let fence = lease_i64("fence", lease.fence)?;
        let revision = lease_i64("revision", lease.revision)?;
        let results = self
            .atomic_publication(
                "begin_dv_recovery_guard_fenced",
                lease,
                replacement,
                vec![
                    (
                        "WITH requested(file_id, guard_id, recovery_path, now_ms,
                                        resource, owner_node_id, fence, revision, expires_at_ms) AS
                               (VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9))
                         INSERT INTO dv_recovery_guards
                           (guard_id, file_id, library_id, source_path, recovery_path,
                            state, created_at_ms, updated_at_ms)
                         SELECT requested.guard_id, d.file_id, i.library_id, f.path,
                                requested.recovery_path, 'intent', requested.now_ms,
                                requested.now_ms
                           FROM dv_conversions d
                           JOIN files f ON f.id = d.file_id
                           JOIN items i ON i.id = f.item_id
                           JOIN requested
                          WHERE d.file_id = requested.file_id AND d.state = 'verified'
                            AND (d.recovery_guard_id IS NULL
                                 OR d.recovery_guard_id = requested.guard_id)
                            AND EXISTS (SELECT 1 FROM job_leases
                              WHERE job_leases.resource = requested.resource
                                AND job_leases.owner_node_id = requested.owner_node_id
                                AND job_leases.fence = requested.fence
                                AND job_leases.revision = requested.revision
                                AND job_leases.expires_at_ms = requested.expires_at_ms)
                         ON CONFLICT(guard_id) DO NOTHING"
                            .to_owned(),
                        params!(
                            file_id,
                            guard_id,
                            recovery_path,
                            now_ms,
                            lease.resource.as_str(),
                            lease.owner_node_id.as_str(),
                            fence,
                            revision,
                            lease.expires_at_unix_ms
                        ),
                    ),
                    (
                        "WITH requested(file_id, guard_id, recovery_path, resource,
                                        owner_node_id, fence, revision, expires_at_ms) AS
                               (VALUES ($1, $2, $3, $4, $5, $6, $7, $8))
                         UPDATE dv_conversions AS d
                            SET recovery_guard_id = (SELECT guard_id FROM requested)
                          WHERE d.file_id = (SELECT file_id FROM requested)
                            AND d.state = 'verified'
                            AND (d.recovery_guard_id IS NULL OR d.recovery_guard_id =
                                 (SELECT guard_id FROM requested))
                            AND EXISTS (
                              SELECT 1 FROM dv_recovery_guards g
                              JOIN files f ON f.id = d.file_id
                              JOIN items i ON i.id = f.item_id
                              JOIN requested
                              WHERE g.guard_id = requested.guard_id AND g.file_id = d.file_id
                                AND g.library_id = i.library_id
                                AND g.source_path = f.path
                                AND g.recovery_path = requested.recovery_path
                                AND g.state = 'intent')
                            AND EXISTS (SELECT 1 FROM job_leases
                              JOIN requested
                              WHERE job_leases.resource = requested.resource
                                AND job_leases.owner_node_id = requested.owner_node_id
                                AND job_leases.fence = requested.fence
                                AND job_leases.revision = requested.revision
                                AND job_leases.expires_at_ms = requested.expires_at_ms)"
                            .to_owned(),
                        params!(
                            file_id,
                            guard_id,
                            recovery_path,
                            lease.resource.as_str(),
                            lease.owner_node_id.as_str(),
                            fence,
                            revision,
                            lease.expires_at_unix_ms
                        ),
                    ),
                ],
            )
            .await?;
        Ok(results.get(1).copied() == Some(1))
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
        let Some(original_path) = original_path else {
            return Err(StoreError::Task(
                "a guardless committed Dolby Vision conversion requires a retained original path"
                    .to_owned(),
            ));
        };
        let results = self
            .atomic_publication(
                "mark_dv_conversion_committed_fenced",
                lease,
                replacement,
                vec![(
                    "UPDATE dv_conversions
                        SET state = 'committed', original_path = $1, bytes_after = $2,
                            finished_at_ms = $3,
                            error = CASE WHEN error = $4 THEN error END
                      WHERE file_id = $5 AND state = 'verified'
                        AND recovery_guard_id IS NULL
                        AND EXISTS (SELECT 1 FROM job_leases
                          WHERE resource = $6 AND owner_node_id = $7
                            AND fence = $8 AND revision = $9 AND expires_at_ms = $10)"
                        .to_owned(),
                    params!(
                        original_path,
                        bytes_after,
                        finished_at_ms,
                        DV_ORIGINAL_KEPT_ANYWAY,
                        file_id,
                        lease.resource.as_str(),
                        lease.owner_node_id.as_str(),
                        lease_i64("fence", lease.fence)?,
                        lease_i64("revision", lease.revision)?,
                        lease.expires_at_unix_ms
                    ),
                )],
            )
            .await?;
        Ok(results.first().copied() == Some(1))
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
        let fence = lease_i64("fence", lease.fence)?;
        let revision = lease_i64("revision", lease.revision)?;
        let results = self
            .atomic_publication(
                "mark_dv_conversion_committed_with_guard_fenced",
                lease,
                replacement,
                vec![
                    (
                        "WITH requested(file_id, guard_id, bytes_after, finished_at_ms,
                                        resource, owner_node_id, fence, revision, expires_at_ms) AS
                               (VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9))
                         UPDATE dv_conversions
                            SET state = 'committed', original_path = NULL,
                                bytes_after = (SELECT bytes_after FROM requested),
                                error = NULL,
                                finished_at_ms = (SELECT finished_at_ms FROM requested)
                          WHERE file_id = (SELECT file_id FROM requested)
                            AND recovery_guard_id = (SELECT guard_id FROM requested)
                            AND ((state = 'verified' AND EXISTS (
                                   SELECT 1
                                     FROM dv_recovery_guards g
                                     JOIN files f
                                       ON f.id = (SELECT file_id FROM requested)
                                     JOIN items i ON i.id = f.item_id
                                    WHERE g.guard_id = (SELECT guard_id FROM requested)
                                      AND g.file_id = (SELECT file_id FROM requested)
                                      AND g.library_id = i.library_id
                                      AND g.source_path = f.path
                                      AND g.state = 'intent'))
                              OR (state = 'committed' AND original_path IS NULL
                                  AND bytes_after = (SELECT bytes_after FROM requested)
                                  AND finished_at_ms = (SELECT finished_at_ms FROM requested)
                                  AND EXISTS (
                                    SELECT 1
                                      FROM dv_recovery_guards g
                                      JOIN files f
                                        ON f.id = (SELECT file_id FROM requested)
                                      JOIN items i ON i.id = f.item_id
                                     WHERE g.guard_id = (SELECT guard_id FROM requested)
                                       AND g.file_id = (SELECT file_id FROM requested)
                                       AND g.library_id = i.library_id
                                       AND g.source_path = f.path
                                       AND g.state = 'active')))
                            AND EXISTS (SELECT 1 FROM job_leases
                              JOIN requested
                              WHERE job_leases.resource = requested.resource
                                AND job_leases.owner_node_id = requested.owner_node_id
                                AND job_leases.fence = requested.fence
                                AND job_leases.revision = requested.revision
                                AND job_leases.expires_at_ms = requested.expires_at_ms)"
                            .to_owned(),
                        params!(
                            file_id,
                            guard_id,
                            bytes_after,
                            finished_at_ms,
                            lease.resource.as_str(),
                            lease.owner_node_id.as_str(),
                            fence,
                            revision,
                            lease.expires_at_unix_ms
                        ),
                    ),
                    (
                        "WITH requested(file_id, guard_id, finished_at_ms, bytes_after,
                                        resource, owner_node_id, fence, revision, expires_at_ms) AS
                               (VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9))
                         UPDATE dv_recovery_guards
                            SET state = 'active',
                                updated_at_ms = (SELECT finished_at_ms FROM requested)
                          WHERE guard_id = (SELECT guard_id FROM requested)
                            AND file_id = (SELECT file_id FROM requested)
                            AND state IN ('intent', 'active')
                            AND EXISTS (
                              SELECT 1
                                FROM dv_conversions d
                                JOIN files f ON f.id = d.file_id
                                JOIN items i ON i.id = f.item_id
                               WHERE d.file_id = (SELECT file_id FROM requested)
                                 AND d.recovery_guard_id = (SELECT guard_id FROM requested)
                                 AND d.state = 'committed' AND d.original_path IS NULL
                                 AND d.bytes_after = (SELECT bytes_after FROM requested)
                                 AND d.finished_at_ms =
                                   (SELECT finished_at_ms FROM requested)
                                 AND dv_recovery_guards.library_id = i.library_id
                                 AND dv_recovery_guards.source_path = f.path)
                            AND EXISTS (SELECT 1 FROM job_leases
                              JOIN requested
                              WHERE job_leases.resource = requested.resource
                                AND job_leases.owner_node_id = requested.owner_node_id
                                AND job_leases.fence = requested.fence
                                AND job_leases.revision = requested.revision
                                AND job_leases.expires_at_ms = requested.expires_at_ms)"
                            .to_owned(),
                        params!(
                            file_id,
                            guard_id,
                            finished_at_ms,
                            bytes_after,
                            lease.resource.as_str(),
                            lease.owner_node_id.as_str(),
                            fence,
                            revision,
                            lease.expires_at_unix_ms
                        ),
                    ),
                ],
            )
            .await?;
        Ok(matches!(results.as_slice(), [1, 1]))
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
        let results = self
            .atomic_publication(
                "advance_dv_recovery_guard_fenced",
                lease,
                replacement,
                vec![(
                    "WITH requested(guard_id, expected, next, updated_at_ms, resource,
                                    owner_node_id, fence, revision, expires_at_ms) AS
                           (VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9))
                     UPDATE dv_recovery_guards
                        SET state = (SELECT next FROM requested),
                            updated_at_ms = (SELECT updated_at_ms FROM requested)
                      WHERE guard_id = (SELECT guard_id FROM requested)
                        AND state IN ((SELECT expected FROM requested),
                                      (SELECT next FROM requested))
                        AND NOT EXISTS (SELECT 1 FROM dv_conversions d
                                        WHERE d.recovery_guard_id =
                                          (SELECT guard_id FROM requested))
                        AND EXISTS (SELECT 1 FROM job_leases
                          JOIN requested
                          WHERE job_leases.resource = requested.resource
                            AND job_leases.owner_node_id = requested.owner_node_id
                            AND job_leases.fence = requested.fence
                            AND job_leases.revision = requested.revision
                            AND job_leases.expires_at_ms = requested.expires_at_ms)"
                        .to_owned(),
                    params!(
                        guard_id,
                        expected.as_str(),
                        next.as_str(),
                        updated_at_ms,
                        lease.resource.as_str(),
                        lease.owner_node_id.as_str(),
                        lease_i64("fence", lease.fence)?,
                        lease_i64("revision", lease.revision)?,
                        lease.expires_at_unix_ms
                    ),
                )],
            )
            .await?;
        Ok(results.first().copied() == Some(1))
    }

    async fn delete_dv_recovery_guard_fenced(
        &self,
        guard_id: &str,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError> {
        let results = self
            .atomic_publication(
                "delete_dv_recovery_guard_fenced",
                lease,
                replacement,
                vec![(
                    "DELETE FROM dv_recovery_guards
                      WHERE guard_id = $1 AND state = 'scratch_removed'
                        AND NOT EXISTS (SELECT 1 FROM dv_conversions d
                                        WHERE d.recovery_guard_id = $1)
                        AND EXISTS (SELECT 1 FROM job_leases
                          WHERE resource = $2 AND owner_node_id = $3
                            AND fence = $4 AND revision = $5 AND expires_at_ms = $6)"
                        .to_owned(),
                    params!(
                        guard_id,
                        lease.resource.as_str(),
                        lease.owner_node_id.as_str(),
                        lease_i64("fence", lease.fence)?,
                        lease_i64("revision", lease.revision)?,
                        lease.expires_at_unix_ms
                    ),
                )],
            )
            .await?;
        Ok(results.first().copied() == Some(1))
    }

    async fn settle_dv_lost_conversion_fenced(
        &self,
        file_id: i64,
        source_path: &str,
        problem: Option<&str>,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError> {
        let statement = match held_reason(problem) {
            Some(problem) => (
                "UPDATE dv_lost_conversions SET problem = $1
                      WHERE file_id = $2 AND source_path = $3 AND EXISTS (SELECT 1 FROM job_leases
                        WHERE resource = $4 AND owner_node_id = $5
                          AND fence = $6 AND revision = $7 AND expires_at_ms = $8)"
                    .to_owned(),
                params!(
                    problem,
                    file_id,
                    source_path,
                    lease.resource.as_str(),
                    lease.owner_node_id.as_str(),
                    lease_i64("fence", lease.fence)?,
                    lease_i64("revision", lease.revision)?,
                    lease.expires_at_unix_ms
                ),
            ),
            None => (
                "DELETE FROM dv_lost_conversions WHERE file_id = $1 AND source_path = $2 AND EXISTS (SELECT 1 FROM job_leases
                        WHERE resource = $3 AND owner_node_id = $4
                          AND fence = $5 AND revision = $6 AND expires_at_ms = $7)"
                    .to_owned(),
                params!(
                    file_id,
                    source_path,
                    lease.resource.as_str(),
                    lease.owner_node_id.as_str(),
                    lease_i64("fence", lease.fence)?,
                    lease_i64("revision", lease.revision)?,
                    lease.expires_at_unix_ms
                ),
            ),
        };
        let results = self
            .atomic_publication(
                "settle_dv_lost_conversion_fenced",
                lease,
                replacement,
                vec![statement],
            )
            .await?;
        Ok(results.first().copied() == Some(1))
    }

    async fn retire_dv_recovery_guard_intent_fenced(
        &self,
        file_id: i64,
        guard_id: &str,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError> {
        let results = self
            .atomic_publication(
                "retire_dv_recovery_guard_intent_fenced",
                lease,
                replacement,
                vec![
                    (
                        "UPDATE dv_conversions SET recovery_guard_id = NULL
                          WHERE file_id = $1 AND recovery_guard_id = $2 AND state = 'verified'
                            AND EXISTS (SELECT 1 FROM dv_recovery_guards g
                              WHERE g.guard_id = $2 AND g.file_id = $1 AND g.state = 'intent')
                            AND EXISTS (SELECT 1 FROM job_leases
                              WHERE resource = $3 AND owner_node_id = $4
                                AND fence = $5 AND revision = $6 AND expires_at_ms = $7)"
                            .to_owned(),
                        params!(
                            file_id,
                            guard_id,
                            lease.resource.as_str(),
                            lease.owner_node_id.as_str(),
                            lease_i64("fence", lease.fence)?,
                            lease_i64("revision", lease.revision)?,
                            lease.expires_at_unix_ms
                        ),
                    ),
                    (
                        "DELETE FROM dv_recovery_guards
                          WHERE file_id = $1 AND guard_id = $2 AND state = 'intent'
                            AND NOT EXISTS (SELECT 1 FROM dv_conversions d
                              WHERE d.recovery_guard_id = $2)
                            AND EXISTS (SELECT 1 FROM job_leases
                              WHERE resource = $3 AND owner_node_id = $4
                                AND fence = $5 AND revision = $6 AND expires_at_ms = $7)"
                            .to_owned(),
                        params!(
                            file_id,
                            guard_id,
                            lease.resource.as_str(),
                            lease.owner_node_id.as_str(),
                            lease_i64("fence", lease.fence)?,
                            lease_i64("revision", lease.revision)?,
                            lease.expires_at_unix_ms
                        ),
                    ),
                ],
            )
            .await?;
        Ok(results.first().copied() == Some(1))
    }

    async fn note_dv_conversion_held_fenced(
        &self,
        file_id: i64,
        reason: Option<&str>,
        lease: &Lease,
        replacement: &Lease,
    ) -> Result<bool, StoreError> {
        let results = self
            .atomic_publication(
                "note_dv_conversion_held_fenced",
                lease,
                replacement,
                vec![(
                    "UPDATE dv_conversions SET error = $1
                          WHERE file_id = $2 AND state IN ('queued', 'running', 'verified')
                            AND EXISTS (SELECT 1 FROM job_leases
                              WHERE resource = $3 AND owner_node_id = $4
                                AND fence = $5 AND revision = $6 AND expires_at_ms = $7)"
                        .to_owned(),
                    params!(
                        held_reason(reason),
                        file_id,
                        lease.resource.as_str(),
                        lease.owner_node_id.as_str(),
                        lease_i64("fence", lease.fence)?,
                        lease_i64("revision", lease.revision)?,
                        lease.expires_at_unix_ms
                    ),
                )],
            )
            .await?;
        Ok(results.first().copied() == Some(1))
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
        let results = self
            .atomic_publication(
                "mark_dv_conversion_failed_fenced",
                lease,
                replacement,
                vec![(
                    "UPDATE dv_conversions
                        SET state = 'failed', error = $1, finished_at_ms = $2,
                            recovery_guard_id = NULL
                      WHERE file_id = $3 AND state != 'committed'
                        AND EXISTS (SELECT 1 FROM job_leases
                          WHERE resource = $4 AND owner_node_id = $5
                            AND fence = $6 AND revision = $7 AND expires_at_ms = $8)"
                        .to_owned(),
                    params!(
                        error,
                        finished_at_ms,
                        file_id,
                        lease.resource.as_str(),
                        lease.owner_node_id.as_str(),
                        lease_i64("fence", lease.fence)?,
                        lease_i64("revision", lease.revision)?,
                        lease.expires_at_unix_ms
                    ),
                )],
            )
            .await?;
        Ok(results.first().copied() == Some(1))
    }
}

fn lease_i64(label: &str, value: u64) -> Result<i64, StoreError> {
    i64::try_from(value)
        .map_err(|error| StoreError::Database(format!("lease {label} is out of range: {error}")))
}

fn reconcile_lease_params(library_id: i64, lease: &Lease) -> Result<hiqlite::Params, StoreError> {
    Ok(params!(
        library_id,
        lease.resource.as_str(),
        lease.owner_node_id.as_str(),
        lease_i64("fence", lease.fence)?,
        lease_i64("revision", lease.revision)?,
        lease.expires_at_unix_ms
    ))
}

fn fence_rejected(lease: &Lease) -> StoreError {
    StoreError::FenceRejected {
        resource: lease.resource.clone(),
        owner_node_id: lease.owner_node_id.clone(),
        fence: lease.fence,
    }
}
