//! Physical DVR capture custody, independent of the replaceable capture ledger.

use super::{schema::quote, trial_domain::dvr_hold_present};
use crate::error::StoreError;

pub(crate) const TABLE: &str = "dvr_capture_custody_grants";
pub(crate) const TRANSPORT_TABLE: &str = "dvr_capture_custody_transports";
pub(crate) const CATALOG_SQL: &str = "SELECT name,sql FROM sqlite_master WHERE sql IS NOT NULL AND (name GLOB 'dvr_capture_custody_*' OR tbl_name GLOB 'dvr_capture_custody_*') ORDER BY name";

const GRANTS: &str = "CREATE TABLE dvr_capture_custody_grants (
    recording_id TEXT NOT NULL,
    capture_epoch INTEGER NOT NULL,
    worker_node_id TEXT NOT NULL,
    worker_boot_id TEXT NOT NULL,
    legacy_unknown INTEGER NOT NULL,
    PRIMARY KEY(recording_id,capture_epoch,worker_node_id,worker_boot_id),
    CHECK ((legacy_unknown=1 AND capture_epoch=0 AND worker_node_id='' AND worker_boot_id='')
        OR (legacy_unknown=0 AND capture_epoch>0 AND worker_node_id!='' AND worker_boot_id!=''))
) STRICT";

const TRANSPORTS: &str = "CREATE TABLE dvr_capture_custody_transports (
    ingest_id TEXT NOT NULL,
    ingest_epoch INTEGER NOT NULL,
    worker_node_id TEXT NOT NULL,
    worker_boot_id TEXT NOT NULL,
    PRIMARY KEY(ingest_id,ingest_epoch,worker_node_id,worker_boot_id),
    CHECK ((ingest_epoch=0 AND worker_node_id='' AND worker_boot_id='')
        OR (ingest_epoch>0 AND ingest_id!='' AND worker_node_id!='' AND worker_boot_id!=''))
) STRICT";

/// Seed every retained pre-journal capture as an unknown physical commitment.
/// The old single-record projection can have lost earlier owners of the same
/// recording. No exact Detach of the current epoch can settle this blocker.
pub(crate) const SEED: &str = "INSERT INTO dvr_capture_custody_grants
    (recording_id,capture_epoch,worker_node_id,worker_boot_id,legacy_unknown)
    SELECT id,0,'','',1 FROM live_tv_resource_records WHERE kind='capture'";

fn grant_fields(row: &str) -> [String; 6] {
    [
        "$.value.recording_id",
        "$.value.epoch",
        "$.value.worker.node_id",
        "$.value.worker.boot_id",
        "$.value.ingest_id",
        "$.value.ingest_epoch",
    ]
    .map(|path| format!("json_extract({row}.body,{})", quote(path)))
}

fn grant_trigger(name: &str, event: &str, when: &str) -> String {
    let [recording, epoch, node, boot, ingest, ingest_epoch] = grant_fields("NEW");
    // A legacy finalizer can reconstruct a capture without an ingest key.
    // Keep an unknown blocker that no exact transport Release can remove.
    let bound_transport = format!(
        "typeof({ingest})='text' AND {ingest}!='' AND typeof({ingest_epoch})='integer' AND {ingest_epoch}>0"
    );
    let held = dvr_hold_present();
    format!(
        "CREATE TRIGGER {name}
AFTER {event} ON live_tv_resource_records
WHEN NEW.kind='capture'{when}
BEGIN
    SELECT RAISE(ABORT,'DVR capture admission conflicts with an adaptive trial')
      WHERE ({held});
    SELECT RAISE(ABORT,'invalid DVR capture custody identity')
      WHERE typeof({recording})!='text' OR {recording}='' OR NEW.id!='capture:'||{recording}
         OR typeof({epoch})!='integer' OR {epoch}<=0
         OR typeof({node})!='text' OR {node}='' OR typeof({boot})!='text' OR {boot}='';
    INSERT INTO {TABLE}(recording_id,capture_epoch,worker_node_id,worker_boot_id,legacy_unknown)
      VALUES({recording},{epoch},{node},{boot},0);
    INSERT INTO {TRANSPORT_TABLE}(ingest_id,ingest_epoch,worker_node_id,worker_boot_id)
      SELECT {ingest},{ingest_epoch},{node},{boot} WHERE ({bound_transport})
      ON CONFLICT(ingest_id,ingest_epoch,worker_node_id,worker_boot_id) DO NOTHING;
    INSERT INTO {TRANSPORT_TABLE}(ingest_id,ingest_epoch,worker_node_id,worker_boot_id)
      SELECT 'unknown-capture:'||{recording},0,'','' WHERE NOT ({bound_transport})
      ON CONFLICT(ingest_id,ingest_epoch,worker_node_id,worker_boot_id) DO NOTHING;
END"
    )
}

