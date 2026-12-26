//! Exclusive ownership of the global DVR slot and named source domains used by adaptive trials.

use super::{
    schema::{self, quote},
    source_scope,
    transactions::{self, encode, payload, request_predicate, Backend},
    AdaptiveSourceScope, AttemptClaim, AttemptKey,
};
use crate::{domain::MEDIA_SESSION_PUBLICATION_BLOCKED, error::StoreError};

pub(crate) use super::dvr_capture_custody::{
    ready_guard as dvr_capture_custody_ready_guard, TABLE as DVR_CAPTURE_CUSTODY_TABLE,
    TRANSPORT_TABLE as DVR_CAPTURE_TRANSPORT_CUSTODY_TABLE,
};

pub(crate) const TABLE: &str = "adaptive_trial_domain_holds";
const DVR_DOMAIN: &str = "protected:dvr";
pub(crate) const CATALOG_SQL: &str = "SELECT name,sql FROM sqlite_master WHERE sql IS NOT NULL AND (name GLOB 'adaptive_trial_domain_*' OR tbl_name GLOB 'adaptive_trial_domain_*') ORDER BY name";
const OBJECTS: &[(&str, &str)] = &[
    (TABLE, "CREATE TABLE adaptive_trial_domain_holds(domain_key TEXT PRIMARY KEY NOT NULL,attempt_id TEXT NOT NULL)"),
    ("adaptive_trial_domain_holds_by_attempt", "CREATE INDEX adaptive_trial_domain_holds_by_attempt ON adaptive_trial_domain_holds(attempt_id)"),
];

pub(crate) fn objects() -> impl Iterator<Item = (&'static str, &'static str)> {
    OBJECTS.iter().copied()
}

pub(crate) fn catalog_is_exact(rows: &[(String, String)]) -> bool {
    rows.len() == OBJECTS.len()
        && rows
            .iter()
            .zip(objects())
            .all(|((name, sql), (expected_name, expected_sql))| {
                name.as_str() == expected_name && sql.as_str() == expected_sql
            })
}

pub(super) fn ready_guard() -> String {
    let exact = objects()
        .map(|(name, sql)| {
            format!(
                "EXISTS(SELECT 1 FROM sqlite_master WHERE name={} AND sql={})",
                quote(name),
                quote(sql)
            )
        })
        .collect::<Vec<_>>()
        .join(" AND ");
    format!(
        "(SELECT count(*) FROM ({CATALOG_SQL}))={} AND {exact}",
        OBJECTS.len()
    )
}

