//! Exclusive ownership of the named source domains used by an adaptive trial.

use super::{
    invalid,
    schema::{self, quote},
    source_scope,
    transactions::{self, encode, payload, request_predicate, Backend},
    AdaptiveSourceScope, AttemptClaim, AttemptKey, RequestBinding,
};
use crate::{domain::MEDIA_SESSION_PUBLICATION_BLOCKED, error::StoreError};

const TABLE: &str = "adaptive_trial_domain_holds";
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

fn ready_guard() -> String {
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

async fn installed<B: Backend>(store: &B) -> Result<bool, StoreError> {
    match store
        .attempt_read(format!(
            "SELECT CASE WHEN ({}) THEN 'ready' ELSE 'unavailable' END AS payload",
            ready_guard()
        ))
        .await?
        .as_slice()
    {
        [status] if status == "ready" => Ok(true),
        [status] if status == "unavailable" => Ok(false),
        _ => Err(invalid()),
    }
}

pub(crate) async fn hold<B: Backend>(
    store: &B,
    claim: &AttemptClaim,
    now_ms: i64,
) -> Result<bool, StoreError> {
    claim.validate()?;
    let binding = &claim.binding;
    let Some(scope) = &binding.source_scope else {
        return Ok(false);
    };
    let domains = named_keys(scope).collect::<Vec<_>>();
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
    let current_scope = source_scope::prepared_guard(scope, binding.planning_generation)?;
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
    let ready = ready_guard();
    let mut statements = vec![
        schema::assertion(&ready),
        schema::assertion(&authority),
        // Exact Closed remains durable even when an older coordinator settled
        // a Close without knowing about the sidecar.
        format!("DELETE FROM {TABLE} WHERE EXISTS(SELECT 1 FROM media_resource_attempts a WHERE a.attempt_id={TABLE}.attempt_id AND a.phase='closed')"),
    ];
    statements.push(format!(
        "INSERT INTO {TABLE}(domain_key,attempt_id)
         SELECT value,{attempt} FROM json_each({keys})
         WHERE ({eligible})
           AND NOT EXISTS(SELECT 1 FROM {TABLE} WHERE domain_key IN
             (SELECT value FROM json_each({keys})) AND attempt_id!={attempt})
         ON CONFLICT(domain_key) DO NOTHING"
    ));
    store.attempt_transaction(statements).await?;

    let rows = store
        .attempt_read(format!(
            "SELECT CASE
              WHEN NOT ({ready}) THEN 'unknown'
              WHEN NOT EXISTS(SELECT 1 FROM {TABLE} WHERE attempt_id={attempt}) THEN 'refused'
              WHEN ({eligible}) AND
                   (SELECT count(*) FROM {TABLE} WHERE attempt_id={attempt} AND domain_key IN
                     (SELECT value FROM json_each({keys})))={}
                THEN 'held'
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
pub(super) async fn release<B: Backend>(
    store: &B,
    binding: &RequestBinding,
    key: &AttemptKey,
) -> Result<Option<String>, StoreError> {
    if !binding
        .source_scope
        .as_ref()
        .is_some_and(AdaptiveSourceScope::has_shared_trial_domain)
        || !installed(store).await?
    {
        return Ok(None);
    }
    Ok(Some(format!(
        "DELETE FROM {TABLE} WHERE attempt_id={} AND ({})",
        quote(&key.attempt_id.to_string()),
        ready_guard()
    )))
}