fn objects() -> [(&'static str, String); 4] {
    const INSERT: &str = "dvr_capture_custody_on_insert";
    const UPDATE: &str = "dvr_capture_custody_on_update";
    let mut changes = vec![
        "OLD.kind IS NOT NEW.kind".to_owned(),
        "OLD.id IS NOT NEW.id".to_owned(),
    ];
    changes.extend(
        grant_fields("OLD")
            .into_iter()
            .zip(grant_fields("NEW"))
            .map(|(old, new)| format!("{old} IS NOT {new}")),
    );
    // AFTER INSERT observes the actual insert. A BEFORE trigger also runs
    // for the ledger UPSERT's same-owner update arm.
    [
        (TABLE, GRANTS.to_owned()),
        (INSERT, grant_trigger(INSERT, "INSERT", "")),
        (
            UPDATE,
            grant_trigger(
                UPDATE,
                "UPDATE OF id,kind,body",
                &format!(" AND ({})", changes.join(" OR ")),
            ),
        ),
        (TRANSPORT_TABLE, TRANSPORTS.to_owned()),
    ]
}

pub(crate) fn catalog_is_exact(rows: &[(String, String)]) -> bool {
    rows.len() == objects().len()
        && rows
            .iter()
            .zip(objects())
            .all(|((name, sql), (expected_name, expected_sql))| {
                name == expected_name && sql == &expected_sql
            })
}

pub(crate) fn ready_guard() -> String {
    let catalog = objects();
    let count = catalog.len();
    let exact = catalog
        .into_iter()
        .map(|(name, sql)| {
            format!(
                "EXISTS(SELECT 1 FROM sqlite_master WHERE name={} AND sql={})",
                quote(name),
                quote(&sql)
            )
        })
        .collect::<Vec<_>>()
        .join(" AND ");
    format!("(SELECT count(*) FROM ({CATALOG_SQL}))={count} AND {exact}")
}

pub(crate) fn install_statements() -> impl Iterator<Item = String> {
    let [(_, grants), (_, insert), (_, update), (_, transports)] = objects();
    [grants, transports, SEED.to_owned(), insert, update].into_iter()
}

pub(crate) fn sqlite_catalog(
    conn: &rusqlite::Connection,
) -> Result<Vec<(String, String)>, StoreError> {
    let mut statement = conn.prepare(CATALOG_SQL)?;
    let rows = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
    Ok(rows.collect::<Result<Vec<_>, _>>()?)
}

pub(crate) fn install_sqlite(conn: &rusqlite::Connection) -> Result<(), StoreError> {
    let tx = conn.unchecked_transaction()?;
    let rows = sqlite_catalog(&tx)?;
    if rows.is_empty() {
        for sql in install_statements() {
            tx.execute_batch(&sql)?;
        }
    } else if !catalog_is_exact(&rows) {
        return Err(StoreError::Migration(
            "DVR capture custody catalogue is partial or incompatible".into(),
        ));
    }
    tx.commit()?;
    Ok(())
}