pub(crate) fn install_sqlite(conn: &rusqlite::Connection) -> Result<(), StoreError> {
    let tx = conn.unchecked_transaction()?;
    let rows = {
        let mut stmt = tx.prepare(CATALOG_SQL)?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    if rows.is_empty() {
        for (_, sql) in objects() {
            tx.execute_batch(sql)?;
        }
    } else if !catalog_is_exact(&rows) {
        return Err(StoreError::Migration(
            "adaptive trial domain catalogue is partial or incompatible".into(),
        ));
    }
    tx.commit()?;
    Ok(())
}

pub(super) fn named_keys(scope: &AdaptiveSourceScope) -> impl Iterator<Item = &str> {
    scope
        .resource_keys
        .iter()
        .map(String::as_str)
        .filter(|key| {
            key.strip_prefix("source_io:").is_some_and(|name| {
                name.len() <= 64 && super::super::background_jobs::identifier(name)
            })
        })
}

pub(crate) fn dvr_hold_present() -> String {
    format!(
        "EXISTS(SELECT 1 FROM {TABLE} WHERE domain_key={})",
        quote(DVR_DOMAIN)
    )
}

/// Holds whose attempt is already Closed. An older coordinator can settle a
/// Close without knowing about this sidecar, so those rows outlive the trial.
fn closed_hold() -> String {
    format!(
        "EXISTS(SELECT 1 FROM media_resource_attempts a WHERE a.attempt_id={TABLE}.attempt_id AND a.phase='closed')"
    )
}

/// Removes the holds of Closed attempts. Every writer that the persisted
/// capture trigger would refuse runs this first, so an orphaned hold does not
/// wait for the next unrelated trial to be purged.
pub(crate) fn closed_hold_purge() -> String {
    format!("DELETE FROM {TABLE} WHERE {}", closed_hold())
}

/// The live capture snapshot may grant admission only with exact schema and
/// without an outstanding global trial. The table is installed independently.
/// A Closed attempt's hold is not a trial: the capture commit purges it
/// before the persisted trigger runs.
pub(crate) fn dvr_capture_unheld_guard() -> String {
    format!(
        "({}) AND ({}) AND NOT EXISTS(SELECT 1 FROM {TABLE} WHERE domain_key={} AND NOT {})",
        ready_guard(),
        dvr_capture_custody_ready_guard(),
        quote(DVR_DOMAIN),
        closed_hold()
    )
}

/// A DVR trial needs both the original capture writer and each recording
/// transport to have reported their exact physical terminal.
pub(crate) fn dvr_trial_custody_quiescent_guard() -> String {
    format!(
        "({}) AND NOT EXISTS(SELECT 1 FROM {DVR_CAPTURE_CUSTODY_TABLE})
              AND NOT EXISTS(SELECT 1 FROM {DVR_CAPTURE_TRANSPORT_CUSTODY_TABLE})",
        dvr_capture_custody_ready_guard()
    )
}

pub(crate) async fn hold<B: Backend>(
    store: &B,
    claim: &AttemptClaim,
    now_ms: i64,
) -> Result<bool, StoreError> {
    hold_domains(store, claim, now_ms, false).await
}

pub(crate) async fn hold_dvr<B: Backend>(
    store: &B,
    claim: &AttemptClaim,
    now_ms: i64,
) -> Result<bool, StoreError> {
    hold_domains(store, claim, now_ms, true).await
}

async fn hold_domains<B: Backend>(
    store: &B,
    claim: &AttemptClaim,
    now_ms: i64,
    protect_dvr: bool,
) -> Result<bool, StoreError> {
    claim.validate()?;
    let binding = &claim.binding;
    let scope = binding.source_scope.as_ref();
    let domains = protect_dvr
        .then_some(DVR_DOMAIN)
        .into_iter()
        .chain(scope.into_iter().flat_map(named_keys))
        .collect::<Vec<_>>();
    let Some(user) = binding.principal.local_user_id().filter(|id| *id > 0) else {
        return Ok(false);
    };
    if domains.is_empty() || now_ms < claim.context.now_ms || now_ms >= binding.original_deadline_ms
    {
        return Ok(false);
    }

    let key = &claim.key;
    let layout = store.attempt_layout().await?;
    let outage = store.attempt_outage_fence();
    let authority = schema::ready_guard_for(layout, outage);
    let unfenced = if outage == schema::OutageFence::Replicated {
        schema::worker_unfenced_guard(&key.worker_node_id)
    } else {
        "1".to_owned()
    };
    let current_scope = match scope {
        Some(scope) => source_scope::prepared_guard(scope, binding.planning_generation)?,
        None => "1".to_owned(),
    };
    let attempt = quote(&key.attempt_id.to_string());
    let owner = quote(&binding.principal.owner_key());
    let request = quote(&binding.key.request_id);
    let incarnation = quote(&binding.key.request_incarnation_id.to_string());
    let route = quote(&key.route_incarnation_id.to_string());
    let session = quote(&key.session_id.to_string());
    let worker = quote(&key.worker_node_id);
    let epoch = key.owner_epoch;
    let playback = quote(&binding.playback_id);
    let fingerprint = quote(&binding.request_fingerprint);
    let deadline = binding.original_deadline_ms;
    let blocked = MEDIA_SESSION_PUBLICATION_BLOCKED;
    let root_owner = layout.owner("root");
    let playback_context = transactions::playback_context_conditions(binding, layout).join(" AND ");
    let request_identity = request_predicate(binding, "r");
    let attempt_identity = request_predicate(binding, "a");
    let binding_json = quote(&encode(binding)?);
    let key_json = quote(&encode(key)?);
    let instance = quote(&claim.worker_instance_id.to_string());
    let generation = hex::encode(claim.serving_generation.to_le_bytes());
    let domain_json = quote(&encode(&claim.domains)?);
    let original = quote(&claim.context.operation_id.to_string());
    let original_payload = quote(&payload("claim", claim)?);
    let eligible = format!(
        "({authority}) AND ({unfenced}) AND ({current_scope}) AND ({playback_context})
        AND EXISTS(SELECT 1 FROM users WHERE id={user})
        AND EXISTS(SELECT 1 FROM media_resource_requests r
          WHERE {request_identity} AND r.binding_json={binding_json}
            AND r.disposition='open' AND r.winner_attempt_id IS NULL)
        AND EXISTS(SELECT 1 FROM media_resource_attempts a
          WHERE {attempt_identity} AND a.attempt_id={attempt} AND a.key_json={key_json}
            AND a.phase='provisional' AND a.sequence=1 AND a.last_operation_id={original}
            AND a.last_payload_digest={original_payload} AND a.worker_instance_id={instance}
            AND a.serving_generation=X'{generation}' AND a.domains_json={domain_json})
        AND EXISTS(SELECT 1 FROM media_session_requests root
          WHERE {root_owner}={owner} AND root.request_id={request} AND root.incarnation_id={incarnation}
            AND root.request_fingerprint={fingerprint} AND root.playback_id={playback}
            AND root.state='starting' AND root.claim_expires_at_ms={deadline})
        AND EXISTS(SELECT 1 FROM media_sessions s JOIN job_leases l
             ON l.resource='session:'||s.incarnation_id
          WHERE s.incarnation_id={route} AND s.session_id={session} AND s.user_id={user}
            AND s.owner_node_id={worker} AND s.owner_epoch={epoch} AND s.state='starting'
            AND s.playback_id={playback} AND s.request_fingerprint={fingerprint}
            AND s.publication_ready_at_ms={blocked} AND s.lease_expires_at_ms={deadline}
            AND l.owner_node_id={worker} AND l.fence={epoch} AND l.expires_at_ms={deadline})"
    );
    let keys = quote(&encode(&domains)?);
    let domain_key = quote(DVR_DOMAIN);
    let own_dvr = format!(
        "EXISTS(SELECT 1 FROM {TABLE} WHERE domain_key={domain_key} AND attempt_id={attempt})"
    );
    let overlaps = format!(
        "EXISTS(SELECT 1 FROM {TABLE} WHERE domain_key IN
           (SELECT value FROM json_each({keys})) AND attempt_id!={attempt})"
    );
    let available = format!("({eligible}) AND NOT ({overlaps})");
    let ready = ready_guard();
    let mut statements = vec![
        schema::assertion(&ready),
        schema::assertion(&authority),
        // Exact Closed remains durable even when an older coordinator settled
        // a Close without knowing about the sidecar.
        closed_hold_purge(),
    ];
    let census = if protect_dvr {
        let obligations = super::super::DVR_TRIAL_OBLIGATIONS_CLEAR_SQL;
        statements.push(schema::assertion(&dvr_capture_custody_ready_guard()));
        format!(
            "({obligations}) AND ({})",
            dvr_trial_custody_quiescent_guard()
        )
    } else {
        "1".to_owned()
    };
    let admission = if protect_dvr {
        let fresh = format!("({available}) AND ({census}) AND NOT ({own_dvr})");
        // Serialize fresh physical-entry authority with even a capture
        // planner that took its snapshot before the global hold existed.
        statements.push(schema::assertion(&format!(
            "NOT ({fresh}) OR EXISTS(SELECT 1 FROM live_tv_resource_revision
              WHERE singleton=1 AND revision<9223372036854775807)"
        )));
        statements.push(format!(
            "UPDATE live_tv_resource_revision SET revision=revision+1
             WHERE singleton=1 AND ({fresh})"
        ));
        fresh
    } else {
        available
    };
    statements.push(format!(
        "INSERT INTO {TABLE}(domain_key,attempt_id)
         SELECT value,{attempt} FROM json_each({keys}) WHERE ({admission})
         ON CONFLICT(domain_key) DO NOTHING"
    ));
    store.attempt_transaction(statements.into()).await?;

    let owns_reservation = if protect_dvr {
        own_dvr
    } else {
        format!("EXISTS(SELECT 1 FROM {TABLE} WHERE attempt_id={attempt})")
    };
    let rows = store
        .attempt_read(format!(
            "SELECT CASE
              WHEN NOT ({ready}) THEN 'unknown'
              WHEN NOT ({owns_reservation}) THEN 'refused'
              WHEN ({eligible}) AND
                   (SELECT count(*) FROM {TABLE} WHERE attempt_id={attempt} AND domain_key IN
                     (SELECT value FROM json_each({keys})))={}
                THEN CASE WHEN ({census}) THEN 'held' ELSE 'refused' END
              ELSE 'unknown' END AS payload",
            domains.len()
        ))
        .await?;
    match rows.as_slice() {
        [status] if status == "held" => Ok(true),
        [status] if status == "refused" => Ok(false),
        _ => Err(StoreError::Database(
            "adaptive trial domain acquisition did not settle".into(),
        )),
    }
}

/// Run only inside an exact Close or successful publication transaction.
/// Capturing publication here releases the hold before later End or archive
/// can erase the route's publication evidence.
pub(super) fn release(key: &AttemptKey) -> String {
    format!(
        "DELETE FROM {TABLE} WHERE attempt_id={} AND ({})",
        quote(&key.attempt_id.to_string()),
        ready_guard()
    )
}
