//! Backend-neutral sharing transactions. The SQL and outcome rules are shared.
use crate::{
    error::StoreError,
    secrets::{SealedRowCensus, SealedSecret},
    sharing::*,
};
use async_trait::async_trait;
use serde::de::DeserializeOwned;
use uuid::Uuid;

/// Wall-clock milliseconds that every sharing freshness bound is measured on.
///
/// Authorities, owner stamps and renewals are accepted only within seconds of
/// this clock, so it is the one place that reads it. Under `cfg(test)` a
/// fixture may install [`LogicalClock`] on its thread instead: a scenario that
/// holds one authority across dozens of guarded writes then proves the guards,
/// not how quickly a loaded runner schedules it.
pub(crate) fn wall_clock_ms() -> Result<i64, StoreError> {
    #[cfg(test)]
    if let Some(now) = LogicalClock::tick() {
        return Ok(now);
    }
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|duration| i64::try_from(duration.as_millis()).ok())
        .filter(|value| *value > 0)
        .ok_or_else(invalid)
}

#[cfg(test)]
thread_local! {
    static LOGICAL_NOW: std::cell::Cell<Option<i64>> = const { std::cell::Cell::new(None) };
}

/// A deterministic stand-in for [`wall_clock_ms`] on the installing thread.
///
/// It starts at the real time and advances exactly one millisecond per read,
/// so stamps stay strictly ordered (a renewal is still later than the write it
/// renews) while elapsed time is a property of the scenario, never of runner
/// load. Freshness refusals are still proven by stamps the test ages itself.
/// Reads happen in async code on the test thread (current-thread runtime);
/// nothing reads it from a blocking-pool closure. Dropping it restores the
/// system clock.
#[cfg(test)]
pub(crate) struct LogicalClock(std::marker::PhantomData<*const ()>);

#[cfg(test)]
impl LogicalClock {
    pub(crate) fn install() -> Self {
        let start = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("real start time")
            .as_millis();
        LOGICAL_NOW.with(|now| {
            assert!(now.get().is_none(), "one logical clock per test thread");
            now.set(Some(i64::try_from(start).expect("millisecond start")));
        });
        Self(std::marker::PhantomData)
    }

    pub(crate) fn advance(milliseconds: i64) {
        LOGICAL_NOW.with(|now| {
            let current = now.get().expect("logical clock installed");
            now.set(Some(current + milliseconds))
        })
    }

    fn tick() -> Option<i64> {
        LOGICAL_NOW.with(|now| {
            let current = now.get()?;
            now.set(Some(current + 1));
            Some(current)
        })
    }
}

#[cfg(test)]
impl Drop for LogicalClock {
    fn drop(&mut self) {
        LOGICAL_NOW.with(|now| now.set(None));
    }
}

pub const SCHEMA: &str = include_str!("sharing_schema.sql");
#[derive(Clone)]
pub(crate) enum Value {
    Text(String),
    Integer(i64),
}
impl From<String> for Value {
    fn from(v: String) -> Self {
        Self::Text(v)
    }
}
impl From<i64> for Value {
    fn from(v: i64) -> Self {
        Self::Integer(v)
    }
}
impl From<Uuid> for Value {
    fn from(v: Uuid) -> Self {
        Self::Text(v.to_string())
    }
}
pub(crate) type Statement = (String, Vec<Value>);
fn stmt(sql: &str, values: Vec<Value>) -> Statement {
    (sql.into(), values)
}
/// SQLite numbers named dollar parameters by first appearance, not suffix.
/// Canonicalize the shared statements and bind in that same order on both stores.
pub(crate) fn ordered(sql: &str, values: Vec<Value>) -> Result<Statement, StoreError> {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"\$(\d+)").expect("static parameter grammar"));
    let mut indices = Vec::new();
    let mut bad = false;
    let sql = re
        .replace_all(sql, |c: &regex::Captures<'_>| {
            let n = c[1].parse::<usize>().unwrap_or(0);
            if n == 0 || n > values.len() {
                bad = true;
            }
            let pos = indices.iter().position(|i| *i == n).unwrap_or_else(|| {
                indices.push(n);
                indices.len() - 1
            });
            format!("${}", pos + 1)
        })
        .into_owned();
    if bad || indices.len() != values.len() {
        return Err(invalid());
    }
    Ok((
        sql,
        indices.into_iter().map(|i| values[i - 1].clone()).collect(),
    ))
}
#[async_trait]
pub(crate) trait Backend: Send + Sync {
    /// Actual selected backend, independent of compiled optional features.
    fn sharing_is_replicated(&self) -> bool;
    fn local_source_authority(
        &self,
    ) -> Option<&crate::sharing_source_sessions::LocalSourceAuthority> {
        None
    }
    async fn sharing_read(&self, sql: &str, values: Vec<Value>) -> Result<Vec<String>, StoreError>;
    /// [`Self::sharing_read`] against this node's own replica: no consensus
    /// and no leader round trip. A hint, never an authorization: a follower
    /// may not have applied a recent commit yet. One database (SQLite) is
    /// its own replica, so the default is the ordinary read.
    async fn sharing_local_read(
        &self,
        sql: &str,
        values: Vec<Value>,
    ) -> Result<Vec<String>, StoreError> {
        self.sharing_read(sql, values).await
    }

    /// A read of this node's applied replica, never a leader round trip: for
    /// an advisory fact a caller may answer without (a capability hint).
    /// A single-node backend has no replica to lag, so it reads as usual.
    async fn sharing_read_local(
        &self,
        sql: &str,
        values: Vec<Value>,
    ) -> Result<Vec<String>, StoreError> {
        self.sharing_read(sql, values).await
    }
    async fn sharing_txn(&self, statements: Vec<Statement>) -> Result<Vec<usize>, StoreError>;
    /// Optional candidate table. SQLite reads its shape and rows in one
    /// snapshot; Hiqlite currently requires coordinated schema/rewrap quiescence.
    async fn sharing_revision_key_rows(&self) -> Result<Vec<String>, StoreError>;
    async fn sharing_file_locator_key_rows(&self) -> Result<Vec<String>, StoreError>;
    async fn sharing_purpose_archive_rows(&self) -> Result<Vec<String>, StoreError>;
}
pub(super) const REVISION_KEY_COLUMNS_SQL: &str = "SELECT json_array(name,type,\"notnull\",pk) AS payload FROM pragma_table_info('sharing_catalogue_keys') ORDER BY cid";
pub(super) const REVISION_KEY_ROWS_SQL: &str = "SELECT json_object('singleton',singleton,'server_id',substr(server_id,1,37),'catalogue_epoch',substr(catalogue_epoch,1,37),'envelope',CASE WHEN length(revision_envelope)<=4096 THEN revision_envelope ELSE NULL END,'source_matches',EXISTS(SELECT 1 FROM sharing_identity s WHERE s.singleton=1 AND s.server_id=sharing_catalogue_keys.server_id AND s.catalogue_epoch=sharing_catalogue_keys.catalogue_epoch)) AS payload FROM sharing_catalogue_keys LIMIT 2";
pub(super) fn revision_key_columns(rows: Vec<String>) -> Result<(), StoreError> {
    let columns: Vec<(String, String, i64, i64)> = rows
        .into_iter()
        .map(|r| decode(&r))
        .collect::<Result<_, _>>()?;
    if columns
        != [
            ("singleton".into(), "INTEGER".into(), 1, 1),
            ("server_id".into(), "TEXT".into(), 1, 0),
            ("catalogue_epoch".into(), "TEXT".into(), 1, 0),
            ("revision_envelope".into(), "TEXT".into(), 1, 0),
        ]
    {
        return Err(invalid());
    }
    Ok(())
}
pub(super) fn revision_key_envelopes(rows: Vec<String>) -> Result<Vec<SealedSecret>, StoreError> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Row {
        singleton: i64,
        server_id: String,
        catalogue_epoch: String,
        envelope: String,
        source_matches: i64,
    }
    if rows.len() > 1 {
        return Err(invalid());
    }
    rows.into_iter()
        .map(|row| {
            let row: Row = decode(&row)?;
            if row.singleton != 1
                || row.source_matches != 1
                || [row.server_id, row.catalogue_epoch].iter().any(|id| {
                    Uuid::parse_str(id)
                        .ok()
                        .is_none_or(|uuid| uuid.to_string() != *id)
                })
            {
                return Err(invalid());
            }
            let envelope = SealedSecret::from_stored(row.envelope);
            if !envelope.is_wrapped() {
                return Err(invalid());
            }
            Ok(envelope)
        })
        .collect()
}
fn decode<T: DeserializeOwned>(s: &str) -> Result<T, StoreError> {
    serde_json::from_str(s).map_err(|_| invalid())
}
fn json<T: serde::Serialize>(v: &T) -> Result<String, StoreError> {
    serde_json::to_string(v).map_err(|_| invalid())
}
fn libraries(ids: &[i64]) -> Result<(), StoreError> {
    if ids.len() > MAX_LIBRARIES
        || ids.iter().any(|id| *id < 0)
        || ids.iter().collect::<std::collections::BTreeSet<_>>().len() != ids.len()
    {
        return Err(invalid());
    }
    Ok(())
}
const GRANT_JSON: &str =
    "json_object('id',e.id,'recipient_server_id',e.recipient_server_id,'state',e.state,
    'scope_generation',e.scope_generation,'credential_generation',e.credential_generation,
    'catalogue_generation',e.catalogue_generation,'mutation_generation',e.mutation_generation,
    'pending_expires_at_ms',e.pending_expires_at_ms)";

