//! Policy changes do not retire sessions. In particular the import CAS
//! does not increment the lifecycle or assignment fence held by live viewers.
use super::*;
use crate::store::keys::{SHARING_RECEIVER_DEFAULT, SHARING_SOURCE_DEFAULT};
use serde::{Deserialize, Serialize};

#[derive(Debug, Default, Serialize, Deserialize, PartialEq, Eq, Clone, Copy)]
#[serde(deny_unknown_fields)]
pub struct LimitsDefaults {
    pub source_default: SharedPlaybackLimits,
    pub receiver_default: SharedPlaybackLimits,
}

#[derive(Debug, Serialize, PartialEq, Eq)]
pub struct ShareLimits {
    pub generation: u64,
    pub limits: Option<SharedPlaybackLimits>,
    pub effective: SharedPlaybackLimits,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ImportLimits {
    pub local: ShareLimits,
    /// Last authenticated observation for this claim, never a local authority.
    pub source_limits: Option<SharedPlaybackLimits>,
}

pub(super) async fn defaults(db: &impl Backend) -> Result<LimitsDefaults, StoreError> {
    let rows = db.sharing_read("SELECT json_object(
        'source_default',json(COALESCE((SELECT value FROM settings WHERE key=$1),'{}')),
        'receiver_default',json(COALESCE((SELECT value FROM settings WHERE key=$2),'{}'))) AS payload",
        vec![SHARING_SOURCE_DEFAULT.to_owned().into(), SHARING_RECEIVER_DEFAULT.to_owned().into()]).await?;
    let defaults: LimitsDefaults = decode(rows.first().ok_or_else(invalid)?)?;
    if !defaults.receiver_default.receiver_valid() {
        return Err(invalid());
    }
    Ok(defaults)
}

fn checked(limits: SharedPlaybackLimits) -> Result<String, StoreError> {
    let text = json(&limits)?;
    decode::<SharedPlaybackLimits>(&text)?;
    Ok(text)
}

pub(super) async fn save_defaults(
    db: &impl Backend,
    defaults: LimitsDefaults,
) -> Result<(), StoreError> {
    if !defaults.receiver_default.receiver_valid() {
        return Err(invalid());
    }
    let now = wall_clock_ms()? / 1000;
    let update = |key: &str, limits| {
        Ok::<_, StoreError>(stmt(
            "INSERT INTO settings(key,value,updated_at) VALUES($1,$2,$3)
         ON CONFLICT(key) DO UPDATE SET value=excluded.value,updated_at=excluded.updated_at",
            vec![key.to_owned().into(), checked(limits)?.into(), now.into()],
        ))
    };
    db.sharing_txn(vec![
        update(SHARING_SOURCE_DEFAULT, defaults.source_default)?,
        update(SHARING_RECEIVER_DEFAULT, defaults.receiver_default)?,
    ])
    .await?;
    Ok(())
}

#[derive(Deserialize)]
struct Snapshot {
    generation: u64,
    limits: Option<SharedPlaybackLimits>,
    defaults: SharedPlaybackLimits,
    source: Option<SharedPlaybackLimits>,
}

impl Snapshot {
    fn local(&self) -> ShareLimits {
        ShareLimits {
            generation: self.generation,
            limits: self.limits,
            effective: self.limits.unwrap_or_default().inherit(self.defaults),
        }
    }
}

pub(super) async fn export(db: &impl Backend, id: Uuid) -> Result<Option<ShareLimits>, StoreError> {
    let rows = db
        .sharing_read(
            "SELECT json_object(
        'generation',e.mutation_generation,'limits',json(l.limits_json),
        'defaults',json(COALESCE((SELECT value FROM settings WHERE key=$2),'{}'))) AS payload
        FROM sharing_exports e LEFT JOIN sharing_export_limits l ON l.grant_id=e.id
        WHERE e.id=$1",
            vec![id.into(), SHARING_SOURCE_DEFAULT.to_owned().into()],
        )
        .await?;
    rows.first()
        .map(|s| decode::<Snapshot>(s).map(|row| row.local()))
        .transpose()
}

// Re-pair keeps the import id and advances lifecycle_generation. Include that
// fence in the revision, and never apply the previous claim's preferences.
pub(super) async fn import(
    db: &impl Backend,
    id: Uuid,
) -> Result<Option<ImportLimits>, StoreError> {
    let rows=db.sharing_read("SELECT json_object(
        'generation',i.lifecycle_generation+COALESCE(l.revision,0),
        'limits',json(CASE WHEN l.claim_id=i.claim_id THEN l.limits_json END),
        'source',json(CASE WHEN o.grant_id=i.remote_grant_id AND o.claim_id=i.claim_id THEN o.limits_json END),
        'defaults',json(COALESCE((SELECT value FROM settings WHERE key=$2),'{}'))) AS payload
        FROM sharing_imports i LEFT JOIN sharing_import_limits l ON l.import_id=i.id
        LEFT JOIN sharing_observed_limits o ON o.import_id=i.id
        WHERE i.id=$1 AND i.state NOT IN ('revoked','disabled')",
        vec![id.into(),SHARING_RECEIVER_DEFAULT.to_owned().into()]).await?;
    rows.first()
        .map(|s| {
            let row: Snapshot = decode(s)?;
            if !row.defaults.receiver_valid() || row.limits.is_some_and(|v| !v.receiver_valid()) {
                return Err(invalid());
            }
            Ok(ImportLimits {
                local: row.local(),
                source_limits: row.source,
            })
        })
        .transpose()
}