/// Consistent authority reads and atomic mutations; no foreign account identity.
#[async_trait]
pub trait SharingStore: Send + Sync {
    /// Retain external connectivity while this invitation or its grant can be used.
    async fn sharing_network_retained(
        &self,
        invitation: Uuid,
        now_ms: i64,
    ) -> Result<bool, StoreError>;
    /// Canonical UUID keyset; at most 33 records (32 plus the next-page sentinel).
    async fn sharing_exports(&self, after: Option<Uuid>) -> Result<Vec<ExportSummary>, StoreError>;
    /// Credential-scoped status only, including terminal and expired pending grants.
    async fn sharing_grant_status(&self, hash: &str) -> Result<Option<ExportSummary>, StoreError>;
    async fn sharing_imports(&self) -> Result<Vec<ImportSummary>, StoreError>;
    async fn sharing_import(&self, id: Uuid) -> Result<Option<StoredImport>, StoreError>;
    /// One complete bounded database snapshot; overflow/corruption refuses.
    async fn sharing_import_assignments(
        &self,
        id: Uuid,
    ) -> Result<Option<ImportAssignmentSnapshot>, StoreError>;
    async fn sharing_endpoint_manifest(&self) -> Result<Option<EndpointManifest>, StoreError>;
    async fn set_sharing_endpoint_manifest(
        &self,
        generation: i64,
        endpoints: Vec<Endpoint>,
    ) -> Result<MutationOutcome, StoreError>;
    async fn set_sharing_import_endpoints(
        &self,
        id: Uuid,
        generation: i64,
        endpoints: Vec<Endpoint>,
        source_revision: Option<i64>,
        now_ms: i64,
    ) -> Result<MutationOutcome, StoreError>;
    async fn sharing_identity(&self, now_ms: i64) -> Result<SharingIdentity, StoreError>;
    async fn create_share_invitation(
        &self,
        invitation: InvitationRecord,
    ) -> Result<MutationOutcome, StoreError>;
    async fn cancel_share_invitation(&self, id: Uuid) -> Result<(), StoreError>;
    /// Open, unexpired invitations, oldest first; at most 32 (the open limit).
    async fn sharing_open_invitations(
        &self,
        now_ms: i64,
    ) -> Result<Vec<OpenInvitation>, StoreError>;
    async fn claim_share(&self, claim: ShareClaim) -> Result<ClaimOutcome, StoreError>;
    async fn approve_share(
        &self,
        id: Uuid,
        generation: i64,
        now_ms: i64,
    ) -> Result<MutationOutcome, StoreError>;
    async fn share_scope(
        &self,
        id: Uuid,
        generation: i64,
        libraries: Vec<i64>,
        now_ms: i64,
    ) -> Result<MutationOutcome, StoreError>;
    /// End a grant here, or dismiss a recipient-ended notice: terminal and
    /// hidden from every list; the record keeps the credential refused.
    async fn revoke_share(&self, id: Uuid, now_ms: i64) -> Result<(), StoreError>;
    /// Rename this Source's local label for a recipient (`recipient_name`)
    /// without changing sharing authority. Ended grants cannot be renamed.
    async fn rename_share_export(
        &self,
        id: Uuid,
        expected_name: &str,
        name: &str,
        now_ms: i64,
    ) -> Result<MutationOutcome, StoreError>;
    async fn authorize_share(
        &self,
        hash: &str,
        library: Option<i64>,
        now_ms: i64,
    ) -> Result<Authorization, StoreError>;
    async fn rotate_share(
        &self,
        id: Uuid,
        request: Uuid,
        old_hash: &str,
        new_hash: &str,
        now_ms: i64,
    ) -> Result<MutationOutcome, StoreError>;
    async fn share_rotation_status(
        &self,
        id: Uuid,
        request: Uuid,
        hash: &str,
        now_ms: i64,
    ) -> Result<bool, StoreError>;
    async fn create_share_import(&self, import: NewImport) -> Result<ImportOutcome, StoreError>;
    /// Write a Plex import and its adjunct in one transaction, inside the
    /// shared import capacity and, on a cluster, the `plex_source_v1` floor
    /// (Plex plan §3.4, §11).
    async fn create_plex_import(
        &self,
        import: crate::plex_source::NewPlexImport,
        members: Option<&crate::plex_source::PlexSourceMembers>,
    ) -> Result<crate::plex_source::PlexImportOutcome, StoreError>;
    /// A Plex server's durable catalogue epoch, if it was ever imported.
    /// Make a disabled Plex import live again under a new epoch, grant,
    /// token and connections, with no assignments. Gated like the insert.
    async fn revive_plex_import(
        &self,
        revived: crate::plex_source::RevivedPlexImport,
        members: Option<&crate::plex_source::PlexSourceMembers>,
    ) -> Result<crate::plex_source::PlexImportWrite, StoreError>;
    /// Replace a live Plex import's token, connections and ownership.
    async fn refresh_plex_import(
        &self,
        refreshed: crate::plex_source::RefreshedPlexImport,
        members: Option<&crate::plex_source::PlexSourceMembers>,
    ) -> Result<crate::plex_source::PlexImportWrite, StoreError>;
    /// Every Plex import's transport adjunct, disabled imports included.
    async fn plex_imports(&self) -> Result<Vec<crate::plex_source::PlexImportRecord>, StoreError>;
    /// A Plex import's transport adjunct; `None` for a Cinema import.
    async fn plex_import(
        &self,
        id: Uuid,
    ) -> Result<Option<crate::plex_source::PlexImportRecord>, StoreError>;
    async fn plex_server_epoch(
        &self,
        client_identifier: &str,
    ) -> Result<Option<crate::plex_source::PlexServerEpoch>, StoreError>;
    /// Compare-and-set a server's epoch record: `expected` is what was read
    /// (`None` for a server never seen). Gated on `plex_source_v1` like every
    /// Plex write.
    async fn record_plex_server_epoch(
        &self,
        client_identifier: &str,
        expected: Option<&crate::plex_source::PlexServerEpoch>,
        next: &crate::plex_source::PlexServerEpoch,
        now_ms: i64,
        members: Option<&crate::plex_source::PlexSourceMembers>,
    ) -> Result<crate::plex_source::EpochWrite, StoreError>;
    /// Rename this recipient's display label without changing sharing authority.
    async fn rename_share_import(
        &self,
        id: Uuid,
        expected_name: &str,
        name: &str,
        now_ms: i64,
    ) -> Result<MutationOutcome, StoreError>;
    async fn re_pair_share_import(
        &self,
        import: NewImport,
        expected_lifecycle: i64,
    ) -> Result<MutationOutcome, StoreError>;
    async fn settle_share_claim(
        &self,
        id: Uuid,
        grant: Uuid,
        active: bool,
        now_ms: i64,
    ) -> Result<MutationOutcome, StoreError>;
    async fn settle_current_share_claim(
        &self,
        id: Uuid,
        claim: Uuid,
        lifecycle: i64,
        grant: Uuid,
        active: bool,
        now_ms: i64,
    ) -> Result<MutationOutcome, StoreError>;
    async fn fail_current_share_claim(
        &self,
        id: Uuid,
        claim: Uuid,
        lifecycle: i64,
        now_ms: i64,
    ) -> Result<MutationOutcome, StoreError>;
    async fn assign_share_viewers(
        &self,
        id: Uuid,
        generation: i64,
        assignments: Vec<Assignment>,
        now_ms: i64,
    ) -> Result<MutationOutcome, StoreError>;
    async fn authorize_share_viewer(
        &self,
        id: Uuid,
        library: SourceId,
        user_id: i64,
    ) -> Result<Option<String>, StoreError>;
    /// Delete an import here (or dismiss its ended notice): hidden from every
    /// list, assignments cleared. The Source is told by the end outbox.
    async fn disable_share_import(&self, id: Uuid, now_ms: i64) -> Result<(), StoreError>;
    /// The Source reported this active import's grant ended. Exactly one
    /// caller wins the lifecycle CAS and gets `Applied`.
    async fn end_share_import_by_source(
        &self,
        id: Uuid,
        lifecycle: i64,
        now_ms: i64,
    ) -> Result<MutationOutcome, StoreError>;
    /// The end of a deleted import reached the Source (or was refused for
    /// good): forget the grant id so the outbox stops retrying.
    async fn settle_share_import_end(&self, id: Uuid, grant: Uuid) -> Result<(), StoreError>;
    /// The sealed replacement credential of a rotation still in flight on a
    /// deleted import: the Source may already hold its hash.
    async fn sharing_import_end_rotation(
        &self,
        id: Uuid,
    ) -> Result<Option<SealedSecret>, StoreError>;
    /// Source side: the recipient holding this credential ended its import.
    async fn end_share_by_recipient(
        &self,
        hash: &str,
        now_ms: i64,
    ) -> Result<RecipientEndOutcome, StoreError>;
    /// Grants the recipient ended, kept until the owner dismisses the notice.
    async fn sharing_recipient_ended_exports(&self) -> Result<Vec<ExportSummary>, StoreError>;
    async fn begin_share_import_rotation(
        &self,
        rotation: ImportRotation,
    ) -> Result<MutationOutcome, StoreError>;
    async fn sharing_import_rotation(
        &self,
        id: Uuid,
    ) -> Result<Option<StoredImportRotation>, StoreError>;
    async fn settle_share_import_response(
        &self,
        receipt: ImportClaimReceipt,
    ) -> Result<MutationOutcome, StoreError>;
    async fn commit_share_import_rotation(
        &self,
        id: Uuid,
        request: Uuid,
        lifecycle: i64,
        credential_generation: i64,
        credential: SealedSecret,
        now_ms: i64,
    ) -> Result<MutationOutcome, StoreError>;
    async fn sharing_sealed_census(&self) -> Result<SealedRowCensus, StoreError>;
}

#[async_trait]
impl<T: Backend> SharingStore for T {
    async fn sharing_network_retained(
        &self,
        invitation: Uuid,
        now_ms: i64,
    ) -> Result<bool, StoreError> {
        Ok(!self.sharing_read("SELECT '{}' AS payload WHERE EXISTS(SELECT 1 FROM sharing_invitations WHERE id=$1 AND state='open' AND expires_at_ms>$2) OR EXISTS(SELECT 1 FROM sharing_exports WHERE invitation_id=$1 AND (state='active' OR (state='pending' AND pending_expires_at_ms>$2)))", vec![invitation.into(), now_ms.into()]).await?.is_empty())
    }

    async fn sharing_exports(&self, after: Option<Uuid>) -> Result<Vec<ExportSummary>, StoreError> {
        let rows = self.sharing_read(&format!("SELECT {EXPORT_SUMMARY_JSON} AS payload FROM sharing_exports e JOIN sharing_invitations i ON i.id=e.invitation_id JOIN sharing_identity s ON s.singleton=1 WHERE e.id>$1 AND e.state IN ('pending','active') ORDER BY e.id LIMIT 33"), vec![after.map(|id| id.to_string()).unwrap_or_default().into()]).await?;
        rows.iter().map(|row| export_summary(row)).collect()
    }
    async fn sharing_grant_status(&self, hash: &str) -> Result<Option<ExportSummary>, StoreError> {
        if !is_hash(hash) {
            return Ok(None);
        }
        let rows = self.sharing_read(&format!("SELECT {EXPORT_SUMMARY_JSON} AS payload FROM sharing_exports e JOIN sharing_invitations i ON i.id=e.invitation_id JOIN sharing_identity s ON s.singleton=1 WHERE e.token_hash=$1 LIMIT 1"), vec![hash.to_owned().into()]).await?;
        rows.first().map(|row| export_summary(row)).transpose()
    }
    async fn sharing_imports(&self) -> Result<Vec<ImportSummary>, StoreError> {
        let rows = self.sharing_read(&format!("SELECT {IMPORT_SUMMARY_JSON} AS payload FROM sharing_imports i ORDER BY CASE WHEN i.state IN ('claiming','pending','active') THEN 0 WHEN i.state='revoked' THEN 1 ELSE 2 END,i.id LIMIT 64"), vec![]).await?;
        rows.iter().map(|row| decode(row)).collect()
    }
    async fn sharing_import_assignments(
        &self,
        id: Uuid,
    ) -> Result<Option<ImportAssignmentSnapshot>, StoreError> {
        let rows = self.sharing_read(
            "SELECT json_object('import_id',substr(i.id,1,37),'server_id',substr(i.source_server_id,1,37),'catalogue_epoch',substr(i.catalogue_epoch,1,37),'lifecycle_generation',i.lifecycle_generation,'expected_assignment_generation',i.assignment_generation,'state',substr(i.state,1,17),'library_id',substr(a.remote_library_id,1,20),'user_id',a.user_id,'enabled',a.enabled,'user_exists',CASE WHEN u.id IS NULL THEN 0 ELSE 1 END) AS payload FROM sharing_imports i LEFT JOIN sharing_assignments a ON a.import_id=i.id LEFT JOIN users u ON u.id=a.user_id WHERE i.id=$1 ORDER BY a.remote_library_id COLLATE BINARY,a.user_id LIMIT 16385",
            vec![id.into()],
        ).await?;
        assignment_snapshot(id, rows)
    }
    async fn sharing_import(&self, id: Uuid) -> Result<Option<StoredImport>, StoreError> {
        #[derive(serde::Deserialize)]
        struct Row {
            summary: ImportSummary,
            credential: String,
            claim: Option<String>,
        }
        let rows = self.sharing_read(&format!("SELECT json_object('summary',{IMPORT_SUMMARY_JSON},'credential',i.credential_envelope,'claim',i.claim_envelope) AS payload FROM sharing_imports i WHERE i.id=$1"), vec![id.into()]).await?;
        rows.first()
            .map(|row| {
                let row: Row = decode(row)?;
                Ok(StoredImport {
                    summary: row.summary,
                    credential: SealedSecret::from_stored(row.credential),
                    claim: row.claim.map(SealedSecret::from_stored),
                })
            })
            .transpose()
    }
    async fn sharing_endpoint_manifest(&self) -> Result<Option<EndpointManifest>, StoreError> {
        let rows = self.sharing_read("SELECT json_object('revision',revision,'endpoints',json(endpoints_json)) AS payload FROM sharing_endpoint_manifest WHERE singleton=1", vec![]).await?;
        rows.first().map(|row| decode(row)).transpose()
    }
    async fn set_sharing_endpoint_manifest(
        &self,
        generation: i64,
        endpoints: Vec<Endpoint>,
    ) -> Result<MutationOutcome, StoreError> {
        validate_endpoints(&endpoints)?;
        if generation < 0 || generation == i64::MAX {
            return Err(invalid());
        }
        let body = json(&endpoints)?;
        let counts = if generation == 0 {
            self.sharing_txn(vec![stmt("INSERT INTO sharing_endpoint_manifest(singleton,endpoints_json,revision) VALUES(1,$1,1) ON CONFLICT(singleton) DO NOTHING", vec![body.into()])]).await?
        } else {
            self.sharing_txn(vec![stmt("UPDATE sharing_endpoint_manifest SET endpoints_json=$1,revision=revision+1 WHERE singleton=1 AND revision=$2 AND revision<9223372036854775807", vec![body.into(), generation.into()])]).await?
        };
        Ok(if counts[0] == 1 {
            MutationOutcome::Applied
        } else {
            MutationOutcome::Conflict
        })
    }
    async fn set_sharing_import_endpoints(
        &self,
        id: Uuid,
        generation: i64,
        endpoints: Vec<Endpoint>,
        source_revision: Option<i64>,
        now_ms: i64,
    ) -> Result<MutationOutcome, StoreError> {
        validate_endpoints(&endpoints)?;
        if generation < 1 || now_ms < 0 || source_revision.is_some_and(|r| r < 1) {
            return Err(invalid());
        }
        let revision = json(&source_revision)?;
        let counts = self.sharing_txn(vec![stmt("UPDATE sharing_imports SET endpoints_json=$1,endpoint_generation=endpoint_generation+1,observed_endpoint_revision=CASE WHEN json_extract($2,'$') IS NULL THEN observed_endpoint_revision ELSE json_extract($2,'$') END,updated_at_ms=$3 WHERE id=$4 AND endpoint_generation=$5 AND endpoint_generation<9223372036854775807 AND state IN ('claiming','pending','active') AND (json_extract($2,'$') IS NULL OR json_extract($2,'$')>coalesce(observed_endpoint_revision,0))", vec![json(&endpoints)?.into(), revision.into(), now_ms.into(), id.into(), generation.into()])]).await?;
        Ok(if counts[0] == 1 {
            MutationOutcome::Applied
        } else {
            MutationOutcome::Conflict
        })
    }
    async fn sharing_identity(&self, now_ms: i64) -> Result<SharingIdentity, StoreError> {
        if now_ms < 0 {
            return Err(invalid());
        }
        let existing = self
            .sharing_read(
                "SELECT json_object('server_id',server_id,'catalogue_epoch',catalogue_epoch,
            'created_at_ms',created_at_ms) AS payload FROM sharing_identity WHERE singleton=1",
                vec![],
            )
            .await?;
        if let Some(row) = existing.first() {
            return decode(row);
        }
        self.sharing_txn(vec![stmt(
            "INSERT INTO sharing_identity(singleton,server_id,catalogue_epoch,created_at_ms)
            VALUES(1,$1,$2,$3) ON CONFLICT(singleton) DO NOTHING",
            vec![Uuid::new_v4().into(), Uuid::new_v4().into(), now_ms.into()],
        )])
        .await?;
        let rows = self
            .sharing_read(
                "SELECT json_object('server_id',server_id,'catalogue_epoch',catalogue_epoch,
            'created_at_ms',created_at_ms) AS payload FROM sharing_identity WHERE singleton=1",
                vec![],
            )
            .await?;
        decode(rows.first().ok_or_else(invalid)?)
    }
    async fn create_share_invitation(
        &self,
        i: InvitationRecord,
    ) -> Result<MutationOutcome, StoreError> {
        libraries(&i.library_ids)?;
        if i.library_ids.is_empty() {
            return Err(invalid());
        }
        if !is_hash(&i.token_hash)
            || i.created_at_ms < 0
            || i.expires_at_ms <= i.created_at_ms
            || i.expires_at_ms - i.created_at_ms > MAX_INVITATION_TTL_MS
        {
            return Err(invalid());
        }
        let counts = self.sharing_txn(vec![stmt("INSERT INTO sharing_invitations
            (id,token_hash,library_ids_json,created_at_ms,expires_at_ms,state)
            SELECT $1,$2,$3,$4,$5,'open'
            WHERE (SELECT count(*) FROM sharing_invitations WHERE state='open' AND expires_at_ms>$4)<32
            AND NOT EXISTS(SELECT 1 FROM json_each($3) j LEFT JOIN libraries l ON l.id=j.value
                WHERE l.id IS NULL OR l.kind NOT IN ('movies','shows'))
            ON CONFLICT(id) DO NOTHING", vec![i.id.into(), i.token_hash.into(), json(&i.library_ids)?.into(),
                i.created_at_ms.into(), i.expires_at_ms.into()])]).await?;
        if counts[0] == 1 {
            return Ok(MutationOutcome::Applied);
        }
        // The write itself enforces the limit atomically. This read only names
        // the refusal; it never grants admission from a pre-count.
        let full = !self.sharing_read(
            "SELECT '{}' AS payload WHERE (SELECT count(*) FROM sharing_invitations WHERE state='open' AND expires_at_ms>$1)>=32 AND NOT EXISTS(SELECT 1 FROM sharing_invitations WHERE id=$2)",
            vec![i.created_at_ms.into(), i.id.into()],
        ).await?.is_empty();
        Ok(if full {
            MutationOutcome::Capacity
        } else {
            MutationOutcome::Conflict
        })
    }
    async fn cancel_share_invitation(&self, id: Uuid) -> Result<(), StoreError> {
        self.sharing_txn(vec![stmt(
            "UPDATE sharing_invitations SET state='cancelled' WHERE id=$1 AND state='open'",
            vec![id.into()],
        )])
        .await?;
        Ok(())
    }
    async fn sharing_open_invitations(
        &self,
        now_ms: i64,
    ) -> Result<Vec<OpenInvitation>, StoreError> {
        if now_ms < 0 {
            return Err(invalid());
        }
        let rows = self.sharing_read("SELECT json_object('id',i.id,'library_ids',json((SELECT json_group_array(CAST(j.value AS TEXT)) FROM (SELECT value FROM json_each(i.library_ids_json) ORDER BY value) j)),'created_at_ms',i.created_at_ms,'expires_at_ms',i.expires_at_ms) AS payload FROM sharing_invitations i WHERE i.state='open' AND i.expires_at_ms>$1 ORDER BY i.created_at_ms,i.id LIMIT 33", vec![now_ms.into()]).await?;
        if rows.len() > 32 {
            return Err(invalid());
        }
        rows.iter().map(|row| decode(row)).collect()
    }
    async fn claim_share(&self, c: ShareClaim) -> Result<ClaimOutcome, StoreError> {
        c.validate()?;
        let digest = c.digest();
        let counts = self.sharing_txn(vec![
            stmt("UPDATE sharing_exports SET state='revoked',scope_generation=scope_generation+1,mutation_generation=mutation_generation+1,updated_at_ms=$1
                WHERE state='pending' AND pending_expires_at_ms<=$1",vec![c.now_ms.into()]),
            stmt("INSERT INTO sharing_exports(id,invitation_id,recipient_server_id,recipient_name,token_hash,
                scope_generation,credential_generation,catalogue_generation,mutation_generation,state,
                pending_expires_at_ms,created_at_ms,updated_at_ms)
                SELECT $1,id,$2,$3,$4,1,1,1,1,'pending',$5,$6,$6 FROM sharing_invitations
                WHERE id=$7 AND token_hash=$8 AND state='open' AND expires_at_ms>$6
                AND (SELECT count(*) FROM sharing_exports WHERE state IN ('pending','active'))<32
                ON CONFLICT DO NOTHING", vec![c.grant_id.into(), c.recipient_server_id.into(), c.recipient_name.into(),
                    c.credential_hash.clone().into(), (c.now_ms + PENDING_TTL_MS).into(), c.now_ms.into(),
                    c.invitation_id.into(), c.invitation_hash.clone().into()]),
            stmt("UPDATE sharing_invitations SET state='consumed',claim_id=$1,claim_digest=$2 WHERE id=$3
                AND state='open' AND EXISTS(SELECT 1 FROM sharing_exports WHERE id=$4 AND invitation_id=$3)",
                vec![c.claim_id.into(), digest.clone().into(), c.invitation_id.into(), c.grant_id.into()]),
            stmt("INSERT INTO sharing_export_libraries(grant_id,library_id)
                SELECT e.id,j.value FROM sharing_invitations i JOIN sharing_exports e ON e.invitation_id=i.id,
                    json_each(i.library_ids_json) j
                WHERE i.id=$1 AND i.claim_id=$2 AND i.claim_digest=$3 AND e.state='pending'
                AND EXISTS(SELECT 1 FROM libraries WHERE id=j.value AND kind IN ('movies','shows'))
                ON CONFLICT DO NOTHING", vec![c.invitation_id.into(), c.claim_id.into(), digest.clone().into()]),
        ]).await?;
        let sql = format!(
            "SELECT json_object('state',i.state,'expires',i.expires_at_ms,
            'matches',i.claim_id=$1 AND i.claim_digest=$2,'grant',{}) AS payload
            FROM sharing_invitations i LEFT JOIN sharing_exports e ON e.invitation_id=i.id
            WHERE i.id=$3 AND i.token_hash=$4",
            GRANT_JSON
        );
        let rows = self
            .sharing_read(
                &sql,
                vec![
                    c.claim_id.into(),
                    digest.into(),
                    c.invitation_id.into(),
                    c.invitation_hash.into(),
                ],
            )
            .await?;
        let Some(row) = rows.first() else {
            return Ok(ClaimOutcome::NotFound);
        };
        let v: serde_json::Value = decode(row)?;
        if v["matches"] == 1 {
            let g = serde_json::from_value(v["grant"].clone()).map_err(|_| invalid())?;
            return Ok(if counts[1] == 1 {
                ClaimOutcome::Created(g)
            } else {
                ClaimOutcome::Replay(g)
            });
        }
        Ok(match v["state"].as_str() {
            Some("consumed") => ClaimOutcome::Consumed,
            Some("cancelled") => ClaimOutcome::Cancelled,
            _ if v["expires"].as_i64().is_some_and(|t| t <= c.now_ms) => ClaimOutcome::Expired,
            _ => ClaimOutcome::Capacity,
        })
    }
    async fn approve_share(
        &self,
        id: Uuid,
        generation: i64,
        now_ms: i64,
    ) -> Result<MutationOutcome, StoreError> {
        let counts = self.sharing_txn(vec![stmt("UPDATE sharing_exports SET state='active',mutation_generation=mutation_generation+1,
            updated_at_ms=$1 WHERE id=$2 AND mutation_generation=$3 AND mutation_generation<9223372036854775807
            AND state='pending' AND pending_expires_at_ms>$1
            AND NOT EXISTS(SELECT 1 FROM sharing_invitations i,json_each(i.library_ids_json) j
                LEFT JOIN libraries l ON l.id=j.value WHERE i.id=sharing_exports.invitation_id
                AND (l.id IS NULL OR l.kind NOT IN ('movies','shows')))", vec![now_ms.into(), id.into(), generation.into()])]).await?;
        Ok(if counts[0] == 1 {
            MutationOutcome::Applied
        } else {
            MutationOutcome::Conflict
        })
    }
    async fn share_scope(
        &self,
        id: Uuid,
        generation: i64,
        ids: Vec<i64>,
        now_ms: i64,
    ) -> Result<MutationOutcome, StoreError> {
        libraries(&ids)?;
        let ids = json(&ids)?;
        // Compute authority loss before replacing links; mutation CAS remains
        // unchanged until the final statement. All four steps commit together.
        let guard =
            "EXISTS(SELECT 1 FROM sharing_exports e WHERE e.id=$1 AND e.mutation_generation=$2
            AND e.state='active' AND e.mutation_generation<9223372036854775807)
            AND NOT EXISTS(SELECT 1 FROM json_each($3) j LEFT JOIN libraries l ON l.id=j.value
                WHERE l.id IS NULL OR l.kind NOT IN ('movies','shows'))";
        let counts = self.sharing_txn(vec![
            stmt(&format!("UPDATE sharing_exports SET scope_generation=scope_generation+
                EXISTS(SELECT 1 FROM sharing_export_libraries l WHERE l.grant_id=$1 AND l.library_id NOT IN (SELECT value FROM json_each($3))),
                catalogue_generation=catalogue_generation+(
                  EXISTS(SELECT 1 FROM sharing_export_libraries l WHERE l.grant_id=$1 AND l.library_id NOT IN (SELECT value FROM json_each($3)))
                  OR EXISTS(SELECT 1 FROM json_each($3) j WHERE NOT EXISTS(SELECT 1 FROM sharing_export_libraries l WHERE l.grant_id=$1 AND l.library_id=j.value)))
                WHERE id=$1 AND {guard}"),vec![id.into(),generation.into(),ids.clone().into()]),
            stmt(&format!("DELETE FROM sharing_export_libraries WHERE grant_id=$1 AND {guard}
                AND library_id NOT IN (SELECT value FROM json_each($3))"), vec![id.into(),generation.into(),ids.clone().into()]),
            stmt(&format!("INSERT INTO sharing_export_libraries(grant_id,library_id) SELECT $1,value FROM json_each($3)
                WHERE {guard} ON CONFLICT DO NOTHING"), vec![id.into(),generation.into(),ids.clone().into()]),
            stmt(&format!("UPDATE sharing_exports SET mutation_generation=mutation_generation+1,updated_at_ms=$4
                WHERE id=$1 AND {guard}"),vec![id.into(),generation.into(),ids.into(),now_ms.into()]),
        ]).await?;
        Ok(if counts[3] == 1 {
            MutationOutcome::Applied
        } else {
            MutationOutcome::Conflict
        })
    }
    async fn revoke_share(&self, id: Uuid, now_ms: i64) -> Result<(), StoreError> {
        self.sharing_txn(vec![stmt("UPDATE sharing_exports SET state='revoked',scope_generation=scope_generation+1,
            mutation_generation=mutation_generation+1,updated_at_ms=$1 WHERE id=$2 AND state!='revoked'",vec![now_ms.into(),id.into()])]).await?;
        Ok(())
    }
    async fn rename_share_export(
        &self,
        id: Uuid,
        expected_name: &str,
        name: &str,
        now_ms: i64,
    ) -> Result<MutationOutcome, StoreError> {
        if name.is_empty()
            || name.trim() != name
            || name.len() > 128
            || name.chars().any(char::is_control)
            || expected_name.len() > 128
            || expected_name.chars().any(char::is_control)
            || now_ms < 0
        {
            return Err(invalid());
        }
        let counts = self.sharing_txn(vec![stmt(
            "UPDATE sharing_exports SET recipient_name=$1,mutation_generation=mutation_generation+1,updated_at_ms=$2 WHERE id=$3 AND recipient_name=$4 AND state IN ('pending','active') AND mutation_generation<9223372036854775807",
            vec![name.to_owned().into(), now_ms.into(), id.into(), expected_name.to_owned().into()],
        )]).await?;
        if counts[0] == 1 {
            return Ok(MutationOutcome::Applied);
        }
        let live = !self.sharing_read("SELECT '{}' AS payload FROM sharing_exports WHERE id=$1 AND state IN ('pending','active')", vec![id.into()]).await?.is_empty();
        Ok(if live {
            MutationOutcome::Conflict
        } else {
            MutationOutcome::NotFound
        })
    }
    async fn authorize_share(
        &self,
        hash: &str,
        library: Option<i64>,
        now_ms: i64,
    ) -> Result<Authorization, StoreError> {
        if !is_hash(hash) || library.is_some_and(|id| id < 0) {
            return Ok(Authorization::Denied);
        }
        let rows = self.sharing_read(&format!("SELECT {GRANT_JSON} AS payload FROM sharing_exports e WHERE e.token_hash=$1
            AND ($2<0 OR EXISTS(SELECT 1 FROM sharing_export_libraries l JOIN libraries b ON b.id=l.library_id
                WHERE l.grant_id=e.id AND l.library_id=$2 AND b.kind IN ('movies','shows')))"),
            vec![hash.to_owned().into(),library.unwrap_or(-1).into()]).await?;
        let Some(row) = rows.first() else {
            return Ok(Authorization::Denied);
        };
        let g: ExportGrant = decode(row)?;
        Ok(match g.state {
            GrantState::Active => Authorization::Allowed(g),
            GrantState::Pending if library.is_none() && g.pending_expires_at_ms > now_ms => {
                Authorization::Pending
            }
            _ => Authorization::Denied,
        })
    }
    async fn rotate_share(
        &self,
        id: Uuid,
        request: Uuid,
        old: &str,
        new: &str,
        now: i64,
    ) -> Result<MutationOutcome, StoreError> {
        if !is_hash(old)
            || !is_hash(new)
            || old == new
            || now.checked_add(ROTATION_TTL_MS).is_none()
        {
            return Err(invalid());
        }
        let counts = self.sharing_txn(vec![
            stmt("DELETE FROM sharing_rotations WHERE grant_id=$1 AND expires_at_ms<=$2", vec![id.into(),now.into()]),
            stmt("INSERT INTO sharing_rotations(grant_id,request_id,old_hash,new_hash,created_at_ms,expires_at_ms)
                SELECT $1,$2,$3,$4,$5,$6 WHERE EXISTS(SELECT 1 FROM sharing_exports WHERE id=$1 AND token_hash=$3
                AND state='active' AND max(credential_generation,mutation_generation)<9223372036854775807)
                ON CONFLICT DO NOTHING",vec![id.into(),request.into(),old.to_owned().into(),new.to_owned().into(),now.into(),(now+ROTATION_TTL_MS).into()]),
            stmt("UPDATE sharing_exports SET token_hash=$1,credential_generation=credential_generation+1,
                mutation_generation=mutation_generation+1,updated_at_ms=$2 WHERE id=$3 AND token_hash=$4 AND state='active'
                AND EXISTS(SELECT 1 FROM sharing_rotations WHERE grant_id=$3 AND request_id=$5 AND old_hash=$4 AND new_hash=$1 AND expires_at_ms>$2)",
                vec![new.to_owned().into(),now.into(),id.into(),old.to_owned().into(),request.into()]),
        ]).await?;
        if counts[2] == 1 || self.share_rotation_status(id, request, new, now).await? {
            Ok(MutationOutcome::Applied)
        } else {
            Ok(MutationOutcome::Conflict)
        }
    }
    async fn share_rotation_status(
        &self,
        id: Uuid,
        request: Uuid,
        hash: &str,
        now: i64,
    ) -> Result<bool, StoreError> {
        if !is_hash(hash) {
            return Ok(false);
        }
        Ok(!self.sharing_read("SELECT '{}' AS payload FROM sharing_rotations r JOIN sharing_exports e ON e.id=r.grant_id
            WHERE r.grant_id=$1 AND r.request_id=$2 AND (r.old_hash=$3 OR r.new_hash=$3)
            AND r.expires_at_ms>$4 AND e.state='active' AND e.token_hash=r.new_hash",vec![id.into(),request.into(),hash.to_owned().into(),now.into()]).await?.is_empty())
    }
    async fn create_share_import(&self, i: NewImport) -> Result<ImportOutcome, StoreError> {
        validate_endpoints(&i.endpoints)?;
        if i.source_name.len() > 128 || i.source_name.chars().any(char::is_control) || i.now_ms < 0
        {
            return Err(invalid());
        }
        let credential = i.credential.to_persist().map_err(|_| invalid())?.to_owned();
        let claim = i
            .claim_secret
            .to_persist()
            .map_err(|_| invalid())?
            .to_owned();
        let counts = self
            .sharing_txn(vec![stmt(
                CINEMA_IMPORT_INSERT,
                vec![
                    i.id.into(),
                    i.source.server_id.into(),
                    i.source.catalogue_epoch.into(),
                    i.source_name.into(),
                    i.claim_id.into(),
                    credential.into(),
                    claim.into(),
                    json(&i.endpoints)?.into(),
                    i.now_ms.into(),
                ],
            )])
            .await?;
        if counts[0] == 1 {
            return Ok(ImportOutcome::Created);
        }
        let rows=self.sharing_read("SELECT json_quote(id) AS payload FROM sharing_imports WHERE source_server_id=$1 AND catalogue_epoch=$2",
            vec![i.source.server_id.into(),i.source.catalogue_epoch.into()]).await?;
        match rows.first() {
            Some(row) => Ok(ImportOutcome::AlreadyImported(decode(row)?)),
            None => Ok(ImportOutcome::Capacity),
        }
    }
    async fn create_plex_import(
        &self,
        i: crate::plex_source::NewPlexImport,
        members: Option<&crate::plex_source::PlexSourceMembers>,
    ) -> Result<crate::plex_source::PlexImportOutcome, StoreError> {
        use crate::plex_source::{persist, PlexImportOutcome};
        if !i.valid() {
            return Err(invalid());
        }
        if self.sharing_is_replicated() != members.is_some() {
            return Ok(PlexImportOutcome::Unsupported);
        }
        let credential = persist(&i.credential)?;
        let token = persist(&i.token)?;
        let mut values: Vec<Value> = vec![
            i.id.into(),
            i.source.server_id.into(),
            i.source.catalogue_epoch.into(),
            i.source_name.into(),
            i.claim_id.into(),
            i.remote_grant_id.into(),
            credential.clone().into(),
            i.now_ms.into(),
            i.client_identifier.clone().into(),
        ];
        let floor = match members {
            Some(members) => {
                let Ok((guard, roster, cutoff, observed)) =
                    members.write_guard(i.now_ms, 10, 11, 12)
                else {
                    return Ok(PlexImportOutcome::Unsupported);
                };
                values.extend([roster.into(), cutoff.into(), observed.into()]);
                guard
            }
            None => "1".into(),
        };
        let row = format!("{PLEX_IMPORT_INSERT} AND NOT EXISTS(SELECT 1 FROM sharing_plex_imports WHERE client_identifier=$9) AND ({floor}) ON CONFLICT(source_server_id,catalogue_epoch) DO NOTHING");
        let adjunct = stmt(
            PLEX_ADJUNCT_INSERT,
            vec![
                i.id.into(),
                i.client_identifier.clone().into(),
                i.library_identity.into(),
                i.owner_kind.as_str().to_owned().into(),
                i.connections_json.into(),
                token.into(),
                i.linked_user_id.into(),
                i.now_ms.into(),
                credential.into(),
            ],
        );
        let switch = stmt(PLEX_SWITCH_ON, vec![i.id.into(), (i.now_ms / 1000).into()]);
        let counts = self
            .sharing_txn(vec![(row, values), adjunct, switch])
            .await?;
        if counts.first() == Some(&1) && counts.get(1) == Some(&1) {
            return Ok(PlexImportOutcome::Created);
        }
        let rows = self
            .sharing_read(
                "SELECT json_quote(import_id) AS payload FROM sharing_plex_imports WHERE client_identifier=$1",
                vec![i.client_identifier.into()],
            )
            .await?;
        if let Some(row) = rows.first() {
            return Ok(PlexImportOutcome::AlreadyImported(decode(row)?));
        }
        let full = self
            .sharing_read(
                "SELECT json_quote(1) AS payload WHERE (SELECT count(*) FROM sharing_imports WHERE state IN ('claiming','pending','active'))>=32 OR (SELECT count(*) FROM sharing_imports)>=64",
                vec![],
            )
            .await?;
        Ok(if full.is_empty() {
            PlexImportOutcome::Unsupported
        } else {
            PlexImportOutcome::Capacity
        })
    }
    async fn revive_plex_import(
        &self,
        r: crate::plex_source::RevivedPlexImport,
        members: Option<&crate::plex_source::PlexSourceMembers>,
    ) -> Result<crate::plex_source::PlexImportWrite, StoreError> {
        use crate::plex_source::{persist, PlexImportWrite};
        if !r.valid() {
            return Err(invalid());
        }
        if self.sharing_is_replicated() != members.is_some() {
            return Ok(PlexImportWrite::Unsupported);
        }
        let token = persist(&r.token)?;
        let mut values: Vec<Value> = vec![
            r.id.into(),
            r.catalogue_epoch.into(),
            r.source_name.into(),
            r.remote_grant_id.into(),
            r.now_ms.into(),
            r.client_identifier.clone().into(),
        ];
        let floor = match members {
            Some(members) => {
                let Ok((guard, roster, cutoff, observed)) = members.write_guard(r.now_ms, 7, 8, 9)
                else {
                    return Ok(PlexImportWrite::Unsupported);
                };
                values.extend([roster.into(), cutoff.into(), observed.into()]);
                guard
            }
            None => "1".into(),
        };
        // The row keeps its id, Source identity and claim; it comes back with
        // a new epoch and grant, moved generations, and no assignments (they
        // were deleted when it was disabled).
        let row = format!("UPDATE sharing_imports SET state='active',catalogue_epoch=$2,source_name=$3,remote_grant_id=$4,
            lifecycle_generation=lifecycle_generation+1,assignment_generation=assignment_generation+1,updated_at_ms=$5
            WHERE id=$1 AND state='disabled' AND lifecycle_generation<9223372036854775807 AND assignment_generation<9223372036854775807
            AND EXISTS(SELECT 1 FROM sharing_plex_imports WHERE import_id=$1 AND client_identifier=$6)
            AND NOT EXISTS(SELECT 1 FROM sharing_imports o WHERE o.id!=$1 AND o.source_server_id=sharing_imports.source_server_id AND o.catalogue_epoch=$2)
            AND (SELECT count(*) FROM sharing_imports WHERE state IN ('claiming','pending','active'))<32
            AND ({floor})");
        let adjunct = stmt(
            "UPDATE sharing_plex_imports SET library_identity=$2,owner_kind=$3,connections_json=$4,token_envelope=$5,linked_user_id=$6,updated_at_ms=$7
            WHERE import_id=$1 AND EXISTS(SELECT 1 FROM sharing_imports WHERE id=$1 AND state='active' AND catalogue_epoch=$8 AND updated_at_ms=$7)",
            vec![
                r.id.into(),
                r.library_identity.into(),
                r.owner_kind.as_str().to_owned().into(),
                r.connections_json.into(),
                token.into(),
                r.linked_user_id.into(),
                r.now_ms.into(),
                r.catalogue_epoch.into(),
            ],
        );
        let switch = stmt(PLEX_SWITCH_ON, vec![r.id.into(), (r.now_ms / 1000).into()]);
        let counts = self
            .sharing_txn(vec![(row, values), adjunct, switch])
            .await?;
        if counts.first() == Some(&1) && counts.get(1) == Some(&1) {
            return Ok(PlexImportWrite::Written);
        }
        let state = self
            .sharing_read(
                "SELECT json_object('state',state,'active',(SELECT count(*) FROM sharing_imports WHERE state IN ('claiming','pending','active'))) AS payload FROM sharing_imports WHERE id=$1",
                vec![r.id.into()],
            )
            .await?;
        let Some(row) = state.first() else {
            return Ok(PlexImportWrite::Conflict);
        };
        let row: serde_json::Value = serde_json::from_str(row).map_err(|_| invalid())?;
        Ok(if row["state"] != "disabled" {
            PlexImportWrite::Conflict
        } else if row["active"].as_i64().is_some_and(|n| n >= 32) {
            PlexImportWrite::Capacity
        } else if members.is_some() {
            PlexImportWrite::Unsupported
        } else {
            PlexImportWrite::Conflict
        })
    }
    async fn refresh_plex_import(
        &self,
        r: crate::plex_source::RefreshedPlexImport,
        members: Option<&crate::plex_source::PlexSourceMembers>,
    ) -> Result<crate::plex_source::PlexImportWrite, StoreError> {
        use crate::plex_source::{persist, PlexImportWrite};
        if !r.valid() {
            return Err(invalid());
        }
        if self.sharing_is_replicated() != members.is_some() {
            return Ok(PlexImportWrite::Unsupported);
        }
        let mut values: Vec<Value> = vec![
            r.id.into(),
            r.owner_kind.as_str().to_owned().into(),
            r.connections_json.into(),
            persist(&r.token)?.into(),
            r.now_ms.into(),
        ];
        let floor = match members {
            Some(members) => {
                let Ok((guard, roster, cutoff, observed)) = members.write_guard(r.now_ms, 6, 7, 8)
                else {
                    return Ok(PlexImportWrite::Unsupported);
                };
                values.extend([roster.into(), cutoff.into(), observed.into()]);
                guard
            }
            None => "1".into(),
        };
        let counts = self
            .sharing_txn(vec![(
                format!("UPDATE sharing_plex_imports SET owner_kind=$2,connections_json=$3,token_envelope=$4,updated_at_ms=max(updated_at_ms+1,$5)
                WHERE import_id=$1 AND EXISTS(SELECT 1 FROM sharing_imports WHERE id=$1 AND state='active') AND ({floor})"),
                values,
            )])
            .await?;
        if counts.first() == Some(&1) {
            return Ok(PlexImportWrite::Written);
        }
        // Zero rows: the import is no longer live, or a member is below the
        // floor. Tell them apart by reading.
        let live = self
            .sharing_read(
                "SELECT json_quote(1) AS payload FROM sharing_imports i JOIN sharing_plex_imports p ON p.import_id=i.id WHERE i.id=$1 AND i.state='active'",
                vec![r.id.into()],
            )
            .await?;
        Ok(if live.is_empty() || members.is_none() {
            PlexImportWrite::Conflict
        } else {
            PlexImportWrite::Unsupported
        })
    }
    async fn plex_imports(&self) -> Result<Vec<crate::plex_source::PlexImportRecord>, StoreError> {
        #[derive(serde::Deserialize)]
        struct Row {
            import_id: Uuid,
        }
        let rows = self
            .sharing_read(
                "SELECT json_object('import_id',import_id) AS payload FROM sharing_plex_imports ORDER BY import_id LIMIT 64",
                vec![],
            )
            .await?;
        let mut records = Vec::with_capacity(rows.len());
        for row in &rows {
            let row: Row = decode(row)?;
            if let Some(record) = self.plex_import(row.import_id).await? {
                records.push(record);
            }
        }
        Ok(records)
    }
    async fn plex_import(
        &self,
        id: Uuid,
    ) -> Result<Option<crate::plex_source::PlexImportRecord>, StoreError> {
        use crate::plex_source::{PlexImportRecord, PlexOwnerKind};
        #[derive(serde::Deserialize)]
        struct Row {
            client_identifier: String,
            library_identity: String,
            owner_kind: String,
            connections_json: String,
            token: String,
            linked_user_id: i64,
            updated_at_ms: i64,
        }
        let rows = self
            .sharing_read(
                "SELECT json_object('client_identifier',client_identifier,'library_identity',library_identity,'owner_kind',owner_kind,'connections_json',connections_json,'token',token_envelope,'linked_user_id',linked_user_id,'updated_at_ms',updated_at_ms) AS payload FROM sharing_plex_imports WHERE import_id=$1",
                vec![id.into()],
            )
            .await?;
        rows.first()
            .map(|row| {
                let row: Row = decode(row)?;
                Ok(PlexImportRecord {
                    import_id: id,
                    client_identifier: row.client_identifier,
                    library_identity: row.library_identity,
                    owner_kind: match row.owner_kind.as_str() {
                        "owned" => PlexOwnerKind::Owned,
                        "shared" => PlexOwnerKind::Shared,
                        _ => return Err(invalid()),
                    },
                    connections_json: row.connections_json,
                    token: SealedSecret::from_stored(row.token),
                    linked_user_id: row.linked_user_id,
                    updated_at_ms: row.updated_at_ms,
                })
            })
            .transpose()
    }
    async fn plex_server_epoch(
        &self,
        client_identifier: &str,
    ) -> Result<Option<crate::plex_source::PlexServerEpoch>, StoreError> {
        if !(1..=128).contains(&client_identifier.len()) {
            return Err(invalid());
        }
        let rows = self
            .sharing_read(
                "SELECT json_object('epoch',epoch,'sections',json(sections_json)) AS payload FROM plex_server_epochs WHERE client_identifier=$1",
                vec![client_identifier.to_owned().into()],
            )
            .await?;
        rows.first().map(|row| decode(row)).transpose()
    }
    async fn record_plex_server_epoch(
        &self,
        client_identifier: &str,
        expected: Option<&crate::plex_source::PlexServerEpoch>,
        next: &crate::plex_source::PlexServerEpoch,
        now_ms: i64,
        members: Option<&crate::plex_source::PlexSourceMembers>,
    ) -> Result<crate::plex_source::EpochWrite, StoreError> {
        use crate::plex_source::EpochWrite;
        if !(1..=128).contains(&client_identifier.len())
            || client_identifier.chars().any(char::is_control)
            || !next.valid()
            || expected.is_some_and(|e| !e.valid())
            || now_ms < 0
        {
            return Err(invalid());
        }
        if self.sharing_is_replicated() != members.is_some() {
            return Ok(EpochWrite::Unsupported);
        }
        // BTreeMap serialises in key order, so the stored text is canonical
        // and the compare below is exact.
        let sections = json(&next.sections)?;
        let mut values: Vec<Value> = vec![
            client_identifier.to_owned().into(),
            next.epoch.into(),
            sections.into(),
            now_ms.into(),
        ];
        let floor = |values: &mut Vec<Value>, first: usize| match members {
            Some(members) => {
                let Ok((guard, roster, cutoff, observed)) =
                    members.write_guard(now_ms, first, first + 1, first + 2)
                else {
                    return None;
                };
                values.extend([roster.into(), cutoff.into(), observed.into()]);
                Some(guard)
            }
            None => Some("1".into()),
        };
        let statement = match expected {
            None => {
                let Some(guard) = floor(&mut values, 5) else {
                    return Ok(EpochWrite::Unsupported);
                };
                format!("INSERT INTO plex_server_epochs(client_identifier,epoch,sections_json,updated_at_ms) SELECT $1,$2,$3,$4 WHERE ({guard}) ON CONFLICT(client_identifier) DO NOTHING")
            }
            Some(expected) => {
                values.push(expected.epoch.into());
                values.push(json(&expected.sections)?.into());
                let Some(guard) = floor(&mut values, 7) else {
                    return Ok(EpochWrite::Unsupported);
                };
                format!("UPDATE plex_server_epochs SET epoch=$2,sections_json=$3,updated_at_ms=$4 WHERE client_identifier=$1 AND epoch=$5 AND sections_json=$6 AND ({guard})")
            }
        };
        let counts = self.sharing_txn(vec![(statement, values)]).await?;
        if counts.first() == Some(&1) {
            return Ok(EpochWrite::Written);
        }
        // Zero rows: either another writer won, or a member is below the
        // floor. Tell them apart by reading.
        let current = self.plex_server_epoch(client_identifier).await?;
        Ok(if current.as_ref() != expected {
            EpochWrite::Conflict
        } else {
            EpochWrite::Unsupported
        })
    }
    async fn rename_share_import(
        &self,
        id: Uuid,
        expected_name: &str,
        name: &str,
        now_ms: i64,
    ) -> Result<MutationOutcome, StoreError> {
        if name.is_empty()
            || name.trim() != name
            || name.len() > 128
            || name.chars().any(char::is_control)
            || expected_name.len() > 128
            || expected_name.chars().any(char::is_control)
            || now_ms < 0
        {
            return Err(invalid());
        }
        let counts = self.sharing_txn(vec![stmt(
            "UPDATE sharing_imports SET source_name=$1,updated_at_ms=$2 WHERE id=$3 AND source_name=$4",
            vec![name.to_owned().into(), now_ms.into(), id.into(), expected_name.to_owned().into()],
        )]).await?;
        if counts[0] == 1 {
            Ok(MutationOutcome::Applied)
        } else if self.sharing_import(id).await?.is_some() {
            Ok(MutationOutcome::Conflict)
        } else {
            Ok(MutationOutcome::NotFound)
        }
    }
    async fn re_pair_share_import(
        &self,
        i: NewImport,
        generation: i64,
    ) -> Result<MutationOutcome, StoreError> {
        validate_endpoints(&i.endpoints)?;
        if generation < 1
            || i.now_ms < 0
            || i.source_name.len() > 128
            || i.source_name.chars().any(char::is_control)
        {
            return Err(invalid());
        }
        let credential = i.credential.to_persist().map_err(|_| invalid())?.to_owned();
        let claim = i
            .claim_secret
            .to_persist()
            .map_err(|_| invalid())?
            .to_owned();
        let counts = self.sharing_txn(vec![
            stmt("DELETE FROM sharing_import_rotations WHERE import_id=$1 AND EXISTS(SELECT 1 FROM sharing_imports WHERE id=$1 AND lifecycle_generation=$2 AND lifecycle_generation<9223372036854775807 AND endpoint_generation<9223372036854775807 AND assignment_generation<9223372036854775807 AND source_server_id=$3 AND catalogue_epoch=$4)", vec![i.id.into(), generation.into(), i.source.server_id.into(), i.source.catalogue_epoch.into()]),
            stmt("UPDATE sharing_imports SET claim_id=$1,credential_envelope=$2,claim_envelope=$3,endpoints_json=$4,remote_grant_id=NULL,state='claiming',lifecycle_generation=lifecycle_generation+1,endpoint_generation=endpoint_generation+1,assignment_generation=assignment_generation+1,observed_scope_generation=NULL,observed_credential_generation=NULL,observed_catalogue_generation=NULL,observed_endpoint_revision=NULL,updated_at_ms=$5 WHERE id=$6 AND lifecycle_generation=$7 AND lifecycle_generation<9223372036854775807 AND endpoint_generation<9223372036854775807 AND assignment_generation<9223372036854775807 AND source_server_id=$8 AND catalogue_epoch=$9", vec![i.claim_id.into(), credential.into(), claim.into(), json(&i.endpoints)?.into(), i.now_ms.into(), i.id.into(), generation.into(), i.source.server_id.into(), i.source.catalogue_epoch.into()]),
        ]).await?;
        Ok(if counts[1] == 1 {
            MutationOutcome::Applied
        } else {
            MutationOutcome::Conflict
        })
    }
    async fn settle_share_claim(
        &self,
        id: Uuid,
        grant: Uuid,
        active: bool,
        now: i64,
    ) -> Result<MutationOutcome, StoreError> {
        let counts=self.sharing_txn(vec![stmt("UPDATE sharing_imports SET remote_grant_id=$1,state=$2,
            claim_envelope=NULL,updated_at_ms=$3 WHERE id=$4 AND state IN ('claiming','pending') AND (remote_grant_id IS NULL OR remote_grant_id=$1)",
            vec![grant.into(),if active { "active".to_owned() } else { "pending".to_owned() }.into(),now.into(),id.into()])]).await?;
        Ok(if counts[0] == 1 {
            MutationOutcome::Applied
        } else {
            MutationOutcome::Conflict
        })
    }
    async fn settle_share_import_response(
        &self,
        r: ImportClaimReceipt,
    ) -> Result<MutationOutcome, StoreError> {
        let credential = r.credential.to_persist().map_err(|_| invalid())?.to_owned();
        let counts=self.sharing_txn(vec![stmt("UPDATE sharing_imports SET remote_grant_id=$1,state=$2,claim_envelope=NULL,credential_envelope=$7,updated_at_ms=$3 WHERE id=$4 AND claim_id=$5 AND lifecycle_generation=$6 AND state IN ('claiming','pending') AND (remote_grant_id IS NULL OR remote_grant_id=$1)",vec![r.grant_id.into(),if r.active {"active".to_owned()}else{"pending".to_owned()}.into(),r.now_ms.into(),r.import_id.into(),r.claim_id.into(),r.lifecycle_generation.into(),credential.into()])]).await?;
        Ok(if counts[0] == 1 {
            MutationOutcome::Applied
        } else {
            MutationOutcome::Conflict
        })
    }
    async fn settle_current_share_claim(
        &self,
        id: Uuid,
        claim: Uuid,
        lifecycle: i64,
        grant: Uuid,
        active: bool,
        now: i64,
    ) -> Result<MutationOutcome, StoreError> {
        let counts = self.sharing_txn(vec![stmt("UPDATE sharing_imports SET remote_grant_id=$1,state=$2,claim_envelope=NULL,updated_at_ms=$3 WHERE id=$4 AND claim_id=$5 AND lifecycle_generation=$6 AND state IN ('claiming','pending') AND (remote_grant_id IS NULL OR remote_grant_id=$1)",vec![grant.into(),if active {"active".to_owned()}else{"pending".to_owned()}.into(),now.into(),id.into(),claim.into(),lifecycle.into()])]).await?;
        Ok(if counts[0] == 1 {
            MutationOutcome::Applied
        } else {
            MutationOutcome::Conflict
        })
    }
    async fn fail_current_share_claim(
        &self,
        id: Uuid,
        claim: Uuid,
        lifecycle: i64,
        now: i64,
    ) -> Result<MutationOutcome, StoreError> {
        let counts = self.sharing_txn(vec![stmt("UPDATE sharing_imports SET state='revoked',claim_envelope=NULL,lifecycle_generation=lifecycle_generation+1,updated_at_ms=$1 WHERE id=$2 AND claim_id=$3 AND lifecycle_generation=$4 AND lifecycle_generation<9223372036854775807 AND state IN ('claiming','pending')",vec![now.into(),id.into(),claim.into(),lifecycle.into()])]).await?;
        Ok(if counts[0] == 1 {
            MutationOutcome::Applied
        } else {
            MutationOutcome::Conflict
        })
    }
    async fn assign_share_viewers(
        &self,
        id: Uuid,
        generation: i64,
        assignments: Vec<Assignment>,
        now: i64,
    ) -> Result<MutationOutcome, StoreError> {
        if assignments.len() > MAX_LIBRARIES * 256
            || assignments.iter().any(|a| a.user_id < 0)
            || assignments
                .iter()
                .map(|a| (&a.library_id, a.user_id))
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                != assignments.len()
            || assignments
                .iter()
                .fold(std::collections::BTreeMap::new(), |mut counts, a| {
                    *counts.entry(&a.library_id).or_insert(0_usize) += 1;
                    counts
                })
                .values()
                .any(|count| *count > 256)
            || assignments
                .iter()
                .map(|a| &a.library_id)
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                > MAX_LIBRARIES
        {
            return Err(invalid());
        }
        let data = json(&assignments)?;
        let guard="EXISTS(SELECT 1 FROM sharing_imports WHERE id=$1 AND assignment_generation=$2 AND assignment_generation<9223372036854775807
            AND state IN ('active','pending')) AND NOT EXISTS(SELECT 1 FROM json_each($3) j LEFT JOIN users u ON u.id=json_extract(j.value,'$.user_id') WHERE u.id IS NULL)";
        let mut statements = Vec::new();
        // Generate viewer identity once for the current user lifetime; deletion cascades.
        for a in &assignments {
            statements.push(stmt(&format!("INSERT INTO sharing_viewers(user_id,viewer_id) SELECT $4,$5 WHERE {guard} ON CONFLICT(user_id) DO NOTHING"),
                vec![id.into(),generation.into(),data.clone().into(),a.user_id.into(),Uuid::new_v4().into()]));
        }
        statements.push(stmt(
            &format!("DELETE FROM sharing_assignments WHERE import_id=$1 AND {guard}"),
            vec![id.into(), generation.into(), data.clone().into()],
        ));
        statements.push(stmt(&format!("INSERT INTO sharing_assignments(import_id,remote_library_id,user_id,enabled)
            SELECT $1,json_extract(value,'$.library_id'),json_extract(value,'$.user_id'),1 FROM json_each($3) WHERE {guard}"),
            vec![id.into(),generation.into(),data.clone().into()]));
        statements.push(stmt(&format!("UPDATE sharing_imports SET assignment_generation=assignment_generation+1,updated_at_ms=$4 WHERE id=$1 AND {guard}"),
            vec![id.into(),generation.into(),data.into(),now.into()]));
        let counts = self.sharing_txn(statements).await?;
        Ok(if counts.last() == Some(&1) {
            MutationOutcome::Applied
        } else {
            MutationOutcome::Conflict
        })
    }
    async fn authorize_share_viewer(
        &self,
        id: Uuid,
        library: SourceId,
        user: i64,
    ) -> Result<Option<String>, StoreError> {
        let rows=self.sharing_read("SELECT json_quote(v.viewer_id) AS payload FROM sharing_assignments a JOIN sharing_imports i ON i.id=a.import_id
            JOIN sharing_viewers v ON v.user_id=a.user_id JOIN users u ON u.id=v.user_id
            WHERE a.import_id=$1 AND a.remote_library_id=$2 AND a.user_id=$3 AND a.enabled=1 AND i.state='active'",
            vec![id.into(),library.as_str().to_owned().into(),user.into()]).await?;
        match rows.first() {
            Some(row) => Ok(Some(viewer_key(id, decode(row)?))),
            None => Ok(None),
        }
    }
    async fn disable_share_import(&self, id: Uuid, now: i64) -> Result<(), StoreError> {
        // Deleting here and dismissing an ended notice both hide the row. A
        // row this side deleted keeps `remote_grant_id` until the Source has
        // been told (the durable end outbox); one the Source ended needs no
        // message. Viewer assignments go with the share.
        self.sharing_txn(vec![
            stmt("UPDATE sharing_imports SET state='disabled',remote_grant_id=CASE WHEN state='revoked' THEN NULL ELSE remote_grant_id END,
            lifecycle_generation=lifecycle_generation+1,assignment_generation=assignment_generation+1,
            updated_at_ms=$1 WHERE id=$2 AND state!='disabled' AND lifecycle_generation<9223372036854775807 AND assignment_generation<9223372036854775807",vec![now.into(),id.into()]),
            stmt("DELETE FROM sharing_assignments WHERE import_id=$1 AND EXISTS(SELECT 1 FROM sharing_imports WHERE id=$1 AND state='disabled')",vec![id.into()]),
        ]).await?;
        Ok(())
    }
    async fn end_share_import_by_source(
        &self,
        id: Uuid,
        lifecycle: i64,
        now: i64,
    ) -> Result<MutationOutcome, StoreError> {
        if lifecycle < 1 || now < 0 {
            return Err(invalid());
        }
        let counts = self.sharing_txn(vec![
            stmt("UPDATE sharing_imports SET state='revoked',lifecycle_generation=lifecycle_generation+1,updated_at_ms=$1 WHERE id=$2 AND state='active' AND lifecycle_generation=$3 AND lifecycle_generation<9223372036854775807",vec![now.into(),id.into(),lifecycle.into()]),
            stmt("DELETE FROM sharing_import_rotations WHERE import_id=$1 AND EXISTS(SELECT 1 FROM sharing_imports WHERE id=$1 AND state='revoked')",vec![id.into()]),
        ]).await?;
        Ok(if counts[0] == 1 {
            MutationOutcome::Applied
        } else {
            MutationOutcome::Conflict
        })
    }
    async fn settle_share_import_end(&self, id: Uuid, grant: Uuid) -> Result<(), StoreError> {
        self.sharing_txn(vec![
            stmt("DELETE FROM sharing_import_rotations WHERE import_id=$1 AND EXISTS(SELECT 1 FROM sharing_imports WHERE id=$1 AND state='disabled' AND remote_grant_id=$2)",vec![id.into(),grant.into()]),
            stmt("UPDATE sharing_imports SET remote_grant_id=NULL WHERE id=$1 AND state='disabled' AND remote_grant_id=$2",vec![id.into(),grant.into()]),
        ]).await?;
        Ok(())
    }
    async fn sharing_import_end_rotation(
        &self,
        id: Uuid,
    ) -> Result<Option<SealedSecret>, StoreError> {
        let rows = self.sharing_read("SELECT json_quote(r.credential_envelope) AS payload FROM sharing_import_rotations r JOIN sharing_imports i ON i.id=r.import_id WHERE r.import_id=$1 AND i.state='disabled' AND i.remote_grant_id IS NOT NULL", vec![id.into()]).await?;
        rows.first()
            .map(|row| decode::<String>(row).map(SealedSecret::from_stored))
            .transpose()
    }
    async fn end_share_by_recipient(
        &self,
        hash: &str,
        now_ms: i64,
    ) -> Result<RecipientEndOutcome, StoreError> {
        if !is_hash(hash) || now_ms < 0 {
            return Ok(RecipientEndOutcome::NotFound);
        }
        // Everything revoke does, so open streams stop on the same bound.
        let counts = self.sharing_txn(vec![
            stmt("UPDATE sharing_exports SET state='disabled',scope_generation=scope_generation+1,mutation_generation=mutation_generation+1,updated_at_ms=$1 WHERE token_hash=$2 AND state IN ('pending','active') AND scope_generation<9223372036854775807 AND mutation_generation<9223372036854775807",vec![now_ms.into(),hash.to_owned().into()]),
            stmt("DELETE FROM sharing_rotations WHERE grant_id IN (SELECT id FROM sharing_exports WHERE token_hash=$1 AND state='disabled')",vec![hash.to_owned().into()]),
        ]).await?;
        if counts[0] == 1 {
            return Ok(RecipientEndOutcome::Ended);
        }
        let known = !self
            .sharing_read(
                "SELECT '{}' AS payload FROM sharing_exports WHERE token_hash=$1",
                vec![hash.to_owned().into()],
            )
            .await?
            .is_empty();
        Ok(if known {
            RecipientEndOutcome::AlreadyEnded
        } else {
            RecipientEndOutcome::NotFound
        })
    }
    async fn sharing_recipient_ended_exports(&self) -> Result<Vec<ExportSummary>, StoreError> {
        let rows = self.sharing_read(&format!("SELECT {EXPORT_SUMMARY_JSON} AS payload FROM sharing_exports e JOIN sharing_invitations i ON i.id=e.invitation_id JOIN sharing_identity s ON s.singleton=1 WHERE e.state='disabled' ORDER BY e.updated_at_ms DESC,e.id LIMIT 32"), vec![]).await?;
        rows.iter().map(|row| export_summary(row)).collect()
    }
    async fn sharing_import_rotation(
        &self,
        id: Uuid,
    ) -> Result<Option<StoredImportRotation>, StoreError> {
        #[derive(serde::Deserialize)]
        struct Row {
            request_id: Uuid,
            credential: String,
            expires_at_ms: i64,
        }
        let rows = self.sharing_read("SELECT json_object('request_id',r.request_id,'credential',r.credential_envelope,'expires_at_ms',r.expires_at_ms) AS payload FROM sharing_import_rotations r JOIN sharing_imports i ON i.id=r.import_id WHERE r.import_id=$1 AND i.state='active'",vec![id.into()]).await?;
        rows.first()
            .map(|row| {
                let row: Row = decode(row)?;
                Ok(StoredImportRotation {
                    request_id: row.request_id,
                    credential: SealedSecret::from_stored(row.credential),
                    expires_at_ms: row.expires_at_ms,
                })
            })
            .transpose()
    }
    async fn begin_share_import_rotation(
        &self,
        r: ImportRotation,
    ) -> Result<MutationOutcome, StoreError> {
        if r.now_ms < 0
            || r.now_ms.checked_add(ROTATION_TTL_MS).is_none()
            || r.lifecycle_generation < 1
        {
            return Err(invalid());
        }
        let envelope = r.credential.to_persist().map_err(|_| invalid())?.to_owned();
        self.sharing_txn(vec![stmt("INSERT INTO sharing_import_rotations(import_id,request_id,credential_envelope,created_at_ms,expires_at_ms)
            SELECT $1,$2,$3,$4,$5 WHERE EXISTS(SELECT 1 FROM sharing_imports WHERE id=$1 AND lifecycle_generation=$6 AND state='active')
            ON CONFLICT(import_id) DO NOTHING",vec![r.import_id.into(),r.request_id.into(),envelope.clone().into(),r.now_ms.into(),(r.now_ms+ROTATION_TTL_MS).into(),r.lifecycle_generation.into()])]).await?;
        let rows=self.sharing_read("SELECT '{}' AS payload FROM sharing_import_rotations r JOIN sharing_imports i ON i.id=r.import_id
            WHERE r.import_id=$1 AND r.request_id=$2 AND r.credential_envelope=$3 AND i.lifecycle_generation=$4 AND i.state='active' AND r.expires_at_ms>$5",
            vec![r.import_id.into(),r.request_id.into(),envelope.into(),r.lifecycle_generation.into(),r.now_ms.into()]).await?;
        Ok(if rows.is_empty() {
            MutationOutcome::Conflict
        } else {
            MutationOutcome::Applied
        })
    }
    async fn commit_share_import_rotation(
        &self,
        id: Uuid,
        request: Uuid,
        lifecycle: i64,
        credential_generation: i64,
        credential: SealedSecret,
        now: i64,
    ) -> Result<MutationOutcome, StoreError> {
        if credential_generation < 1 {
            return Err(invalid());
        }
        let envelope = credential.to_persist().map_err(|_| invalid())?.to_owned();
        let counts=self.sharing_txn(vec![
            stmt("UPDATE sharing_imports SET credential_envelope=$6,
                observed_credential_generation=$3,updated_at_ms=$4 WHERE id=$1 AND lifecycle_generation=$5 AND state='active'
                AND (observed_credential_generation IS NULL OR observed_credential_generation<$3)
                AND EXISTS(SELECT 1 FROM sharing_import_rotations WHERE import_id=$1 AND request_id=$2)",
                vec![id.into(),request.into(),credential_generation.into(),now.into(),lifecycle.into(),envelope.into()]),
            stmt("DELETE FROM sharing_import_rotations WHERE import_id=$1 AND request_id=$2
                AND EXISTS(SELECT 1 FROM sharing_imports WHERE id=$1 AND lifecycle_generation=$3 AND state='active' AND observed_credential_generation=$4)",
                vec![id.into(),request.into(),lifecycle.into(),credential_generation.into()]),
        ]).await?;
        if counts[0] == 1 {
            return Ok(MutationOutcome::Applied);
        }
        // Confirming a recovered receipt is idempotent. The caller supplies a
        // verified remote generation, never a locally invented rotation result.
        let rows=self.sharing_read("SELECT '{}' AS payload FROM sharing_imports WHERE id=$1 AND lifecycle_generation=$2 AND state='active' AND observed_credential_generation=$3",
            vec![id.into(),lifecycle.into(),credential_generation.into()]).await?;
        Ok(if rows.is_empty() {
            MutationOutcome::Conflict
        } else {
            MutationOutcome::Applied
        })
    }
    async fn sharing_sealed_census(&self) -> Result<SealedRowCensus, StoreError> {
        let rows = self.sharing_read("SELECT json_object('purpose','credential','values',json_array(credential_envelope,claim_envelope)) AS payload FROM sharing_imports
            UNION ALL SELECT json_object('purpose','rotation','values',json_array(credential_envelope)) AS payload FROM sharing_import_rotations
            UNION ALL SELECT json_object('purpose','plex-import','values',json_array(token_envelope)) AS payload FROM sharing_plex_imports
            UNION ALL SELECT json_object('purpose','upstream','values',json_array(capability_envelope)) AS payload FROM sharing_relay_upstream WHERE capability_envelope IS NOT NULL
            UNION ALL SELECT json_object('purpose','upstream','values',json_array(dispatch_envelope)) AS payload FROM sharing_relay_upstream WHERE dispatch_envelope IS NOT NULL AND dispatch_envelope<>'none'",vec![]).await?;
        let mut census = SealedRowCensus::default();
        for row in rows {
            let v: serde_json::Value = decode(&row)?;
            let envelopes: Vec<_> = v["values"]
                .as_array()
                .ok_or_else(invalid)?
                .iter()
                .filter_map(|s| s.as_str())
                .map(SealedSecret::from_stored)
                .collect();
            census.observe_envelopes(
                v["purpose"].as_str().ok_or_else(invalid)?,
                &envelopes.iter().collect::<Vec<_>>(),
            );
        }
        for envelope in revision_key_envelopes(self.sharing_revision_key_rows().await?)? {
            census.observe_envelopes("catalogue-revision", &[&envelope]);
        }
        for envelope in revision_key_envelopes(self.sharing_file_locator_key_rows().await?)? {
            census.observe_envelopes("file-locator", &[&envelope]);
        }
        for archived in
            super::sharing_purpose_keys::archive_rows(self.sharing_purpose_archive_rows().await?)?
        {
            census.observe_envelopes("sharing-purpose-archive", &[&archived.sealed()]);
        }
        Ok(census)
    }
}

const EXPORT_SUMMARY_JSON: &str = "json_object('grant',json_object('id',e.id,'recipient_server_id',e.recipient_server_id,'state',e.state,'scope_generation',e.scope_generation,'credential_generation',e.credential_generation,'catalogue_generation',e.catalogue_generation,'mutation_generation',e.mutation_generation,'pending_expires_at_ms',e.pending_expires_at_ms),'recipient_name',e.recipient_name,'invitation_id',e.invitation_id,'claim_id',i.claim_id,'library_ids',json((SELECT json_group_array(CAST(library_id AS TEXT)) FROM (SELECT library_id FROM sharing_export_libraries WHERE grant_id=e.id ORDER BY library_id))),'source_server_id',s.server_id,'verifier',e.token_hash)";
/// The Cinema import insert. Its text is pinned by `store::cinema_goldens`:
/// Plex imports use their own statement and never edit this one.
pub(super) const CINEMA_IMPORT_INSERT: &str = "INSERT INTO sharing_imports(id,source_server_id,catalogue_epoch,source_name,claim_id,
            credential_envelope,claim_envelope,endpoints_json,assignment_generation,lifecycle_generation,endpoint_generation,
            state,created_at_ms,updated_at_ms) SELECT $1,$2,$3,$4,$5,$6,$7,$8,1,1,1,'claiming',$9,$9
            WHERE (SELECT count(*) FROM sharing_imports WHERE state IN ('claiming','pending','active'))<32 AND (SELECT count(*) FROM sharing_imports)<64 ON CONFLICT(source_server_id,catalogue_epoch) DO NOTHING";
/// A Plex import is an ordinary active row with no claim and no endpoints; its
/// transport lives in the `sharing_plex_imports` adjunct (Plex plan §3.4).
const PLEX_IMPORT_INSERT: &str = "INSERT INTO sharing_imports(id,source_server_id,catalogue_epoch,source_name,claim_id,remote_grant_id,
            credential_envelope,claim_envelope,endpoints_json,assignment_generation,lifecycle_generation,endpoint_generation,
            state,created_at_ms,updated_at_ms) SELECT $1,$2,$3,$4,$5,$6,$7,NULL,'[]',1,1,1,'active',$8,$8
            WHERE (SELECT count(*) FROM sharing_imports WHERE state IN ('claiming','pending','active'))<32 AND (SELECT count(*) FROM sharing_imports)<64";
/// A Plex import create turns Plex serving on, in the same transaction.
const PLEX_SWITCH_ON: &str =
    "INSERT INTO settings(key,value,updated_at) SELECT 'plex_source_enabled','true',$2
            WHERE EXISTS(SELECT 1 FROM sharing_plex_imports WHERE import_id=$1)
            ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at";
/// Only beside the row the same transaction just wrote.
const PLEX_ADJUNCT_INSERT: &str = "INSERT INTO sharing_plex_imports(import_id,client_identifier,library_identity,owner_kind,connections_json,token_envelope,linked_user_id,updated_at_ms)
            SELECT $1,$2,$3,$4,$5,$6,$7,$8 WHERE EXISTS(SELECT 1 FROM sharing_imports WHERE id=$1 AND credential_envelope=$9 AND claim_envelope IS NULL AND created_at_ms=$8)
            AND NOT EXISTS(SELECT 1 FROM sharing_plex_imports WHERE import_id=$1)";
const IMPORT_SUMMARY_JSON: &str = "json_object('id',i.id,'source_server_id',i.source_server_id,'catalogue_epoch',i.catalogue_epoch,'source_name',i.source_name,'claim_id',i.claim_id,'remote_grant_id',i.remote_grant_id,'state',i.state,'assignment_generation',i.assignment_generation,'lifecycle_generation',i.lifecycle_generation,'endpoint_generation',i.endpoint_generation,'observed_endpoint_revision',i.observed_endpoint_revision,'endpoints',json(i.endpoints_json),'kind',CASE WHEN EXISTS(SELECT 1 FROM sharing_plex_imports p WHERE p.import_id=i.id) THEN 'plex' ELSE 'cinema' END)";
fn export_summary(row: &str) -> Result<ExportSummary, StoreError> {
    #[derive(serde::Deserialize)]
    struct Row {
        grant: ExportGrant,
        recipient_name: String,
        invitation_id: Uuid,
        claim_id: Uuid,
        library_ids: Vec<SourceId>,
        source_server_id: Uuid,
        verifier: String,
    }
    let row: Row = decode(row)?;
    Ok(ExportSummary {
        pairing_code: pairing_code(
            row.source_server_id,
            row.grant.recipient_server_id,
            row.invitation_id,
            row.claim_id,
            &row.verifier,
        ),
        grant: row.grant,
        recipient_name: row.recipient_name,
        invitation_id: row.invitation_id,
        claim_id: row.claim_id,
        library_ids: row.library_ids,
    })
}

/// A restored image can contain an older revocation state. Retain ciphertext
/// and private history, but fence all traffic and require explicit re-pairing.
#[cfg(any(test, feature = "hiqlite-store"))]
pub(crate) fn fence_restored_sharing(connection: &rusqlite::Connection) -> Result<(), StoreError> {
    let tx = connection.unchecked_transaction()?;
    fence_restored_sharing_within(&tx)?;
    tx.commit()?;
    Ok(())
}

/// The same fence inside a caller's open transaction, so a restore can commit
/// it atomically with the image's new storage generation.
pub(crate) fn fence_restored_sharing_within(tx: &rusqlite::Connection) -> Result<(), StoreError> {
    let exists: i64 = tx.query_row(
        "SELECT count(*) FROM sqlite_master WHERE type='table' AND name='sharing_identity'",
        [],
        |r| r.get(0),
    )?;
    if exists == 0 {
        return Ok(());
    }
    super::sharing_purpose_keys::archive_for_restore(tx)?;
    tx.execute("INSERT INTO settings(key,value,updated_at) VALUES('sharing_enabled','false',unixepoch()) ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at",[])?;
    // A restored cluster has Plex off too until an admin turns it back on.
    tx.execute("INSERT INTO settings(key,value,updated_at) VALUES('plex_source_enabled','false',unixepoch()) ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at",[])?;
    tx.execute("UPDATE sharing_exports SET state='revoked',scope_generation=scope_generation+1,mutation_generation=mutation_generation+1 WHERE state!='revoked'",[])?;
    tx.execute(
        "UPDATE sharing_invitations SET state='cancelled' WHERE state='open'",
        [],
    )?;
    tx.execute("UPDATE sharing_imports SET state='disabled',lifecycle_generation=lifecycle_generation+1 WHERE state NOT IN ('disabled','revoked')",[])?;
    tx.execute("UPDATE sharing_delivery_grants SET state='revoked'", [])?;
    // The servers of the backup may still run: a copy that took them for
    // departed would delete their Tailscale devices.
    tx.execute(
        "DELETE FROM settings WHERE substr(key,1,length(?1))=?1",
        [crate::sharing::NETWORK_DEVICE_PREFIX],
    )?;
    // Preserve sharing_ingress_custody unchanged: restored boot/route metadata
    // cannot mint actual closure or adopt an old accepted driver. Its full
    // owner identity remains fenced, while disable/re-pair prevents new use.
    tx.execute("DELETE FROM sharing_identity", [])?;
    Ok(())
}

fn assignment_snapshot(
    id: Uuid,
    rows: Vec<String>,
) -> Result<Option<ImportAssignmentSnapshot>, StoreError> {
    #[derive(serde::Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Row {
        import_id: String,
        server_id: String,
        catalogue_epoch: String,
        lifecycle_generation: i64,
        expected_assignment_generation: i64,
        state: String,
        library_id: Option<SourceId>,
        user_id: Option<i64>,
        enabled: Option<i64>,
        user_exists: i64,
    }
    fn canonical(value: &str) -> Result<Uuid, StoreError> {
        let uuid = Uuid::parse_str(value).map_err(|_| invalid())?;
        if uuid.is_nil() || uuid.to_string() != value {
            return Err(invalid());
        }
        Ok(uuid)
    }
    if rows.len() > MAX_LIBRARIES * 256 {
        return Err(invalid());
    }
    let mut snapshot = None;
    let mut groups = std::collections::BTreeMap::<SourceId, std::collections::BTreeSet<i64>>::new();
    let mut empty = false;
    let row_count = rows.len();
    for raw in rows {
        let row: Row = decode(&raw)?;
        let metadata = ImportAssignmentSnapshot {
            import_id: canonical(&row.import_id)?,
            server_id: canonical(&row.server_id)?,
            catalogue_epoch: canonical(&row.catalogue_epoch)?,
            lifecycle_generation: row.lifecycle_generation,
            expected_assignment_generation: row.expected_assignment_generation,
            state: row.state,
            assignments: vec![],
        };
        if metadata.import_id != id
            || metadata.lifecycle_generation < 1
            || metadata.expected_assignment_generation < 1
            || !matches!(
                metadata.state.as_str(),
                "claiming" | "pending" | "active" | "disabled" | "revoked"
            )
            || snapshot.as_ref().is_some_and(|old| old != &metadata)
        {
            return Err(invalid());
        }
        snapshot.get_or_insert(metadata);
        match (row.library_id, row.user_id, row.enabled, row.user_exists) {
            (None, None, None, 0) if row_count == 1 => empty = true,
            (Some(library), Some(user), Some(1), 1) if user >= 0 && !empty => {
                let users = groups.entry(library).or_default();
                if !users.insert(user) || users.len() > 256 || groups.len() > MAX_LIBRARIES {
                    return Err(invalid());
                }
            }
            _ => return Err(invalid()),
        }
    }
    if let Some(snapshot) = snapshot.as_mut() {
        snapshot.assignments = groups
            .into_iter()
            .map(|(library_id, users)| ImportAssignmentGroup {
                library_id,
                user_ids: users.into_iter().collect(),
            })
            .collect();
    }
    Ok(snapshot)
}

#[cfg(test)]
mod assignment_snapshot_tests {
    use super::*;
    #[cfg(feature = "hiqlite-store")]
    use rusqlite::OptionalExtension;
    #[cfg(feature = "hiqlite-store")]
    #[test]
    fn sharing_restore_fence_uses_required_setting_timestamp_and_preserves_custody() {
        for existing in [false, true] {
            let directory = tempfile::tempdir().expect("offline restored-image directory");
            let path = directory.path().join("restored.sqlite");
            drop(crate::store::SqliteStore::open(&path).expect("actual current production schema"));
            let connection = rusqlite::Connection::open(&path).expect("offline restored image");
            connection
                .pragma_update(None, "foreign_keys", "ON")
                .expect("actual foreign keys");
            // The replicated archive has no SQLite convenience DEFAULT: use
            // the actual bootstrap declaration that created the live image.
            let settings_schema = super::super::hiqlite::AUTH_SCHEMA
                .split(';')
                .find(|statement| statement.contains("CREATE TABLE IF NOT EXISTS settings ("))
                .expect("actual replicated settings declaration");
            connection
                .execute_batch("DROP TABLE settings")
                .expect("replace SQLite convenience layout");
            connection
                .execute_batch(settings_schema)
                .expect("actual replicated settings layout");
            let default: Option<String> = connection
                .query_row(
                    "SELECT dflt_value FROM pragma_table_info('settings') WHERE name='updated_at'",
                    [],
                    |row| row.get(0),
                )
                .expect("replicated timestamp has no default");
            assert!(default.is_none());
            let required: i64 = connection
                .query_row(
                    "SELECT [notnull] FROM pragma_table_info('settings') WHERE name='updated_at'",
                    [],
                    |row| row.get(0),
                )
                .expect("actual timestamp column");
            assert_eq!(required, 1);
            connection
                .execute("DELETE FROM settings WHERE key='sharing_enabled'", [])
                .expect("absent setting case");
            if existing {
                connection.execute("INSERT INTO settings(key,value,updated_at) VALUES('sharing_enabled','1',1)", []).expect("existing actual setting");
            }
            connection.execute_batch(
                "INSERT INTO sharing_identity VALUES(1,'old-server','old-epoch',1);
                 INSERT INTO sharing_invitations(id,token_hash,library_ids_json,created_at_ms,expires_at_ms,state)
                   VALUES('invite','invitation-hash','[]',1,2,'open');
                 INSERT INTO sharing_exports VALUES('grant','invite','recipient','Recipient','grant-hash',1,1,1,1,'active',2,1,1);
                 INSERT INTO sharing_imports(id,source_server_id,catalogue_epoch,source_name,claim_id,credential_envelope,endpoints_json,assignment_generation,lifecycle_generation,endpoint_generation,state,created_at_ms,updated_at_ms)
                   VALUES('import','remote-server','remote-epoch','Remote','claim','opaque-retained-envelope','[]',1,1,1,'active',1,1);"
            ).expect("active archived sharing metadata");
            let custody = "{\"version\":1,\"sealed\":false,\"slots\":[],\"highwater\":[]}";
            connection
                .execute(
                    "INSERT INTO sharing_ingress_custody VALUES('source',?1,?2,?3,1)",
                    rusqlite::params![Uuid::new_v4().to_string(), "a".repeat(64), custody],
                )
                .expect("retained custody metadata, not physical closure proof");
            // A later fence failure must roll back the setting and grant writes.
            connection.execute_batch("CREATE TRIGGER refuse_identity_fence BEFORE DELETE ON sharing_identity BEGIN SELECT RAISE(ABORT,'fixture fence failure'); END;").expect("atomic failure fixture");
            assert!(fence_restored_sharing(&connection).is_err());
            let before: Option<String> = connection
                .query_row(
                    "SELECT value FROM settings WHERE key='sharing_enabled'",
                    [],
                    |row| row.get(0),
                )
                .optional()
                .expect("rolled-back setting");
            assert_eq!(before.as_deref(), existing.then_some("1"));
            assert_eq!(
                connection
                    .query_row(
                        "SELECT state FROM sharing_exports WHERE id='grant'",
                        [],
                        |row| row.get::<_, String>(0)
                    )
                    .expect("rolled-back grant"),
                "active"
            );
            connection
                .execute_batch("DROP TRIGGER refuse_identity_fence")
                .expect("remove failure fixture");
            let earliest: i64 = connection
                .query_row("SELECT unixepoch()", [], |row| row.get(0))
                .expect("canonical timestamp bound");
            fence_restored_sharing(&connection).expect("actual offline restore sharing fence");
            let setting: (String, i64) = connection
                .query_row(
                    "SELECT value,updated_at FROM settings WHERE key='sharing_enabled'",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .expect("disabled setting with timestamp");
            assert_eq!(setting.0, "false");
            assert!(setting.1 >= earliest);
            assert_eq!(
                connection
                    .query_row("SELECT count(*) FROM sharing_identity", [], |row| row
                        .get::<_, i64>(0))
                    .expect("identity fence"),
                0
            );
            assert_eq!(
                connection
                    .query_row(
                        "SELECT state FROM sharing_exports WHERE id='grant'",
                        [],
                        |row| row.get::<_, String>(0)
                    )
                    .expect("grant fence"),
                "revoked"
            );
            assert_eq!(
                connection
                    .query_row(
                        "SELECT state FROM sharing_invitations WHERE id='invite'",
                        [],
                        |row| row.get::<_, String>(0)
                    )
                    .expect("invitation fence"),
                "cancelled"
            );
            assert_eq!(
                connection
                    .query_row(
                        "SELECT state FROM sharing_imports WHERE id='import'",
                        [],
                        |row| row.get::<_, String>(0)
                    )
                    .expect("import fence"),
                "disabled"
            );
            assert_eq!(
                connection
                    .query_row(
                        "SELECT custody_json,revision FROM sharing_ingress_custody",
                        [],
                        |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
                    )
                    .expect("unchanged custody"),
                (custody.to_owned(), 1)
            );
        }
    }

    #[test]
    fn sharing_assignment_snapshot_refuses_corruption_and_incomplete_matrices() {
        let id = Uuid::new_v4();
        let row = serde_json::json!({"import_id":id,"server_id":Uuid::new_v4(),"catalogue_epoch":Uuid::new_v4(),"lifecycle_generation":1,"expected_assignment_generation":9007199254740993_i64,"state":"active","library_id":"9007199254740993","user_id":9007199254740993_i64,"enabled":1,"user_exists":1});
        let snapshot = assignment_snapshot(id, vec![row.to_string()])
            .expect("lossless snapshot")
            .expect("import");
        assert_eq!(snapshot.expected_assignment_generation, 9007199254740993);
        assert_eq!(snapshot.assignments[0].user_ids, vec![9007199254740993]);
        for (key, value) in [
            ("library_id", serde_json::json!("01")),
            ("enabled", serde_json::json!(0)),
            ("user_exists", serde_json::json!(0)),
            ("state", serde_json::json!("unknown")),
            ("lifecycle_generation", serde_json::json!(0)),
            ("server_id", serde_json::json!(Uuid::nil())),
            ("user_id", serde_json::json!(-1)),
        ] {
            let mut bad = row.clone();
            bad[key] = value;
            assert!(
                assignment_snapshot(id, vec![bad.to_string()]).is_err(),
                "{key}"
            );
        }
        assert!(assignment_snapshot(id, vec![row.to_string(); 2]).is_err());
        let mut next = row.clone();
        next["expected_assignment_generation"] = serde_json::json!(2);
        assert!(assignment_snapshot(id, vec![row.to_string(), next.to_string()]).is_err());
        let mut too_many_users = vec![];
        for user in 0..257 {
            let mut value = row.clone();
            value["user_id"] = serde_json::json!(user);
            too_many_users.push(value.to_string());
        }
        assert!(assignment_snapshot(id, too_many_users).is_err());
        let mut too_many_libraries = vec![];
        for library in 0..65 {
            let mut value = row.clone();
            value["library_id"] = serde_json::json!(library.to_string());
            too_many_libraries.push(value.to_string());
        }
        assert!(assignment_snapshot(id, too_many_libraries).is_err());
        assert!(assignment_snapshot(id, vec![row.to_string(); 16385]).is_err());
        let mut empty = row;
        empty["library_id"] = serde_json::Value::Null;
        empty["user_id"] = serde_json::Value::Null;
        empty["enabled"] = serde_json::Value::Null;
        empty["user_exists"] = serde_json::json!(0);
        assert!(assignment_snapshot(id, vec![empty.to_string()])
            .expect("empty")
            .expect("import")
            .assignments
            .is_empty());
        assert!(assignment_snapshot(id, vec![empty.to_string(); 2]).is_err());
    }
}