fn outcome(count: usize) -> MutationOutcome {
    if count == 1 {
        MutationOutcome::Applied
    } else {
        MutationOutcome::Conflict
    }
}

pub(super) async fn save_export(
    db: &impl Backend,
    id: Uuid,
    generation: u64,
    limits: Option<SharedPlaybackLimits>,
) -> Result<MutationOutcome, StoreError> {
    let Ok(expected) = i64::try_from(generation) else {
        return Ok(MutationOutcome::Conflict);
    };
    let guard="id=$1 AND mutation_generation=$2 AND mutation_generation<9223372036854775807 AND state IN ('pending','active')";
    let change=match limits {
        Some(value)=>stmt(&format!("INSERT INTO sharing_export_limits(grant_id,limits_json)
            SELECT id,$3 FROM sharing_exports WHERE {guard}
            ON CONFLICT(grant_id) DO UPDATE SET limits_json=excluded.limits_json"),
            vec![id.into(),expected.into(),checked(value)?.into()]),
        None=>stmt(&format!("DELETE FROM sharing_export_limits WHERE grant_id=$1 AND EXISTS(SELECT 1 FROM sharing_exports WHERE {guard})"),vec![id.into(),expected.into()]),
    };
    let counts=db.sharing_txn(vec![change,stmt(&format!("UPDATE sharing_exports SET mutation_generation=mutation_generation+1,updated_at_ms=$3 WHERE {guard}"),
        vec![id.into(),expected.into(),wall_clock_ms()?.into()])]).await?;
    Ok(outcome(counts[1]))
}

pub(super) async fn save_import(
    db: &impl Backend,
    id: Uuid,
    generation: u64,
    limits: Option<SharedPlaybackLimits>,
) -> Result<MutationOutcome, StoreError> {
    if limits.is_some_and(|l| !l.receiver_valid()) {
        return Err(invalid());
    }
    let Ok(expected) = i64::try_from(generation) else {
        return Ok(MutationOutcome::Conflict);
    };
    let value = limits.map(checked).transpose()?.unwrap_or_default();
    let counts=db.sharing_txn(vec![stmt("INSERT INTO sharing_import_limits(import_id,claim_id,revision,limits_json)
        SELECT i.id,i.claim_id,COALESCE(l.revision,0)+1,NULLIF($3,'') FROM sharing_imports i
        LEFT JOIN sharing_import_limits l ON l.import_id=i.id
        WHERE i.id=$1 AND i.state NOT IN ('revoked','disabled')
          AND i.lifecycle_generation+COALESCE(l.revision,0)=$2 AND $2<9223372036854775807
        ON CONFLICT(import_id) DO UPDATE SET claim_id=excluded.claim_id,revision=excluded.revision,limits_json=excluded.limits_json",
        vec![id.into(),expected.into(),value.into()])]).await?;
    Ok(outcome(counts[0]))
}

pub(super) async fn observe(
    db: &impl Backend,
    id: Uuid,
    claim: Uuid,
    grant: Uuid,
    limits: Option<SharedPlaybackLimits>,
) -> Result<(), StoreError> {
    // A regular refresh with no change costs no replicated write.
    if import(db, id)
        .await?
        .is_none_or(|current| current.source_limits == limits)
    {
        return Ok(());
    }
    let guard = "id=$1 AND claim_id=$2 AND remote_grant_id=$3 AND state='active'";
    let change=match limits {
        Some(value)=>stmt(&format!("INSERT INTO sharing_observed_limits(import_id,claim_id,grant_id,limits_json)
            SELECT id,claim_id,remote_grant_id,$4 FROM sharing_imports WHERE {guard}
            ON CONFLICT(import_id) DO UPDATE SET claim_id=excluded.claim_id,grant_id=excluded.grant_id,limits_json=excluded.limits_json"),
            vec![id.into(),claim.into(),grant.into(),checked(value)?.into()]),
        None=>stmt(&format!("DELETE FROM sharing_observed_limits WHERE import_id=$1 AND EXISTS(SELECT 1 FROM sharing_imports WHERE {guard})"),vec![id.into(),claim.into(),grant.into()]),
    };
    db.sharing_txn(vec![change]).await?;
    Ok(())
}

pub(crate) const SQLITE_INTRODUCED_SCHEMA: i64 = 183;
pub(crate) const SCHEMA: &str = include_str!("../sharing_limits_schema.sql");
pub(crate) const SHAPE_SQL: &str = "SELECT name,sql FROM sqlite_master WHERE name IN ('sharing_export_limits','sharing_import_limits','sharing_observed_limits') ORDER BY name";

pub(crate) fn has_schema(rows: &[String]) -> Result<bool, StoreError> {
    if rows.is_empty() {
        return Ok(false);
    }
    let statements = SCHEMA
        .split_terminator(';')
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if !statements.eq(rows.iter().map(|s| s.trim())) {
        return Err(StoreError::Migration(
            "incompatible shared playback limits schema".into(),
        ));
    }
    Ok(true)
}

pub(crate) fn verify_sqlite(db: &rusqlite::Connection) -> Result<(), StoreError> {
    let rows = db
        .prepare(SHAPE_SQL)?
        .query_map([], |row| row.get(1))?
        .collect::<Result<Vec<String>, _>>()?;
    if !has_schema(&rows)? {
        return Err(StoreError::Migration(
            "missing shared playback limits schema".into(),
        ));
    }
    Ok(())
}
